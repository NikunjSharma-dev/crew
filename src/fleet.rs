use crate::core::{now, split0, strs, Repo, Res};
use crate::identity::{self, Identity};
use crate::roles::{self, Access};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const BOARD: &str = "refs/crew/board";
const SEEN: &str = "refs/crew-remote/board";
const TTL: u64 = 30 * 60;
const REMOTE: &str = "origin";
const WINDOW: &str = "5000"; // newest board entries read when working out claims

/// Make text from the shared board safe to print and to show an agent: one short line,
/// with no control, direction-changing or invisible characters.
pub fn clean(value: &Value, limit: usize) -> String {
    let s = value.as_str().map(String::from).unwrap_or_else(|| value.to_string());
    s.chars().map(|c| {
        let hidden = c.is_control() || matches!(c as u32,
            0xAD | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xE0000..=0xE007F);
        if hidden { ' ' } else { c }
    }).take(limit).collect()
}

fn list(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().take(50).map(|x| clean(x, 200)).collect()).unwrap_or_default()
}

/// One verified board entry.
pub struct Entry {
    pub key: String,
    pub event: Value,
}

/// Read one board entry. It counts only if its signature matches its content and its parent,
/// so it cannot be edited or moved to another place in the history.
#[cfg(test)]
pub fn parse_entry(body: &str, parent: &str) -> Option<Entry> {
    parse_since(body, parent, 0)
}

fn parse_since(body: &str, parent: &str, since: u64) -> Option<Entry> {
    let data: Value = serde_json::from_str(body).ok()?;
    let (key, sig, text) = (data["key"].as_str()?, data["sig"].as_str()?, data["event"].as_str()?);
    if text.len() > 64 * 1024 {
        return None;
    }
    let e: Value = serde_json::from_str(text).ok()?;
    if e["time"].as_u64().unwrap_or(0) < since || !identity::verify(key, &identity::message(parent, text), sig) {
        return None;
    }
    let get = |k: &str| e.get(k).cloned().unwrap_or(Value::String(String::new()));
    let commit: String = clean(&get("commit"), 40).chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let paths = |v: &Value| -> Vec<String> {
        v.as_array().map(|a| a.iter().take(5000).filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
    };
    Some(Entry {
        key: key.to_string(),
        event: json!({"type": clean(&get("type"), 20), "session": clean(&get("session"), 40),
            "text": clean(&get("text"), 200), "commit": commit, "files": paths(&get("files")),
            "changed": list(&get("changed")), "time": e["time"].as_u64().unwrap_or(0)}),
    })
}

/// Work out who holds what. Each signer can add or remove only their own claims.
fn replay(entries: &[Entry], trusted: &HashMap<String, Access>, mine: &str) -> Map<String, Value> {
    let t = now();
    let mut claims = Map::new();
    for Entry { key, event } in entries {
        let Some(access) = trusted.get(key) else { continue };
        let session = event["session"].as_str().unwrap_or("");
        let owner = format!("{key}/{session}");
        let time = event["time"].as_u64().unwrap_or(0).min(t); // nobody can lock a file for longer
        let by = if key == mine { session.to_string() } else { format!("{}/{session}", access.label) };
        for path in event["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let path = clean(&json!(path), 400); // shown to people and agents
            let path = path.as_str();
            let free = claims.get(path).is_none_or(|c: &Value| c["owner"] == json!(owner)
                || c["until"].as_u64().unwrap_or(0) <= time);
            match event["type"].as_str() {
                Some("claimed") if free && time + TTL > t && access.may_claim(path) => {
                    claims.insert(path.to_string(), json!({"by": by, "owner": owner,
                        "task": clean(&event["text"], 120), "until": time + TTL}));
                }
                Some("released" | "landed") if claims.get(path).is_some_and(|c| c["owner"] == json!(owner)) => {
                    claims.remove(path);
                }
                _ => {}
            }
        }
    }
    claims
}

pub struct Fleet<'a> {
    pub r: &'a Repo,
}

