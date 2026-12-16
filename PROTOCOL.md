# crew protocol, version 3

Lets many coding sessions, on one or more computers, agree on who is editing what.
It runs over an ordinary Git remote and needs no server of its own.

## 1. Why it exists
| Problem | Answer |
|---|---|
| Two agents edit the same file and one overwrites the other | Claims with a single winner |
| Sessions cannot see each other until someone commits | Claims outside branch history |
| Frequent commits just to stay in sync | One commit per finished task |
| Anyone could pose as another session | Signed claims |
| A crashed session blocks a file | Claims expire |

## 2. Terms
| Term | Meaning |
|---|---|
| Session | One clone or worktree with a name |
| Key | A machine's ed25519 key; sessions are identified by (key, name) |
| Claim | A time-limited statement: "I am editing these files" |
| Board | All claim refs together |
| Landing | Putting a finished task on the main branch |

## 3. Storage
One ref per claimed file: `refs/crew/lock/<FNV-1a-64 of the path, 16 hex digits>`.
There is no history and nothing to replay. A ref exists only while its file is claimed
(or until someone replaces an expired claim).

The ref points to a commit with the empty tree and no parent. One commit may serve several refs.
Its message is:

    {"v": 3, "key": "<public key, hex>", "sig": "<signature, hex>", "event": "<JSON text>"}

The event is `{"session", "time", "until", "task", "files"}`. The signature covers
`"crew-lock-v3\n" + event`.

## 4. Reading a claim
| Case | Result |
|---|---|
| Bad signature, unreadable, time over 5 minutes ahead, or ref name matches none of `files` | Damaged: **blocks** until a person breaks it |
| `until` (capped at `time` + 15 minutes) has passed | Free |
| Signed by a key that is not trusted, no member list | **Blocks**. Its name and task are never shown |
| Signed by a key missing from the owner's member list | Free |
| Otherwise | Held by that session |

Trust therefore decides what is shown, not who is protected.

## 5. Writing
Claiming, renewing, breaking and releasing are one `git push --atomic` with a
`--force-with-lease=<ref>:<value expected>` for each file (empty: the ref must not exist).
The server picks one winner, and several files are claimed all together or not at all.

The first try uses the board as last seen. A refusal is only final after a fresh fetch.
After claiming, a writer fetches again and compares the files with main; if main has newer
changes it keeps the claim but must not edit until it has synced.

A session holds at most 20 files through `claim`. It renews claims that have under half their
time left while it is working.

## 6. Landing
1. Fetch. Fold the session's work into one commit on top of the common ancestor.
2. Refuse likely secrets and files outside the role.
3. Claim every changed file (no limit). Refuse if another session holds any of them.
4. Rebase on main, then push **main and the removal of the session's claims in one atomic push**,
   each with a lease. If main moved, repeat. If a claim of ours is gone, stop. Never force main.

The commit message ends with `Crew-Signed: <key> <session> <signature>`, over
`"crew-land-v3\n" + session + "\n" + subject`. News shows a commit's text only if a trusted key
signed it; other commits appear as a hash and file names.

## 7. Trust and roles
- A machine trusts its own key. A person may add others, to see their names and task text.
- Optionally an owner publishes `refs/crew/members`: `{"version", "sig", "members"}`, signed over
  `"crew-members-v1\n" + version + "\n" + members`. Readers pin the owner's key and refuse a list
  with a lower version than one already seen.
- Roles: owner, member (optionally limited to folders), observer (cannot claim).
- Commands that change trust, or break a claim, ask at a terminal. With an owner, only the owner
  can break a claim. Agent hooks refuse to run these commands.

## 8. Checks in Git
`crew setup` installs `pre-commit` and `pre-push` hooks that refuse files others hold.

## 9. Guarantees
| Guaranteed | Condition |
|---|---|
| One holder per file | All writers follow this protocol |
| A claim cannot be forged, edited or moved to another file | The signing key is private |

## 10. Not guaranteed
- `--no-verify`, or a clone without the hooks, ignores claims. Only the Git host can truly refuse.
- Anyone who can push can delete or replace claim refs, and crew cannot tell that from a release.
  Version 2 noticed a rewritten board; version 3 gives that up to drop the history.
- A removed claim can be put back by anyone with push access until it expires.
- A program running as you can read your key, edit the trust list or fake a terminal.
- Different files that no longer work together are not detected.
- Version 2 and version 3 do not see each other's claims.
