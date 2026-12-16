//! Property-based state machine: random claim/renew/release/expire/verify sequences across three
//! sessions, run against the real binary and a plain reference model. They must agree at every step.
mod common;
use common::World;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use std::collections::BTreeMap;

const MAX_HELD: usize = 20;
const SESSIONS: usize = 3;

/// (argument as typed, canonical path the claim should land on; None = must be refused as outside the repo)
const POOL: &[(&str, Option<&str>)] = &[
    ("a.txt", Some("a.txt")), ("b.txt", Some("b.txt")), ("dir/c.txt", Some("dir/c.txt")),
    ("sp ace.txt", Some("sp ace.txt")), ("ünï/é.txt", Some("ünï/é.txt")), ("dir/sub/d.txt", Some("dir/sub/d.txt")),
    ("./a.txt", Some("a.txt")), ("dir/../b.txt", Some("b.txt")), ("dir/./c.txt", Some("dir/c.txt")),
    ("../outside.txt", None), ("dir/../../outside.txt", None),
];

#[derive(Clone, Debug)]
enum Op {
    Claim(usize, Vec<usize>),
    ClaimMany(usize, usize),
    Release(usize),
    Renew(usize),
    Expire(usize),
    Verify(usize),
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let s = 0..SESSIONS;
    let op = prop_oneof![
        40 => (s.clone(), prop::collection::vec(0..POOL.len(), 1..4)).prop_map(|(s, p)| Op::Claim(s, p)),
        6 => (s.clone(), 1usize..=30).prop_map(|(s, n)| Op::ClaimMany(s, n)),
        10 => (s.clone(), 19usize..=22).prop_map(|(s, n)| Op::ClaimMany(s, n)),
        12 => s.clone().prop_map(Op::Release),
        8 => s.clone().prop_map(Op::Renew),
        8 => s.clone().prop_map(Op::Expire),
        10 => s.prop_map(Op::Verify),
    ];
    prop::collection::vec(op, 1..25)
}

#[derive(Default)]
struct Model {
    held: BTreeMap<String, usize>, // path -> session holding it
}

enum Expect {
    Ok,
    Err(&'static str),
}

impl Model {
    fn claim(&mut self, s: usize, paths: &[String]) -> Expect {
        let wanted: Vec<&String> = { let mut v: Vec<&String> = paths.iter().collect(); v.sort(); v.dedup(); v };
        if wanted.iter().any(|p| self.held.get(*p).is_some_and(|o| *o != s)) {
            return Expect::Err("busy");
        }
        let others = self.held.iter().filter(|(p, o)| **o == s && !wanted.contains(p)).count();
        if others + wanted.len() > MAX_HELD {
            return Expect::Err("too many");
        }
        for p in wanted {
            self.held.insert(p.clone(), s);
        }
        Expect::Ok
    }

    fn mine(&self, s: usize) -> Vec<String> {
        self.held.iter().filter(|(_, o)| **o == s).map(|(p, _)| p.clone()).collect()
    }
}

fn run_case(ops: &[Op]) -> Result<(), String> {
    let mut files: Vec<String> = POOL.iter().filter_map(|(_, c)| c.map(String::from)).collect();
    files.extend((0..30).map(|i| format!("q{i}")));
    let refs: Vec<&str> = files.iter().map(String::as_str).collect();
    let w = World::new(SESSIONS, &refs);
    let mut m = Model::default();
    for (step, op) in ops.iter().enumerate() {
        let fail = |what: String| Err(format!("step {step} {op:?}: {what}"));
        match op {
            Op::Claim(s, idx) => {
                let args: Vec<&str> = idx.iter().map(|i| POOL[*i].0).collect();
                let canon: Option<Vec<String>> = idx.iter().map(|i| POOL[*i].1.map(String::from)).collect();
                let (expect, real) = match &canon {
                    None => (Expect::Err("outside"), w.crew(&w.names[*s], &[&["claim"], &args[..]].concat())),
                    Some(c) => (m.claim(*s, c), w.crew(&w.names[*s], &[&["claim"], &args[..]].concat())),
                };
                if let Err(e) = agree(&expect, &real) { return fail(e); }
            }
            Op::ClaimMany(s, n) => {
                let paths: Vec<String> = (0..*n).map(|i| format!("q{i}")).collect();
                let expect = m.claim(*s, &paths);
                let args: Vec<&str> = paths.iter().map(String::as_str).collect();
                let real = w.crew(&w.names[*s], &[&["claim"], &args[..]].concat());
                if let Err(e) = agree(&expect, &real) { return fail(e); }
            }
            Op::Release(s) => {
                m.held.retain(|_, o| *o != *s);
                let real = w.crew(&w.names[*s], &["release"]);
                if !real.ok { return fail(format!("release failed: {}", real.text)); }
            }
            Op::Renew(s) => {
                let mine = m.mine(*s);
                if mine.is_empty() { continue; }
                let args: Vec<&str> = mine.iter().map(String::as_str).collect();
                let real = w.crew(&w.names[*s], &[&["claim"], &args[..]].concat());
                if let Err(e) = agree(&Expect::Ok, &real) { return fail(format!("renew: {e}")); }
            }
            Op::Expire(s) => {
                for p in m.mine(*s) {
                    w.expire(&w.names[*s], &p);
                }
                m.held.retain(|_, o| *o != *s);
            }
            Op::Verify(s) => {
                let board = w.board(&w.names[*s]);
                let seen: BTreeMap<String, String> = board["claims"].as_object().unwrap().iter()
                    .map(|(p, v)| (p.clone(), v["by"].as_str().unwrap_or("").to_string())).collect();
                let want: BTreeMap<String, String> = m.held.iter().map(|(p, o)| (p.clone(), format!("s{o}"))).collect();
                if seen != want { return fail(format!("board {seen:?} != model {want:?}")); }
            }
        }
    }
    let board = w.board("s0");
    let mut seen: Vec<String> = board["claims"].as_object().unwrap().keys().cloned().collect();
    seen.sort();
    let want: Vec<String> = m.held.keys().cloned().collect();
    if seen != want { return Err(format!("final board {seen:?} != model {want:?}")); }
    if !w.fsck_clean() { return Err("fsck of the remote is not clean".into()); }
    Ok(())
}

fn agree(expect: &Expect, real: &common::Run) -> Result<(), String> {
    match expect {
        Expect::Ok if real.ok => Ok(()),
        Expect::Err(word) if !real.ok && real.text.contains(word) => Ok(()),
        Expect::Ok => Err(format!("model allowed it, crew refused: {}", real.text.trim())),
        Expect::Err(word) if real.ok => Err(format!("model refused ({word}), crew allowed it")),
        Expect::Err(word) => Err(format!("model refused ({word}), crew said: {}", real.text.trim())),
    }
}

#[test]
fn real_implementation_matches_the_model() {
    let cases: u32 = std::env::var("VERIFY_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(16);
    let config = Config { cases, failure_persistence: None, max_shrink_iters: 30, ..Config::default() };
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[7u8; 32]);
    let mut runner = TestRunner::new_with_rng(config, rng);
    runner.run(&ops(), |ops| run_case(&ops).map_err(TestCaseError::fail)).unwrap();
}
