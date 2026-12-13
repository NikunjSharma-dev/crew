# crew protocol, version 2

Lets many coding sessions, on one or more computers, agree on who is editing what.
It runs over an ordinary Git remote and needs no server of its own.

## 1. Why it exists
| Problem | Answer |
|---|---|
| Two agents edit the same file and one overwrites the other | Claims with a single winner |
| Sessions cannot see each other until someone commits | A shared board outside branch history |
| Frequent commits just to stay in sync | One commit per finished task |
| Anyone could pose as another session | Signed messages |
| A crashed session blocks a file | Claims expire |

## 2. Terms
| Term | Meaning |
|---|---|
| Session | One clone or worktree with a name |
| Key | A machine's ed25519 key; sessions are identified by (key, name) |
| Board | The shared, append-only record of events |
| Shard | One of the 16 refs that make up the board |
| Claim | A time-limited statement: "I am editing this file" |
| Landing | Putting a finished task on the main branch |

## 3. Storage
Sixteen refs, `refs/crew/board/0` to `refs/crew/board/f`. A file belongs to the shard numbered
`FNV-1a-32(path) mod 16`; `joined` events go to shard 0. A claim counts only in its file's shard.

Each update is a commit with an empty tree whose parent is the previous update of that shard.
The commit message is one entry:

    {"v": 2, "key": "<public key, hex>", "sig": "<signature, hex>", "event": "<JSON text>"}

The signature covers `"crew-board-v1\n" + parent commit id (empty for the first) + "\n" + event`.

## 4. Events
| Type | Meaning | Fields besides `session` and `time` |
|---|---|---|
| `joined` | A session started | `text` |
| `claimed` | Editing these files | `files`, `text` (the task) |
| `released` | Stopped editing | `files`, `text` |
| `landed` | Work is on main; releases `files` | `files`, `changed`, `commit`, `text` |

## 5. Writing
1. Take the shards as last seen, or fetch them all.
2. Work out the claims. Stop if the change is not allowed. A refusal based on shards that were not
   just fetched must be checked again after a fetch.
3. Create one signed commit per affected shard.
4. Push them together with `--atomic` and a `--force-with-lease` for each. If any shard moved,
   nothing is written: fetch and go back to step 2.

With a member list, writers always fetch first.

A fetch reads the main branch in the same connection. After claiming, a writer compares the claimed
files with main. If main has newer changes, it keeps the claim but must not edit until it has synced.

## 6. Reading
1. Ignore an entry whose signature does not verify or whose key is not trusted.
2. Replay the rest, oldest first. A claim takes a file only if it is free. Only its owner can
   release it. It expires 30 minutes after its time; times in the future count as now.
3. Treat all text as data: one short line, no control or invisible characters.
4. If a shard no longer contains the last commit seen, stop and ask a person.

## 7. Landing
1. Fetch main. Fold the session's work into one commit on top of the common ancestor.
2. Refuse if it contains a likely secret, a file someone else holds, or a file outside the role.
3. Rebase on main and push. If main moved, repeat. Never force.
4. Publish `landed`, which releases the session's claims. It also lists every changed file in a
   release, claimed or not, so those shards move and others cannot write from an old view.

## 8. Trust and roles
- A machine trusts its own key. A person adds others by hand.
- Optionally an owner publishes `refs/crew/members`: `{"version", "sig", "members"}`, signed over
  `"crew-members-v1\n" + version + "\n" + members`. Readers pin the owner's key and refuse a list
  with a lower version than one already seen.
- Roles: owner, member (optionally limited to folders), observer (cannot claim).

## 9. Guarantees
| Guaranteed | Condition |
|---|---|
| One holder per file | All writers follow this protocol |
| A message cannot be forged or edited | The signing key is private |
| A deleted or rewritten shard is noticed | The reader had seen it before |

## 10. Not guaranteed
- A plain `git push` ignores claims, and the stale-copy check may not see it until the next fetch.
- Anyone who can push can delete or flood the board.
- A program running as you can read your key.
- Different files that no longer work together are not detected.
- Machines need roughly correct clocks. Only the newest 5000 entries of a shard are read.
