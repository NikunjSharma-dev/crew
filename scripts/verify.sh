#!/usr/bin/env bash
# verify.sh - one command that proves `crew` is correct and measures how fast it is.
#
#   ./scripts/verify.sh            run everything (about 5 minutes)
#
# GATES (any failure stops at once, writes verify_score.json with gates_passed=false, score 0, exit 1):
#   build         release build, no errors
#   kani          formal proofs: TTL/skew arithmetic, 20-file quota, path hashing and ref-name safety
#   regression    the existing suites (tests/test_crew.py, tests/test_fleet.py)
#   state_machine proptest: random claim/renew/release/expire/verify runs against a reference model
#   adversarial   forged/tampered/replayed claims, wrong key or session, quota and path escapes
#   fuzz          cargo-fuzz, 10 s per target: claim payload parsing and Ed25519 verification
#   chaos         16 OS processes, SIGKILLs, zero double claims, zero corrupt refs, clean recovery
#
# SCORE (higher is better; each ratio is capped at 3 so no single metric dominates):
#   SCORE = 1000 * ( 0.30 * R_CLAIM  / p95_claim_warm_ms
#                  + 0.10 * R_REL    / p95_release_warm_ms
#                  + 0.05 * R_STATUS / p95_status_warm_ms
#                  + 0.05 * R_CHECK  / p95_check_warm_ms
#                  + 0.05 * R_COLD   / p95_claim_cold_ms
#                  + 0.25 * contention_ops_sec / R_OPS
#                  + 0.10 * R_BLOAT  / max(git_bloat_kb, 1)
#                  + 0.05 * R_CRYPTO / (ed25519_sign_us + ed25519_verify_us) )
#   R_* are fixed reference values chosen near the first baseline so a fresh run scores about 1000.
#   They never change, so scores stay comparable across commits. Latencies are wall-clock on a
#   shared machine: treat differences under about 5% as noise.
#
# Output: verify_score.json, and a last line:
#   SCORE=<n> | GATES=PASS | p95_claim=<ms> | ops_s=<n> | bloat_kb=<kb>
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export CARGO_TARGET_DIR="$ROOT/target/verify" # private, so other builds cannot swap the binary mid-test
export CREW_BIN="$CARGO_TARGET_DIR/release/crew"
LOGS="$ROOT/target/verify-logs"
OUT="$ROOT/verify_score.json"
TOOLS="$HOME/.cargo/bin"
mkdir -p "$LOGS"
rm -f "$LOGS"/*.log "$LOGS"/*.json
GATES_FILE="$LOGS/gates.txt"
: > "$GATES_FILE"
START=$(date +%s)

fail_out() {
  python3 - "$OUT" "$GATES_FILE" "$1" <<'PY'
import json, sys
out, gates, failed = sys.argv[1:4]
g = {}
for line in open(gates):
    n, status, secs = line.split()
    g[n] = {"status": status, "seconds": int(secs)}
g[failed] = {"status": "fail", "seconds": g.get(failed, {}).get("seconds", 0)}
json.dump({"gates_passed": False, "failed_gate": failed, "gates": g, "composite_score": 0}, open(out, "w"), indent=2)
PY
  echo "SCORE=0 | GATES=FAIL($1) | log=$LOGS/$1.log"
  exit 1
}

gate() {
  local name="$1"; shift
  local t0; t0=$(date +%s)
  echo ">> gate $name" >&2
  if "$@" > "$LOGS/$name.log" 2>&1; then
    echo "$name pass $(( $(date +%s) - t0 ))" >> "$GATES_FILE"
    echo "   pass ($(( $(date +%s) - t0 ))s)" >&2
  else
    echo "   FAIL - see $LOGS/$name.log" >&2
    tail -15 "$LOGS/$name.log" >&2
    fail_out "$name"
  fi
}

kani_run()  { PATH="$TOOLS:$PATH" cargo kani; }
fuzz_run()  { # fuzz a throwaway corpus seeded from fuzz/seeds, so the committed files never change
  PATH="$TOOLS:$PATH"
  for t in claim_payload sig_verify; do
    local work="$LOGS/fuzz-corpus/$t"; rm -rf "$work"; mkdir -p "$work"
    cargo +nightly fuzz run "$t" "$work" "$ROOT/fuzz/seeds/$t" -- -max_total_time=10 || return 1
  done
}
regress()   { python3 tests/test_crew.py && python3 tests/test_fleet.py; }

gate build         cargo build --release
gate kani          kani_run
gate regression    regress
gate state_machine env VERIFY_CASES=16 cargo test --release --test verify_state_machine
gate adversarial   cargo test --release --lib --test verify_adversarial --test lock_id_agrees
gate fuzz          fuzz_run
gate chaos         python3 tests/verify/chaos.py --agents 16 --seconds 25 --seed 1 --json "$LOGS/chaos.json"

echo ">> benchmarks" >&2
cargo bench --bench crew_bench > "$LOGS/criterion.log" 2>&1 || { echo "criterion failed, see $LOGS/criterion.log" >&2; fail_out criterion; }
python3 tests/verify/bench_e2e.py --json "$LOGS/e2e.json" > /dev/null 2> "$LOGS/e2e.log" || { echo "e2e bench failed, see $LOGS/e2e.log" >&2; fail_out e2e; }

python3 - "$OUT" "$GATES_FILE" "$LOGS" "$CARGO_TARGET_DIR/criterion" "$(( $(date +%s) - START ))" <<'PY'
import json, sys
out, gates_file, logs, crit, wall = sys.argv[1:6]
gates = {}
for line in open(gates_file):
    n, status, secs = line.split()
    gates[n] = {"status": status, "seconds": int(secs)}
e2e = json.load(open(f"{logs}/e2e.json"))
chaos = json.load(open(f"{logs}/chaos.json"))

def micro_us(name):
    return json.load(open(f"{crit}/{name}/new/estimates.json"))["mean"]["point_estimate"] / 1000.0

sign_us, verify_us, fnv_us = micro_us("ed25519_sign"), micro_us("ed25519_verify"), micro_us("fnv1a_path_hash")
m = {
    "p50_claim_ms": e2e["claim_warm_ms"]["p50"], "p95_claim_ms": e2e["claim_warm_ms"]["p95"], "p99_claim_ms": e2e["claim_warm_ms"]["p99"],
    "p95_claim_cold_ms": e2e["claim_cold_ms"]["p95"],
    "p50_release_ms": e2e["release_warm_ms"]["p50"], "p95_release_ms": e2e["release_warm_ms"]["p95"], "p99_release_ms": e2e["release_warm_ms"]["p99"],
    "p50_status_ms": e2e["status_warm_ms"]["p50"], "p95_status_ms": e2e["status_warm_ms"]["p95"], "p99_status_ms": e2e["status_warm_ms"]["p99"],
    "p50_check_ms": e2e["check_warm_ms"]["p50"], "p95_check_ms": e2e["check_warm_ms"]["p95"], "p99_check_ms": e2e["check_warm_ms"]["p99"],
    "contention_ops_sec": e2e["contention_ops_sec"], "conflict_rate": e2e["conflict_rate"],
    "loose_refs": e2e["loose_refs"], "git_bloat_kb": e2e["git_bloat_kb"], "fsck_clean": e2e["fsck_clean"],
    "ed25519_sign_us": round(sign_us, 3), "ed25519_verify_us": round(verify_us, 3), "fnv1a_hash_us": round(fnv_us, 5),
    "chaos_ops": chaos["total_ops"], "chaos_kills": chaos["kills"],
}
detail = {k: e2e[k] for k in e2e if k.endswith("_ms")}

R = dict(CLAIM=300.0, REL=300.0, STATUS=150.0, CHECK=150.0, COLD=400.0, OPS=10.0, BLOAT=500.0, CRYPTO=70.0)
cap = lambda x: min(x, 3.0)
terms = {
    "claim":  (0.30, cap(R["CLAIM"] / max(m["p95_claim_ms"], 1e-3))),
    "release": (0.10, cap(R["REL"] / max(m["p95_release_ms"], 1e-3))),
    "status": (0.05, cap(R["STATUS"] / max(m["p95_status_ms"], 1e-3))),
    "check":  (0.05, cap(R["CHECK"] / max(m["p95_check_ms"], 1e-3))),
    "cold":   (0.05, cap(R["COLD"] / max(m["p95_claim_cold_ms"], 1e-3))),
    "ops":    (0.25, cap(m["contention_ops_sec"] / R["OPS"])),
    "bloat":  (0.10, cap(R["BLOAT"] / max(m["git_bloat_kb"], 1))),
    "crypto": (0.05, cap(R["CRYPTO"] / max(sign_us + verify_us, 1e-3))),
}
score = round(1000 * sum(w * r for w, r in terms.values()), 1)
doc = {"gates_passed": True, "gates": gates, "metrics": m, "latency_detail_ms": detail,
       "score_terms": {k: round(v[1], 4) for k, v in terms.items()}, "composite_score": score,
       "wall_seconds": int(wall)}
json.dump(doc, open(out, "w"), indent=2)
print(f"SCORE={score} | GATES=PASS | p95_claim={m['p95_claim_ms']:.1f} | ops_s={m['contention_ops_sec']:.2f} | bloat_kb={m['git_bloat_kb']}")
PY
