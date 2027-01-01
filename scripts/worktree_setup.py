"""Prepare the current trusted RunnerLanes checkout without changing global settings."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

CHECKS = {
    "clippy": "cargo clippy --workspace --all-targets --locked --offline -- -D warnings",
    "test": "cargo test --workspace --all-targets --locked --offline",
    "example": "cargo run --locked --offline --example one_pr",
}
IGNORED = [
    "**/target/**",
    ".codegraph/**",
    ".context-mode/**",
    ".ctx/**",
    ".claude/worktrees/**",
    ".worktrees/**",
    "**/__pycache__/**",
    ".serena/**",
    "CLAUDE.local.md",
    "AGENTS.override.md",
]
PROMPT = "Read AGENTS.md and docs/agent-tooling.md. Check the active checkout before symbol work. Use synthetic input and keep the planner offline. Never share mutable indexes or build outputs across worktrees."


def output(*args):
    return subprocess.check_output(args, encoding="utf-8").strip()


def checkout():
    root = Path(output("git", "rev-parse", "--show-toplevel")).resolve()
    if (
        Path.cwd().resolve() != root
        or not (root / "crates/planner/Cargo.toml").is_file()
    ):
        raise ValueError("Run from the RunnerLanes worktree root.")
    for directory in (
        ".serena",
        ".codegraph",
        ".context-mode",
        "target",
        "tools/dependencies/target",
    ):
        path = root / directory
        if path.resolve() != path or path.is_symlink():
            raise ValueError(f"Refusing a redirected {directory}")
        if output("git", "ls-files", "--", directory):
            raise ValueError(f"Tracked files in {directory}")
        output("git", "check-ignore", "--", directory + "/probe")
    return root


def local_env(root):
    env = os.environ.copy()
    for key in (
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
        "CARGO_BUILD_DIR",
        "CARGO_MANIFEST_DIR",
        "RUST_ANALYZER_CARGO_TARGET_DIR",
    ):
        env.pop(key, None)
    env.update(PYTHONUTF8="1", PYTHONIOENCODING="utf-8", CODEGRAPH_TELEMETRY="0")
    env["CLAUDE_PROJECT_DIR"] = env["CONTEXT_MODE_PROJECT_DIR"] = str(root)
    # Linked worktrees must not add temporary registrations to the user's Serena registry.
    if (root / ".git").is_file():
        env["SERENA_HOME"] = str(root / ".serena" / "home")
    return env


def local_file(path):
    if path.is_symlink() or path.resolve() != path:
        raise ValueError(f"Refusing a redirected {path.name}")
    try:
        links = path.stat().st_nlink
    except FileNotFoundError:
        return path
    if links != 1 or path.is_dir():
        raise ValueError(f"Refusing a shared or invalid {path.name}")
    return path


def prepare_serena(root):
    folder = root / ".serena"
    folder.mkdir(exist_ok=True)
    config = local_file(folder / "project.yml")
    if (root / ".git").is_file():
        home = folder / "home"
        if home.resolve() != home or home.is_symlink():
            raise ValueError("Refusing a redirected Serena home.")
        home.mkdir(exist_ok=True)
        settings = local_file(home / "serena_config.yml")
        if not settings.exists():
            with settings.open("x", encoding="utf-8", newline="\n") as stream:
                stream.write(
                    "web_dashboard: false\nweb_dashboard_open_on_launch: false\nprojects: []\n"
                )
    if config.is_file():
        return
    suffix = hashlib.sha256(os.fsencode(root)).hexdigest()[:12]
    languages = ["rust"]
    if (root / "scripts").is_dir():
        languages.append("python")
    fields = {
        "project_name": f"RunnerLanes-{suffix}",
        "language_servers": languages,
        "ignore_all_files_in_gitignore": True,
        "ignored_paths": IGNORED,
        "encoding": "utf-8",
        "initial_prompt": PROMPT,
    }
    with config.open("x", encoding="utf-8", newline="\n") as stream:
        for key, value in fields.items():
            stream.write(f"{key}: {json.dumps(value)}\n")


def cargo_dirs(root, env):
    for name in ("Cargo.toml", "tools/dependencies/Cargo.toml"):
        manifest = root / name
        if not manifest.is_file():
            continue
        info = json.loads(
            subprocess.check_output(
                [
                    "cargo",
                    "metadata",
                    "--manifest-path",
                    str(manifest),
                    "--locked",
                    "--offline",
                    "--format-version",
                    "1",
                    "--no-deps",
                ],
                cwd=root,
                env=env,
            )
        )
        for field in ("target_directory", "build_directory"):
            if field in info and not Path(info[field]).resolve().is_relative_to(
                manifest.parent / "target"
            ):
                raise ValueError(f"{name}: {field} outside its own target directory")


def sync_graph(root, env):
    cli = shutil.which("codegraph")
    if not cli:
        print("CodeGraph unavailable. Skipping optional index.")
        return
    graph = root / ".codegraph"
    for name in ("codegraph.db-wal", "codegraph.db-shm", "codegraph.lock"):
        local_file(graph / name)
    if local_file(graph / "codegraph.db").exists():
        args = [cli, "sync", "."]
        # Quiet mode suppresses the reason. Only retry lock contention with a live indexer.
        result = subprocess.run(
            args,
            check=False,
            cwd=root,
            env={**env, "CI": "1"},
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=180,
        )
        if (
            result.returncode == 1
            and b"could not acquire the file lock" in result.stdout
        ):
            print("CodeGraph index busy. Retrying once.", file=sys.stderr)
            time.sleep(1)
            subprocess.run(args, cwd=root, env=env, check=True, timeout=180)
        elif result.returncode:
            print(
                result.stdout.decode("utf-8", errors="replace")[-1000:], file=sys.stderr
            )
            result.check_returncode()
    else:
        subprocess.run(
            [cli, "init", "--local-only", "."],
            cwd=root,
            env={**env, "CI": "1"},
            check=True,
            timeout=180,
        )
    info = json.loads(
        subprocess.check_output(
            [cli, "status", ".", "--strict", "--json"], cwd=root, env=env, timeout=60
        )
    )
    if Path(info["projectPath"]).resolve() != root or info.get("worktreeMismatch"):
        raise ValueError("CodeGraph selected a different checkout")
    print(f"CodeGraph ready ({info['fileCount']} files).")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "action",
        nargs="?",
        default="setup",
        choices=["setup", "index", "check", *CHECKS, "codex", "claude"],
    )
    args = parser.parse_args()
    root = checkout()
    env = local_env(root)
    cargo_dirs(root, env)
    if args.action == "check" or args.action in CHECKS:
        names = CHECKS if args.action == "check" else [args.action]
        for name in names:
            subprocess.run(CHECKS[name].split(), cwd=root, env=env, check=True)
        return 0
    prepare_serena(root)
    if args.action == "index":
        subprocess.run(
            [
                "serena",
                "project",
                "index",
                ".",
                "--log-level",
                "WARNING",
                "--timeout",
                "30",
            ],
            env=env,
            check=True,
            timeout=240,
        )
        return 0
    sync_graph(root, env)
    if args.action in ("codex", "claude"):
        return subprocess.call([args.action], cwd=root, env=env)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        print(f"Worktree setup failed: {error}", file=sys.stderr)
        sys.exit(1)
