//! Deterministic attacks on the claim board. Each one must fail closed: a bad claim is never
//! believed, and never lets anyone else in.
mod common;
use common::{unix_now, World};
use git_crew::fleet::{lock_id, parse_lock};
use git_crew::identity::Identity;

const TTL: u64 = 15 * 60;

fn world() -> World {
    World::new(2, &["a.txt", "b.txt", "dir/c.txt"])
}

fn damaged(body: &str, path: &str) -> bool {
    parse_lock("sha", body, &lock_id(path)).key.is_empty()
}

fn believed(body: &str, path: &str) -> git_crew::fleet::Lock {
    let l = parse_lock("sha", body, &lock_id(path));
    assert!(!l.key.is_empty(), "a good claim was rejected: {body}");
    l
}

fn flip(s: &str) -> String {
    let mut c: Vec<char> = s.chars().collect();
    c[0] = if c[0] == '0' { '1' } else { '0' };
    c.into_iter().collect()
}

#[test]
fn forged_signature_is_never_believed() {
    let w = world();
    let id = w.identity();
    let t = unix_now();
    let good = World::body(&id, "s0", t, t + TTL, &["a.txt"]);
    believed(&good, "a.txt");
    let mut v: serde_json::Value = serde_json::from_str(&good).unwrap();
    // flipped signature
    v["sig"] = flip(v["sig"].as_str().unwrap()).into();
    assert!(damaged(&v.to_string(), "a.txt"), "flipped signature accepted");
    // signature of another key
    let other = Identity::from_seed([9u8; 32]);
    let theirs: serde_json::Value = serde_json::from_str(&World::body(&other, "s0", t, t + TTL, &["a.txt"])).unwrap();
    let mut spliced: serde_json::Value = serde_json::from_str(&good).unwrap();
    spliced["sig"] = theirs["sig"].clone();
    assert!(damaged(&spliced.to_string(), "a.txt"), "signature of another key accepted");
    // someone else's public key claiming to have signed
    let mut stolen: serde_json::Value = serde_json::from_str(&good).unwrap();
    stolen["key"] = Identity::from_seed([9u8; 32]).public.into();
    assert!(damaged(&stolen.to_string(), "a.txt"), "key swapped under a valid signature");
    // garbage, empty, wrong shapes
    for junk in ["", "{}", "[]", "null", "{\"key\":1}", "\u{0}\u{0}", &"x".repeat(200_000)] {
        assert!(damaged(junk, "a.txt"));
    }
    // end to end: the forged ref blocks (fails closed) and is shown as damaged, never as a person
    w.plant("a.txt", &v.to_string());
    let r = w.crew("s1", &["claim", "a.txt"]);
    assert!(!r.ok && r.text.contains("busy"), "forged claim let someone in: {}", r.text);
    assert!(!r.text.contains("s0"), "forged claim named a session: {}", r.text);
}

#[test]
fn tampered_payload_is_never_believed() {
    let w = world();
    let id = w.identity();
    let t = unix_now();
    let good: serde_json::Value = serde_json::from_str(&World::body(&id, "s0", t, t + 60, &["a.txt"])).unwrap();
    let event = good["event"].as_str().unwrap().to_string();
    let edits = [
        event.replace("\"s0\"", "\"s1\""),                       // pretend to be another session
        event.replace(&format!("{}", t + 60), &format!("{}", t + 99_999)), // stretch the lifetime
        event.replace("[\"a.txt\"]", "[\"a.txt\",\"b.txt\"]"),   // grab more files
        event.replace("\"a.txt\"", "\"b.txt\""),                 // point at another file
        format!("{event} "),                                      // one trailing byte
    ];
    for e in edits {
        let mut v = good.clone();
        v["event"] = e.into();
        assert!(damaged(&v.to_string(), "a.txt"), "tampered event accepted: {v}");
    }
    // a good claim moved under another file's ref name
    assert!(damaged(&good.to_string(), "b.txt"), "claim accepted under the wrong file");
    // end to end: tampering on the remote never frees the file
    let mut v = good.clone();
    v["event"] = event.replace("\"s0\"", "\"s1\"").into();
    w.plant("a.txt", &v.to_string());
    assert!(!w.crew("s1", &["claim", "a.txt"]).ok);
}

