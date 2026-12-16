//! Snapshots and everyday Git.
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

pub type Res<T> = Result<T, String>;
pub const REFS: &str = "refs/crew/";
const BIG: u64 = 50 * 1024 * 1024;

pub struct Out {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Run git with arguments passed as a list, never through a shell.
pub fn raw(cwd: &Path, args: &[&str], env: &[(&str, &str)], data: Option<&[u8]>) -> Res<Out> {
    let mut c = Command::new("git");
    c.args(args).current_dir(cwd).envs(env.iter().copied()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c.stdin(if data.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = c.spawn().map_err(|e| format!("cannot run git: {e}"))?;
    // write on another thread so a full output pipe cannot deadlock us
    let writer = data.map(|d| {
        let (mut pipe, d) = (child.stdin.take().expect("stdin"), d.to_vec());
        std::thread::spawn(move || {
            let _ = pipe.write_all(&d);
        })
    });
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    if let Some(w) = writer {
        let _ = w.join();
    }
    Ok(Out { code: o.status.code().unwrap_or(-1), stdout: o.stdout, stderr: String::from_utf8_lossy(&o.stderr).trim().to_string() })
}

pub fn split0(s: &str) -> Vec<String> {
    s.split('\0').filter(|x| !x.is_empty()).map(String::from).collect()
}

pub fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// A private temporary directory, removed when dropped.
struct Tmp(PathBuf);
impl Tmp {
    fn new() -> Res<Tmp> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let p = std::env::temp_dir().join(format!("crew-{}-{nanos}", std::process::id()));
        let mut b = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(&p).map_err(|e| format!("cannot create {}: {e}", p.display()))?; // fails if someone else made it first
        Ok(Tmp(p))
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Repo {
    pub root: PathBuf,
    pub gitdir: PathBuf,
}

impl Repo {
    /// Find the repository by looking for `.git`, which saves starting Git on every command.
    /// Returns None for anything unusual, and the caller then asks Git.
    fn locate(path: &Path) -> Option<Repo> {
        if ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR"].iter().any(|v| std::env::var_os(v).is_some()) {
            return None;
        }
        let start = fs::canonicalize(path).ok()?;
        for dir in start.ancestors() {
            let dot = dir.join(".git");
            let Ok(meta) = fs::symlink_metadata(&dot) else { continue };
            let gitdir = if meta.is_dir() {
                dot
            } else if meta.is_file() {
                let text = fs::read_to_string(&dot).ok()?;
                let target = Path::new(text.trim().strip_prefix("gitdir:")?.trim());
                fs::canonicalize(if target.is_absolute() { target.to_path_buf() } else { dir.join(target) }).ok()?
            } else {
                return None;
            };
            let sane = gitdir.join("HEAD").is_file() && (gitdir.join("objects").is_dir() || gitdir.join("commondir").is_file());
            let plain = fs::read_to_string(gitdir.join("config")).map(|c| !c.contains("worktree =")).unwrap_or(true);
            return (sane && plain).then(|| Repo { root: dir.to_path_buf(), gitdir });
        }
        None
    }

    pub fn open(path: &Path) -> Res<Repo> {
        if let Some(repo) = Repo::locate(path) {
            return Ok(repo);
        }
        let no = || "not inside a Git repository".to_string();
        let o = raw(path, &["rev-parse", "--show-toplevel", "--absolute-git-dir"], &[], None).map_err(|_| no())?;
        let s = String::from_utf8(o.stdout).map_err(|_| no())?;
        let mut lines = s.lines();
        match (o.code, lines.next(), lines.next()) {
            (0, Some(root), Some(gitdir)) => Ok(Repo { root: root.into(), gitdir: gitdir.into() }),
            _ => Err(no()),
        }
    }

    /// The directory shared by all worktrees, found without starting Git.
    pub fn common(&self) -> PathBuf {
        match fs::read_to_string(self.gitdir.join("commondir")) {
            Ok(rel) => self.gitdir.join(rel.trim()),
            Err(_) => self.gitdir.clone(),
        }
    }

    pub fn raw(&self, args: &[&str]) -> Res<Out> {
        raw(&self.root, args, &[], None)
    }

    /// Output of a git command that must succeed. Refuses non-UTF-8 rather than corrupting names.
    pub fn run(&self, args: &[&str], env: &[(&str, &str)], data: Option<&[u8]>) -> Res<String> {
        let o = raw(&self.root, args, env, data)?;
        if o.code != 0 {
            return Err(if o.stderr.is_empty() { format!("git {} failed", args[0]) } else { o.stderr });
        }
        String::from_utf8(o.stdout).map_err(|_| "a file name or message is not valid UTF-8".to_string())
    }

    pub fn g(&self, args: &[&str]) -> Res<String> {
        self.run(args, &[], None)
    }

    fn maybe(&self, args: &[&str]) -> Option<String> {
        let o = self.raw(args).ok()?;
        (o.code == 0).then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    pub fn head(&self) -> Option<String> {
        self.maybe(&["rev-parse", "-q", "--verify", "HEAD"])
    }

    pub fn branch(&self) -> Option<String> {
        self.maybe(&["symbolic-ref", "-q", "--short", "HEAD"])
    }

    pub fn operation(&self) -> Option<&'static str> {
        [("rebase-merge", "rebase"), ("rebase-apply", "rebase"), ("MERGE_HEAD", "merge"),
         ("CHERRY_PICK_HEAD", "cherry-pick"), ("REVERT_HEAD", "revert")]
            .iter().find(|(n, _)| self.gitdir.join(n).exists()).map(|(_, l)| *l)
    }

    /// Trees for the working files and the index. The real index is not touched.
    fn capture(&self) -> Res<(String, Option<String>, Vec<String>)> {
        let big: Vec<String> = split0(&self.g(&["ls-files", "-z", "--others", "--exclude-standard"])?)
            .into_iter()
            .filter(|p| fs::symlink_metadata(self.root.join(p)).map(|m| m.is_file() && m.len() > BIG).unwrap_or(false))
            .collect();
        let tmp = Tmp::new()?;
        let idx = tmp.0.join("index");
        let real = self.gitdir.join("index");
        if real.exists() {
            fs::copy(&real, &idx).map_err(|e| e.to_string())?;
            // keep the mtime, so Git's racy-file check still works
            let time = fs::metadata(&real).and_then(|m| m.modified()).map_err(|e| e.to_string())?;
            fs::File::options().write(true).open(&idx).and_then(|f| f.set_modified(time)).map_err(|e| e.to_string())?;
        }
        let env = [("GIT_INDEX_FILE", idx.to_str().ok_or("bad temporary path")?)];
        let spec: Vec<String> = big.iter().map(|p| format!(":(exclude,literal){p}")).collect();
        let mut args = vec!["add", "-A", "--", "."];
        args.extend(strs(&spec));
        self.run(&args, &env, None)?;
        let tree = self.run(&["write-tree"], &env, None)?.trim().to_string();
        Ok((tree, self.maybe(&["write-tree"]), big)) // index tree fails while there are conflicts
    }

    pub fn snapshots(&self) -> Res<Vec<Value>> {
        let out = self.g(&["for-each-ref", "--sort=-refname",
            "--format=%(refname)%00%(objectname)%00%(contents)%00%00", REFS])?;
        let root = self.root.to_string_lossy();
        Ok(out.split("\0\0\n").filter_map(|rec| {
            let mut it = rec.splitn(3, '\0');
            let (name, sha, body) = (it.next()?, it.next()?, it.next()?);
            let meta: Value = serde_json::from_str(body.trim()).ok()?;
            if meta["root"].as_str() != Some(&root) {
                return None;
            }
            let mut snap = json!({"id": name.strip_prefix(REFS)?, "commit": sha});
            snap.as_object_mut()?.extend(meta.as_object()?.clone());
            Some(snap)
        }).collect())
    }

    pub fn commit_tree(&self, tree: &str, parents: &[&str], msg: &str) -> Res<String> {
        let env = [("GIT_AUTHOR_NAME", "crew"), ("GIT_AUTHOR_EMAIL", "crew@localhost"),
                   ("GIT_COMMITTER_NAME", "crew"), ("GIT_COMMITTER_EMAIL", "crew@localhost")];
        let mut args = vec!["commit-tree", "--no-gpg-sign", tree];
        for p in parents {
            args.extend(["-p", p]);
        }
        args.extend(["-F", "-"]);
        Ok(self.run(&args, &env, Some(msg.as_bytes()))?.trim().to_string())
    }

    pub fn snapshot(&self, reason: &str, force: bool) -> Res<Value> {
        let (tree, index, big) = self.capture()?;
        let (head, branch) = (self.head(), self.branch());
        if !force {
            if let Some(mut last) = self.snapshots()?.into_iter().next() {
                if last["tree"] == json!(tree) && last["index"] == json!(index)
                    && last["head"] == json!(head) && last["branch"] == json!(branch) {
                    last["new"] = json!(false);
                    last["skipped"] = json!(big);
                    return Ok(last);
                }
            }
        }
        let meta = json!({"reason": reason.chars().take(200).collect::<String>(), "root": self.root.to_string_lossy(),
            "tree": tree, "index": index, "head": head, "branch": branch, "time": now()});
        let mut parents: Vec<String> = head.clone().into_iter().collect();
        if let Some(i) = &index {
            parents.push(self.commit_tree(i, &[], "crew index")?); // keeps the staged tree from gc
        }
        let sha = self.commit_tree(&tree, &strs(&parents), &meta.to_string())?;
        let id = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos().to_string();
        self.g(&["update-ref", &format!("{REFS}{id}"), &sha])?;
        let mut snap = json!({"id": id, "commit": sha});
        snap.as_object_mut().expect("object").extend(meta.as_object().expect("object").clone());
        snap["new"] = json!(true);
        snap["skipped"] = json!(big);
        Ok(snap)
    }

    fn find(&self, sid: Option<&str>) -> Res<Value> {
        let snaps = self.snapshots()?;
        if snaps.is_empty() {
            return Err("no snapshots yet".into());
        }
        let Some(sid) = sid else { return Ok(snaps[0].clone()) };
        if sid.len() < 6 {
            if let Ok(n) = sid.parse::<usize>() {
                if (1..=snaps.len()).contains(&n) {
                    return Ok(snaps[n - 1].clone());
                }
            }
        }
        let hits: Vec<&Value> = snaps.iter().filter(|s| s["id"].as_str().is_some_and(|i| i.ends_with(sid))).collect();
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            _ => Err(format!("snapshot '{sid}' not found or ambiguous")),
        }
    }

    pub fn diff(&self, sid: Option<&str>, patch: bool) -> Res<String> {
        let snap = self.find(sid)?;
        let tree = self.capture()?.0;
        let o = self.raw(&["diff", "--no-ext-diff", "--no-renames", if patch { "-p" } else { "--name-status" },
            snap["tree"].as_str().unwrap_or(""), &tree])?;
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    }

    pub fn restore(&self, sid: Option<&str>, files_only: bool) -> Res<Value> {
        if let Some(op) = self.operation() {
            return Err(format!("a {op} is in progress; finish it or run `git {op} --abort` first"));
        }
        let snap = self.find(sid)?;
        let safety = self.snapshot("before restore", true)?;
        let target = snap["tree"].as_str().ok_or("bad snapshot")?;
        let parts = split0(&self.g(&["diff", "--no-renames", "--name-status", "-z",
            safety["tree"].as_str().ok_or("bad snapshot")?, target])?);
        let changes: Vec<(&str, &str)> = parts.chunks_exact(2).map(|c| (c[0].as_str(), c[1].as_str())).collect();
        let deletes: Vec<&str> = changes.iter().filter(|c| c.0 == "D").map(|c| c.1).collect();
        let writes: Vec<&str> = changes.iter().filter(|c| c.0 != "D").map(|c| c.1).collect();
        // A file on disk that the safety snapshot lacks (ignored or huge) must not be overwritten.
        let blocked: Vec<&str> = changes.iter().filter(|(s, p)| {
            let full = self.root.join(p);
            let Ok(meta) = fs::symlink_metadata(&full) else { return false };
            *s == "A" && !(meta.is_dir() && self.all_in(&full, &deletes))
        }).map(|c| c.1).take(10).collect();
        if !blocked.is_empty() {
            return Err(format!("restore would overwrite files that are not backed up (ignored or too large); move them first: {}", blocked.join(", ")));
        }
        for p in &deletes {
            let full = self.root.join(p);
            if fs::symlink_metadata(&full).is_ok() {
                fs::remove_file(&full).map_err(|e| format!("cannot remove {p}: {e}"))?;
            }
            let mut d = full.parent();
            while let Some(dir) = d {
                if dir == self.root || fs::remove_dir(dir).is_err() {
                    break; // remove_dir only succeeds on empty directories
                }
                d = dir.parent();
            }
        }
        if !writes.is_empty() {
            let tmp = Tmp::new()?;
            let idx = tmp.0.join("index");
            let env = [("GIT_INDEX_FILE", idx.to_str().ok_or("bad temporary path")?)];
            self.run(&["read-tree", target], &env, None)?;
            let list: String = writes.iter().map(|p| format!("{p}\0")).collect();
            self.run(&["checkout-index", "-f", "-z", "--stdin"], &env, Some(list.as_bytes()))?;
        }
        let (mut moved, mut note) = (false, Value::Null);
        let old_head = snap["head"].as_str();
        if let Some(h) = old_head {
            if !files_only && Some(h) != self.head().as_deref() {
                if snap["branch"] == json!(self.branch()) {
                    self.g(&["update-ref", "-m", "crew restore", "HEAD", h])?;
                    moved = true;
                } else {
                    note = json!(format!("snapshot was on '{}'; files restored, history left alone",
                        snap["branch"].as_str().unwrap_or("(none)")));
                }
            }
        }
        if moved || old_head == self.head().as_deref() {
            self.g(&["read-tree", snap["index"].as_str().or(old_head).unwrap_or("--empty")])?;
        }
        Ok(json!({"restored": snap["id"], "undo_with": safety["id"], "written": writes.len(),
            "deleted": deletes.len(), "branch_moved": moved, "note": note}))
    }

    fn all_in(&self, dir: &Path, going: &[&str]) -> bool {
        let Ok(entries) = fs::read_dir(dir) else { return false };
        entries.flatten().all(|e| {
            let p = e.path();
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                self.all_in(&p, going)
            } else {
                p.strip_prefix(&self.root).ok().and_then(Path::to_str).is_some_and(|r| going.contains(&r))
            }
        })
    }

    pub fn undo(&self, files_only: bool) -> Res<Value> {
        let (tree, index, _) = self.capture()?;
        let head = self.head();
        let found = self.snapshots()?.into_iter().find(|s| {
            s["reason"] != "before restore" && (s["tree"] != json!(tree) || s["index"] != json!(index) || s["head"] != json!(head))
        });
        match found {
            Some(s) => self.restore(s["id"].as_str(), files_only),
            None => Err("nothing to undo".into()),
        }
    }

    pub fn prune(&self, keep: usize) -> Res<Value> {
        let old: Vec<Value> = self.snapshots()?.into_iter().skip(keep.max(1)).collect();
        for s in &old {
            self.g(&["update-ref", "-d", &format!("{REFS}{}", s["id"].as_str().unwrap_or(""))])?;
        }
        Ok(json!({"removed": old.len()}))
    }

    pub fn status(&self) -> Res<Value> {
        let (mut staged, mut changed, mut new, mut conflicts) = (vec![], vec![], vec![], vec![]);
        let items = split0(&self.g(&["status", "--porcelain", "-z", "--untracked-files=all"])?);
        let mut it = items.iter();
        while let Some(item) = it.next() {
            let (xy, path) = (&item[..2], item[3..].to_string());
            let (x, y) = (&xy[..1], &xy[1..]);
            if x == "R" || x == "C" {
                it.next();
            }
            if ["DD", "AU", "UD", "UA", "DU", "AA", "UU"].contains(&xy) {
                conflicts.push(path);
            } else if x == "?" {
                new.push(path);
            } else {
                if x != " " { staged.push(path.clone()); }
                if y != " " { changed.push(path); }
            }
        }
        let counts = self.maybe(&["rev-list", "--left-right", "--count", "@{u}...HEAD"]);
        let n: Vec<u64> = counts.iter().flat_map(|s| s.split_whitespace()).filter_map(|x| x.parse().ok()).collect();
        let (behind, ahead) = (n.first().copied(), n.get(1).copied());
        let op = self.operation();
        let branch = self.branch();
        let next = if !conflicts.is_empty() {
            format!("fix the conflict markers, `git add` the files, then `git {} --continue`", op.unwrap_or("merge"))
        } else if let Some(op) = op {
            format!("run `git {op} --continue`")
        } else if !(staged.is_empty() && changed.is_empty() && new.is_empty()) {
            "save your work: crew save \"what you did\"".into()
        } else if branch.is_none() {
            "you are not on a branch: git switch -c <name>".into()
        } else if behind.unwrap_or(0) > 0 {
            "get new commits: git pull".into()
        } else if ahead.unwrap_or(0) > 0 {
            "share your commits: git push".into()
        } else {
            "nothing to do".into()
        };
        Ok(json!({"branch": branch, "operation": op, "staged": staged, "changed": changed, "new": new,
            "conflicts": conflicts, "ahead": ahead, "behind": behind, "next": next}))
    }

    /// Look for likely secrets in what is staged.
    pub fn secrets(&self) -> Res<Vec<String>> {
        let re = |p: &str| Regex::new(p).map_err(|e| e.to_string());
        let name = re(r"(?i)(^|/)(\.env(\.[\w.-]+)?|id_rsa|id_ed25519|[^/]+\.(pem|p12|pfx)|[^/]*passwords?[^/]*\.csv)$")?;
        let sample = re(r"(?i)\.env\.(example|sample|template)[\w.-]*$")?;
        let rules = [("private key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
            ("AWS access key", r"\bAKIA[0-9A-Z]{16}\b"),
            ("GitHub token", r"\bgh[pousr]_[A-Za-z0-9]{36,}\b|\bgithub_pat_\w{50,}"),
            ("API secret key", r"\bsk-(ant-)?[A-Za-z0-9_-]{32,}"),
            ("Supabase secret", r"\bsb_secret_[A-Za-z0-9_-]{20,}")];
        let mut compiled = vec![];
        for (label, p) in rules {
            compiled.push((label, re(p)?));
        }
        let mut found = vec![];
        for path in split0(&self.g(&["diff", "--cached", "--name-only", "-z", "--diff-filter=AMR"])?) {
            if name.is_match(&path) && !sample.is_match(&path) {
                found.push(format!("{path}: sensitive file name"));
            }
            let o = self.raw(&["diff", "--cached", "--no-ext-diff", "--no-textconv", "--text", "--no-color", "-U0", "--", &format!(":(literal){path}")])?;
            let added: String = String::from_utf8_lossy(&o.stdout).lines()
                .filter_map(|l| l.strip_prefix('+')).collect::<Vec<_>>().join("\n");
            found.extend(compiled.iter().filter(|(_, r)| r.is_match(&added)).map(|(l, _)| format!("{path}: {l}")));
        }
        Ok(found)
    }

    pub fn save(&self, message: &str, allow_secrets: bool) -> Res<Value> {
        if self.operation().is_some() || !self.status()?["conflicts"].as_array().is_some_and(Vec::is_empty) {
            return Err("a merge or rebase is unfinished; see `crew next`".into());
        }
        let before = self.snapshot("before save", false)?;
        self.g(&["add", "-A"])?;
        let found = if allow_secrets { vec![] } else { self.secrets()? };
        if !found.is_empty() || self.raw(&["diff", "--cached", "--quiet"])?.code == 0 {
            self.g(&["read-tree", before["index"].as_str().unwrap_or("--empty")])?; // put staging back
            return Err(if found.is_empty() { "nothing to save".into() }
                       else { format!("not committed, possible secrets:\n  {}", found.join("\n  ")) });
        }
        self.g(&["commit", "-m", message])?;
        let head = self.head().unwrap_or_default();
        Ok(json!({"commit": head.chars().take(10).collect::<String>(), "branch": self.branch(), "message": message}))
    }

    pub fn conflicts(&self, other: &str) -> Res<Value> {
        if other.starts_with('-') {
            return Err("a branch name cannot start with '-'".into());
        }
        let o = self.raw(&["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", "HEAD", other])?;
        if o.code != 0 && o.code != 1 {
            return Err(format!("cannot compare with '{other}' (is it a branch? Git 2.38+ needed)"));
        }
        let files: Vec<String> = split0(&String::from_utf8_lossy(&o.stdout)).into_iter().skip(1).collect();
        Ok(json!({"with": other, "clean": o.code == 0, "files": files}))
    }
}
