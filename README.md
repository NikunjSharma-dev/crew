# crew

**Many agents, one repo, clean history.** crew is a layer over Git for running several coding
agents at once. It works in existing repositories and needs only Git 2.38+.

- Sessions claim files, so they do not overwrite each other, even on different computers.
- Each finished task becomes one commit, and the other sessions are told.
- Uncommitted work is snapshotted and can be restored.

Status: early (0.2, protocol 3). Not yet published. Everyone on a repository needs the same protocol\nversion: 0.1 and 0.2 do not see each other's claims.

## Install

    cargo install --path .

For `git crew`, also put the program on PATH as `git-crew`.

## Quick start

With two clones of a repository that shares a remote:

    crew join alice                    # in the first clone
    crew claim app.py

    crew join bob                      # in the second clone
    crew claim app.py                  # refused: held by alice
    crew wait app.py                   # returns when alice is done

    crew land "add login"              # back in the first clone

## Commands

    crew next              where you are and what to do next
    crew snap [reason]     back up all uncommitted work, including new files
    crew snaps             list snapshots
    crew changes [n] [-p]  what changed since a snapshot
    crew undo              go back to the latest snapshot that differs from now
    crew rewind <n>        go back to snapshot n from `crew snaps`
    crew save "message"    stage all and commit, refusing likely secrets
    crew check <branch>    would merging this branch conflict?
    crew tidy --keep 200   drop old snapshots

Add `--json` to any of these for scripts and agents.

## Git commands

Every other command is passed to Git unchanged, so `crew push`, `crew log` and `crew rebase -i` work.
Commands that can discard work (`reset`, `checkout`, `clean`, `rebase` and similar) are snapshotted first.

## Coding agents

In a repository, run `crew setup` (or `crew setup claude`). It adds:

| Tool | What you get | Tested |
|---|---|---|
| Any tool or person | pre-commit guard for claims and secrets | yes, with Git |
| Agents that read `AGENTS.md` | instructions for using crew | no |
| Claude Code | hooks and MCP tools | with sample events, not a live session |
| Codex CLI | hooks and MCP tools | with sample events; not installed here |
| Gemini CLI | hooks and MCP tools | with sample events; not installed here |

Hooks claim files before an agent edits them and snapshot before it runs tools. `git commit
--no-verify` skips the guard.

## Many sessions, many machines

Each session needs its own clone or worktree, with a shared remote.

    crew join laptop-a        register this worktree
    crew claim src/app.py     reserve files before editing
    crew board                who is editing what
    crew news                 what others did since you last looked
    crew wait src/app.py      block until the file is free
    crew sync                 get new work from main
    crew land "message"       one commit on main, then notify everyone

With `crew setup` and `crew join`, the hook claims files before Claude edits them, refuses
edits to files another session holds, and passes other sessions' updates to Claude. A busy session
gets them at its next tool call (at most every 15 seconds) or prompt. An idle one is not woken
unless it has `crew wait` running in the background.

`land` pushes directly to the main branch, so it will not work where `main` requires pull requests.
Run your tests before landing.

| Limit | Value |
|---|---|
| A claim lasts | 15 minutes, renewed while the session is working |
| Files one session may claim | 20 |
| Removing another session's claim | `crew break <files>`, a person only; with an owner, only the owner |

## How it works

A snapshot is an ordinary Git commit stored under `refs/crew/`, built with a temporary index, so
your branch, history and staging area are not touched. Restoring first snapshots the current state,
and prints the command that reverses it.

## Limits

- Ignored files (such as `.env`) and untracked files over 50 MB are not backed up.
- The hook protects the repository the tool call starts in. `cd /other && git reset --hard` is not covered.
- Contents of submodules are not backed up.
- Restore is refused during a merge or rebase.
- `undo` picks the latest differing snapshot. After damage followed by more work, use `crew snaps` and `rewind`.
- Snapshots are local. Do not use `git push --mirror`, which would upload them, including untracked files.
- The secret check in `save` is a small pattern list, not a full scanner.
- Tested on macOS and, in CI, Linux. Results are in [TEST_REPORT.md](TEST_REPORT.md).

## Keys and trust

Claims protect you without any setup: a claim by a key you do not know still blocks, and shows
only as `untrusted key 1234abcd`. To see the other person's session name and task text, a person
runs `crew key` on their machine and, on yours:

    crew trust laptop <their public key>

`crew who` lists trusted and unknown keys. See [PROTOCOL.md](PROTOCOL.md).

## Tests

    cargo test --release && cargo build --release
    python3 -m unittest discover -s tests

See [CONTRIBUTING.md](CONTRIBUTING.md). MIT licensed.
