# Security

Please report a vulnerability privately through GitHub's "Report a vulnerability" button on the
Security tab, not in a public issue.

## Trust model
- Claims are signed. A claim by a key you have not trusted still blocks, but none of its text is shown.
- A key you trust can show text to your agents, under its own name. Trust only people you would
  let do that.
- Anyone with push access can delete or replace claims, and crew cannot tell that from a release.
- Commands that change trust or break a claim ask at a terminal, and agent hooks refuse them.
  This stops mistakes, not a determined program running as you: it can fake a terminal, read your
  signing key or edit the trust list.
- Claims are not enforced by the server. `--no-verify` ignores them.
- crew does not protect secrets from an agent. The commit check is a small pattern list.
- Snapshots keep non-ignored files, including any secrets in them, in your local repository.

## What the code does about it
- Git is started with an argument list, never through a shell.
- Board text is reduced to short single lines without control or invisible characters.
- A damaged claim blocks rather than passing.
- A claim expires within 15 minutes unless renewed.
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
