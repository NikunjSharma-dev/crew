//! Ordinary test: fleet::lock_id matches the manual hex formatter used in the Kani proofs.
use git_crew::{fleet::lock_id, rules::fnv1a64};

fn manual(mut h: u64) -> String {
    let mut out = vec![b'0'; 16];
    for i in (0..16).rev() {
        let d = (h & 0xf) as u8;
        out[i] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        h >>= 4;
    }
    String::from_utf8(out).unwrap()
}

#[test]
fn lock_id_agrees_with_manual_formatter() {
    for p in ["", "a", "a b", "dir/sub/file.rs", "../x", "..", "é/日本語.txt", "x.lock", "a@{b", "\u{1}\n"] {
        let id = lock_id(p);
        assert_eq!(id, manual(fnv1a64(p.as_bytes())), "{p:?}");
        assert_eq!(id.len(), 16);
        assert!(id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    }
}
