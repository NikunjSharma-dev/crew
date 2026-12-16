# Test report, 13 December 2026

Mac. The tables up to "Found while testing" use a local Git remote; GitHub results follow at the end.
Nothing was tested between two physical machines.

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

## GitHub (private repository, HTTPS, clones on one Mac)
Tests and dependency audit passed on GitHub Actions, Linux and macOS.

| Action | Median | Max |
|---|---|---|
| claim, one session | 3.4 s | 3.9 s |
| claim already held | 0.1 s | 0.1 s |
| news | 1.3 s | 1.6 s |
| 4 sessions, same file (one winner) | 5.3 s | 5.4 s |
| 4 sessions, own files | 9.1 s | 14.9 s |
| 8 sessions, same file (one winner) | 5.6 s | 5.8 s |
| 8 sessions, own files | 16.7 s | 33.0 s |
| 4 sessions landing at once (claim not included) | 10.3 s | 26.1 s |

Criterion 5 fails clearly against GitHub: the local delay simulation was far too optimistic.
Each claim opens at least two connections. Ideas, not yet tried: reuse one SSH connection, push
from the last seen board before fetching, and give each session its own ref to remove queueing.

## After the speed fixes (protocol 2)
Changes: the board is split into 16 refs by file path, writers push from the last board seen before
fetching, and `land` no longer fetches `main` twice. Same machine and repository, one run.

| Against GitHub (median / max) | Before | After |
|---|---|---|
| claim, one session | 3.4 / 3.9 s | 2.2 / 2.5 s |
| 4 sessions, own files | 9.1 / 14.9 s | 2.4 / 2.6 s |
| 8 sessions, own files | 16.7 / 33.0 s | 2.9 / 3.3 s |
| 4 sessions, same file (one winner) | 5.3 / 5.4 s | 4.3 / 4.3 s |
| 8 sessions, same file (one winner) | 5.6 / 5.8 s | 4.6 / 5.0 s |
| 4 sessions landing at once | 10.3 / 26.1 s | 12.9 / 15.5 s |

Criterion 5 (under 2 s) still fails against GitHub. Landing still queues on `main`.
Not done: reusing connections over SSH (no key is set up for this account).

# Beta test, 14 and 16 December 2026

First use between two people: a second person joined a shared GitHub repository from their own
computer (and tried a cloud session). Plus two clones with separate keys against a local remote.

## Worked
| Check | Result |
|---|---|
| Other person claims all 8 files; we claim one of them | refused, with their name and task |
| Same file written as `./path` or in different letter case (macOS) | refused |
| One held and one free file in a single claim | refused |
| Claim, commit (with guard) and land of a held file | all refused |
| Claim after someone else landed | refused as stale until `crew sync` |
| `trust` without a terminal | refused (`--yes` overrides) |

## Problems
- **Without trust on both sides, both get the same file and neither was told.** Fixed: `claim` and
  `board` now warn. The agent edit hook does not show the warning yet.
- A cloud session and the same person's laptop have different keys, so each must be trusted.
- The cloud session could not join until given write access to the repository (GitHub 403).
- An agent can pass `--yes` to `trust`, so the "a person decides" check is only a speed bump.
- A plain `git push` ignores claims (known limit).
- `board` does not show when a claim expires.
- The `sync` conflict message sends you to `crew next` without naming the file.

## Speed against GitHub
| Machine | claim | board | release |
|---|---|---|---|
| Heavily loaded (load average about 390 on 8 cores) | 50 to 85 s | 20 to 25 s | 25 s |
| Normal load | 2.6 s | 1.0 s | 1.9 s |

crew starts many Git processes per command (18 for `board`), so it slows far more than a single Git
command when process start-up is slow. Under the same load `git ls-remote` took 2 to 3 s.

## Protocol 3, 16 December 2026

Local remote, one Mac. Changes are described in [PROTOCOL.md](PROTOCOL.md).

| Git processes started by crew | 0.1 | 0.2 |
|---|---|---|
| claim | 21 | 8 |
| board | 12 | 3 |
| release | 10 | 6 |

| Stress, median | 0.2 |
|---|---|
| 32 sessions, same file (one winner) | 1.1 s |
| 32 sessions, own files | 2.3 s (version 2 in the first table: 7.7 s) |
| 8 sessions, 96 attempts | 37 landed, nothing lost or doubled |
| 40 operations, 27 killed midway | no work lost, no stale lock files |

46 tests pass. Not yet tried between two people, or timed against GitHub or on a loaded machine.
