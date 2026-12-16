# Installing and testing crew

crew lets several AI coding agents (Claude Code, agy, Codex, Gemini CLI) work on one Git
repository without overwriting each other. It is an early version: try it on a project you can
afford to redo.

## 1. What you need
- macOS or Linux. Windows has not been tried.
- Git 2.38 or newer: `git --version`
- A recent Rust: install from https://rustup.rs, then run `rustup update`

## 2. Install
Get the source, open a terminal in the `crew` folder and run:

    cargo install --path . --locked

Then open a new terminal and check it:

    crew --version

If `crew` is not found, add `~/.cargo/bin` to your PATH. To also type `git crew`:

    cp ~/.cargo/bin/crew ~/.cargo/bin/git-crew

## 3. Set up a project
The project must be a Git repository with a remote (GitHub or similar) that you can push to.

    cd your-project
    crew setup claude        # or: agy, codex, gemini (list several if you like)
    git add AGENTS.md
    git commit -m "add crew instructions"
    git push

Give each agent its own clone, and in each clone run:

    crew setup claude
    crew join alice          # a different name per clone

Then start the agent from inside that clone.

## 4. Commands
| Command | What it does |
|---|---|
| `crew next` | Where you are and what to do |
| `crew board` | Who is editing which files, and for how long |
| `crew claim <files>` | Reserve files before editing |
| `crew sync` | Get new work from main |
| `crew land "what you did"` | One commit on main, then release your files |
| `crew news` | What other sessions did |
| `crew break <files>` | Remove a stuck claim (a person only) |

With the hooks installed, agents claim files automatically when they use their edit tool.

## 5. Testing with another person
Both of you need push access to the same repository and the same crew version.

1. Each runs `crew join <name>` in their own clone. No keys need to be exchanged.
2. One claims a file (`crew claim notes.txt`). The other tries the same file and should be told
   it is busy.
3. The first changes the file and runs `crew land "test"`. The other claims it and should be
   told to `crew sync` first.

To see names and task text instead of `untrusted key ...`, each runs `crew key`, sends the other
the code, and runs `crew trust <their-name> <their-code>` in a terminal. Only trust people you
know: their text is shown to your agents.

## 6. Please report
What you ran, what it printed, what you expected, how slow it felt, and your OS and agent.

## Limits
- `--no-verify`, or a clone without `crew setup`, ignores claims.
- `land` pushes straight to main, so it fails on a protected branch.
- agy and other sandboxed agents may ask for approval before running crew commands.

## Removing it
    cargo uninstall git-crew
In each project, delete the crew section of `AGENTS.md`, the crew entries in the agent's hook
file (`.claude/settings.local.json`, `.agents/hooks.json`, ...) and `.git/hooks/pre-commit` and
`pre-push` if they say `crew-guard`.
