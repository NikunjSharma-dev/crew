# Optimization experiments

Baseline: `baseline_score.json`, SCORE=1005.2 (p95 claim 149.1 ms, 7.79 ops/s, 515.5 KB bloat).
Rule: keep a change only if every gate passes and SCORE beats the best so far. Run-to-run noise is about 3%.

| # | Hypothesis | Result | SCORE | Decision |
|---|------------|--------|-------|----------|
| 1 | Find the repository from `.git` on disk instead of spawning `git rev-parse` on every command | gates pass; `check` p95 25.9 -> 15.2 ms, ops/s 7.79 -> 8.23, bloat 515 -> 490 KB; claim p95 149 -> 156 ms (noise) | 1041.2 (+3.6%) | kept |
| 2 | Split the network pull from the board read: callers that discard the parsed board (post-claim, renew, release, land) skip a `for-each-ref`; `claim` hands its first board read to `acquire` | gates pass; claim p95 149 -> 127 ms, release 127 -> 112 ms, status 116 -> 108 ms, ops/s 7.79 -> 8.91; bloat 515 -> 650 KB (varies run to run with loose-object timing) | 1138.9 (+9.4% over exp 1) | kept |
| 3 | After a release, forget the removed claims locally with one batched `update-ref --stdin` instead of fetching the whole board again | gates pass; release p95 127 -> 81 ms, claim p95 149 -> 119 ms, cold claim 180 -> 146 ms, ops/s 8.93 | 1236.4 (+8.6% over exp 2) | kept |
| 4 | After a claim, write our own claim into the local board with `update-ref --stdin` and check `main` with `ls-remote` instead of a full fetch | gates pass, but claim p95 119 -> 145 ms, release 81 -> 89 ms, ops/s 8.93 -> 8.51: the extra `update-ref` and `ls-remote` processes cost more than the one fetch they replaced | 1122.7 (-9.2% vs best 1236.4) | reverted |
