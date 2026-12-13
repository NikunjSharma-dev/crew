#!/usr/bin/env python3
"""Stress crew against a local remote. Run: python3 tests/stress.py [contention workload delay chaos growth]"""
import json, os, random, signal, statistics, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CREW = os.environ.get("CREW_BIN") or os.path.join(ROOT, "target", "release", "crew")


class World:
    def __init__(self, sessions, delay=0.0, files=40):
        self.tmp = tempfile.TemporaryDirectory()
        self.d = os.path.realpath(self.tmp.name)
        self.env = {**os.environ, "CREW_HOME": self.d + "/home", "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
                    "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t",
                    "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "protocol.ext.allow", "GIT_CONFIG_VALUE_0": "always"}
        self.sh(self.d, "git", "init", "-q", "--bare", "-b", "main", "hub.git")
        self.sh(self.d, "git", "clone", "-q", "hub.git", "seed")
        for i in range(files):
            open(f"{self.d}/seed/f{i}.txt", "w").write("base\n" * 3)
        self.sh(self.d + "/seed", "git", "add", "-A")
        self.sh(self.d + "/seed", "git", "commit", "-qm", "base")
        self.sh(self.d + "/seed", "git", "push", "-q", "origin", "HEAD:main")
        self.names = [f"s{i}" for i in range(sessions)]
        for n in self.names:
            self.sh(self.d, "git", "clone", "-q", "hub.git", n)
            self.crew(n, "join", n, check=True)
        if delay:  # every connection to the remote waits first
            script = f"{self.d}/slow.sh"
            open(script, "w").write(f'#!/bin/sh\nsleep {delay}\nexec git "$1" {self.d}/hub.git\n')
            os.chmod(script, 0o755)
            for n in self.names:
                self.sh(f"{self.d}/{n}", "git", "remote", "set-url", "origin", f"ext::{script} %s")

    def sh(self, cwd, *cmd):
        return subprocess.run(cmd, cwd=cwd, env=self.env, check=True, capture_output=True, text=True).stdout

    def crew(self, name, *args, check=False):
        start = time.perf_counter()
        p = subprocess.run([CREW, *args], cwd=f"{self.d}/{name}", env=self.env, capture_output=True, text=True, timeout=600)
        p.seconds = time.perf_counter() - start
        if check and p.returncode:
            raise RuntimeError(p.stderr)
        return p

    def claims(self, name="s0"):
        return json.loads(self.crew(name, "board", "--json", check=True).stdout)["claims"]

    def together(self, argsets):
        with ThreadPoolExecutor(len(argsets)) as pool:
            return list(pool.map(lambda a: self.crew(*a), argsets))


def spread(values):
    v = sorted(values)
    return f"median {statistics.median(v):.2f}s  p95 {v[int(len(v) * .95) - 1]:.2f}s  max {v[-1]:.2f}s"


def kinds(results):
    out = {}
    for p in results:
        k = "ok" if p.returncode == 0 else "busy" if "busy:" in p.stderr else p.stderr.strip()[:90]
        out[k] = out.get(k, 0) + 1
    return out


def contention():
    for n in (8, 16, 32):
        w = World(n)
        same = w.together([(s, "claim", "f0.txt") for s in w.names])
        print(f"  {n:>2} sessions, same file:       {kinds(same)}  {spread([p.seconds for p in same])}")
        assert sum(p.returncode == 0 for p in same) <= 1, "TWO HOLDERS"
        for s in w.names:
            w.crew(s, "release")
        each = w.together([(s, "claim", f"f{i}.txt") for i, s in enumerate(w.names)])
        print(f"  {n:>2} sessions, different files: {kinds(each)}  {spread([p.seconds for p in each])}")
        held = w.claims()
        ok = sum(p.returncode == 0 for p in each)
        assert len(held) == ok, f"board has {len(held)} claims, {ok} were reported"


def workload(sessions=8, tasks=12, delay=0.0, pool=10):
    w = World(sessions, delay, files=pool)
    landed, stats, times = [], {"busy": 0, "claim failed": 0, "land retried": 0, "land gave up": 0}, []

    def agent(name):
        rng = random.Random(name)
        for t in range(tasks):
            files = rng.sample([f"f{i}.txt" for i in range(pool)], rng.choice((1, 1, 2)))
            c = w.crew(name, "claim", *files)
            times.append(c.seconds)
            if c.returncode and "stale:" not in c.stderr:  # stale: the claim is ours, sync below
                stats["busy" if "busy:" in c.stderr else "claim failed"] += 1
                time.sleep(rng.random() * .3)
                continue
            w.crew(name, "sync")
            marker = f"{name}-{t}"
            for f in files:
                with open(f"{w.d}/{name}/{f}", "a") as h:
                    h.write(marker + "\n")
            for attempt in range(5):
                r = w.crew(name, "land", marker)
                if r.returncode == 0:
                    landed.append((marker, files))
                    break
                stats["land retried"] += 1
                last = r.stderr.strip()[:120]
                time.sleep(rng.random())
            else:
                stats["land gave up"] += 1
                print("    gave up:", last)
                assert all(marker in open(f"{w.d}/{name}/{f}").read() + w.sh(f"{w.d}/{name}", "git", "log", "-p", "-3") for f in files), "WORK LOST"
                break

    start = time.perf_counter()
    with ThreadPoolExecutor(sessions) as ex:
        list(ex.map(agent, w.names))
    took = time.perf_counter() - start
    hub = f"{w.d}/hub.git"
    subjects = w.sh(hub, "git", "log", "--format=%s", "main").split()
    content = {f"f{i}.txt": w.sh(hub, "git", "show", f"main:f{i}.txt").split() for i in range(pool)}
    missing = [(m, f) for m, fs in landed for f in fs if content[f].count(m) != 1]
    duplicated = [m for m, _ in landed if subjects.count(m) != 1]
    print(f"  {sessions} sessions, {sessions * tasks} attempts, delay {delay}s: {len(landed)} landed in {took:.0f}s; {stats}")
    print(f"  claim time: {spread(times)}")
    print(f"  lines lost or duplicated: {len(missing)}   commits missing or doubled: {len(duplicated)}")
    assert not missing and not duplicated


def delay():
    workload(sessions=8, tasks=5, delay=0.2, pool=12)


def chaos(rounds=40):
    w = World(6)
    rng = random.Random(1)
    for i, s in enumerate(w.names):
        with open(f"{w.d}/{s}/f{i}.txt", "a") as h:
            h.write(f"unsaved-{s}\n")
    killed = 0
    for r in range(rounds):
        i = rng.randrange(6)
        args = rng.choice((["claim", f"f{i}.txt"], ["release"], ["snap"], ["news"], ["land", f"r{r}"]))
        if args[0] == "land":
            with open(f"{w.d}/s{i}/f{i}.txt", "a") as h:
                h.write(f"r{r}\n")
        p = subprocess.Popen([CREW, *args], cwd=f"{w.d}/s{i}", env=w.env, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL, start_new_session=True)
        time.sleep(rng.random() * .25)
        if p.poll() is None:
            os.killpg(p.pid, signal.SIGKILL)  # crew and the git it started
            killed += 1
        p.wait()
    locks, broken, lost = [], [], []
    for i, s in enumerate(w.names):
        repo = f"{w.d}/{s}"
        for base, _, names in os.walk(repo + "/.git"):
            locks += [os.path.join(base, n)[len(w.d):] for n in names if n.endswith(".lock")]
        if w.crew(s, "next").returncode:
            broken.append(s)
        everywhere = open(f"{repo}/f{i}.txt").read() + w.sh(repo, "git", "log", "--all", "-p")
        if f"unsaved-{s}" not in everywhere:
            lost.append(s)
    w.sh(w.d + "/hub.git", "git", "fsck")
    print(f"  {rounds} operations, {killed} killed mid-way: lost work {len(lost)}, unreadable repos {len(broken)}, "
          f"stale lock files {len(locks)} {locks[:3]}")
    after = w.crew("s0", "claim", "f30.txt")
    print(f"  board still usable afterwards: {after.returncode == 0} {after.stderr.strip()[:100]}")


def growth():
    w = World(2)
    size = 2  # the two joins
    for target in (50, 250, 1000, 2000):
        while size < target:
            w.crew("s0", "claim", "f0.txt", check=True)
            w.crew("s0", "release", check=True)
            size += 2
        claim = w.crew("s1", "claim", "f1.txt", check=True).seconds
        board = w.crew("s1", "board", check=True).seconds
        w.crew("s1", "release", check=True)
        size += 2
        print(f"  {size:>5} entries: claim {claim:.2f}s, board {board:.2f}s", flush=True)


if __name__ == "__main__":
    for name in sys.argv[1:] or ["contention", "workload", "delay", "chaos", "growth"]:
        print(f"== {name}", flush=True)
        try:
            globals()[name]()
        except AssertionError as e:
            print("  FAILED:", e)
