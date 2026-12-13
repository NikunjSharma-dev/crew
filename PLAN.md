# Prototype plan

## Question to answer
Can several coding agents work on one repository, from one or more machines, without overwriting
each other and with one commit per task?

## Scope
In: snapshots, claims, signed board, roles with folder limits, landing, Claude Code hook.
Out: secret hiding, pull requests, sharing unfinished work, Windows.

## Pass criteria
| # | Criterion |
|---|---|
| 1 | A file never has two holders, even with 32 sessions claiming at once |
| 2 | Every task reported as landed is on `main`, exactly once |
| 3 | No uncommitted work is lost when a session is refused or a land fails |
| 4 | Forged, edited, replayed or out-of-role messages have no effect |
| 5 | Claiming stays under 2 s with 8 sessions and 200 ms of network delay |
| 6 | Claiming does not slow down noticeably as the board grows to 2000 entries |
| 7 | Two real Claude Code sessions respect each other's claims |

## Then
Decide whether to publish. Test against GitHub before any announcement.
