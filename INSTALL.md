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
| `crew board` | Who is editing which files |
| `crew claim <files>` | Reserve files before editing |
| `crew sync` | Get new work from main |
| `crew land "what you did"` | One commit on main, then release your files |
| `crew news` | What other sessions did |

With the hooks installed, agents claim files automatically when they use their edit tool.

## 5. Testing with another person
Both of you need push access to the same repository.

1. Each runs `crew key` and sends the other the long code it prints. It is a public key, so it
   is safe to send.
2. Each runs this in their own clone, with the other's code, and answers `y`. Both sides must do
   it: until then you can both claim the same file. An agent may run on a different machine (a
   cloud session has its own key), so trust the key of the machine that will do the editing:

       crew trust <their-name> <their-code>

3. One claims a file (`crew claim notes.txt`). The other tries the same file and should be told
   it is busy.
4. The first changes the file and runs `crew land "test"`. The other claims it and should be
   told to `crew sync` first.

Only trust people you actually know: a trusted key can block files and send messages to your agents.

## 6. Please report
What you ran, what it printed, what you expected, how slow it felt, and your OS and agent.

## Limits
- A plain `git push` ignores claims.
- `land` pushes straight to main, so it fails on a protected branch.
- agy and other sandboxed agents may ask for approval before running crew commands.
- Claiming a new file takes about 2 to 3 seconds with GitHub.

## Removing it
    cargo uninstall git-crew
In each project, delete the crew section of `AGENTS.md`, the crew entries in the agent's hook
file (`.claude/settings.local.json`, `.agents/hooks.json`, ...) and `.git/hooks/pre-commit` if it
says `crew-guard`.
