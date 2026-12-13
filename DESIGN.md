# Design and research: safe Git for AI coding

Draft, 13 December 2026.

## 1. Goal

Let a developer use coding agents on a real project without the agent reading secret keys or
destroying uncommitted work, while the deployed app keeps working as before. Git stays Git.

## 2. Principles

1. **Git-compatible.** No new repository format. Removing the tool leaves a normal repo.
2. **Never in the agent's reach.** A secret the agent's processes can read is not protected.
3. **No app code changes.** Apps read environment variables as they do today.
4. **The open format is the product.** Other tools should be able to read and write it.
5. **Small core, plugins outside.**
6. **State the limits.** Every protection documents what it does not cover.

## 3. Research

### 3.1 Git pain points
GitButler's survey of 1,253 developers (self-selected waiting list, seen through a secondary summary):
branch and commit management 30%, complexity 20%, merge conflicts 13%.
https://daily.dev/posts/the-git-zeitgeist-udmw0ggkb

Agents have overwritten uncommitted work:
https://github.com/robertvanstedum/personal-ai-agents/issues/363

### 3.2 Secrets and agents

| Tool | What it does | Source |
|---|---|---|
| Phantom | Placeholders, local proxy, OS keychain, MCP, pre-commit check, output scrubbing, Vercel/Railway sync, cloud/team vault. MIT, about 20 stars, updated 12 Dec 2026 | https://github.com/ashlrai/phantom-secrets |
| Claude Code sandbox | Denies reads of credential files and variables. A mask mode is listed in the settings reference; how it works was not confirmed. Docs say sandboxing is not a security boundary | https://code.claude.com/docs/en/sandbox-setup |
| dotenvx | Encrypts `.env` at rest. With the key on the same machine, it does not stop an agent | https://github.com/dotenvx/dotenvx |

Phantom's own test reports 0 of 450 scripted attacks exposing a managed key, against 210 of 450
for a plain `.env`. It is self-run, on one machine, without external audit.

### 3.3 Snapshots and undo
Jujutsu, Sapling and GitButler improve Git itself. git_flash, gitnado, agent-undo and
claude-code-checkpointing-hook already take agent checkpoints.

### 3.4 Conclusion
No single feature here is new. In particular, Phantom already covers most of the secrets plan.
Possible openings, to be confirmed by trying Phantom first:

- a small **open manifest format** that any vault, proxy or CI tool can implement
- the proxy and vault running as a **separate OS user**, so same-user processes cannot read them
  (Phantom lists same-user processes as part of its remaining threat model)
- **database credentials** (short-lived development credentials instead of HTTP injection)
- **one tool** for both lost work and leaked keys

## 4. Threat model

| Protect against | Not protected |
|---|---|
| Agent reading `.env`, environment or logs | Agent *using* a key through the proxy on an allowed host |
| Key committed to Git | Key already in history (must be rotated) |
| Prompt injection sending a key to another host | Malware with administrator rights |
| Accidental loss of uncommitted work | Ignored files and very large files |
| | An agent holding your hosting account login, which may change or expose production |

## 5. Architecture

Like Git, plumbing below and everyday commands above.

    Porcelain    init, status, save, undo, check, run, sync
    ------------------------------------------------------------
    Plumbing     manifest   snapshot   scan   resolve   proxy
    ------------------------------------------------------------
    Plugins      vault        route          target       rules
                 keychain     openai         vercel       secret
                 1password    anthropic      gh-actions   patterns
                 encrypted    stripe         railway

### 5.1 Manifest: `secrets.toml` (committed, never holds values)

    version = 1

    [secret.OPENAI_API_KEY]
    mode = "proxy"                  # proxy | env | dev-only
    host = "api.openai.com"
    header = "Authorization: Bearer {value}"
    required_in = ["development", "production"]

    [secret.DATABASE_URL]
    mode = "dev-only"
    required_in = ["development", "production"]

A repository file must not be able to redirect a key on its own, because an agent can edit it.
New or changed hosts need approval from the user, outside the agent's session, and the approval
is stored outside the repository.

### 5.2 Local run

    agent -> app (holds fake value) -> local proxy (separate user) -> api.openai.com (real value)

The proxy matches the exact host, injects only the declared header, refuses redirects to other
hosts and never logs values.

### 5.3 Deployment

The proxy is not used in production. `sync` pushes values from the vault to the platform's
secret store, run by a person with an approval prompt. CI only checks names against the manifest.

### 5.4 Git integration

- `pre-commit` and `pre-push`: block known values and secret patterns
- CI: scan the pull request, fail on undeclared secrets
- `refs/crew/`: local snapshots, never pushed
- Git subcommand: a `git-<name>` executable on PATH makes `git <name> status` work

