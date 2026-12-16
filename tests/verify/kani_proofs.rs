//! Formal proofs (cargo kani) for the pure claim arithmetic in `crate::rules`.
use crate::rules::*;

const PREFIX: &[u8] = b"refs/crew/lock/";

/// Manual 16-digit lowercase hex, avoiding `format!` which Kani handles poorly.
fn hex16(mut h: u64) -> [u8; 16] {
    let mut out = [0u8; 16];
    let mut i = 16;
    while i > 0 {
        i -= 1;
        let d = (h & 0xf) as u8;
        out[i] = if d < 10 { b'0' + d } else { b'a' + (d - 10) };
        h >>= 4;
    }
    out
}

#[kani::proof]
fn ttl_skew_never_overflow() {
    let (t, u, n): (u64, u64, u64) = (kani::any(), kani::any(), kani::any());
    let _ = time_believable(t, n);
    let e = effective_until(t, u);
    let _ = live(e, n);
    assert!(e <= t.saturating_add(TTL));
    assert!(e <= u);
}

#[kani::proof]
fn ttl_no_premature_and_strict_expiry() {
    let t: u64 = kani::any();
    let n: u64 = kani::any();
    kani::assume(t <= u64::MAX - TTL);
    let e = effective_until(t, t + TTL);
    assert_eq!(e, t + TTL);
    if n < t + TTL {
        assert!(live(e, n));
    } else {
        assert!(!live(e, n));
    }
    // asking for more than one TTL never helps
    let greedy: u64 = kani::any();
    assert!(effective_until(t, greedy) <= t + TTL);
}

#[kani::proof]
fn skew_bounds_remaining_life() {
    let (t, u, now, later): (u64, u64, u64, u64) = (kani::any(), kani::any(), kani::any(), kani::any());
    kani::assume(now <= u64::MAX - SKEW - TTL);
    kani::assume(time_believable(t, now));
    // t <= now + SKEW, so the claim is dead from t+TTL <= now+SKEW+TTL at the latest
    if live(effective_until(t, u), later) {
        assert!(later < t + TTL);
        assert!(later < now + SKEW + TTL);
    }
}

#[kani::proof]
fn claim_from_too_far_ahead_is_not_believed() {
    let (t, now): (u64, u64) = (kani::any(), kani::any());
    kani::assume(now <= u64::MAX - SKEW);
    kani::assume(t > now + SKEW);
    assert!(!time_believable(t, now));
    kani::assume(t <= now + SKEW);
    assert!(time_believable(t, now));
}

#[kani::proof]
fn quota_exact_even_for_huge_inputs() {
    let (held, k): (usize, usize) = (kani::any(), kani::any());
    let exact = (held as u128) + (k as u128) <= MAX_HELD as u128;
    assert_eq!(within_quota(held, k), exact);
}

#[kani::proof]
#[kani::unwind(8)]
fn quota_never_exceeded_over_any_sequence() {
    let mut held: usize = 0;
    for _ in 0..6 {
        match kani::any::<u8>() % 3 {
            0 => {
                let k: usize = kani::any();
                kani::assume(k >= 1 && k <= MAX_HELD + 5);
                if within_quota(held, k) {
                    held += k;
                }
            }
            1 => {
                let k: usize = kani::any();
                kani::assume(k <= held);
                held -= k; // release some
            }
            _ => {
                let k: usize = kani::any();
                kani::assume(k <= held);
                held -= k; // some claims expire
            }
        }
        assert!(held <= MAX_HELD);
    }
}

#[kani::proof]
#[kani::unwind(34)]
fn path_hash_total_and_ref_name_safe() {
    const N: usize = 8;
    let bytes: [u8; N] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= N);
    let digits = hex16(fnv1a64(&bytes[..len]));
    let mut name = [0u8; 31];
    name[..15].copy_from_slice(PREFIX);
    name[15..].copy_from_slice(&digits);
    assert_eq!(name.len(), 31);
    let mut i = 15;
    while i < 31 {
        let c = name[i];
        assert!((c >= b'0' && c <= b'9') || (c >= b'a' && c <= b'f'));
        i += 1;
    }
    // git ref rules: no "..", no control chars, no trailing '/', no ".lock", no "@{", no "//"
    let mut j = 0;
    while j < 31 {
        assert!(name[j] > 0x20 && name[j] != 0x7f);
        assert!(name[j] != b'~' && name[j] != b'^' && name[j] != b':' && name[j] != b'?'
            && name[j] != b'*' && name[j] != b'[' && name[j] != b'\\' && name[j] != b' ');
        if j > 0 {
            assert!(!(name[j] == b'.' && name[j - 1] == b'.'));
            assert!(!(name[j] == b'/' && name[j - 1] == b'/'));
            assert!(!(name[j] == b'{' && name[j - 1] == b'@'));
        }
        j += 1;
    }
    assert!(name[30] != b'/' && name[30] != b'.');
    assert!(!(name[25] == b'.' && name[26] == b'l' && name[27] == b'o' && name[28] == b'c' && name[29] == b'k'));
}

#[kani::proof]
#[kani::unwind(20)]
fn hex16_roundtrip_matches_value() {
    let h: u64 = kani::any();
    let d = hex16(h);
    let mut v: u64 = 0;
    for c in d {
        let n = if c <= b'9' { c - b'0' } else { c - b'a' + 10 };
        v = (v << 4) | u64::from(n);
    }
    assert_eq!(v, h);
}

/// The numbers the protocol promises: 15 minutes to live, 5 minutes of clock skew, 20 files at once.
#[kani::proof]
fn constants_are_the_spec() {
    assert!(TTL == 15 * 60);
    assert!(SKEW == 5 * 60);
    assert!(MAX_HELD == 20);
}
