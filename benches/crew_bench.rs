//! Micro-benchmarks for the pure and crypto paths. The end-to-end numbers come from tests/verify/bench_e2e.py.
use criterion::{black_box, criterion_group, criterion_main, Criterion};
use git_crew::fleet::{lock_id, lock_message, parse_lock};
use git_crew::identity::{verify, Identity};
use git_crew::rules;
use std::time::Duration;

fn body(id: &Identity, path: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let event = serde_json::json!({"session": "s0", "time": now, "until": now + 900, "task": "bench", "files": [path]}).to_string();
    serde_json::json!({"v": 3, "key": id.public, "sig": id.sign(&lock_message(&event)), "event": event}).to_string()
}

fn benches(c: &mut Criterion) {
    let id = Identity::from_seed([5u8; 32]);
    let msg = vec![0xabu8; 512];
    let sig = id.sign(&msg);
    c.bench_function("ed25519_sign", |b| b.iter(|| id.sign(black_box(&msg))));
    c.bench_function("ed25519_verify", |b| b.iter(|| verify(black_box(&id.public), black_box(&msg), black_box(&sig))));
    let path = "src/some/deeply/nested/module/file_name.rs";
    c.bench_function("fnv1a_path_hash", |b| b.iter(|| rules::fnv1a64(black_box(path.as_bytes()))));
    c.bench_function("lock_id", |b| b.iter(|| lock_id(black_box(path))));
    let good = body(&id, path);
    let ident = lock_id(path);
    c.bench_function("parse_lock_valid", |b| b.iter(|| parse_lock("sha", black_box(&good), black_box(&ident))));
    c.bench_function("parse_lock_damaged", |b| b.iter(|| parse_lock("sha", black_box("{not json"), black_box(&ident))));
}

criterion_group! {
    name = group;
    config = Criterion::default().sample_size(40).warm_up_time(Duration::from_millis(300)).measurement_time(Duration::from_millis(900));
    targets = benches
}
criterion_main!(group);
