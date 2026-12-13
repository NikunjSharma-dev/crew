# Security

Please report a vulnerability privately through GitHub's "Report a vulnerability" button on the
Security tab, not in a public issue.

## Trust model
- Board entries are signed. Entries from keys you have not trusted are ignored.
- A key you trust can claim files and show text to your agents, under its own name. Trust only
  people you would let do that.
- Anyone with push access can still delete or replace the board. crew notices and stops until a
  person accepts it. A first-time clone has no history to compare with.
- A program running as you, including your agent, can read your signing key or edit the trust
  list. Signing protects against other people, not against your own machine.
- Claims are advisory. A plain `git push` or `git commit --no-verify` ignores them.
- crew does not protect secrets from an agent. The commit check is a small pattern list.
- Snapshots keep non-ignored files, including any secrets in them, in your local repository.

## What the code does about it
- Git is started with an argument list, never through a shell.
- Board text is reduced to short single lines without control or invisible characters.
- Every board field is checked; a damaged board is ignored.
- A claim expires within 30 minutes unless renewed.
- Restore refuses to overwrite files it has not backed up.

## How it is kept that way
| When | Check |
|---|---|
| Every change | tests, including forged, edited and replayed board entries |
| Every change and weekly | `cargo audit` |
| Before a release | review of changes to `fleet` and the hook; publish checksums |

## Not done yet
- Key rotation and revoking a lost key for everyone at once.
- Protected-branch support, so `land` goes through review.
- An independent audit.

On GitHub, also turn on private vulnerability reporting, secret scanning, Dependabot and branch
protection for `main`.
