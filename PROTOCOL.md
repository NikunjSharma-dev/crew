# crew board protocol, version 2

Coordinates many sessions through an ordinary Git remote. No server of its own.

## Storage
Sixteen refs, `refs/crew/board/0` to `refs/crew/board/f`. A file belongs to the ref numbered
`FNV-1a-32(path) mod 16`; `joined` events go to ref 0. A claim counts only in its file's own ref.
Each update is a new commit with an empty tree, whose parent is the previous update of that ref. The commit message is one JSON entry:

    {"v": 2, "key": "<ed25519 public key, hex>", "sig": "<signature, hex>", "event": "<JSON text>"}

The signature covers the bytes of `"crew-board-v1\n" + parent commit id (empty for the first) + "\n" + event`.

## Events

    {"type": "claimed",  "session": "a", "files": ["src/x.rs"], "text": "task", "time": 1700000000}
    {"type": "released", "session": "a", "files": [...], "text": "...", "time": ...}
    {"type": "landed",   "session": "a", "files": [...], "changed": [...], "commit": "abc", ...}
    {"type": "joined",   "session": "a", "text": "task", "time": ...}

`landed` releases the listed `files` and reports the commit.

## Writing
1. Take the refs as last seen, or fetch them all.
2. Work out the current claims and stop if the change is not allowed. A refusal based on refs
   that were not just fetched must be checked again after a fetch.
3. Create one signed commit per affected ref.
4. Push them together with `--atomic` and a `--force-with-lease` for each. If any ref moved,
   nothing is written: fetch and go back to step 2. This lets only one session win.

With a member list, writers always fetch first.

## Reading
- Ignore an entry whose signature does not verify, or whose key the reader does not trust.
- Replay the rest from oldest to newest. A claim belongs to (key, session). It takes a file only if
  the file is free, and only its owner can release it. It expires 30 minutes after its time.
- Times in the future count as now.
- If a fetched ref no longer contains the last one seen, stop and ask a person.
- Treat all text as data: one short line, no control or invisible characters.

## Limits
- Machines need roughly correct clocks.
- Only the newest 5000 entries of each ref are read.
- Anyone who can push can delete a ref or flood it.
