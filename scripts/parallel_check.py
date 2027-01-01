"""Rehearse concurrent offline planner builds in disposable worktrees of a trusted HEAD."""

import argparse
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from threading import Barrier

from worktree_setup import cargo_dirs, local_env

ROOT = Path(__file__).resolve().parents[1]
PROBE = """#[test]
fn binary_matches_current_worker_and_round() {
    assert_eq!(std::env::var("RUNNERLANES_EXPECTED").unwrap(), "{identity}");
}
"""


def command(cwd, args, env):
    # Keep build output private. Never include an agent's environment in the summary.
    result = subprocess.run(
        args,
        cwd=cwd,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=180,
        check=False,
    )
    if result.returncode:
        raise RuntimeError(
            f"{cwd.name}: {args[0]} {args[1]} exited {result.returncode}"
        )
    return result.stdout.decode("utf-8", errors="replace").strip()


def isolated_env(root):
    env = local_env(root)
    for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"):
        env.pop(name, None)
    return env


def build(root, iteration, barrier):
    env = isolated_env(root)
    env["CARGO_BUILD_JOBS"] = "2"
    cargo_dirs(root, env)
    identity = f"{root.name}-{iteration}"
    env["RUNNERLANES_EXPECTED"] = identity
    probe = root / "crates/planner/tests/worktree_identity.rs"
    probe.parent.mkdir(exist_ok=True)
    with probe.open(
        "x" if iteration == 1 else "w", encoding="utf-8", newline="\n"
    ) as file:
        file.write(PROBE.replace("{identity}", identity))
    barrier.wait(timeout=90)
    start = time.monotonic()
    output = command(
        root,
        [
            "cargo",
            "test",
            "--workspace",
            "--all-targets",
            "--locked",
            "--offline",
            "--",
            "--format=pretty",
        ],
        env,
    )
    if "test binary_matches_current_worker_and_round ... ok" not in output:
        raise RuntimeError(f"{root.name}: checkout identity test did not run")
    end = time.monotonic()
    return start, end


def rehearse(tmp, workers, rounds):
    env = isolated_env(ROOT)
    revision = command(ROOT, ["git", "rev-parse", "--verify", "HEAD"], env)
    mirror = tmp / "source"
    # The temporary clone owns all registrations. The developer's worktree list is untouched.
    command(
        tmp,
        [
            "git",
            "clone",
            "--no-checkout",
            "--local",
            "--no-hardlinks",
            str(ROOT),
            str(mirror),
        ],
        env,
    )
    roots = [tmp / f"worker-{i}" for i in range(workers)]
    for root in roots:
        command(
            mirror, ["git", "worktree", "add", "--detach", str(root), revision], env
        )
    print(f"Testing {revision[:12]} in {workers} worktrees. Local edits are excluded.")
    with ThreadPoolExecutor(max_workers=workers) as pool:
        for iteration in range(1, rounds + 1):
            barrier = Barrier(workers)
            futures = [pool.submit(build, root, iteration, barrier) for root in roots]
            times = [future.result() for future in futures]
            starts, ends = zip(*times, strict=True)
            overlap = min(ends) - max(starts)
            if overlap <= 0:
                raise RuntimeError("No common interval across all cargo test processes")
            print(
                f"Round {iteration}: {workers} passed, {overlap:.3f}s shared execution"
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workers", type=int, choices=range(4, 9), default=4)
    parser.add_argument("--rounds", type=int, default=3)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    with tempfile.TemporaryDirectory(prefix="rl-parallel-") as directory:
        rehearse(Path(directory).resolve(), args.workers, args.rounds)


if __name__ == "__main__":
    main()
