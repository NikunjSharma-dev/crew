//! The pure arithmetic behind claims: lifetimes, clock skew, the per-session cap and path hashing.
//! Kept free of Git and I/O so it can be proven exhaustively (see tests/verify/kani_proofs.rs).

pub const TTL: u64 = 15 * 60;
pub const SKEW: u64 = 5 * 60; // how wrong another computer's clock may be
pub const MAX_HELD: usize = 20;

/// FNV-1a 64 over the bytes of a path.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// A claim's stated time is believable only if it is not further ahead than the allowed skew.
pub fn time_believable(time: u64, now: u64) -> bool {
    time <= now.saturating_add(SKEW)
}

/// When a claim stops counting: what it asks for, but never more than one TTL after it was made.
pub fn effective_until(time: u64, until: u64) -> u64 {
    until.min(time.saturating_add(TTL))
}

pub fn live(until: u64, now: u64) -> bool {
    until > now
}

/// May a session that already holds `held` other files take `wanted` more?
pub fn within_quota(held: usize, wanted: usize) -> bool {
    held.saturating_add(wanted) <= MAX_HELD
}
