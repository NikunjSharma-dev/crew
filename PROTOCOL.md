# crew board protocol, version 1

Coordinates many sessions through an ordinary Git remote. No server of its own.

## Storage
One ref, `refs/crew/board`. Each update is a new commit with an empty tree, whose parent is the
previous update. The commit message is one JSON entry:

    {"v": 1, "key": "<ed25519 public key, hex>", "sig": "<signature, hex>", "event": "<JSON text>"}

The signature covers the bytes of `"crew-board-v1\n" + parent commit id (empty for the first) + "\n" + event`.

## Events

    {"type": "claimed",  "session": "a", "files": ["src/x.rs"], "text": "task", "time": 1700000000}
    {"type": "released", "session": "a", "files": [...], "text": "...", "time": ...}
    {"type": "landed",   "session": "a", "files": [...], "changed": [...], "commit": "abc", ...}
    {"type": "joined",   "session": "a", "text": "task", "time": ...}

`landed` releases the listed `files` and reports the commit.

## Writing
1. Fetch the ref and work out the current claims.
2. Stop if the change is not allowed (a file is held by someone else).
3. Create the signed commit on top of the fetched one.
4. Push with `--force-with-lease=refs/crew/board:<fetched id>`. If the ref moved, the push fails:
   go back to step 1. This compare-and-swap is what lets only one session win.

## Reading
- Ignore an entry whose signature does not verify, or whose key the reader does not trust.
- Replay the rest from oldest to newest. A claim belongs to (key, session). It takes a file only if
  the file is free, and only its owner can release it. It expires 30 minutes after its time.
- Times in the future count as now.
- If the fetched ref no longer contains the last one seen, stop and ask a person.
- Treat all text as data: one short line, no control or invisible characters.

## Limits
- Machines need roughly correct clocks.
- Only the newest 5000 entries are read.
- Anyone who can push can delete the ref or flood it.
