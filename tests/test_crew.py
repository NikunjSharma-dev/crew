import json, os, subprocess, sys, tempfile, unittest

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

CREW = [os.environ.get("CREW_BIN") or os.path.join(HERE, "target", "release", "crew")]
os.environ["CREW_HOME"] = tempfile.mkdtemp(prefix="crew-home-")


class CrewTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.d = os.path.realpath(self.tmp.name)
        self.sh("git init -q -b main && git config user.name t && git config user.email t@t && git config commit.gpgsign false")
        self.write("a.txt", "one\n")
        self.write(".gitignore", "ignored.txt\n")
        self.sh("git add -A && git commit -qm first")

    def tearDown(self):
        self.tmp.cleanup()

    def sh(self, cmd):
        return subprocess.run(cmd, shell=True, cwd=self.d, check=True, capture_output=True, text=True).stdout

    def crew(self, *args, ok=True, data=None):
        p = subprocess.run([*CREW, *args], cwd=self.d, capture_output=True, text=True, input=data)
        self.assertEqual(p.returncode == 0, ok, p.stdout + p.stderr)
        return p.stdout + p.stderr

    def write(self, name, text):
        path = os.path.join(self.d, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(text)

    def read(self, name):
        with open(os.path.join(self.d, name)) as f:
            return f.read()

    def test_recovers_from_reset_hard_and_clean(self):
        self.write("a.txt", "staged\n")
        self.sh("git add a.txt")
        self.write("a.txt", "unstaged\n")
        self.write("dir/new file.txt", "new\n")
        before = self.sh("git status --porcelain")
        self.crew("snap")
        self.sh("git reset -q --hard && git clean -qfd")
        self.crew("undo")
        self.assertEqual(self.read("a.txt"), "unstaged\n")
        self.assertEqual(self.read("dir/new file.txt"), "new\n")
        self.assertEqual(self.sh("git status --porcelain"), before)

    def test_snapshot_leaves_index_alone_and_dedupes(self):
        self.write("b.txt", "b\n")
        self.crew("snap")
        self.assertIn("No change", self.crew("snap"))
        self.assertEqual(self.sh("git status --porcelain"), "?? b.txt\n")

    def test_restore_brings_back_lost_commit_and_is_reversible(self):
        self.write("a.txt", "two\n")
        self.sh("git commit -qam second")
        tip = self.sh("git rev-parse HEAD")
        self.crew("snap")
        self.sh("git reset -q --hard HEAD~1")
        out = json.loads(self.crew("rewind", "1", "--json"))
        self.assertEqual(self.sh("git rev-parse HEAD"), tip)
        self.crew("rewind", out["undo_with"])
        self.assertEqual(self.read("a.txt"), "one\n")

    def test_restore_will_not_overwrite_ignored_file(self):
        self.write("notes.txt", "old\n")
        self.crew("snap")
        self.write(".gitignore", "ignored.txt\nnotes.txt\n")
        self.write("notes.txt", "precious\n")
        self.assertIn("not backed up", self.crew("rewind", "1", ok=False))
        self.assertEqual(self.read("notes.txt"), "precious\n")

    def test_file_replaced_by_directory(self):
        self.crew("snap")
        os.remove(os.path.join(self.d, "a.txt"))
        self.write("a.txt/inner", "x\n")
        self.crew("rewind", "1")
        self.assertEqual(self.read("a.txt"), "one\n")

    def test_save_blocks_secrets_and_keeps_staging(self):
        self.write("k.txt", "AKIA" + "A" * 16 + "\n")
        self.write(".env", "X=1\n")
        out = self.crew("save", "oops", ok=False)
        self.assertIn("AWS", out)
        self.assertIn(".env", out)
        self.assertNotIn("A  ", self.sh("git status --porcelain"))

    def test_secret_scan_cannot_be_hidden_by_gitattributes(self):
        self.write(".gitattributes", "k.txt -diff\n")
        self.write("k.txt", "AKIA" + "B" * 16 + "\n")
        self.assertIn("AWS", self.crew("save", "hidden", ok=False))

    def test_check_predicts_conflict_without_touching_files(self):
        self.sh("git switch -qc other")
        self.write("a.txt", "other\n")
        self.sh("git commit -qam o && git switch -q main")
        self.write("a.txt", "main\n")
        self.sh("git commit -qam m")
        self.assertIn("a.txt", self.crew("check", "other"))
        self.assertEqual(self.sh("git status --porcelain"), "")

    def test_hook(self):
        self.write("a.txt", "dirty\n")
        event = {"tool_name": "Bash", "cwd": self.d, "tool_input": {"command": "git checkout ."}}
        self.assertEqual(self.crew("agent-hook", data=json.dumps(event)), "")
        self.sh("git checkout -q .")
        self.crew("undo")
        self.assertEqual(self.read("a.txt"), "dirty\n")

    def test_setup_is_repeatable(self):
        self.crew("setup")
        self.crew("setup")
        for name in (".claude/settings.local.json", ".codex/hooks.json", ".gemini/settings.json", ".agents/hooks.json"):
            data = json.loads(self.read(name))
            hooks = data.get("hooks") or data["crew"]
            self.assertTrue(all(len(v) == 1 for v in hooks.values()), name)
        self.assertEqual(self.read("AGENTS.md").count("crew:start"), 1)
        self.assertEqual(self.sh("git status --porcelain"), "?? AGENTS.md\n")

    def test_setup_keeps_existing_pre_commit(self):
        self.write(".git/hooks/pre-commit", "#!/bin/sh\nexit 0\n")
        self.assertIn("Kept your existing", self.crew("setup"))
        self.assertEqual(self.read(".git/hooks/pre-commit"), "#!/bin/sh\nexit 0\n")

    def test_git_commands_pass_through_unchanged(self):
        for args in (["status", "--porcelain"], ["log", "--oneline"], ["-c", "core.quotepath=off", "branch"]):
            self.assertEqual(self.crew(*args), self.sh("git " + " ".join(args)))
        self.crew("rev-parse", "--verify", "nope", ok=False)

    def test_risky_git_command_is_snapshotted_first(self):
        self.write("a.txt", "precious\n")
        self.crew("reset", "--hard", "-q")
        self.crew("undo")
        self.assertEqual(self.read("a.txt"), "precious\n")

    def test_no_command_shadows_git(self):
        help_text = self.crew("--help").split("\n\n", 1)[1]
        own = {line.split()[0] for line in help_text.splitlines() if line.strip()}
        self.assertIn("claim", own)
        gits = set(self.sh("git --list-cmds=builtins,main").split())
        self.assertEqual(own & gits, set())

    def test_check_rejects_option_like_names(self):
        self.assertIn("cannot start", self.crew("check", "--", "--output=x", ok=False))

    def test_mcp(self):
        msgs = [{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
                {"jsonrpc": "2.0", "method": "notifications/initialized"},
                {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                 "params": {"name": "status", "arguments": {"repo": self.d}}}]
        out = self.crew("mcp", data="".join(json.dumps(m) + "\n" for m in msgs))
        replies = [json.loads(l) for l in out.splitlines()]
        self.assertEqual(len(replies), 2)
        self.assertEqual(json.loads(replies[1]["result"]["content"][0]["text"])["branch"], "main")


if __name__ == "__main__":
    unittest.main()
