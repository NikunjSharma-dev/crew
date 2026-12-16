//! Shared helpers: a real bare remote with several session clones, driven through the real binary.
#![allow(dead_code)]
use git_crew::fleet::{lock_id, lock_message};
use git_crew::identity::Identity;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
static COUNTER: AtomicUsize = AtomicUsize::new(0);

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

pub struct Run {
    pub ok: bool,
    pub text: String,
}

pub struct World {
    pub dir: PathBuf,
    pub hub: PathBuf,
    pub names: Vec<String>,
}

impl World {
    pub fn new(sessions: usize, files: &[&str]) -> World {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("crew-verify-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let w = World { hub: dir.join("hub.git"), dir, names: (0..sessions).map(|i| format!("s{i}")).collect() };
        w.git(&w.dir, &["init", "-q", "--bare", "-b", "main", "hub.git"]);
        w.git(&w.dir, &["clone", "-q", "hub.git", "seed"]);
        let seed = w.dir.join("seed");
        for f in files {
            let p = seed.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "base\n").unwrap();
        }
        fs::write(seed.join("README"), "x\n").unwrap();
        w.git(&seed, &["add", "-A"]);
        w.git(&seed, &["commit", "-qm", "base"]);
        w.git(&seed, &["push", "-q", "origin", "HEAD:main"]);
        for name in w.names.clone() {
            w.git(&w.dir, &["clone", "-q", "hub.git", &name]);
            let r = w.crew(&name, &["join", &name]);
            assert!(r.ok, "join failed: {}", r.text);
        }
        w
    }

    pub fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn envs(&self, home: &Path) -> Vec<(&'static str, String)> {
        vec![("CREW_HOME", home.display().to_string()), ("GIT_AUTHOR_NAME", "t".into()), ("GIT_AUTHOR_EMAIL", "t@t".into()),
             ("GIT_COMMITTER_NAME", "t".into()), ("GIT_COMMITTER_EMAIL", "t@t".into())]
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let out = Command::new("git").args(args).current_dir(cwd).envs(self.envs(&self.home())).output().unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub fn crew_as(&self, session: &str, home: &Path, args: &[&str]) -> Run {
        let out: Output = Command::new(env!("CARGO_BIN_EXE_crew")).args(args).current_dir(self.dir.join(session))
            .envs(self.envs(home)).stdin(std::process::Stdio::null()).output().unwrap();
        Run { ok: out.status.success(), text: format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)) }
    }

    pub fn crew(&self, session: &str, args: &[&str]) -> Run {
        self.crew_as(session, &self.home(), args)
    }

    pub fn board(&self, session: &str) -> serde_json::Value {
        let r = self.crew(session, &["board", "--json"]);
        assert!(r.ok, "board failed: {}", r.text);
        serde_json::from_str(r.text.trim()).unwrap_or_else(|e| panic!("board not json ({e}): {}", r.text))
    }

    pub fn identity(&self) -> Identity {
        let seed = fs::read_to_string(self.home().join("key")).unwrap();
        let mut bytes = [0u8; 32];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = u8::from_str_radix(&seed.trim()[i * 2..i * 2 + 2], 16).unwrap();
        }
        Identity::from_seed(bytes)
    }

    /// A claim body exactly as crew writes one, signed by `id`, with chosen contents.
    pub fn body(id: &Identity, session: &str, time: u64, until: u64, files: &[&str]) -> String {
        let event = serde_json::json!({"session": session, "time": time, "until": until, "task": "", "files": files}).to_string();
        serde_json::json!({"v": 3, "key": id.public, "sig": id.sign(&lock_message(&event)), "event": event}).to_string()
    }

    /// Write `body` as the claim ref for `path` directly on the remote (what a raw `git push` could do).
    pub fn plant(&self, path: &str, body: &str) {
        self.plant_at(&lock_id(path), body);
    }

    pub fn plant_at(&self, id: &str, body: &str) {
        let sha = self.git(&self.hub, &["commit-tree", EMPTY_TREE, "-m", body]);
        self.git(&self.hub, &["update-ref", &format!("refs/crew/lock/{id}"), &sha]);
    }

    /// Make the claim on `path` look as if it was taken long ago, signed by this machine's key.
    pub fn expire(&self, session: &str, path: &str) {
        let t = unix_now() - 15 * 60 - 120;
        self.plant(path, &World::body(&self.identity(), session, t, t + 15 * 60, &[path]));
    }

    pub fn fsck_clean(&self) -> bool {
        Command::new("git").args(["fsck", "--strict"]).current_dir(&self.hub).output().map(|o| o.status.success()).unwrap_or(false)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
