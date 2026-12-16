//! The shared board, protocol 3. Each claimed file is one ref on the remote, so the Git server
//! itself picks a single winner. There is no log to replay. See PROTOCOL.md.
use crate::core::{now, split0, strs, Repo, Res};
use crate::identity::{self, Identity};
use crate::roles::{self, Access};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const LOCK: &str = "refs/crew/lock/"; // followed by the hash of the file's path
const SEEN: &str = "refs/crew-remote/lock/";
use crate::rules::{self, MAX_HELD, TTL};
const REMOTE: &str = "origin";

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

/// Did the server refuse this account, as opposed to refusing a stale value? Match whole phrases:
/// commit ids in the same output can contain any digits.
fn no_write_access(stderr: &str) -> bool {
    let why = stderr.to_lowercase();
    why.contains("returned error: 403") || why.contains("permission to ") && why.contains(" denied")
        || why.contains("permission denied (publickey")
}

/// The ref name for a file: FNV-1a 64 of its path, so other tools can match it.
pub fn lock_id(path: &str) -> String {
    format!("{:016x}", rules::fnv1a64(path.as_bytes()))
}

pub fn lock_message(event: &str) -> Vec<u8> {
    format!("crew-lock-v3\n{event}").into_bytes()
}

fn land_message(session: &str, subject: &str) -> Vec<u8> {
    format!("crew-land-v3\n{session}\n{subject}").into_bytes()
}

/// A claim as read from its ref. `key` is empty if the entry is damaged or badly signed.
#[derive(Clone, Default)]
pub struct Lock {
    pub sha: String,
    pub key: String,
    pub session: String,
    pub task: String,
    pub until: u64,
    pub files: Vec<String>,
}

pub fn parse_lock(sha: &str, body: &str, id: &str) -> Lock {
    let damaged = Lock { sha: sha.into(), until: u64::MAX, ..Lock::default() };
    let read = || -> Option<Lock> {
        let data: Value = serde_json::from_str(body).ok()?;
        let (key, sig, text) = (data["key"].as_str()?, data["sig"].as_str()?, data["event"].as_str()?);
        if text.len() > 64 * 1024 || !identity::verify(key, &lock_message(text), sig) {
            return None;
        }
        let e: Value = serde_json::from_str(text).ok()?;
        let time = e["time"].as_u64().filter(|t| rules::time_believable(*t, now()))?;
        let files: Vec<String> = e["files"].as_array()?.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        files.iter().any(|f| lock_id(f) == id).then(|| Lock { sha: sha.into(), key: key.into(),
            session: clean(&e["session"], 40), task: clean(&e["task"], 120),
            until: rules::effective_until(time, e["until"].as_u64().unwrap_or(0)), files })
    };
    read().unwrap_or(damaged)
}

/// Lock id to claim.
type View = BTreeMap<String, Lock>;

/// Who is asking, and whose names and messages may be shown.
struct Who {
    key: String,
    session: String,
    known: HashMap<String, Access>,
    listed: bool, // an owner's member list is in force
}

impl Who {
    fn mine(&self, l: &Lock) -> bool {
        l.key == self.key && l.session == self.session
    }

    /// Does this claim stop others? Unless a member list says who counts, an unknown key does:
    /// refusing is safe, ignoring it lets two sessions edit one file.
    fn counts(&self, l: &Lock, path: &str) -> bool {
        if !rules::live(l.until, now()) {
            return false;
        }
        match self.known.get(&l.key) {
            Some(a) => a.may_claim(path),
            None => l.key.is_empty() || !self.listed,
        }
    }

