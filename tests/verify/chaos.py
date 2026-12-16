#!/usr/bin/env python3
"""Multi-agent concurrency + SIGKILL chaos verifier for crew."""
import argparse
import json
import os
import random
import signal
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
CREW = os.environ.get("CREW_BIN") or os.path.join(ROOT, "target", "release", "crew")


def make_env(crew_home):
    return {
        **os.environ,
        "CREW_HOME": crew_home,
        "GIT_AUTHOR_NAME": "t",
        "GIT_AUTHOR_EMAIL": "t@t",
        "GIT_COMMITTER_NAME": "t",
        "GIT_COMMITTER_EMAIL": "t@t",
    }


def sh(cwd, env, *cmd, check=True):
    return subprocess.run(
        cmd, cwd=cwd, env=env, check=check, capture_output=True, text=True, timeout=120
    )


def log_event(fd, payload):
    os.write(fd, (json.dumps(payload, separators=(",", ":")) + "\n").encode("utf-8"))


def run_agent_loop(args):
    env = make_env(args.crew_home)
    rng = random.Random(args.seed)
    all_files = [f"f{i}.txt" for i in range(args.files_count)]
    repo_dir = os.path.join(args.workdir, args.agent_name)
    fd = os.open(args.log_path, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o644)
    try:
        while time.time() < args.deadline:
            k = rng.randint(1, min(3, len(all_files)))
            chosen = rng.sample(all_files, k)
            time.sleep(rng.uniform(0.0, 0.08))
            if time.time() >= args.deadline:
                break

            c_proc = subprocess.Popen(
                [CREW, "claim", *chosen],
                cwd=repo_dir,
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                start_new_session=True,
            )
            c_out, c_err = c_proc.communicate()
            t_now = time.time()

            if c_proc.returncode == 0:
                for f in chosen:
                    log_event(
                        fd,
                        {
                            "agent": args.agent_name,
                            "gen": args.gen,
                            "file": f,
                            "event": "ok",
                            "t": t_now,
                        },
                    )
                time.sleep(rng.uniform(0.25, 0.6))
                t_rel_start = time.time()
                for f in chosen:
                    log_event(
                        fd,
                        {
                            "agent": args.agent_name,
                            "gen": args.gen,
                            "file": f,
                            "event": "release_start",
                            "t": t_rel_start,
                        },
                    )
                r_proc = subprocess.Popen(
                    [CREW, "release"],
                    cwd=repo_dir,
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                    start_new_session=True,
                )
                r_out, r_err = r_proc.communicate()
                if r_proc.returncode == 0:
                    log_event(
                        fd,
                        {
                            "agent": args.agent_name,
                            "gen": args.gen,
                            "event": "released",
                            "t": time.time(),
                        },
                    )
                elif r_proc.returncode == -signal.SIGKILL:
                    log_event(
                        fd,
                        {
                            "agent": args.agent_name,
                            "gen": args.gen,
                            "event": "release_killed",
                            "t": time.time(),
                        },
                    )
                else:
                    log_event(
                        fd,
                        {
                            "agent": args.agent_name,
                            "gen": args.gen,
                            "event": "release_err",
                            "t": time.time(),
                            "rc": r_proc.returncode,
                            "err": (r_err or r_out or "")[:200],
                        },
                    )
            elif c_proc.returncode == -signal.SIGKILL:
                log_event(
                    fd,
                    {
                        "agent": args.agent_name,
                        "gen": args.gen,
                        "event": "claim_killed",
                        "t": t_now,
                    },
                )
            else:
                combined = ((c_err or "") + "\n" + (c_out or "")).lower()
                if "busy" in combined:
                    log_event(
                        fd,
                        {
                            "agent": args.agent_name,
                            "gen": args.gen,
                            "event": "busy",
                            "t": t_now,
                        },
                    )
                else:
                    log_event(
                        fd,
                        {
                            "agent": args.agent_name,
                            "gen": args.gen,
                            "event": "claim_err",
                            "t": t_now,
                            "rc": c_proc.returncode,
                            "err": (c_err or c_out or "")[:200],
                        },
                    )
    finally:
        os.close(fd)