impl Fleet<'_> {
    pub fn me(&self) -> Option<String> {
        fs::read_to_string(self.r.gitdir.join("crew-session")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    fn need_me(&self) -> Res<String> {
        self.me().ok_or_else(|| "this worktree has not joined; run `crew join <name>`".into())
    }

    fn main_branch(&self) -> String {
        self.r.g(&["symbolic-ref", "-q", "--short", &format!("refs/remotes/{REMOTE}/HEAD")]).ok()
            .and_then(|s| s.trim().split_once('/').map(|x| x.1.to_string()))
            .unwrap_or_else(|| "main".into())
    }

    fn fetch(&self) -> Res<Option<String>> {
        let known = self.r.gitdir.join("crew-tip");
        let old = fs::read_to_string(&known).unwrap_or_default().trim().to_string();
        let got = self.r.raw(&["fetch", "-q", "--no-tags", "--no-write-fetch-head", REMOTE, &format!("+{BOARD}:{SEEN}")])?;
        let tip = if got.code == 0 {
            Some(self.r.g(&["rev-parse", SEEN])?.trim().to_string())
        } else if self.r.g(&["ls-remote", REMOTE, BOARD])?.trim().is_empty() {
            None // nothing posted yet
        } else {
            return Err(format!("cannot read the board: {}", got.stderr));
        };
        // Signatures cannot stop someone deleting entries, so notice when history is replaced.
        if !old.is_empty() {
            let kept = match &tip {
                Some(t) => self.r.raw(&["merge-base", "--is-ancestor", &old, t])?.code == 0,
                None => false,
            };
            if !kept {
                return Err("the board was rewritten or deleted on the remote, so claims cannot be trusted. \
                            Find out who did it, then a person can run `crew accept-board`".into());
            }
        }
        if let Some(t) = &tip {
            fs::write(&known, t).map_err(|e| e.to_string())?;
        }
        Ok(tip)
    }

    /// Accept the board as it is now, after it was replaced.
    pub fn accept_board(&self) -> Res<Value> {
        for name in ["crew-tip", "crew-news"] {
            let _ = fs::remove_file(self.r.gitdir.join(name));
        }
        let tip = self.fetch()?;
        Ok(json!({"accepted": tip}))
    }

    /// Board entries in `range`, oldest first, keeping only correctly signed ones.
    fn entries(&self, range: &str, since: u64) -> Res<Vec<Entry>> {
        let out = self.r.g(&["log", "-n", WINDOW, "--format=%P%x00%B%x00%x00", range])?;
        let mut found: Vec<Entry> = out.split("\0\0\n").filter_map(|record| {
            let (parent, body) = record.split_once('\0')?;
            parse_since(body.trim(), parent, since)
        }).collect();
        found.reverse();
        Ok(found)
    }

    fn claims_at(&self, tip: &Option<String>) -> Res<Map<String, Value>> {
        let Some(tip) = tip else { return Ok(Map::new()) };
        let me = Identity::load()?.public;
        Ok(replay(&self.entries(tip, now().saturating_sub(TTL))?, &roles::load(self.r)?, &me))
    }

    fn claims(&self) -> Res<Map<String, Value>> {
        self.claims_at(&self.fetch()?)
    }

    /// The id that owns this worktree's claims: its key and its session name.
    fn owner(&self) -> Res<String> {
        Ok(format!("{}/{}", Identity::load()?.public, self.me().unwrap_or_default()))
    }

    /// Append one signed event, checking it against the current claims; retry if another session wrote first.
    fn post(&self, change: impl Fn(&Map<String, Value>) -> Res<Value>) -> Res<Value> {
        let id = Identity::load()?;
        for attempt in 0..60u64 {
            let tip = self.fetch()?;
            let event = change(&self.claims_at(&tip)?)?;
            let mut full = event.clone();
            full["session"] = json!(self.me());
            full["time"] = json!(now());
            let text = full.to_string();
            let sig = id.sign(&identity::message(tip.as_deref().unwrap_or(""), &text));
            let body = json!({"v": 1, "key": id.public, "sig": sig, "event": text}).to_string();
            let empty = self.r.run(&["mktree"], &[], Some(b""))?.trim().to_string();
            let parents: Vec<String> = tip.clone().into_iter().collect();
            let new = self.r.commit_tree(&empty, &strs(&parents), &body)?;
            let lease = format!("--force-with-lease={BOARD}:{}", tip.as_deref().unwrap_or(""));
            if self.r.raw(&["push", "-q", "--no-verify", &lease, REMOTE, &format!("{new}:{BOARD}")])?.code == 0 {
                fs::write(self.r.gitdir.join("crew-tip"), &new).map_err(|e| e.to_string())?;
                return Ok(event);
            }
            let mut noise = [0u8; 2];
            let _ = getrandom::fill(&mut noise);
            let ceiling = (100u64 << attempt.min(5)).min(3000);
            std::thread::sleep(Duration::from_millis(u64::from(u16::from_le_bytes(noise)) % ceiling));
        }
        Err("could not update the board; is the remote reachable and writable?".into())
    }

    /// Path relative to the repository root; anything outside is refused.
    pub fn rel(&self, path: &str) -> Res<String> {
        let full = resolve(&std::env::current_dir().map_err(|e| e.to_string())?.join(path));
        let root = resolve(&self.r.root);
        match full.strip_prefix(&root) {
            Ok(r) if !r.as_os_str().is_empty() => r.to_str().map(String::from).ok_or_else(|| "bad file name".into()),
            _ => Err(format!("{path} is outside the repository")),
        }
    }

    pub fn join(&self, name: Option<&str>, task: &str) -> Res<Value> {
        let name = name.map(String::from).unwrap_or_else(|| {
            let host = std::process::Command::new("hostname").output().ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).split('.').next().unwrap_or("").trim().to_string())
                .unwrap_or_default();
            format!("{host}-{}", self.r.root.file_name().and_then(|n| n.to_str()).unwrap_or("repo"))
        });
        let name: String = name.chars()
            .map(|c| if c.is_alphanumeric() || "_.-".contains(c) { c } else { '-' }).take(40).collect();
        fs::write(self.r.gitdir.join("crew-session"), &name).map_err(|e| e.to_string())?;
        let tip = self.fetch()?.unwrap_or_default();
        fs::write(self.r.gitdir.join("crew-news"), tip).map_err(|e| e.to_string())?; // read from now
        let task: String = task.chars().take(200).collect();
        self.post(|_| Ok(json!({"type": "joined", "text": task})))?;
        Ok(json!({"session": name}))
    }

    /// What others would ignore is refused here, with the reason.
    fn allowed(&self, paths: &[String]) -> Res<()> {
        let me = Identity::load()?.public;
        let Some(access) = roles::load(self.r)?.remove(&me) else {
            return Err("not allowed: your key is not on the member list; give the owner the output of `crew key`".into());
        };
        let bad: Vec<&str> = paths.iter().filter(|p| !access.may_claim(p)).map(String::as_str).collect();
        if bad.is_empty() {
            Ok(())
        } else {
            Err(format!("not allowed for your role ({}): {}", access.role, bad.join(", ")))
        }
    }

    pub fn claim(&self, paths: &[String], task: &str) -> Res<Value> {
        self.need_me()?;
        let me = self.owner()?;
        let paths = paths.iter().map(|p| self.rel(p)).collect::<Res<Vec<_>>>()?;
        self.allowed(&paths)?;
        let known = fs::read_to_string(self.r.gitdir.join("crew-tip")).ok().map(|s| s.trim().to_string());
        let claims = self.claims_at(&known)?; // nobody can take a claim of ours while it is fresh
        let fresh = |p: &String| claims.get(p).is_some_and(|c| c["owner"] == json!(me) && c["until"].as_u64().unwrap_or(0) > now() + TTL / 2);
        if paths.iter().all(fresh) {
            return Ok(json!({"claimed": paths}));
        }
        let short: String = task.chars().take(120).collect();
        self.post(|claims| {
            let taken: Vec<String> = paths.iter().filter_map(|p| {
                let c = claims.get(p)?;
                let by = c["by"].as_str()?;
                let t = c["task"].as_str().unwrap_or("");
                (c["owner"] != json!(me)).then(|| if t.is_empty() { format!("{p} (held by {by})") } else { format!("{p} (held by {by}: {t})") })
            }).collect();
            if !taken.is_empty() {
                return Err(format!("busy: {}", taken.join("; ")));
            }
            Ok(json!({"type": "claimed", "files": paths, "text": short}))
        })?;
        Ok(json!({"claimed": paths}))
    }

    pub fn release(&self, text: &str, extra: Option<Value>) -> Res<Value> {
        self.need_me()?;
        let me = self.owner()?;
        let event = self.post(|claims| {
            let mine: Vec<String> = claims.iter().filter(|(_, c)| c["owner"] == json!(me)).map(|(p, _)| p.clone()).collect();
            let mut e = json!({"type": "released", "files": mine, "text": text});
            if let Some(Value::Object(x)) = &extra {
                e.as_object_mut().expect("object").extend(x.clone());
            }
            Ok(e)
        })?;
        Ok(json!({"released": event["files"]}))
    }

    pub fn board(&self) -> Res<Value> {
        let mut claims = self.claims()?;
        claims.values_mut().for_each(|c| {
            c.as_object_mut().map(|o| o.remove("owner"));
        });
        Ok(json!({"session": self.me(), "claims": claims}))
    }

    /// Trusted keys, and keys seen on the board that are not trusted.
    pub fn who(&self) -> Res<String> {
        let trusted = roles::load(self.r)?;
        let mut out = String::new();
        for (key, a) in &trusted {
            let place = if a.paths.is_empty() { "everywhere".to_string() } else { clean(&json!(a.paths.join(",")), 200) };
            out += &format!("{:<9}{}  {key}  {place}\n", a.role, clean(&json!(a.label), 30));
        }
        let mut unknown: HashMap<String, Vec<String>> = HashMap::new();
        if let Some(tip) = self.fetch()? {
            for e in self.entries(&tip, 0)?.into_iter().filter(|e| !trusted.contains_key(&e.key)) {
                let names = unknown.entry(e.key).or_default();
                let name = e.event["session"].as_str().unwrap_or("").to_string();
                if !names.contains(&name) && names.len() < 5 {
                    names.push(name);
                }
            }
        }
        for (key, names) in unknown {
            out += &format!("UNKNOWN  calls itself {}  {key}\n", names.join(", "));
        }
        Ok(out)
    }

    /// Events from other sessions that this one has not seen.
    pub fn news(&self) -> Res<Vec<Value>> {
        let Some(tip) = self.fetch()? else { return Ok(vec![]) };
        let cursor = self.r.gitdir.join("crew-news");
        let old = fs::read_to_string(&cursor).unwrap_or_default().trim().to_string();
        if old == tip {
            return Ok(vec![]);
        }
        let range = if old.is_empty() || !old.bytes().all(|b| b.is_ascii_hexdigit()) { tip.clone() } else { format!("{old}..{tip}") };
        let entries = self.entries(&range, 0)?;
        fs::write(&cursor, &tip).map_err(|e| e.to_string())?;
        let (trusted, mine, me) = (roles::load(self.r)?, Identity::load()?.public, self.me().unwrap_or_default());
        let mut unknown = 0;
        let mut events = vec![];
        for Entry { key, mut event } in entries {
            let Some(access) = trusted.get(&key) else {
                unknown += 1;
                continue;
            };
            let session = event["session"].as_str().unwrap_or("").to_string();
            if (key == mine && session == me) || access.role == "observer" {
                continue;
            }
            event["by"] = json!(if key == mine { session } else { format!("{}/{session}", access.label) });
            event["files"] = json!(list(&event["files"]));
            events.push(event);
        }
        if events.len() > 30 {
            events.drain(..events.len() - 30);
        }
        if unknown > 0 {
            events.push(json!({"type": "unknown", "count": unknown}));
        }
        Ok(events)
    }

    pub fn wait(&self, paths: &[String], timeout: u64) -> Res<Value> {
        let paths = paths.iter().map(|p| self.rel(p)).collect::<Res<Vec<_>>>()?;
        let end = Instant::now() + Duration::from_secs(timeout.min(86400));
        let mut seen = vec![];
        loop {
            seen.extend(self.news()?);
            let done = if paths.is_empty() {
                seen.iter().any(|e| e["type"] == "landed")
            } else {
                let claims = self.claims()?;
                let me = json!(self.owner()?);
                !paths.iter().any(|p| claims.get(p).is_some_and(|c| c["owner"] != me))
            };
            if done || Instant::now() >= end {
                return Ok(json!({"ready": done, "news": seen}));
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }

    pub fn sync(&self) -> Res<Value> {
        if self.r.operation().is_some() {
            return Err("finish the current merge or rebase first".into());
        }
        let main = self.main_branch();
        self.r.snapshot("before sync", true)?;
        self.r.g(&["fetch", "-q", REMOTE, &main])?;
        let code = self.r.raw(&["rebase", "-q", "--autostash", "FETCH_HEAD"])?.code;
        if code != 0 || !self.r.status()?["conflicts"].as_array().is_some_and(Vec::is_empty) {
            return Err("sync hit a conflict; see `crew next` (your work is in `crew snaps`)".into());
        }
        Ok(json!({"synced": short(&self.r.head().unwrap_or_default())}))
    }

    fn held_by_others(&self) -> Res<Vec<String>> {
        let claims = self.claims()?;
        let me = json!(self.owner()?);
        Ok(split0(&self.r.g(&["diff", "--cached", "--no-renames", "--name-only", "-z"])?).iter().filter_map(|p| {
            let c = claims.get(p)?;
            (c["owner"] != me).then(|| format!("{p} (held by {})", c["by"].as_str().unwrap_or("?")))
        }).collect())
    }

    /// Pre-commit check, so claims and secrets are checked whatever tool commits.
    pub fn guard(&self) -> Res<i32> {
        let found = self.r.secrets()?;
        if !found.is_empty() {
            eprintln!("crew: commit blocked, possible secrets:\n  {}", found.join("\n  "));
            return Ok(1);
        }
        match self.held_by_others() {
            Err(e) => eprintln!("crew: claims not checked: {e}"),
            Ok(busy) if !busy.is_empty() => {
                eprintln!("crew: commit blocked, others are editing: {}", busy.join(", "));
                return Ok(1);
            }
            Ok(_) => {}
        }
        Ok(0)
    }

    /// Turn all of this session's work into one commit on main and tell everyone.
    pub fn land(&self, message: &str) -> Res<Value> {
        self.need_me()?;
        if self.r.operation().is_some() || !self.r.status()?["conflicts"].as_array().is_some_and(Vec::is_empty) {
            return Err("a merge or rebase is unfinished; see `crew next`".into());
        }
        let main = self.main_branch();
        self.r.g(&["fetch", "-q", REMOTE, &main])?;
        let base = self.r.g(&["merge-base", "HEAD", "FETCH_HEAD"])?.trim().to_string();
        let before = self.r.snapshot("before land", true)?;
        let head = before["head"].as_str().ok_or("make a first commit before landing")?;
        self.r.g(&["add", "-A"])?;
        self.r.g(&["reset", "-q", "--soft", &base])?; // fold small local commits into one
        let found = self.r.secrets()?;
        let busy = self.held_by_others()?;
        let staged = split0(&self.r.g(&["diff", "--cached", "--no-renames", "--name-only", "-z"])?);
        let role = self.allowed(&staged);
        let empty = self.r.raw(&["diff", "--cached", "--quiet"])?.code == 0;
        if !found.is_empty() || empty || !busy.is_empty() || role.is_err() {
            self.r.g(&["reset", "-q", "--soft", head])?;
            self.r.g(&["read-tree", before["index"].as_str().unwrap_or(head)])?;
            return Err(if let Err(e) = role {
                format!("not landed, {e}")
            } else if !busy.is_empty() {
                format!("not landed, you changed files others are editing: {}", busy.join(", "))
            } else if empty {
                "nothing to land".into()
            } else {
                format!("not landed, possible secrets:\n  {}", found.join("\n  "))
            });
        }
        self.r.g(&["commit", "-q", "-m", message])?;
        for _ in 0..10 {
            self.r.g(&["fetch", "-q", REMOTE, &main])?;
            if self.r.raw(&["rebase", "-q", "FETCH_HEAD"])?.code != 0 {
                self.r.raw(&["rebase", "--abort"])?;
                return Err(format!("your commit conflicts with new work on {main}; run `crew sync` and resolve"));
            }
            let files = split0(&self.r.g(&["diff", "--name-only", "-z", "HEAD~1", "HEAD"])?);
            let sha = self.r.head().unwrap_or_default();
            if self.r.raw(&["push", "-q", REMOTE, &format!("HEAD:refs/heads/{main}")])?.code == 0 {
                let text: String = message.chars().take(200).collect();
                let changed: Vec<&String> = files.iter().take(50).collect();
                self.release(&text, Some(json!({"type": "landed", "commit": short(&sha), "changed": changed})))?;
                return Ok(json!({"commit": short(&sha), "files": files}));
            }
        }
        Err("push was rejected; your commit is kept locally".into())
    }
}

fn short(sha: &str) -> String {
    sha.chars().take(10).collect()
}

/// Resolve symlinks and `..` even for files that do not exist yet.
fn resolve(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => {
                out.push(other);
                if let Ok(real) = fs::canonicalize(&out) {
                    out = real;
                }
            }
        }
    }
    out
}

