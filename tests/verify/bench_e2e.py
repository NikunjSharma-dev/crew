#!/usr/bin/env python3
"""End-to-end CLI benchmark runner for crew."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
import random
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
CREW = os.environ.get("CREW_BIN") or os.path.join(ROOT, "target", "release", "crew")

COLD_SAMPLES = 15
WARM_SAMPLES = 60
CONTENTION_AGENTS = 16
CONTENTION_FILES = 8
CONTENTION_SECONDS = 10.0
SEED = 1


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


def timed_crew(cwd, env, *args, check=True):
    t0 = time.perf_counter()
    p = subprocess.run(
        [CREW, *args], cwd=cwd, env=env, capture_output=True, text=True, timeout=120
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    if check and p.returncode != 0:
        raise RuntimeError(
            f"crew {' '.join(args)} failed (rc={p.returncode}): {p.stderr.strip()}"
        )
    return elapsed_ms, p


def clear_remote_lock_cache(repo_dir, env):
    p = sh(
        repo_dir,
        env,
        "git",
        "for-each-ref",
        "--format=%(refname)",
        "refs/crew-remote/",
    )
    for ref in p.stdout.splitlines():
        ref = ref.strip()
        if ref:
            sh(repo_dir, env, "git", "update-ref", "-d", ref)


def setup_hub(workdir, env, num_files, hub_name="hub.git", seed_name="seed"):
    sh(workdir, env, "git", "init", "-q", "--bare", "-b", "main", hub_name)
    sh(workdir, env, "git", "clone", "-q", hub_name, seed_name)
    seed_dir = os.path.join(workdir, seed_name)
    for i in range(num_files):
        with open(os.path.join(seed_dir, f"f{i}.txt"), "w", encoding="utf-8") as fh:
            fh.write("base\n" * 3)
    sh(seed_dir, env, "git", "add", "-A")
    sh(seed_dir, env, "git", "commit", "-qm", "base")
    sh(seed_dir, env, "git", "push", "-q", "origin", "HEAD:main")
    return os.path.join(workdir, hub_name)


def percentile(sorted_vals, pct):
    if not sorted_vals:
        return 0.0
    if len(sorted_vals) == 1:
        return round(sorted_vals[0], 2)
    idx = (pct / 100.0) * (len(sorted_vals) - 1)
    lo = int(idx)
    hi = min(lo + 1, len(sorted_vals) - 1)
    frac = idx - lo
    val = sorted_vals[lo] * (1.0 - frac) + sorted_vals[hi] * frac
    return round(val, 2)


def summarize(samples):
    s = sorted(samples)
    return {
        "p50": percentile(s, 50),
        "p95": percentile(s, 95),
        "p99": percentile(s, 99),
    }


def dir_size_bytes(path):
    total = 0
    for base, _, names in os.walk(path):
        for n in names:
            fp = os.path.join(base, n)
            if not os.path.islink(fp):
                try:
                    total += os.path.getsize(fp)
                except OSError:
                    pass
    return total


def bench_latency(env):
    print("[bench] running latency benchmarks (cold & warm)...", file=sys.stderr)
    t_phase = time.perf_counter()
    with tempfile.TemporaryDirectory(prefix="crew_bench_lat_") as d:
        workdir = os.path.realpath(d)
        setup_hub(workdir, env, COLD_SAMPLES, "hub_cold.git", "seed_cold")
        setup_hub(workdir, env, COLD_SAMPLES, "hub_rel.git", "seed_rel")
        setup_hub(workdir, env, WARM_SAMPLES, "hub_warm.git", "seed_warm")

        def prep_clone(args):
            name, hub_name, do_join, pre_claim_file = args
            sh(workdir, env, "git", "clone", "-q", hub_name, name)
            rdir = os.path.join(workdir, name)
            if do_join:
                sh(rdir, env, CREW, "join", name)
            if pre_claim_file:
                sh(rdir, env, CREW, "claim", pre_claim_file)
                clear_remote_lock_cache(rdir, env)
            return rdir

        specs = []
        for i in range(COLD_SAMPLES):
            specs.append((f"cold_claim_{i}", "hub_cold.git", True, None))
            specs.append((f"cold_rel_{i}", "hub_rel.git", True, f"f{i}.txt"))
            specs.append((f"cold_stat_{i}", "hub_cold.git", True, None))
            specs.append((f"cold_chk_{i}", "hub_cold.git", False, None))

        with ThreadPoolExecutor(max_workers=12) as pool:
            dirs = list(pool.map(prep_clone, specs))

        claim_cold, release_cold, status_cold, check_cold = [], [], [], []
        for i in range(COLD_SAMPLES):
            base = i * 4
            c_ms, _ = timed_crew(dirs[base], env, "claim", f"f{i}.txt")
            claim_cold.append(c_ms)
            r_ms, _ = timed_crew(dirs[base + 1], env, "release")
            release_cold.append(r_ms)
            s_ms, _ = timed_crew(dirs[base + 2], env, "next")
            status_cold.append(s_ms)
            k_ms, _ = timed_crew(dirs[base + 3], env, "check", "origin/main")
            check_cold.append(k_ms)

        # WARM: same clone, repeated >= 60 samples
        sh(workdir, env, "git", "clone", "-q", "hub_warm.git", "warm")
        wdir = os.path.join(workdir, "warm")
        sh(wdir, env, CREW, "join", "warm")
        for i in range(2):
            sh(wdir, env, CREW, "claim", f"f{i}.txt")
            sh(wdir, env, CREW, "release")
            sh(wdir, env, CREW, "next")
            sh(wdir, env, CREW, "check", "origin/main")

        claim_warm, release_warm, status_warm, check_warm = [], [], [], []
        for i in range(WARM_SAMPLES):
            c_ms, _ = timed_crew(wdir, env, "claim", f"f{i}.txt")
            claim_warm.append(c_ms)
            r_ms, _ = timed_crew(wdir, env, "release")
            release_warm.append(r_ms)

        for _ in range(WARM_SAMPLES):
            s_ms, _ = timed_crew(wdir, env, "next")
            status_warm.append(s_ms)
            k_ms, _ = timed_crew(wdir, env, "check", "origin/main")
            check_warm.append(k_ms)

    print(
        f"[bench] latency done in {time.perf_counter() - t_phase:.2f}s",
        file=sys.stderr,
    )
    return {
        "claim_cold_ms": summarize(claim_cold),
        "claim_warm_ms": summarize(claim_warm),
        "release_cold_ms": summarize(release_cold),
        "release_warm_ms": summarize(release_warm),
        "status_cold_ms": summarize(status_cold),
        "status_warm_ms": summarize(status_warm),
        "check_cold_ms": summarize(check_cold),
        "check_warm_ms": summarize(check_warm),
    }


def run_contention_worker(args):
    env = make_env(args.crew_home)
    rng = random.Random(args.seed)
    pool = [f"f{i}.txt" for i in range(args.files_count)]
    attempts = 0
    successes = 0
    refusals = 0

    delay = args.start_at - time.time()
    if delay > 0:
        time.sleep(delay)

    while time.time() < args.deadline:
        target = rng.choice(pool)
        attempts += 1
        c = subprocess.run(
            [CREW, "claim", target],
            cwd=args.repo_dir,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        if c.returncode == 0:
            successes += 1
            subprocess.run(
                [CREW, "release"],
                cwd=args.repo_dir,
                env=env,
                capture_output=True,
                text=True,
                timeout=60,
            )
        else:
            combined = ((c.stderr or "") + "\n" + (c.stdout or "")).lower()
            if "busy" in combined:
                refusals += 1
            time.sleep(rng.uniform(0.0, 0.015))

    with open(args.out_path, "w", encoding="utf-8") as fh:
        json.dump(
            {"attempts": attempts, "successes": successes, "refusals": refusals}, fh
        )


def bench_contention(env, duration):
    print(
        f"[bench] running {CONTENTION_AGENTS}-agent contention for {duration:.0f}s on {CONTENTION_FILES} files...",
        file=sys.stderr,
    )
    t_phase = time.perf_counter()
    with tempfile.TemporaryDirectory(prefix="crew_bench_con_") as d:
        workdir = os.path.realpath(d)
        crew_home = env["CREW_HOME"]
        setup_hub(workdir, env, CONTENTION_FILES)
        names = [f"a{i}" for i in range(CONTENTION_AGENTS)]

        def prep_agent(n):
            sh(workdir, env, "git", "clone", "-q", "hub.git", n)
            sh(os.path.join(workdir, n), env, CREW, "join", n)

        with ThreadPoolExecutor(max_workers=16) as pool:
            list(pool.map(prep_agent, names))

        start_at = time.time() + 0.25
        deadline = start_at + duration
        workers = []
        result_paths = []
        for idx, n in enumerate(names):
            out_path = os.path.join(workdir, f"res_{n}.json")
            result_paths.append(out_path)
            cmd = [
                sys.executable,
                os.path.abspath(__file__),
                "--contention-worker",
                "--repo-dir",
                os.path.join(workdir, n),
                "--crew-home",
                crew_home,
                "--files-count",
                str(CONTENTION_FILES),
                "--start-at",
                repr(start_at),
                "--deadline",
                repr(deadline),
                "--seed",
                str(SEED * 100 + idx),
                "--out-path",
                out_path,
            ]
            workers.append(subprocess.Popen(cmd))

        wait_to_start = start_at - time.time()
        if wait_to_start > 0:
            time.sleep(wait_to_start)
        t0 = time.perf_counter()
        for w in workers:
            w.wait(timeout=60)
        wall = time.perf_counter() - t0

        total_attempts = 0
        total_successes = 0
        total_refusals = 0
        for p in result_paths:
            with open(p, "r", encoding="utf-8") as fh:
                data = json.load(fh)
            total_attempts += data["attempts"]
            total_successes += data["successes"]
            total_refusals += data["refusals"]

    ops_sec = round(total_successes / wall, 2) if wall > 0 else 0.0
    conflict_rate = round(total_refusals / total_attempts, 4) if total_attempts else 0.0
    print(
        f"[bench] contention done in {time.perf_counter() - t_phase:.2f}s",
        file=sys.stderr,
    )
    return ops_sec, conflict_rate


def bench_git_overhead(env, cycles):
    print(f"[bench] running git overhead ({cycles} claim/release cycles)...", file=sys.stderr)
    t_phase = time.perf_counter()
    pool_size = 20
    with tempfile.TemporaryDirectory(prefix="crew_bench_git_") as d:
        workdir = os.path.realpath(d)
        hub_dir = setup_hub(workdir, env, pool_size)
        sh(workdir, env, "git", "clone", "-q", "hub.git", "c0")
        cdir = os.path.join(workdir, "c0")
        sh(cdir, env, CREW, "join", "c0")
        c_git = os.path.join(cdir, ".git")

        before_bytes = dir_size_bytes(hub_dir) + dir_size_bytes(c_git)
        for i in range(cycles):
            sh(cdir, env, CREW, "claim", f"f{i % pool_size}.txt")
            sh(cdir, env, CREW, "release")
        after_bytes = dir_size_bytes(hub_dir) + dir_size_bytes(c_git)

        refs_p = sh(
            hub_dir, env, "git", "for-each-ref", "--format=%(refname)", "refs/crew/"
        )
        loose_refs = sum(1 for ln in refs_p.stdout.splitlines() if ln.strip())
        git_bloat_kb = round((after_bytes - before_bytes) / 1024.0, 2)

        fsck = sh(hub_dir, env, "git", "fsck", "--strict", check=False)
        fsck_text = ((fsck.stdout or "") + "\n" + (fsck.stderr or "")).lower()
        fsck_clean = (
            fsck.returncode == 0
            and "error" not in fsck_text
            and "fatal" not in fsck_text
        )

    print(
        f"[bench] git overhead done in {time.perf_counter() - t_phase:.2f}s",
        file=sys.stderr,
    )
    return loose_refs, git_bloat_kb, fsck_clean


def main():
    parser = argparse.ArgumentParser(description="End-to-end CLI benchmark for crew.")
    parser.add_argument("--json", dest="json_out", default=None)
    parser.add_argument("--quick", action="store_true")

    # Internal contention worker flags
    parser.add_argument("--contention-worker", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--repo-dir", default=None, help=argparse.SUPPRESS)
    parser.add_argument("--crew-home", default=None, help=argparse.SUPPRESS)
    parser.add_argument("--files-count", type=int, default=8, help=argparse.SUPPRESS)
    parser.add_argument("--start-at", type=float, default=0.0, help=argparse.SUPPRESS)
    parser.add_argument("--deadline", type=float, default=0.0, help=argparse.SUPPRESS)
    parser.add_argument("--seed", type=int, default=1, help=argparse.SUPPRESS)
    parser.add_argument("--out-path", default=None, help=argparse.SUPPRESS)

    args = parser.parse_args()

    if args.contention_worker:
        run_contention_worker(args)
        return 0

    with tempfile.TemporaryDirectory(prefix="crew_bench_home_") as home_d:
        env = make_env(os.path.realpath(home_d))
        lat = bench_latency(env)
        duration = 5.0 if args.quick else CONTENTION_SECONDS
        ops_sec, conflict_rate = bench_contention(env, duration)
        cycles = 100 if args.quick else 1000
        loose_refs, git_bloat_kb, fsck_clean = bench_git_overhead(env, cycles)

    result = {
        "claim_cold_ms": lat["claim_cold_ms"],
        "claim_warm_ms": lat["claim_warm_ms"],
        "release_cold_ms": lat["release_cold_ms"],
        "release_warm_ms": lat["release_warm_ms"],
        "status_cold_ms": lat["status_cold_ms"],
        "status_warm_ms": lat["status_warm_ms"],
        "check_cold_ms": lat["check_cold_ms"],
        "check_warm_ms": lat["check_warm_ms"],
        "contention_ops_sec": ops_sec,
        "conflict_rate": conflict_rate,
        "loose_refs": loose_refs,
        "git_bloat_kb": git_bloat_kb,
        "fsck_clean": fsck_clean,
    }

    out_str = json.dumps(result, indent=2)
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as fh:
            fh.write(out_str + "\n")
    print(out_str)
    return 0


if __name__ == "__main__":
    sys.exit(main())