def find_crew_children(agent_pids):
    """Return list of live crew child PIDs whose PPID is in agent_pids."""
    if not agent_pids:
        return []
    p = subprocess.run(
        ["ps", "-eo", "pid,ppid,comm"], capture_output=True, text=True, timeout=5
    )
    if p.returncode != 0:
        return []
    found = []
    for line in p.stdout.splitlines()[1:]:
        parts = line.strip().split(None, 2)
        if len(parts) < 3:
            continue
        try:
            pid = int(parts[0])
            ppid = int(parts[1])
        except ValueError:
            continue
        comm = parts[2]
        if ppid in agent_pids and os.path.basename(comm) == "crew":
            found.append(pid)
    return found


def spawn_agent(workdir, logs_dir, crew_home, name, gen, files_count, deadline, seed):
    log_path = os.path.join(logs_dir, f"{name}_{gen}.jsonl")
    cmd = [
        sys.executable,
        os.path.abspath(__file__),
        "--agent-loop",
        "--workdir",
        workdir,
        "--agent-name",
        name,
        "--gen",
        str(gen),
        "--files-count",
        str(files_count),
        "--deadline",
        repr(deadline),
        "--log-path",
        log_path,
        "--seed",
        str(seed),
        "--crew-home",
        crew_home,
    ]
    return subprocess.Popen(
        cmd,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )


def cleanup_processes(procs):
    for info in list(procs.values()):
        p = info["proc"]
        if p.poll() is None:
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        try:
            p.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass


def verify_logs(logs_dir, agent_kills, run_end_time):
    kill_map = {(k["agent"], k["gen"]): k["t_kill"] for k in agent_kills}
    intervals_by_file = {}
    successes = 0
    refusals = 0
    claim_kills = 0
    other_errors = 0

    for fname in sorted(os.listdir(logs_dir)):
        if not fname.endswith(".jsonl"):
            continue
        fpath = os.path.join(logs_dir, fname)
        open_holds = {}
        agent_name = None
        gen = None
        with open(fpath, "r", encoding="utf-8") as fh:
            for raw in fh:
                raw = raw.strip()
                if not raw:
                    continue
                try:
                    ev = json.loads(raw)
                except json.JSONDecodeError:
                    continue
                agent_name = ev.get("agent", agent_name)
                gen = ev.get("gen", gen)
                kind = ev.get("event")
                t = ev.get("t")
                f = ev.get("file")
                if kind == "ok":
                    successes += 1
                    if f is not None and f not in open_holds:
                        open_holds[f] = t
                elif kind == "release_start":
                    if f is not None and f in open_holds:
                        t_ok = open_holds.pop(f)
                        intervals_by_file.setdefault(f, []).append(
                            (agent_name, t_ok, t)
                        )
                elif kind == "busy":
                    refusals += 1
                elif kind == "claim_killed":
                    claim_kills += 1
                elif kind == "claim_err":
                    other_errors += 1

        if agent_name is not None and open_holds:
            t_end = kill_map.get((agent_name, gen), run_end_time)
            for f, t_ok in open_holds.items():
                intervals_by_file.setdefault(f, []).append((agent_name, t_ok, t_end))

    double_claims = 0
    for f, ivs in intervals_by_file.items():
        ivs.sort(key=lambda x: x[1])
        for i in range(len(ivs)):
            a_i, s_i, e_i = ivs[i]
            for j in range(i + 1, len(ivs)):
                a_j, s_j, e_j = ivs[j]
                if s_j >= e_i:
                    break
                if a_i != a_j and min(e_i, e_j) - max(s_i, s_j) > 0.0:
                    double_claims += 1

    total_ops = successes + refusals + claim_kills + other_errors
    return double_claims, total_ops, successes, refusals


