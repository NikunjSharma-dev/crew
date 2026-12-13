# What is wrong with Git, and what to build

Researched 13 December 2026 by web search. Much of the evidence is blogs and single bug reports, not controlled studies.

## Pain points
- GitButler's survey of 1,253 developers (self-selected waiting list): branch and commit management 30%,
  complexity and usability 20%, merge conflicts 13%.
- Coding agents have overwritten uncommitted work. Reported cases include a `git checkout HEAD -- .`
  run in the wrong directory
  (https://github.com/robertvanstedum/personal-ai-agents/issues/363) and others collected at
  https://thelgtm.dev/claude-codes-latest-data-loss-report-is-why-agent-git-needs-seatbelts-not-vibes/
- Claude Code's auto mode reportedly blocks some destructive Git commands since 2.1.183. That does not
  back anything up.

## What already exists
| Tool | Strength | Gap |
|---|---|---|
| Jujutsu (jj) | Operation-log undo, working copy is a commit, conflicts can be committed | New model and commands to learn |
| Sapling | Friendly, stacked review, large repos | Best features need Meta's server stack |
| GitButler | Several branches at once, operations log | CLI still changing |
| agent-undo, agent-rollback, walkback | Checkpoints for agents, MCP | Small, young projects |

Comparisons: https://docs.jj-vcs.dev/latest/sapling-comparison/ ,
https://repowise.dev/blog/comparisons/git-alternatives-for-ai-agents ,
https://github.com/KartikeySepta/agent-undo

## Decision
Do not write a new version control system. jj already does that well, and agent checkpoint tools
already exist, so crew is not a new idea. What it offers is a small, readable combination that needs
no new habits: automatic snapshots (files, staging area and branch tip), a plain-language next step,
a secret check on commit and conflict prediction.

If you want a mature tool today, try jj.

## Possible next steps
1. Package for `pipx` so others can install it.
2. Cover `cd` and `git -C` targets in the hook.
3. Automatic pruning.
4. Test on Linux and Windows.