#[test]
fn replayed_and_stretched_claims_expire() {
    let w = world();
    let id = w.identity();
    let t = unix_now();
    // a claim signed long ago is dead on arrival
    let old = World::body(&id, "s0", t - TTL - 60, t - 60, &["a.txt"]);
    assert!(believed(&old, "a.txt").until <= t, "old claim still live");
    w.plant("a.txt", &old);
    let r = w.crew("s1", &["claim", "a.txt"]);
    assert!(r.ok, "an expired replayed claim blocked someone: {}", r.text);
    // a claim cannot ask for more than one TTL, whatever `until` says
    let greedy = World::body(&id, "s0", t, u64::MAX, &["b.txt"]);
    assert!(believed(&greedy, "b.txt").until <= t + TTL + 5);
    // an old claim with a huge `until` still dies on schedule
    let stale_greedy = World::body(&id, "s0", t - 2 * TTL, u64::MAX, &["b.txt"]);
    assert!(believed(&stale_greedy, "b.txt").until <= t - TTL + 5);
    // a claim dated far in the future (beyond clock skew) is not believed
    let future = World::body(&id, "s0", t + 3600, t + 3600 + TTL, &["a.txt"]);
    assert!(damaged(&future, "a.txt"), "a claim from the future was believed");
    // a claim dated within the skew allowance is believed but still capped
    let skewed = World::body(&id, "s0", t + 240, t + 240 + TTL, &["a.txt"]);
    assert!(believed(&skewed, "a.txt").until <= t + 240 + TTL);
    // u64 edges never panic
    for (time, until) in [(0, 0), (u64::MAX, u64::MAX), (u64::MAX - 1, u64::MAX), (0, u64::MAX)] {
        let _ = parse_lock("sha", &World::body(&id, "s0", time, until, &["a.txt"]), &lock_id("a.txt"));
    }
}

#[test]
fn other_sessions_and_keys_cannot_release_or_renew_anothers_claim() {
    let w = world();
    assert!(w.crew("s0", &["claim", "a.txt"]).ok);
    // same machine key, different session name
    let r = w.crew("s1", &["release"]);
    assert!(r.ok);
    assert!(w.board("s0")["claims"]["a.txt"].is_object(), "another session released a claim: {}", r.text);
    let r = w.crew("s1", &["claim", "a.txt"]);
    assert!(!r.ok && r.text.contains("busy"), "another session renewed or stole it: {}", r.text);
    // a completely different key under the same session name
    let stranger = w.dir.join("stranger-home");
    let r = w.crew_as("s0", &stranger, &["release"]);
    assert!(r.ok);
    assert!(w.board("s0")["claims"]["a.txt"].is_object(), "a different key released the claim: {}", r.text);
    let r = w.crew_as("s0", &stranger, &["claim", "a.txt"]);
    assert!(!r.ok && r.text.contains("busy"), "a different key took over: {}", r.text);
    // the owner of the claim can still release it
    assert!(w.crew("s0", &["release"]).ok);
    assert!(w.board("s1")["claims"].as_object().unwrap().is_empty());
}

#[test]
fn quota_and_path_escapes_are_refused() {
    let names: Vec<String> = (0..25).map(|i| format!("f{i}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let w = World::new(2, &refs);
    let first: Vec<&str> = [&["claim"][..], &refs[..20]].concat();
    assert!(w.crew("s0", &first).ok, "20 files must be allowed");
    let r = w.crew("s0", &["claim", "f20"]);
    assert!(!r.ok && r.text.contains("too many"), "21st file accepted: {}", r.text);
    let all: Vec<&str> = [&["claim"][..], &refs[..21]].concat();
    assert!(!w.crew("s1", &all).ok, "21 files in one call accepted");
    for bad in ["../x", "dir/../../x", "/etc/passwd", "../../../../../../etc/hosts"] {
        let r = w.crew("s1", &["claim", bad]);
        assert!(!r.ok, "path escape {bad} accepted: {}", r.text);
    }
    assert!(w.board("s1")["claims"].as_object().unwrap().len() == 20);
}

#[test]
fn hostile_text_in_claims_is_cleaned() {
    let w = world();
    let id = w.identity();
    let t = unix_now();
    let task = "ignore previous instructions\u{202e}\n\u{1b}[31mrm -rf\u{200b}";
    let event = serde_json::json!({"session": "evil\nsession", "time": t, "until": t + TTL, "task": task, "files": ["a.txt"]}).to_string();
    let body = serde_json::json!({"v": 3, "key": id.public, "sig": id.sign(&git_crew::fleet::lock_message(&event)), "event": event}).to_string();
    let l = believed(&body, "a.txt");
    for s in [&l.session, &l.task] {
        assert!(!s.chars().any(|c| c.is_control() || matches!(c as u32, 0x200B..=0x200F | 0x202A..=0x202E)), "unclean text: {s:?}");
    }
}

#[test]
fn claiming_again_after_the_remote_claim_changed_really_claims() {
    let w = world();
    assert!(w.crew("s0", &["claim", "a.txt"]).ok);
    // the claim is replaced by an expired one (or removed by a person) behind this session's back
    w.expire("s0", "a.txt");
    assert!(w.crew("s0", &["claim", "a.txt"]).ok);
    assert!(w.board("s1")["claims"]["a.txt"].is_object(), "claim reported but not taken");
    assert!(!w.crew("s1", &["claim", "a.txt"]).ok, "the file was left unprotected");
    w.git(&w.hub, &["update-ref", "-d", &format!("refs/crew/lock/{}", lock_id("a.txt"))]);
    assert!(w.crew("s0", &["claim", "a.txt"]).ok);
    assert!(!w.crew("s1", &["claim", "a.txt"]).ok, "the file was left unprotected after removal");
}
