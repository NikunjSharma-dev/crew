# Test report, 13 December 2026

Mac, local Git remote. Nothing was tested against GitHub or between two physical machines.

## Pass criteria from PLAN.md
| # | Criterion | Result |
|---|---|---|
| 1 | Never two holders | pass, up to 32 sessions |
| 2 | Landed work on main exactly once | pass, 8 sessions, 37 of 96 attempts landed, the rest were refused as busy |
| 3 | No uncommitted work lost | pass, 29 processes killed mid-operation; one stale `index.lock` left |
| 4 | Forged, edited, replayed, out-of-role messages | pass in tests |
| 5 | Claim under 2 s, 8 sessions, 200 ms delay | **fail**: median 1.34 s, p95 4.36 s, max 5.42 s |
| 6 | No slowdown to 2000 entries | partly: 0.27 s at 50, 0.42 s at 1000; 2000 not measured |
| 7 | Two real agent sessions | pass with Claude Code and Antigravity (planned: two Claude) |

## Contention, different files claimed at the same moment
| Sessions | Median | Max |
|---|---|---|
| 8 | 1.1 s | 2.0 s |
| 16 | 2.7 s | 5.7 s |
| 32 | 7.7 s | 13.9 s |

All sessions share one ref, so simultaneous writes queue.

## Found while testing
- A session can claim and edit a file from an out-of-date copy; the conflict appears only at landing.
- Headless Antigravity needs `command(crew)` allowed, or it cannot run crew.
- Antigravity hung on a user-level MCP server that was marked disabled; a clean profile worked.
- A process killed during a Git write can leave `.git/index.lock`, as with plain Git.
- The network delay test adds one wait per connection, so real HTTPS will likely be slower.

Reproduce: `python3 tests/stress.py`