def verify_refs_and_board(hub_dir, workdir, env):
    fsck = sh(hub_dir, env, "git", "fsck", "--strict", check=False)
    fsck_text = ((fsck.stdout or "") + "\n" + (fsck.stderr or "")).lower()
    fsck_clean = (
        fsck.returncode == 0
        and "error" not in fsck_text
        and "fatal" not in fsck_text
    )

    corrupted_refs = 0
    refs_p = sh(
        hub_dir,
        env,
        "git",
        "for-each-ref",
        "--format=%(refname) %(objectname) %(objecttype)",
        "refs/crew/lock/",
        check=False,
    )
    if refs_p.returncode != 0:
        corrupted_refs += 1
    else:
        for line in refs_p.stdout.splitlines():
            line = line.strip()
            if not line:
                continue
            parts = line.split()
            if len(parts) != 3:
                corrupted_refs += 1
                continue
            _ref, sha, obj_type = parts
            if obj_type != "commit":
                corrupted_refs += 1
                continue
            cat = sh(hub_dir, env, "git", "cat-file", "-p", sha, check=False)
            if cat.returncode != 0 or "\n\n" not in cat.stdout:
                corrupted_refs += 1
                continue
            msg = cat.stdout.split("\n\n", 1)[1].strip()
            try:
                data = json.loads(msg)
            except json.JSONDecodeError:
                corrupted_refs += 1
                continue
            if not isinstance(data, dict) or not {"v", "key", "sig", "event"}.issubset(
                data.keys()
            ):
                corrupted_refs += 1

    sh(workdir, env, "git", "clone", "-q", "hub.git", "verifier", check=True)
    verifier_dir = os.path.join(workdir, "verifier")
    board_p = sh(verifier_dir, env, CREW, "board", "--json", check=False)
    board_claims = {}
    if board_p.returncode != 0:
        corrupted_refs += 1
    else:
        try:
            board_data = json.loads(board_p.stdout)
            board_claims = board_data.get("claims", {})
            if not isinstance(board_claims, dict):
                corrupted_refs += 1
                board_claims = {}
            else:
                for claim in board_claims.values():
                    by = str(claim.get("by", "")).lower()
                    if "damaged" in by:
                        corrupted_refs += 1
        except json.JSONDecodeError:
            corrupted_refs += 1

    return fsck_clean, corrupted_refs, verifier_dir, board_claims


def verify_recovery(workdir, env, names, files_count, agent_kills, verifier_dir):
    killed_names = [k["agent"] for k in agent_kills]
    killed_set = set(killed_names)
    surviving = [n for n in names if n not in killed_set] or list(names)

    # First, make a restarted killed agent run `crew release` successfully.
    restarted_ok = True
    if killed_names:
        k_agent = killed_names[0]
        rel_k = sh(
            os.path.join(workdir, k_agent), env, CREW, "release", check=False
        )
        if rel_k.returncode != 0:
            print(
                f"[chaos] recovery failed: restarted {k_agent} release rc={rel_k.returncode} err={rel_k.stderr.strip()}",
                file=sys.stderr,
            )
            restarted_ok = False

    # Refresh board to pick a file nobody holds.
    board_p = sh(verifier_dir, env, CREW, "board", "--json", check=False)
    if board_p.returncode != 0:
        return False
    try:
        held = set(json.loads(board_p.stdout).get("claims", {}).keys())
    except json.JSONDecodeError:
        return False

    all_files = [f"f{i}.txt" for i in range(files_count)]
    free_files = [f for f in all_files if f not in held]
    if not free_files:
        # Release other restarted killed agents if all files were held.
        for k_agent in killed_names[1:]:
            sh(os.path.join(workdir, k_agent), env, CREW, "release", check=False)
        board_p = sh(verifier_dir, env, CREW, "board", "--json", check=False)
        if board_p.returncode == 0:
            held = set(json.loads(board_p.stdout).get("claims", {}).keys())
            free_files = [f for f in all_files if f not in held]

    if not free_files:
        print("[chaos] recovery failed: no unheld file available", file=sys.stderr)
        return False

    s_agent = surviving[0]
    s_dir = os.path.join(workdir, s_agent)
    target = free_files[0]
    c_p = sh(s_dir, env, CREW, "claim", target, check=False)
    r_p = sh(s_dir, env, CREW, "release", check=False)
    surviving_ok = c_p.returncode == 0 and r_p.returncode == 0
    if not surviving_ok:
        print(
            f"[chaos] recovery failed: surviving {s_agent} claim={c_p.returncode} ({c_p.stderr.strip()}) release={r_p.returncode} ({r_p.stderr.strip()})",
            file=sys.stderr,
        )
    return restarted_ok and surviving_ok


