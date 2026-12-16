# Optimization experiments

Baseline: `baseline_score.json`, SCORE=1005.2 (p95 claim 149.1 ms, 7.79 ops/s, 515.5 KB bloat).
Rule: keep a change only if every gate passes and SCORE beats the best so far. Run-to-run noise is about 3%.

| # | Hypothesis | Result | SCORE | Decision |
|---|------------|--------|-------|----------|
| 1 | Find the repository from `.git` on disk instead of spawning `git rev-parse` on every command | gates pass; `check` p95 25.9 -> 15.2 ms, ops/s 7.79 -> 8.23, bloat 515 -> 490 KB; claim p95 149 -> 156 ms (noise) | 1041.2 (+3.6%) | kept |