pub fn tell(events: &[Value]) -> String {
    let s = |e: &Value, k: &str| e[k].as_str().unwrap_or("").to_string();
    let joined = |v: &Value| v.as_array().map(|a| a.iter().take(8).filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    events.iter().filter_map(|e| match e["type"].as_str()? {
        "landed" => Some(format!("{} landed {} \"{}\" changing {}. Run `crew sync` to get it.",
            s(e, "by"), s(e, "commit"), s(e, "text"), joined(&e["changed"]))),
        "unknown" => Some(format!("Ignored {} board entries signed by keys you have not trusted. A person can review them with `crew who`.", e["count"])),
        "claimed" => Some(format!("{} is now editing {}.", s(e, "by"), joined(&e["files"]))),
        "released" if !joined(&e["files"]).is_empty() => Some(format!("{} released {}.", s(e, "by"), joined(&e["files"]))),
        _ => None,
    }).collect::<Vec<_>>().join("\n")
}


#[cfg(test)]
mod tests {
    use super::*;

    /// Anyone with push access writes the board: damaged or edited entries must be ignored, not crash.
    #[test]
    fn rejects_damaged_and_edited_entries() {
        let id = Identity::from_seed([7; 32]);
        let text = r#"{"type":"claimed","session":"a","files":["x"],"time":1}"#;
        let sig = id.sign(&identity::message("parent", text));
        let good = json!({"v": 1, "key": id.public, "sig": sig, "event": text}).to_string();
        assert!(parse_entry(&good, "parent").is_some());
        assert!(parse_entry(&good, "other-parent").is_none(), "an entry cannot be moved");
        let mut state: u64 = 0x9e3779b97f4a7c15;
        let alphabet = br#"{}[]":,0123456789eE+-.\untfl abc"#;
        for _ in 0..20_000 {
            let mut bytes = good.as_bytes().to_vec();
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let at = state as usize % bytes.len();
            bytes[at] = alphabet[(state >> 32) as usize % alphabet.len()];
            if let Some(e) = parse_entry(&String::from_utf8_lossy(&bytes), "parent") {
                assert_eq!(e.event["files"], json!(["x"]), "a changed entry was accepted with different content");
            }
        }
    }
}
