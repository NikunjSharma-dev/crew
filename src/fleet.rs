use crate::core::{now, split0, strs, Repo, Res};
use crate::identity::{self, Identity};
use crate::roles::{self, Access};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const BOARD: &str = "refs/crew/board/"; // followed by the shard, 0 to f
const SEEN: &str = "refs/crew-remote/board/";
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

/// Shard to newest commit.
type Tips = BTreeMap<String, String>;

/// The board is split by file path so sessions on different files rarely collide. Claims on one
/// file always use one shard, so only one session can win. FNV-1a, so other tools can match it.
pub fn shard_of(path: &str) -> String {
    let hash = path.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    format!("{:x}", hash % 16)
}

fn by_shard(paths: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for p in paths {
        out.entry(shard_of(p)).or_default().push(p.clone());
    }
    out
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
fn replay(entries: &[Entry], trusted: &HashMap<String, Access>, mine: &str, shard: &str) -> Map<String, Value> {
    let t = now();
    let mut claims = Map::new();
    for Entry { key, event } in entries {
        let Some(access) = trusted.get(key) else { continue };
        let session = event["session"].as_str().unwrap_or("");
        let owner = format!("{key}/{session}");
        let time = event["time"].as_u64().unwrap_or(0).min(t); // nobody can lock a file for longer
        let by = if key == mine { session.to_string() } else { format!("{}/{session}", access.label) };
        for path in event["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if shard_of(path) != shard {
                continue; // a claim only counts in its file's own shard
            }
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

    fn read_tips(&self, name: &str) -> Option<Tips> {
        let text = fs::read_to_string(self.r.gitdir.join(name)).ok()?;
        let tips: Tips = serde_json::from_str::<Map<String, Value>>(&text).ok()?.into_iter()
            .filter_map(|(k, v)| v.as_str().filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit())).map(|s| (k, s.to_string())))
            .collect();
        Some(tips)
    }

    fn write_tips(&self, name: &str, tips: &Tips) -> Res<()> {
        fs::write(self.r.gitdir.join(name), json!(tips).to_string()).map_err(|e| e.to_string())
    }

    /// Read every shard, and the main branch, in one connection.
    fn fetch(&self) -> Res<Tips> {
        let spec = format!("+{BOARD}*:{SEEN}*");
        let main = self.main_branch(); // the `*` lets this succeed while the remote has no main yet
        let main = format!("+refs/heads/{main}*:refs/remotes/{REMOTE}/{main}*");
        let args = ["fetch", "-q", "--prune", "--no-tags", "--no-write-fetch-head", REMOTE, &spec, &main];
        let mut got = self.r.raw(&args)?;
        if got.code != 0 {
            std::thread::sleep(Duration::from_millis(200)); // another worktree may hold the ref lock
            got = self.r.raw(&args)?;
        }
        if got.code != 0 {
            return Err(format!("cannot read the board: {}", got.stderr));
        }
        let tips: Tips = self.r.g(&["for-each-ref", "--format=%(refname) %(objectname)", SEEN])?.lines()
            .filter_map(|l| l.split_once(' '))
            .filter_map(|(name, sha)| Some((name.strip_prefix(SEEN)?.to_string(), sha.to_string())))
            .collect();
        // Signatures cannot stop someone deleting entries, so notice when history is replaced.
        for (shard, old) in self.read_tips("crew-tips").unwrap_or_default() {
            let kept = match tips.get(&shard) {
                Some(t) => *t == old || self.r.raw(&["merge-base", "--is-ancestor", &old, t])?.code == 0,
                None => false,
            };
            if !kept {
                return Err("the board was rewritten or deleted on the remote, so claims cannot be trusted. \
                            Find out who did it, then a person can run `crew accept-board`".into());
            }
        }
        self.write_tips("crew-tips", &tips)?;
        Ok(tips)
    }

    /// Accept the board as it is now, after it was replaced.
    pub fn accept_board(&self) -> Res<Value> {
        for name in ["crew-tips", "crew-news"] {
            let _ = fs::remove_file(self.r.gitdir.join(name));
        }
        Ok(json!({"accepted": self.fetch()?}))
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

    fn claims_at(&self, tips: &Tips) -> Res<Map<String, Value>> {
        let mut claims = Map::new();
        if tips.is_empty() {
            return Ok(claims);
        }
        let (me, trusted) = (Identity::load()?.public, roles::load(self.r)?);
        for (shard, tip) in tips {
            let entries = self.entries(tip, now().saturating_sub(TTL))?;
            claims.extend(replay(&entries, &trusted, &me, shard));
        }
        Ok(claims)
    }

    /// Files claimed by keys this machine does not trust. Those claims block nothing, so say so,
    /// or two people who skipped `crew trust` both believe they are protected.
    fn ignored(&self, tips: &Tips) -> Res<Vec<String>> {
        let (me, trusted) = (Identity::load()?.public, roles::load(self.r)?);
        let mut files = vec![];
        for (shard, tip) in tips {
            let mut entries = self.entries(tip, now().saturating_sub(TTL))?;
            entries.retain(|e| !trusted.contains_key(&e.key));
            let strangers = entries.iter()
                .map(|e| (e.key.clone(), Access { label: String::new(), role: "member".into(), paths: vec![] }))
                .collect();
            files.extend(replay(&entries, &strangers, &me, shard).keys().cloned());
        }
        Ok(files)
    }

    /// The answer to a claim. It names only the caller's own paths, never a stranger's text.
    fn claimed(&self, paths: &[String]) -> Res<Value> {
        let ignored = self.ignored(&self.read_tips("crew-tips").unwrap_or_default())?;
        let both: Vec<&str> = paths.iter().filter(|p| ignored.contains(p)).map(String::as_str).collect();
        let mut out = json!({"claimed": paths});
        if !both.is_empty() {
            out["warning"] = json!(format!("also claimed by a key you have not trusted: {}. Neither side is \
                                            protected until you both run `crew trust`; see `crew who`", both.join(", ")));
        }
        Ok(out)
    }

    fn claims(&self) -> Res<Map<String, Value>> {
        self.claims_at(&self.fetch()?)
    }

    /// The id that owns this worktree's claims: its key and its session name.
    fn owner(&self) -> Res<String> {
        Ok(format!("{}/{}", Identity::load()?.public, self.me().unwrap_or_default()))
    }

    /// A signed commit holding one event, on top of `parent`.
    fn entry(&self, id: &Identity, parent: Option<&String>, event: &Value) -> Res<String> {
        let mut full = event.clone();
        full["session"] = json!(self.me());
        full["time"] = json!(now());
        let text = full.to_string();
        let sig = id.sign(&identity::message(parent.map_or("", String::as_str), &text));
        let body = json!({"v": 2, "key": id.public, "sig": sig, "event": text}).to_string();
        let empty = self.r.run(&["mktree"], &[], Some(b""))?.trim().to_string();
        let parents: Vec<&str> = parent.into_iter().map(String::as_str).collect();
        self.r.commit_tree(&empty, &parents, &body)
    }

    /// Append signed events, one per shard, all or nothing; retry if another session wrote first.
    /// The first try uses the board as last seen, which saves a round trip when nobody has written.
    /// A refusal is only final when it is based on a fresh fetch.
    fn post(&self, plan: impl Fn(&Map<String, Value>) -> Res<Vec<(String, Value)>>) -> Res<Vec<Value>> {
        let id = Identity::load()?;
        // with a member list, always fetch: a removed member must stop at once
        let mut cached = if roles::has_owner(self.r)? { None } else { self.read_tips("crew-tips") };
        for attempt in 0..60u64 {
            let (tips, fresh) = match cached.take() {
                Some(tips) => (tips, false),
                None => (self.fetch()?, true),
            };
            let events = match plan(&self.claims_at(&tips)?) {
                Ok(events) if !events.is_empty() || fresh => events,
                Err(e) if fresh => return Err(e),
                _ => continue,
            };
            if events.is_empty() {
                return Ok(vec![]);
            }
            let mut args: Vec<String> = ["push", "-q", "--atomic", "--no-verify"].map(String::from).to_vec();
            let mut specs = vec![];
            let mut new = vec![];
            for (shard, event) in &events {
                let commit = self.entry(&id, tips.get(shard), event)?;
                args.push(format!("--force-with-lease={BOARD}{shard}:{}", tips.get(shard).map_or("", String::as_str)));
                specs.push(format!("{commit}:{BOARD}{shard}"));
                new.push((shard.clone(), commit));
            }
            args.push(REMOTE.into());
            args.extend(specs);
            if self.r.raw(&strs(&args))?.code == 0 {
                let mut known = self.read_tips("crew-tips").unwrap_or_default();
                for (shard, commit) in new {
                    self.r.g(&["update-ref", &format!("{SEEN}{shard}"), &commit])?;
                    known.insert(shard, commit);
                }
                self.write_tips("crew-tips", &known)?;
                return Ok(events.into_iter().map(|(_, e)| e).collect());
            }
            if fresh {
                let mut noise = [0u8; 2];
                let _ = getrandom::fill(&mut noise);
                let ceiling = (100u64 << attempt.min(5)).min(3000);
                std::thread::sleep(Duration::from_millis(u64::from(u16::from_le_bytes(noise)) % ceiling));
            }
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
        let tips = self.fetch()?;
        self.write_tips("crew-news", &tips)?; // read from now
        let task: String = task.chars().take(200).collect();
        self.post(|_| Ok(vec![("0".into(), json!({"type": "joined", "text": task}))]))?;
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

    /// Refuse to work on an old copy: files changed on main that this worktree does not have yet.
    fn current(&self, paths: &[String]) -> Res<()> {
        let range = format!("HEAD...refs/remotes/{REMOTE}/{}", self.main_branch());
        let mut args = vec!["--literal-pathspecs", "diff", "--no-renames", "--name-only", "-z", &range, "--"];
        args.extend(paths.iter().map(String::as_str));
        let got = self.r.raw(&args)?;
        if got.code != 0 {
            return Ok(()); // no commit here yet, or no main on the remote
        }
        let old = split0(&self.r.g(&args)?);
        if old.is_empty() {
            Ok(())
        } else {
            Err(format!("stale: {} changed on {}; run `crew sync` first (crew has claimed it for you)", old.join(", "), self.main_branch()))
        }
    }

    pub fn claim(&self, paths: &[String], task: &str) -> Res<Value> {
        self.need_me()?;
        let me = self.owner()?;
        let paths = paths.iter().map(|p| self.rel(p)).collect::<Res<Vec<_>>>()?;
        self.allowed(&paths)?;
        let known = self.read_tips("crew-tips").unwrap_or_default();
        let claims = self.claims_at(&known)?; // nobody can take a claim of ours while it is fresh
        let fresh = |p: &String| claims.get(p).is_some_and(|c| c["owner"] == json!(me) && c["until"].as_u64().unwrap_or(0) > now() + TTL / 2);
        if paths.iter().all(fresh) {
            self.current(&paths)?;
            return self.claimed(&paths);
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
            Ok(by_shard(&paths).into_iter()
                .map(|(shard, files)| (shard, json!({"type": "claimed", "files": files, "text": short})))
                .collect())
        })?;
        self.current(&paths)?;
        self.claimed(&paths)
    }

    /// `changed` are landed files: their shards must move, claimed or not, so that a session
    /// pushing from an old view is rejected and fetches the new main.
    pub fn release(&self, text: &str, extra: Option<Value>, changed: &[String]) -> Res<Value> {
        self.need_me()?;
        let me = self.owner()?;
        let events = self.post(|claims| {
            let mut mine: Vec<String> = claims.iter().filter(|(_, c)| c["owner"] == json!(me)).map(|(p, _)| p.clone()).collect();
            let unclaimed: Vec<String> = changed.iter().take(500).filter(|p| !mine.contains(p)).cloned().collect();
            mine.extend(unclaimed);
            let mut groups = by_shard(&mine);
            if groups.is_empty() && extra.is_some() {
                groups.insert("0".into(), vec![]); // a landing is announced even with no claims
            }
            Ok(groups.into_iter().enumerate().map(|(i, (shard, files))| {
                let mut e = json!({"type": "released", "files": files, "text": text});
                if let (0, Some(Value::Object(x))) = (i, &extra) {
                    e.as_object_mut().expect("object").extend(x.clone()); // announce once
                }
                (shard, e)
            }).collect())
        })?;
        let released: Vec<Value> = events.iter().flat_map(|e| e["files"].as_array().cloned().unwrap_or_default()).collect();
        Ok(json!({"released": released}))
    }

    pub fn board(&self) -> Res<Value> {
        let tips = self.fetch()?;
        let mut claims = self.claims_at(&tips)?;
        let ignored = self.ignored(&tips)?.len();
        claims.values_mut().for_each(|c| {
            c.as_object_mut().map(|o| o.remove("owner"));
        });
        let mut out = json!({"session": self.me(), "claims": claims});
        if ignored > 0 {
            out["warning"] = json!(format!("{ignored} claim(s) by untrusted keys are ignored; see `crew who`"));
        }
        Ok(out)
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
        for tip in self.fetch()?.values() {
            for e in self.entries(tip, 0)?.into_iter().filter(|e| !trusted.contains_key(&e.key)) {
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
        let tips = self.fetch()?;
        let seen = self.read_tips("crew-news").unwrap_or_default();
        let mut entries = vec![];
        for (shard, tip) in &tips {
            let range = match seen.get(shard) {
                Some(old) if old == tip => continue,
                Some(old) => format!("{old}..{tip}"),
                None => tip.clone(),
            };
            entries.extend(self.entries(&range, 0)?);
        }
        if entries.is_empty() {
            return Ok(vec![]);
        }
        entries.sort_by_key(|e| e.event["time"].as_u64().unwrap_or(0));
        self.write_tips("crew-news", &tips)?;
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

    /// `next` for a joined session: look at the remote first, then suggest crew commands.
    pub fn status(&self) -> Res<Value> {
        let Some(me) = self.me() else { return self.r.status() };
        let fetched = self.fetch(); // still useful offline
        let mut s = self.r.status()?;
        s["session"] = json!(me);
        if self.r.operation().is_some() || !s["conflicts"].as_array().is_some_and(Vec::is_empty) {
            return Ok(s);
        }
        let dirty: Vec<String> = ["staged", "changed", "new"].iter()
            .flat_map(|k| s[*k].as_array().into_iter().flatten())
            .filter_map(|p| p.as_str().map(String::from)).collect();
        let owner = json!(self.owner()?);
        let claims = self.claims_at(&self.read_tips("crew-tips").unwrap_or_default())?;
        let held: Vec<&str> = dirty.iter().filter(|p| claims.get(*p).is_some_and(|c| c["owner"] != owner))
            .map(String::as_str).collect();
        let range = format!("HEAD..refs/remotes/{REMOTE}/{}", self.main_branch());
        let count = |r: &str| self.r.g(&["rev-list", "--count", r]).ok().and_then(|n| n.trim().parse::<u64>().ok()).unwrap_or(0);
        let ahead = count(&format!("refs/remotes/{REMOTE}/{}..HEAD", self.main_branch()));
        s["next"] = json!(if !held.is_empty() {
            format!("others are editing {0}: take your changes out of it, or run `crew wait {0}`", held.join(" "))
        } else if count(&range) > 0 {
            "get the new work on main: crew sync".to_string()
        } else if !dirty.is_empty() || ahead > 0 {
            "when tests pass: crew land \"what you did\"".to_string()
        } else if fetched.is_err() {
            "the remote cannot be reached; try again".to_string()
        } else {
            "claim files before editing: crew claim <paths>".to_string()
        });
        Ok(s)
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
                let files: Vec<&str> = busy.iter().filter_map(|b| b.split_once(" (held by ").map(|x| x.0)).collect();
                format!("not landed, you changed files others are editing: {}. Take those changes out, or wait with \
                         `crew wait {}`, then run `crew sync` and land again", busy.join(", "), files.join(" "))
            } else if empty {
                "nothing to land".into()
            } else {
                format!("not landed, possible secrets:\n  {}", found.join("\n  "))
            });
        }
        self.r.g(&["commit", "-q", "-m", message])?;
        for attempt in 0..10 {
            if attempt > 0 {
                self.r.g(&["fetch", "-q", REMOTE, &main])?; // main was just fetched for the first try
            }
            if self.r.raw(&["rebase", "-q", "FETCH_HEAD"])?.code != 0 {
                self.r.raw(&["rebase", "--abort"])?;
                return Err(format!("your commit conflicts with new work on {main}; run `crew sync` and resolve"));
            }
            let files = split0(&self.r.g(&["diff", "--name-only", "-z", "HEAD~1", "HEAD"])?);
            let sha = self.r.head().unwrap_or_default();
            if self.r.raw(&["push", "-q", REMOTE, &format!("HEAD:refs/heads/{main}")])?.code == 0 {
                let text: String = message.chars().take(200).collect();
                let shown: Vec<&String> = files.iter().take(50).collect();
                self.release(&text, Some(json!({"type": "landed", "commit": short(&sha), "changed": shown})), &files)?;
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
        "claimed" => Some(format!("{} claimed {}.", s(e, "by"), joined(&e["files"]))),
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
