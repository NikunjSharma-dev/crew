#![no_main]
use arbitrary::Arbitrary;
use git_crew::identity::{verify, Identity};
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
struct In {
    public: String,
    message: Vec<u8>,
    signature: String,
    seed: [u8; 32],
    flip: usize,
}

fuzz_target!(|i: In| {
    // garbage must never panic, and must not verify against a key we do not hold
    let real = Identity::from_seed(i.seed);
    let garbage_ok = verify(&i.public, &i.message, &i.signature);
    if garbage_ok {
        assert_eq!(i.public, real.public, "garbage verified under a key it was not made for");
    }

    let sig = real.sign(&i.message);
    assert!(verify(&real.public, &i.message, &sig), "honest signature must verify");

    if !i.message.is_empty() {
        let mut m = i.message.clone();
        let at = i.flip % m.len();
        m[at] ^= 1 << (i.flip / 7 % 8);
        assert!(!verify(&real.public, &m, &sig), "tampered message verified");
    }
    let mut s = sig.clone().into_bytes();
    let at = i.flip % s.len();
    s[at] = if s[at] == b'0' { b'1' } else { b'0' };
    let s = String::from_utf8(s).unwrap();
    assert!(!verify(&real.public, &i.message, &s), "tampered signature verified");

    // a signature from another key must not verify under this one
    let mut other_seed = i.seed;
    other_seed[0] ^= 0xff;
    let other = Identity::from_seed(other_seed).sign(&i.message);
    assert!(!verify(&real.public, &i.message, &other), "foreign signature verified");
});