    fn other<'a>(&self, view: &'a View, path: &str) -> Option<&'a Lock> {
        view.get(&lock_id(path)).filter(|l| self.counts(l, path) && !self.mine(l))
    }

    /// Never shows a name or text chosen by a key that is not trusted.
    fn name(&self, l: &Lock) -> String {
        if l.key.is_empty() {
            return "a damaged claim".into();
        }
        if l.key == self.key {
            return l.session.clone();
        }
        match self.known.get(&l.key) {
            Some(a) => format!("{}/{}", a.label, l.session),
            None => format!("untrusted key {}", &l.key[..8]),
        }
    }

    fn task<'a>(&self, l: &'a Lock) -> &'a str {
        if self.known.contains_key(&l.key) { &l.task } else { "" }
    }

    fn busy(&self, view: &View, paths: &[String]) -> Vec<String> {
        paths.iter().filter_map(|p| {
            let l = self.other(view, p)?;
            let task = self.task(l);
            let task = if task.is_empty() { String::new() } else { format!(": {task}") };
            Some(format!("{p} (held by {}{task})", self.name(l)))
        }).collect()
    }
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

    fn who_am_i(&self) -> Res<Who> {
        Ok(Who { key: Identity::load()?.public, session: self.me().unwrap_or_default(),
                 known: roles::load(self.r)?, listed: roles::has_owner(self.r)? })
    }

    /// Read from a file, not by starting Git: process start-up is what makes a busy machine slow.
    fn main_branch(&self) -> String {
        fs::read_to_string(self.r.common().join(format!("refs/remotes/{REMOTE}/HEAD"))).ok()
            .and_then(|s| s.trim().strip_prefix(&format!("ref: refs/remotes/{REMOTE}/")).map(String::from))
            .unwrap_or_else(|| "main".into())
    }

    fn upstream(&self) -> String {
        format!("refs/remotes/{REMOTE}/{}", self.main_branch())
    }

    /// The claims as last fetched.
    fn view(&self) -> Res<View> {
        let out = self.r.g(&["for-each-ref", "--format=%(refname)%00%(objectname)%00%(contents)%00%00", SEEN])?;
        Ok(out.split("\0\0\n").filter_map(|record| {
            let mut it = record.splitn(3, '\0');
            let (name, sha, body) = (it.next()?, it.next()?, it.next()?);
            let id = name.strip_prefix(SEEN)?;
            Some((id.to_string(), parse_lock(sha, body.trim(), id)))
        }).collect())
    }

    /// Read every claim, and the main branch, in one connection.
    fn pull(&self) -> Res<()> {
        let spec = format!("+{LOCK}*:{SEEN}*");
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
        Ok(())
    }

    fn fetch(&self) -> Res<View> {
        self.pull()?;
        self.view()
    }

    /// Change several refs in one push, all or nothing. Each is (ref, value expected, new value).
    fn swap(&self, changes: &[(String, String, String)]) -> Res<Result<(), String>> {
        let mut args: Vec<String> = ["push", "-q", "--atomic", "--no-verify"].map(String::from).to_vec();
        args.extend(changes.iter().map(|(name, old, _)| format!("--force-with-lease={name}:{old}")));
        args.push(REMOTE.into());
        args.extend(changes.iter().map(|(name, _, new)| format!("{new}:{name}")));
        let got = self.r.raw(&strs(&args))?;
        if got.code == 0 {
            return Ok(Ok(()));
        }
        if no_write_access(&got.stderr) {
            return Err(format!("you can read this repository but not push to it; ask its owner for write access\n{}", got.stderr));
        }
        Ok(Err(got.stderr))
    }

    fn signed_lock(&self, who: &Who, paths: &[String], task: &str) -> Res<String> {
        let t = now();
        let event = json!({"session": who.session, "time": t, "until": t + TTL, "task": task, "files": paths}).to_string();
        let id = Identity::load()?;
        let body = json!({"v": 3, "key": id.public, "sig": id.sign(&lock_message(&event)), "event": event}).to_string();
        // the empty tree is built into Git, so no extra process is needed to make it
        self.r.commit_tree("4b825dc642cb6eb9a060e54bf8d69288fbee4904", &[], &body)
    }

    /// Take or renew the claim on every path, or none of them. The first try uses the board as
    /// last seen, so an uncontested claim is one push. A refusal always rests on a fresh fetch.
    fn acquire(&self, who: &Who, paths: &[String], task: &str, limit: bool, seed: Option<View>) -> Res<()> {
        let wanted: BTreeMap<String, &String> = paths.iter().map(|p| (lock_id(p), p)).collect();
        let (mut view, mut fresh) = if who.listed { (self.fetch()?, true) } else { (match seed { Some(v) => v, None => self.view()? }, false) };
        let mut commit = None;
        let mut last = String::new();
        for attempt in 0..20u32 {
            let busy = who.busy(&view, paths);
            let held = view.iter().filter(|(id, l)| who.mine(l) && l.until > now() && !wanted.contains_key(*id)).count();
            let too_many = limit && !rules::within_quota(held, wanted.len());
            if busy.is_empty() && !too_many {
                if commit.is_none() {
                    commit = Some(self.signed_lock(who, paths, task)?);
                }
                let new = commit.clone().unwrap_or_default();
                let changes: Vec<_> = wanted.keys()
                    .map(|id| (format!("{LOCK}{id}"), view.get(id).map(|l| l.sha.clone()).unwrap_or_default(), new.clone()))
                    .collect();
                match self.swap(&changes)? {
                    Ok(()) => return Ok(()),
                    Err(e) => last = e,
                }
                if fresh {
                    let mut noise = [0u8; 2];
                    let _ = getrandom::fill(&mut noise);
                    let ceiling = (100u64 << attempt.min(5)).min(3000);
                    std::thread::sleep(Duration::from_millis(u64::from(u16::from_le_bytes(noise)) % ceiling));
                }
            } else if fresh {
                return Err(if busy.is_empty() {
                    format!("too many: a session may hold {MAX_HELD} files; land or release some first")
                } else {
                    format!("busy: {}", busy.join("; "))
                });
            }
            view = self.fetch()?;
            fresh = true;
        }
        Err(format!("could not update the board; is the remote reachable and writable?\n{last}"))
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

    pub fn join(&self, name: Option<&str>) -> Res<Value> {
        let name = name.map(String::from).unwrap_or_else(|| {
            let host = std::process::Command::new("hostname").output().ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).split('.').next().unwrap_or("").trim().to_string())
                .unwrap_or_default();
            format!("{host}-{}", self.r.root.file_name().and_then(|n| n.to_str()).unwrap_or("repo"))
        });
        let name: String = name.chars()
            .map(|c| if c.is_alphanumeric() || "_.-".contains(c) { c } else { '-' }).take(40).collect();
        // find out now, not at the first claim, that this account cannot push
        if self.r.head().is_some() {
            let got = self.r.raw(&["push", "--dry-run", "--no-verify", "-q", REMOTE, &format!("HEAD:{LOCK}write-check")])?;
            if got.code != 0 {
                return Err(format!("cannot push to the remote, so claims will not work; ask for write access\n{}", got.stderr));
            }
        }
        fs::write(self.r.gitdir.join("crew-session"), &name).map_err(|e| e.to_string())?;
        let view = self.fetch()?;
        self.mark_read(&view, &self.who_am_i()?)?;
        let mut out = json!({"session": name});
        if !self.r.g(&["ls-remote", REMOTE, "refs/crew/board/*"])?.trim().is_empty() {
            out["warning"] = json!("this repository has a board from an older crew. Old and new versions do not \
                                    see each other's claims, so everyone must upgrade");
        }
        Ok(out)
    }

    /// What others would ignore is refused here, with the reason.
    fn allowed(&self, who: &Who, paths: &[String]) -> Res<()> {
        let Some(access) = who.known.get(&who.key) else {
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
        let range = format!("HEAD...{}", self.upstream());
        let mut args = vec!["--literal-pathspecs", "diff", "--no-renames", "--name-only", "-z", &range, "--"];
        args.extend(paths.iter().map(String::as_str));
        let got = self.r.raw(&args)?;
        if got.code != 0 {
            return Ok(()); // no commit here yet, or no main on the remote
        }
        let old = split0(&String::from_utf8_lossy(&got.stdout));
        if old.is_empty() {
            Ok(())
        } else {
            Err(format!("stale: {} changed on {}; run `crew sync` first (crew has claimed it for you)", old.join(", "), self.main_branch()))
        }
    }

    /// Are the claims in our copy of the board still what the remote holds? A person may have
    /// broken one, or it may have been replaced, since we last looked. One cheap round trip, no objects.
    fn still_there(&self, view: &View, paths: &[String]) -> bool {
        let refs: Vec<String> = paths.iter().map(|p| format!("{LOCK}{}", lock_id(p))).collect();
        let mut args = vec!["ls-remote", REMOTE];
        args.extend(refs.iter().map(String::as_str));
        let Ok(got) = self.r.raw(&args) else { return false };
        if got.code != 0 {
            return false;
        }
        let text = String::from_utf8_lossy(&got.stdout).into_owned();
        let remote: HashMap<&str, &str> = text.lines().filter_map(|l| l.split_once('\t')).map(|(sha, name)| (name, sha)).collect();
        paths.iter().all(|p| {
            let id = lock_id(p);
            remote.get(format!("{LOCK}{id}").as_str()).is_some_and(|sha| view.get(&id).is_some_and(|l| l.sha == *sha))
        })
    }

    pub fn claim(&self, paths: &[String], task: &str) -> Res<Value> {
        self.need_me()?;
        let who = self.who_am_i()?;
        let paths = paths.iter().map(|p| self.rel(p)).collect::<Res<Vec<_>>>()?;
        self.allowed(&who, &paths)?;
        let view = self.view()?;
        let fresh = |p: &String| view.get(&lock_id(p)).is_some_and(|l| who.mine(l) && l.until > now() + TTL / 2);
        if !(paths.iter().all(fresh) && self.still_there(&view, &paths)) {
            let short: String = task.chars().take(120).collect();
            self.acquire(&who, &paths, &short, true, Some(view))?;
            self.pull()?; // main may have moved just before the claim was taken
        }
        self.current(&paths)?;
        Ok(json!({"claimed": paths}))
    }

    /// Keep this session's claims alive while it is working.
    pub fn renew(&self) -> Res<()> {
        let who = self.who_am_i()?;
        let due: Vec<String> = self.view()?.iter()
            .filter(|(_, l)| who.mine(l) && l.until > now() && l.until <= now() + TTL / 2)
            .filter_map(|(id, l)| l.files.iter().find(|f| lock_id(f) == *id).cloned())
            .collect();
        if due.is_empty() {
            return Ok(());
        }
        self.acquire(&who, &due, "", false, None)?;
        self.pull()
    }

    /// Remove claims for which `pick` is true. Returns the files freed.
    fn remove(&self, pick: impl Fn(&str, &Lock) -> bool) -> Res<Vec<String>> {
        for _ in 0..5 {
            let view = self.fetch()?;
            let going: Vec<(&String, &Lock)> = view.iter().filter(|(id, l)| pick(id, l)).collect();
            if going.is_empty() {
                return Ok(vec![]);
            }
            let changes: Vec<_> = going.iter()
                .map(|(id, l)| (format!("{LOCK}{id}"), l.sha.clone(), String::new())).collect();
            if self.swap(&changes)?.is_ok() {
                // we know what we removed, so forget it locally instead of fetching the board again
                let forget: String = going.iter().map(|(id, _)| format!("delete {SEEN}{id}\n")).collect();
                let _ = self.r.run(&["update-ref", "--stdin"], &[], Some(forget.as_bytes()));
                return Ok(going.iter()
                    .map(|(id, l)| l.files.iter().find(|f| lock_id(f) == **id).map_or_else(|| (*id).clone(), |f| clean(&json!(f), 400)))
                    .collect());
            }
        }
        Err("could not update the board; try again".into())
    }

    pub fn release(&self) -> Res<Value> {
        self.need_me()?;
        let who = self.who_am_i()?;
        Ok(json!({"released": self.remove(|_, l| who.mine(l))?}))
    }

    /// A person removes someone else's claim.
    pub fn break_claims(&self, paths: &[String]) -> Res<Value> {
        let ids = paths.iter().map(|p| self.rel(p).map(|p| lock_id(&p))).collect::<Res<Vec<_>>>()?;
        let who = self.who_am_i()?;
        if who.listed && !who.known.get(&who.key).is_some_and(|a| a.role == "owner") {
            return Err("only the owner can break a claim here; ask them, or wait until it expires".into());
        }
        identity::ask(&format!("Remove the claim on {}? Its owner may still be editing.", paths.join(", ")))?;
        Ok(json!({"released": self.remove(|id, _| ids.iter().any(|x| x == id))?}))
    }

    pub fn board(&self) -> Res<Value> {
        let view = self.fetch()?;
        let who = self.who_am_i()?;
        let mut claims = Map::new();
        let mut strangers = false;
        for (id, l) in &view {
            let damaged = l.key.is_empty();
            let path = l.files.iter().find(|f| lock_id(f) == *id).map(|f| clean(&json!(f), 400))
                .unwrap_or_else(|| format!("(unreadable claim {id})"));
            if !who.counts(l, &path) {
                continue;
            }
            strangers |= !damaged && !who.known.contains_key(&l.key);
            let left = if damaged { Value::Null } else { json!((l.until - now()).div_ceil(60)) };
            claims.insert(path, json!({"by": who.name(l), "task": who.task(l), "minutes_left": left}));
        }
        let mut out = json!({"session": self.me(), "claims": claims});
        if strangers {
            out["warning"] = json!("some claims are by keys you have not trusted. They still block; `crew who` shows them");
        }
        Ok(out)
    }

    /// Trusted keys, and keys holding claims that are not trusted.
    pub fn who(&self) -> Res<String> {
        let trusted = roles::load(self.r)?;
        let mut out = String::new();
        for (key, a) in &trusted {
            let place = if a.paths.is_empty() { "everywhere".to_string() } else { clean(&json!(a.paths.join(",")), 200) };
            out += &format!("{:<9}{}  {key}  {place}\n", a.role, clean(&json!(a.label), 30));
        }
        let mut unknown: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for l in self.fetch()?.into_values().filter(|l| !l.key.is_empty() && !trusted.contains_key(&l.key)) {
            let names = unknown.entry(l.key).or_default();
            if !names.contains(&l.session) && names.len() < 5 {
                names.push(l.session);
            }
        }
        for (key, names) in unknown {
            out += &format!("UNKNOWN  calls itself {}  {key}\n", names.join(", "));
        }
        Ok(out)
    }

    fn read_marker(&self) -> Value {
        fs::read_to_string(self.r.gitdir.join("crew-news")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
    }

    /// Remember who held what and where main was, so `news` reports only changes.
    fn mark_read(&self, view: &View, who: &Who) -> Res<()> {
        let locks: Map<String, Value> = view.iter().filter(|(_, l)| !who.mine(l) && l.until > now())
            .map(|(id, l)| (id.clone(), json!({"owner": format!("{}/{}", l.key, l.session), "by": who.name(l),
                "known": who.known.contains_key(&l.key),
                "file": l.files.iter().find(|f| lock_id(f) == *id).map(|f| clean(&json!(f), 200))}))).collect();
        let main = self.r.raw(&["rev-parse", "-q", "--verify", &self.upstream()])?;
        let main = String::from_utf8_lossy(&main.stdout).trim().to_string();
        fs::write(self.r.gitdir.join("crew-news"), json!({"main": main, "locks": locks}).to_string()).map_err(|e| e.to_string())
    }

    /// Commits that arrived on main since `old`. Their text is shown only if a trusted key signed it.
    fn landed(&self, old: &str, who: &Who) -> Res<Vec<Value>> {
        if old.len() < 40 || !old.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(vec![]);
        }
        let range = format!("{old}..{}", self.upstream());
        let got = self.r.raw(&["log", "--reverse", "-n", "20", "--format=%H%x00%B%x00%x00", &range])?;
        let mut events = vec![];
        for record in String::from_utf8_lossy(&got.stdout).split("\0\0\n") {
            let Some((sha, body)) = record.split_once('\0') else { continue };
            let subject = body.lines().next().unwrap_or("");
            let signer = body.lines().rev().find_map(|l| l.strip_prefix("Crew-Signed: ")).and_then(|l| {
                let mut it = l.split(' ');
                let (key, session, sig) = (it.next()?, it.next()?, it.next()?);
                identity::verify(key, &land_message(session, subject), sig).then_some((key, session))
            });
            if signer.is_some_and(|(k, s)| k == who.key && s == who.session) {
                continue;
            }
            let changed = split0(&self.r.g(&["diff-tree", "--no-commit-id", "--name-only", "--no-renames", "-r", "-z", "--root", sha])?);
            let changed: Vec<String> = changed.iter().take(50).map(|f| clean(&json!(f), 200)).collect();
            events.push(match signer.and_then(|(k, s)| Some((k, s, who.known.get(k)?))) {
                Some((key, session, a)) => {
                    let session = clean(&json!(session), 40);
                    let by = if key == who.key { session } else { format!("{}/{session}", a.label) };
                    json!({"type": "landed", "by": by, "commit": short(sha), "text": clean(&json!(subject), 200), "changed": changed})
                }
                None => json!({"type": "pushed", "commit": short(sha), "changed": changed}),
            });
        }
        Ok(events)
    }

    /// What other sessions did since the last look.
    pub fn news(&self) -> Res<Vec<Value>> {
        let view = self.fetch()?;
        let who = self.who_am_i()?;
        let seen = self.read_marker();
        let mut events = self.landed(seen["main"].as_str().unwrap_or(""), &who)?;
        let before = seen["locks"].as_object().cloned().unwrap_or_default();
        let mut claimed: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut released: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut unknown = 0;
        for (id, l) in &view {
            let owner = format!("{}/{}", l.key, l.session);
            if who.mine(l) || l.until <= now() || before.get(id).is_some_and(|b| b["owner"] == json!(owner)) {
                continue;
            }
            match l.files.iter().find(|f| lock_id(f) == *id) {
                Some(f) if who.known.contains_key(&l.key) => claimed.entry(who.name(l)).or_default().push(clean(&json!(f), 200)),
                _ => unknown += 1,
            }
        }
        for (id, b) in &before {
            if !view.contains_key(id) && b["known"] == true {
                if let (Some(by), Some(file)) = (b["by"].as_str(), b["file"].as_str()) {
                    released.entry(by.into()).or_default().push(file.into());
                }
            }
        }
        for (kind, group) in [("claimed", claimed), ("released", released)] {
            events.extend(group.into_iter().map(|(by, files)| json!({"type": kind, "by": by, "files": files})));
        }
        if unknown > 0 {
            events.push(json!({"type": "unknown", "count": unknown}));
        }
        self.mark_read(&view, &who)?;
        Ok(events)
    }

    pub fn wait(&self, paths: &[String], timeout: u64) -> Res<Value> {
        let paths = paths.iter().map(|p| self.rel(p)).collect::<Res<Vec<_>>>()?;
        let end = Instant::now() + Duration::from_secs(timeout.min(86400));
        let mut seen = vec![];
        loop {
            seen.extend(self.news()?);
            let done = if paths.is_empty() {
                seen.iter().any(|e| e["type"] == "landed" || e["type"] == "pushed")
            } else {
                let (who, view) = (self.who_am_i()?, self.view()?);
                who.busy(&view, &paths).is_empty()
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
        let (who, view) = (self.who_am_i()?, self.view()?);
        let held: Vec<&str> = dirty.iter().filter(|p| who.other(&view, p).is_some()).map(String::as_str).collect();
        let count = |r: String| self.r.g(&["rev-list", "--count", &r]).ok().and_then(|n| n.trim().parse::<u64>().ok()).unwrap_or(0);
        let ahead = count(format!("{}..HEAD", self.upstream()));
        s["next"] = json!(if !held.is_empty() {
            format!("others are editing {0}: take your changes out of it, or run `crew wait {0}`", held.join(" "))
        } else if count(format!("HEAD..{}", self.upstream())) > 0 {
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
        let conflicts: Vec<String> = self.r.status()?["conflicts"].as_array().into_iter().flatten()
            .filter_map(|p| p.as_str().map(String::from)).collect();
        if code != 0 || !conflicts.is_empty() {
            let place = if conflicts.is_empty() { String::new() } else { format!(" in {}", conflicts.join(", ")) };
            return Err(format!("sync hit a conflict{place}; see `crew next` (your work is in `crew snaps`)"));
        }
        Ok(json!({"synced": short(&self.r.head().unwrap_or_default())}))
    }

    /// Which of `files` other sessions hold, on a freshly fetched board.
    fn held_by_others(&self, files: &[String]) -> Res<Vec<String>> {
        let view = self.fetch()?;
        Ok(self.who_am_i()?.busy(&view, files))
    }

    fn staged(&self) -> Res<Vec<String>> {
        Ok(split0(&self.r.g(&["diff", "--cached", "--no-renames", "--name-only", "-z"])?))
    }

    fn block(&self, what: &str, files: Res<Vec<String>>) -> i32 {
        match files.and_then(|f| self.held_by_others(&f)) {
            Err(e) => eprintln!("crew: claims not checked: {e}"),
            Ok(busy) if !busy.is_empty() => {
                eprintln!("crew: {what} blocked, others are editing: {}", busy.join(", "));
                return 1;
            }
            Ok(_) => {}
        }
        0
    }

    /// Pre-commit check, so claims and secrets are checked whatever tool commits.
    pub fn guard(&self) -> Res<i32> {
        let found = self.r.secrets()?;
        if !found.is_empty() {
            eprintln!("crew: commit blocked, possible secrets:\n  {}", found.join("\n  "));
            return Ok(1);
        }
        Ok(self.block("commit", self.staged()))
    }

    /// Pre-push check: a plain `git push` to main must not overwrite claimed files either.
    /// `lines` is what Git gives the hook: local ref, local commit, remote ref, remote commit.
    pub fn guard_push(&self, lines: &str) -> Res<i32> {
        let main = format!("refs/heads/{}", self.main_branch());
        for line in lines.lines() {
            let part: Vec<&str> = line.split(' ').collect();
            if part.len() != 4 || part[2] != main || part[1].bytes().all(|b| b == b'0') {
                continue;
            }
            let range = format!("{}...{}", self.upstream(), part[1]);
            let files = self.r.g(&["diff", "--name-only", "--no-renames", "-z", &range]).map(|o| split0(&o));
            if self.block("push", files) != 0 {
                return Ok(1);
            }
        }
        Ok(0)
    }

    /// Turn all of this session's work into one commit on main and tell everyone. Every changed
    /// file is claimed first, and main moves and the claims go in the same push.
    pub fn land(&self, message: &str) -> Res<Value> {
        let session = self.need_me()?;
        if self.r.operation().is_some() || !self.r.status()?["conflicts"].as_array().is_some_and(Vec::is_empty) {
            return Err("a merge or rebase is unfinished; see `crew next`".into());
        }
        let main = self.main_branch();
        self.pull()?;
        let who = self.who_am_i()?;
        let base = self.r.g(&["merge-base", "HEAD", &self.upstream()])?.trim().to_string();
        let before = self.r.snapshot("before land", true)?;
        let head = before["head"].as_str().ok_or("make a first commit before landing")?;
        self.r.g(&["add", "-A"])?;
        self.r.g(&["reset", "-q", "--soft", &base])?; // fold small local commits into one
        let found = self.r.secrets()?;
        let staged = self.staged()?;
        let ready = if !found.is_empty() {
            Err(format!("not landed, possible secrets:\n  {}", found.join("\n  ")))
        } else if staged.is_empty() {
            Err("nothing to land".into())
        } else {
            self.allowed(&who, &staged).and_then(|_| self.acquire(&who, &staged, "landing", false, None)).map_err(|e| {
                match e.strip_prefix("busy: ") {
                    Some(busy) => {
                        let files: Vec<&str> = busy.split("; ").filter_map(|b| b.split_once(" (held by ").map(|x| x.0)).collect();
                        format!("not landed, you changed files others are editing: {busy}. Take those changes out, or \
                                 wait with `crew wait {}`, then run `crew sync` and land again", files.join(" "))
                    }
                    None => format!("not landed, {e}"),
                }
            })
        };
        if let Err(e) = ready {
            self.r.g(&["reset", "-q", "--soft", head])?;
            self.r.g(&["read-tree", before["index"].as_str().unwrap_or(head)])?;
            return Err(e);
        }
        let id = Identity::load()?;
        let subject = message.lines().next().unwrap_or("").trim_end();
        let signed = format!("{message}\n\nCrew-Signed: {} {session} {}", id.public, id.sign(&land_message(&session, subject)));
        self.r.g(&["commit", "-q", "-m", &signed])?;
        for _ in 0..10 {
            let view = self.fetch()?;
            if self.r.raw(&["rebase", "-q", &self.upstream()])?.code != 0 {
                self.r.raw(&["rebase", "--abort"])?;
                return Err(format!("your commit conflicts with new work on {main}; run `crew sync` and resolve"));
            }
            let files = split0(&self.r.g(&["diff", "--name-only", "--no-renames", "-z", "HEAD~1", "HEAD"])?);
            if let Some(lost) = files.iter().find(|f| !view.get(&lock_id(f)).is_some_and(|l| who.mine(l))) {
                return Err(format!("not pushed: the claim on {lost} was removed or expired. Your commit is kept; run `crew land` again"));
            }
            let sha = self.r.head().unwrap_or_default();
            let mut changes: Vec<_> = view.iter().filter(|(_, l)| who.mine(l))
                .map(|(id, l)| (format!("{LOCK}{id}"), l.sha.clone(), String::new())).collect();
            changes.push((format!("refs/heads/{main}"), self.r.g(&["rev-parse", "HEAD~1"])?.trim().to_string(), sha.clone()));
            if self.swap(&changes)?.is_ok() {
                self.pull()?;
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
        "pushed" => Some(format!("Commit {} arrived on main changing {}. Run `crew sync` to get it.",
            s(e, "commit"), joined(&e["changed"]))),
        "unknown" => Some(format!("{} files were claimed by keys you have not trusted. A person can review them with `crew who`.", e["count"])),
        "claimed" => Some(format!("{} claimed {}.", s(e, "by"), joined(&e["files"]))),
        "released" => Some(format!("{} released {}.", s(e, "by"), joined(&e["files"]))),
        _ => None,
    }).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commit_id_is_not_a_permission_error() {
        assert!(!no_write_access("! [rejected] a618b271beb88f403c088628c24ce1ab52efd983 -> refs/crew/lock/ab (stale info)"));
        assert!(no_write_access("remote: Permission to a/b.git denied to c.\nfatal: The requested URL returned error: 403"));
        assert!(no_write_access("git@github.com: Permission denied (publickey)."));
    }

    /// Anyone with push access can write a claim ref: damaged or edited ones must not crash,
    /// and must never be read as a different claim.
    #[test]
    fn rejects_damaged_and_edited_claims() {
        let id = Identity::from_seed([7; 32]);
        let text = json!({"session": "a", "files": ["x"], "time": now(), "until": now() + TTL}).to_string();
        let good = json!({"v": 3, "key": id.public, "sig": id.sign(&lock_message(&text)), "event": text}).to_string();
        let at_x = lock_id("x");
        assert_eq!(parse_lock("s", &good, &at_x).key, id.public);
        assert!(parse_lock("s", &good, &lock_id("y")).key.is_empty(), "a claim cannot be moved to another file");
        let mut state: u64 = 0x9e3779b97f4a7c15;
        let alphabet = br#"{}[]":,0123456789eE+-.\untfl abc"#;
        for _ in 0..20_000 {
            let mut bytes = good.as_bytes().to_vec();
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let at = state as usize % bytes.len();
            bytes[at] = alphabet[(state >> 32) as usize % alphabet.len()];
            let l = parse_lock("s", &String::from_utf8_lossy(&bytes), &at_x);
            assert!(l.key.is_empty() || l.files == ["x"], "a changed entry was accepted with different content");
        }
    }
}
