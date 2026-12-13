//! Who may do what. An owner can publish a signed member list; otherwise local trust applies.
use crate::core::{Repo, Res};
use crate::identity::{self, Identity};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

const REF: &str = "refs/crew/members";
const SEEN: &str = "refs/crew-remote/members";

#[derive(Clone)]
pub struct Access {
    pub label: String,
    pub role: String,       // owner, member or observer
    pub paths: Vec<String>, // empty means everywhere
}

impl Access {
    fn full(label: &str) -> Access {
        Access { label: label.into(), role: "member".into(), paths: vec![] }
    }

    pub fn may_claim(&self, path: &str) -> bool {
        self.role != "observer" && (self.paths.is_empty() || self.paths.iter()
            .any(|p| path == p || path.starts_with(&format!("{}/", p.trim_end_matches('/')))))
    }
}

fn common(repo: &Repo, name: &str) -> Res<PathBuf> {
    Ok(repo.root.join(repo.g(&["rev-parse", "--git-common-dir"])?.trim()).join(name))
}

fn owner(repo: &Repo) -> Res<Option<String>> {
    Ok(fs::read_to_string(common(repo, "crew-owner")?).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
}

fn message(version: u64, members: &str) -> Vec<u8> {
    format!("crew-members-v1\n{version}\n{members}").into_bytes()
}

pub fn has_owner(repo: &Repo) -> Res<bool> {
    Ok(owner(repo)?.is_some())
}

/// Read the list from the remote, checking the pinned owner's signature and that it is not older.
fn fetch(repo: &Repo, owner: &str) -> Res<(u64, Map<String, Value>)> {
    let cache = common(repo, "crew-members")?;
    let cached: Value = fs::read_to_string(&cache).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let remote = repo.g(&["ls-remote", "origin", REF])?;
    let body = match remote.split_whitespace().next() {
        None => return Err("the owner's member list is missing from the remote".into()),
        Some(tip) if cached["tip"] == json!(tip) => cached["body"].as_str().unwrap_or("").to_string(),
        Some(_) => {
            repo.g(&["fetch", "-q", "--no-tags", "origin", &format!("+{REF}:{SEEN}")])?;
            repo.g(&["log", "-1", "--format=%B", SEEN])?
        }
    };
    let data: Value = serde_json::from_str(body.trim()).map_err(|_| "the member list is damaged")?;
    let (version, sig, text) = (data["version"].as_u64().unwrap_or(0), data["sig"].as_str().unwrap_or(""),
                                data["members"].as_str().unwrap_or(""));
    if !identity::verify(owner, &message(version, text), sig) {
        return Err("the member list is not signed by the owner you trust".into());
    }
    if version < cached["version"].as_u64().unwrap_or(0) {
        return Err("the member list went back to an older version".into());
    }
    let members = serde_json::from_str::<Map<String, Value>>(text).map_err(|_| "the member list is damaged")?;
    let tip = remote.split_whitespace().next().unwrap_or("");
    fs::write(cache, json!({"tip": tip, "version": version, "body": body.trim()}).to_string()).map_err(|e| e.to_string())?;
    Ok((version, members))
}

/// Everyone whose messages count here, by public key.
pub fn load(repo: &Repo) -> Res<HashMap<String, Access>> {
    let me = Identity::load()?.public;
    let Some(owner) = owner(repo)? else {
        let mut out: HashMap<String, Access> = identity::trusted(repo)?.into_iter().map(|(k, l)| (k, Access::full(&l))).collect();
        out.insert(me, Access::full("this-machine"));
        return Ok(out);
    };
    let mut out: HashMap<String, Access> = fetch(repo, &owner)?.1.into_iter().map(|(key, m)| {
        let paths = m["paths"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(String::from)).collect()).unwrap_or_default();
        let access = Access { label: m["name"].as_str().unwrap_or("?").into(), role: m["role"].as_str().unwrap_or("observer").into(), paths };
        (key, access)
    }).collect();
    out.insert(owner, Access { label: "owner".into(), role: "owner".into(), paths: vec![] });
    Ok(out)
}

fn publish(repo: &Repo, version: u64, members: &Map<String, Value>) -> Res<()> {
    let id = Identity::load()?;
    let text = Value::Object(members.clone()).to_string();
    let body = json!({"version": version, "sig": id.sign(&message(version, &text)), "members": text}).to_string();
    let empty = repo.run(&["mktree"], &[], Some(b""))?.trim().to_string();
    let old = repo.g(&["ls-remote", "origin", REF])?.split_whitespace().next().unwrap_or("").to_string();
    let commit = repo.commit_tree(&empty, &[], &body)?;
    repo.g(&["push", "-q", "--no-verify", &format!("--force-with-lease={REF}:{old}"), "origin", &format!("{commit}:{REF}")])?;
    Ok(())
}

/// Pin the owner of this repository's board. With no key, this machine becomes the owner.
pub fn set_owner(repo: &Repo, key: Option<&str>, yes: bool) -> Res<String> {
    let me = Identity::load()?.public;
    let key = key.unwrap_or(&me);
    identity::confirm(key, "Make this key the owner? It decides who may claim files here.", yes)?;
    if let Some(old) = owner(repo)? {
        if old != key {
            return Err("an owner is already set; delete .git/crew-owner yourself to change it".into());
        }
    }
    if key == me && repo.g(&["ls-remote", "origin", REF])?.trim().is_empty() {
        publish(repo, 1, &Map::new())?;
    }
    fs::write(common(repo, "crew-owner")?, key).map_err(|e| e.to_string())?;
    Ok(key.to_string())
}

fn edit(repo: &Repo, change: impl FnOnce(&mut Map<String, Value>) -> Res<()>) -> Res<()> {
    let owner = owner(repo)?.ok_or("no owner yet; the owner runs `crew owner` first")?;
    if owner != Identity::load()?.public {
        return Err("only the owner can change members".into());
    }
    let (version, mut members) = fetch(repo, &owner)?;
    change(&mut members)?;
    publish(repo, version + 1, &members)
}

pub fn add(repo: &Repo, name: &str, key: &str, role: &str, paths: &str) -> Res<()> {
    identity::check(name, key)?;
    if !["member", "observer"].contains(&role) {
        return Err("role must be member or observer".into());
    }
    let paths: Vec<&str> = paths.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    edit(repo, |m| {
        m.retain(|_, v| v["name"] != name);
        m.insert(key.into(), json!({"name": name, "role": role, "paths": paths}));
        Ok(())
    })
}

pub fn remove(repo: &Repo, name: &str) -> Res<()> {
    edit(repo, |m| {
        let before = m.len();
        m.retain(|_, v| v["name"] != name);
        if m.len() == before { Err(format!("no member is called {name}")) } else { Ok(()) }
    })
}