def main():
    parser = argparse.ArgumentParser(description="Chaos simulator for crew.")
    parser.add_argument("--agents", type=int, default=16)
    parser.add_argument("--seconds", type=float, default=25.0)
    parser.add_argument("--files", type=int, default=12)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--json", dest="json_out", default=None)

    # Internal agent loop flags
    parser.add_argument("--agent-loop", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--workdir", default=None, help=argparse.SUPPRESS)
    parser.add_argument("--agent-name", default=None, help=argparse.SUPPRESS)
    parser.add_argument("--gen", type=int, default=0, help=argparse.SUPPRESS)
    parser.add_argument("--files-count", type=int, default=12, help=argparse.SUPPRESS)
    parser.add_argument("--deadline", type=float, default=0.0, help=argparse.SUPPRESS)
    parser.add_argument("--log-path", default=None, help=argparse.SUPPRESS)
    parser.add_argument("--crew-home", default=None, help=argparse.SUPPRESS)

    args = parser.parse_args()

    if args.agent_loop:
        run_agent_loop(args)
        return 0

    rng = random.Random(args.seed)
    tmp = tempfile.TemporaryDirectory(prefix="crew_chaos_")
    procs = {}

    def handle_signal(signum, _frame):
        cleanup_processes(procs)
        raise KeyboardInterrupt(f"signal {signum}")

    prev_sigint = signal.signal(signal.SIGINT, handle_signal)
    prev_sigterm = signal.signal(signal.SIGTERM, handle_signal)

    try:
        workdir = os.path.realpath(tmp.name)
        crew_home = os.path.join(workdir, "home")
        logs_dir = os.path.join(workdir, "logs")
        os.makedirs(crew_home, exist_ok=True)
        os.makedirs(logs_dir, exist_ok=True)
        env = make_env(crew_home)

        print(
            f"[chaos] setting up hub.git + {args.agents} clones + {args.files} files...",
            file=sys.stderr,
        )
        sh(workdir, env, "git", "init", "-q", "--bare", "-b", "main", "hub.git")
        sh(workdir, env, "git", "clone", "-q", "hub.git", "seed")
        seed_dir = os.path.join(workdir, "seed")
        for i in range(args.files):
            with open(os.path.join(seed_dir, f"f{i}.txt"), "w", encoding="utf-8") as fh:
                fh.write("base\n" * 3)
        sh(seed_dir, env, "git", "add", "-A")
        sh(seed_dir, env, "git", "commit", "-qm", "base")
        sh(seed_dir, env, "git", "push", "-q", "origin", "HEAD:main")

        names = [f"a{i}" for i in range(args.agents)]
        for n in names:
            sh(workdir, env, "git", "clone", "-q", "hub.git", n)
            sh(os.path.join(workdir, n), env, CREW, "join", n)

        hub_dir = os.path.join(workdir, "hub.git")
        run_seconds = float(args.seconds)
        t0_perf = time.perf_counter()
        t0_wall = time.time()
        deadline = t0_wall + run_seconds

        for idx, n in enumerate(names):
            p = spawn_agent(
                workdir,
                logs_dir,
                crew_home,
                n,
                0,
                args.files,
                deadline,
                args.seed * 1000 + idx,
            )
            procs[n] = {"proc": p, "gen": 0, "pid": p.pid}

        target_crew_kills = max(16, int(run_seconds * 0.9))
        crew_kill_interval = max(0.05, (run_seconds * 0.85) / target_crew_kills)
        next_crew_kill = t0_wall + min(0.3, run_seconds * 0.1)

        target_agent_kills = max(2, min(args.agents, int(run_seconds // 4) + 1))
        agent_kill_times = sorted(
            t0_wall + run_seconds * rng.uniform(0.15, 0.82)
            for _ in range(target_agent_kills)
        )
        next_agent_idx = 0

        crew_kills = 0
        agent_kills = []

        print(
            f"[chaos] running {args.agents} agents for {run_seconds:.1f}s...",
            file=sys.stderr,
        )
        while time.time() < deadline:
            now_t = time.time()

            # Check scheduled agent-loop kill + restart
            if (
                next_agent_idx < len(agent_kill_times)
                and now_t >= agent_kill_times[next_agent_idx]
            ):
                next_agent_idx += 1
                alive = [n for n, info in procs.items() if info["proc"].poll() is None]
                if alive:
                    victim = rng.choice(alive)
                    info = procs[victim]
                    try:
                        os.killpg(info["pid"], signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    t_kill = time.time()
                    info["proc"].wait(timeout=5)
                    agent_kills.append(
                        {"agent": victim, "gen": info["gen"], "t_kill": t_kill}
                    )
                    new_gen = info["gen"] + 1
                    new_p = spawn_agent(
                        workdir,
                        logs_dir,
                        crew_home,
                        victim,
                        new_gen,
                        args.files,
                        deadline,
                        args.seed * 10000 + new_gen * 100 + names.index(victim),
                    )
                    procs[victim] = {"proc": new_p, "gen": new_gen, "pid": new_p.pid}

            # Check crew child process kill
            if now_t >= next_crew_kill and now_t < deadline - 0.15:
                agent_pids = {
                    info["pid"] for info in procs.values() if info["proc"].poll() is None
                }
                kids = find_crew_children(agent_pids)
                if kids:
                    victim_pid = rng.choice(kids)
                    try:
                        os.kill(victim_pid, signal.SIGKILL)
                        crew_kills += 1
                    except ProcessLookupError:
                        pass
                    next_crew_kill = time.time() + crew_kill_interval
                else:
                    # Wait briefly for a crew child to spawn
                    time.sleep(0.02)
                    continue

            time.sleep(0.02)

        # Wait gracefully for all agent loops to finish their final iteration
        grace_end = time.time() + 15.0
        for info in procs.values():
            rem = max(0.1, grace_end - time.time())
            try:
                info["proc"].wait(timeout=rem)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(info["pid"], signal.SIGKILL)
                except ProcessLookupError:
                    pass
                info["proc"].wait(timeout=5)

        run_end_time = time.time()
        wall_seconds = round(time.perf_counter() - t0_perf, 3)

        # Ensure at least 15 crew kills were achieved if possible, otherwise report actual
        double_claims, total_ops, successes, refusals = verify_logs(
            logs_dir, agent_kills, run_end_time
        )
        fsck_clean, corrupted_refs, verifier_dir, _ = verify_refs_and_board(
            hub_dir, workdir, env
        )
        recovered = verify_recovery(
            workdir, env, names, args.files, agent_kills, verifier_dir
        )

        kills = crew_kills + len(agent_kills)
        gates_ok = (
            double_claims == 0
            and corrupted_refs == 0
            and fsck_clean
            and recovered
        )

        result = {
            "double_claims": double_claims,
            "corrupted_refs": corrupted_refs,
            "fsck_clean": fsck_clean,
            "recovered": recovered,
            "total_ops": total_ops,
            "successes": successes,
            "refusals": refusals,
            "kills": kills,
            "wall_seconds": wall_seconds,
            "gates_ok": gates_ok,
        }

        print(
            f"[chaos] done in {wall_seconds:.2f}s: crew_kills={crew_kills}, agent_kills={len(agent_kills)}, gates_ok={gates_ok}",
            file=sys.stderr,
        )
        out_str = json.dumps(result, indent=2)
        if args.json_out:
            with open(args.json_out, "w", encoding="utf-8") as fh:
                fh.write(out_str + "\n")
        print(out_str)
        return 0 if gates_ok else 1

    finally:
        signal.signal(signal.SIGINT, prev_sigint)
        signal.signal(signal.SIGTERM, prev_sigterm)
        cleanup_processes(procs)
        tmp.cleanup()


if __name__ == "__main__":
    sys.exit(main())