### 5.5 Agent integration

CLI with `--json`, an MCP server that returns names and status only, and hooks. No command an
agent can call returns a secret value.

## 6. Plugin contract

A plugin is an executable that reads one JSON request on stdin and writes one JSON reply, so it
can be written in any language. Plugins see secrets, so they are installed only by the user,
never loaded from a repository.

| Kind | Operations |
|---|---|
| vault | get, set, list |
| route | describe host and header |
| target | diff names, push |
| rules | scan text |

## 7. Repository layout

    spec/          manifest and plugin formats
    core/          snapshot, scan, manifest
    proxy/
    plugins/
    integrations/  claude-code, git hooks, CI
    tests/         includes a leak test that plays a hostile agent
    docs/          threat model, contributing
    LICENSE        MIT or Apache-2.0
    SECURITY.md    how to report a vulnerability privately

## 8. Roadmap

| Stage | Deliverable | Done when |
|---|---|---|
| 0 | Try Phantom on one real project, list what it misses | Gap list written; decide build or contribute |
| 1 | Manifest spec, scanner, Git hooks, CI check | A planted key cannot be committed by accident |
| 2 | Vault and proxy as a separate user | Leak test passes |
| 3 | Deploy sync with approval | Test app deploys from the manifest |
| 4 | Plugin contract, documentation, release | An outside plugin works |

Already built: snapshots, undo, status, basic secret check on `save`, conflict prediction,
Claude Code hook, MCP server (10 tests passing on macOS; not yet tried in a live Claude session).

Language: Python for stage 1. For the proxy, a single compiled binary (Go or Rust) is easier to
install and to run as another user.

## 9. Name

The name is **crew** (package `git-crew`), chosen on 13 December 2026. The short word is taken on
crates.io, npm and PyPI, so packages use `git-crew`, which showed as free on all three.

## 10. Open questions

1. Build, or contribute the gaps to Phantom?
2. Which deployment platform first?
3. Is a separate OS user acceptable during setup? It needs an administrator password.

## 11. New focus: many agents, many machines (supersedes the priority in sections 1 and 8)

Secrets move to a later, optional part. The main goal is that several agent sessions on several
computers can work on one repository without collisions or a flood of small commits.

### 11.1 Protocol

Ordinary Git remote, no new server. State lives in hidden refs, outside branch history.

| Ref | Holds |
|---|---|
| `refs/<tool>/wip/<machine>/<session>` | latest uncommitted work, replaced on each update |
| `refs/<tool>/claims/<hash of path>` | who is working on a file, with an expiry time |
| `refs/heads/main` | one commit per finished task |

1. **Start:** a session gets its own worktree and publishes its identity and task.
2. **Claim:** before the first edit of a file, create its claim ref only if it does not exist
   (`git push --force-with-lease=<ref>:`). The server lets exactly one session win.
3. **Share:** after edits, push a snapshot to the session's `wip` ref. No branch commit.
4. **Warn:** run `git merge-tree` against other sessions' snapshots and tell the agent about overlaps.
5. **Land:** when the task is done and tests pass, squash into one commit, rebase on `main` and push.
   If `main` moved, repeat.
6. **Release:** delete claims. Expired claims of a dead session can be taken over, again by
   compare-and-swap.

**As built:** claims and updates live together in one ref, `refs/crew/board`, updated by
compare-and-swap, instead of one ref per file. Shared work-in-progress snapshots (step 3) and
overlap warnings (step 4) are not built yet.

### 11.2 Tested
On a local bare repository: the second claim on a file was refused; a conflict between two
uncommitted edits was detected with `merge-tree`; `main` gained no commits.
Not tested: GitHub or another hosted server, expiry, takeover, many sessions, network failure.

### 11.3 Limits
- Claims are advisory. A plain `git push` ignores them.
- `merge-tree` finds text conflicts, not logic conflicts (a renamed function still used elsewhere).
- Offline sessions cannot claim.
- Shared snapshots upload uncommitted files to the remote. This needs the secret scan first,
  and it changes the earlier rule that snapshots stay local.
- Frequent pushes may hit hosting rate limits; updates should be batched.

### 11.4 Related work
Git worktrees and Claude Code agent teams handle sessions on one machine. A search also listed
agent-sync (Git-backed cross-machine claims), but its repository returned "not found" when checked.
Agent Mail, Beads, jj and GitButler still need to be compared.

### 11.5 Build order
1. `start`, `claim`, `land` (one commit per task)
2. Shared snapshots and overlap warnings
3. Claude Code hooks so claiming is automatic
4. Test with 4 sessions on 2 machines against GitHub
