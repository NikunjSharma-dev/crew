#![no_main]
use arbitrary::Arbitrary;
use git_crew::{fleet::{lock_id, lock_message, parse_lock}, identity::Identity};
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
struct Fields {
    seed: [u8; 32],
    session: String,
    task: String,
    files: Vec<String>,
    time_offset: i64,
    until_offset: i64,
    sign_ok: bool,
    pick: u8,
    id: String,
    raw: Vec<u8>,
    structured: bool,
}

fn check(l: &git_crew::fleet::Lock, id: &str, now: u64) {
    if l.key.is_empty() {
        assert_eq!(l.until, u64::MAX); // damaged claims block
        return;
    }
    assert!(l.files.iter().any(|f| lock_id(f) == id), "consistent claim must contain a file hashing to the ref id");
    assert!(l.until <= now.saturating_add(git_crew::rules::SKEW).saturating_add(git_crew::rules::TTL) + 5,
        "claim lives longer than skew + ttl: {}", l.until);
}

fuzz_target!(|f: Fields| {
    let now = git_crew::core::now();
    if !f.structured {
        let body = String::from_utf8_lossy(&f.raw).into_owned();
        let l = parse_lock("sha", &body, &f.id);
        check(&l, &f.id, now);
        return;
    }
    let id = Identity::from_seed(f.seed);
    let t = (now as i64).saturating_add(f.time_offset.clamp(-4000, 4000)).max(0) as u64;
    let u = (t as i64).saturating_add(f.until_offset.clamp(-4000, 4000)).max(0) as u64;
    let mut files = f.files.clone();
    files.truncate(8);
    let event = serde_json::json!({"session": f.session, "time": t, "until": u, "task": f.task, "files": files}).to_string();
    let msg = lock_message(&event);
    let sig = if f.sign_ok { id.sign(&msg) } else { id.sign(b"other") };
    let body = serde_json::json!({"v": 3, "key": id.public, "sig": sig, "event": event}).to_string();
    let want = files.get(f.pick as usize % files.len().max(1)).map(|p| lock_id(p)).unwrap_or_else(|| f.id.clone());
    let l = parse_lock("sha", &body, &want);
    check(&l, &want, now);
    if f.sign_ok && !files.is_empty() && t <= now + git_crew::rules::SKEW {
        assert!(!l.key.is_empty(), "a correctly signed, believable claim must parse");
    }
    if !f.sign_ok {
        assert!(l.key.is_empty(), "a badly signed claim must be damaged");
    }
});
