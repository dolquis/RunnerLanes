"""Verify the public distribution or prepare a reviewed update from a local Git clone."""

import argparse
import difflib
import hashlib
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ".claude/VENDORED.md"
FILES = (
    "scripts/docs-lint.py",
    "scripts/check_agent_instruction_size.py",
    "scripts/tests/test_agent_instruction_size.py",
    "scripts/check_agent_definitions.py",
    "scripts/tests/test_check_agent_definitions.py",
    ".claude/hooks/post-edit-docs-lint.py",
    ".codex/hooks/post-edit-docs-lint.py",
    "scripts/tests/test_codex_docs_lint_hook.py",
    *(
        f".{client}/skills/{skill}/SKILL.md"
        for skill in ("pre-pr-self-review", "create-draft-pr")
        for client in ("agents", "claude")
    ),
)


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


def manifest(files):
    rows = "".join(f"| `{name}` | `{sha(files[name])}` |\n" for name in FILES)
    return (
        "# Shared agent files\n\n"
        "Generated from a reviewed public export. Edit the source and redistribute.\n"
        "See [update instructions](../docs/agent-tooling.md).\n\n"
        f"Export revision (SHA-256): `{sha(rows)}`\n\n"
        "| Source and destination | SHA-256 (UTF-8, LF) |\n| --- | --- |\n" + rows
    )


def destination(root, name):
    path = root / name
    if path.resolve() != path or path.is_symlink() or path.stat().st_nlink != 1:
        raise ValueError(f"Unsafe path: {name}")
    return path


def verify(root):
    files = {
        name: destination(root, name).read_text(encoding="utf-8") for name in FILES
    }
    found = destination(root, MANIFEST).read_text(encoding="utf-8")
    if found != manifest(files):
        for name, content in files.items():
            if f"| `{name}` | `{sha(content)}` |" not in found:
                print(f"Local change: {name}")
        raise ValueError(
            "Distribution differs from manifest. Review local changes first."
        )
    return files


def git(root, *args):
    output = subprocess.check_output(
        ["git", "-C", root, *args], stderr=subprocess.DEVNULL
    )
    return output.decode().replace("\r\n", "\n")


def prepare(policy):
    source = Path(policy["source"])
    if git(source, "remote", "get-url", "origin").strip() != policy["origin"]:
        raise ValueError("Unexpected source remote")
    revision = git(
        source, "rev-parse", "--verify", "refs/remotes/origin/main^{commit}"
    ).strip()
    files = {
        name: git(source, "cat-file", "blob", f"{revision}:{name}") for name in FILES
    }
    for rule in policy["replace"]:
        name, old = rule["path"], rule["old"]
        if not old or files[name].count(old) != rule.get("count", 1):
            raise ValueError(f"Review the export policy for {name}")
        files[name] = files[name].replace(old, rule["new"])
    if not policy["forbid"]:
        raise ValueError("A local exclusion list is required")
    for name, content in files.items():
        if any(
            re.search(pattern, content, re.IGNORECASE) for pattern in policy["forbid"]
        ):
            raise ValueError(f"Blocked content in {name}")
        if not content.endswith("\n") or "\x00" in content or "\r" in content:
            raise ValueError(f"Invalid text in {name}")
    return revision, files


def scan(files):
    # Use standard input so a failed scan cannot leave a private candidate on disk.
    subprocess.run(
        ["gitleaks", "stdin", "--redact=100", "--no-banner"],
        input="\n".join(files.values()).encode(),
        check=True,
    )


def update(root, policy_path, preview, approval):
    current = verify(root)
    revision, files = prepare(tomllib.loads(policy_path.read_text(encoding="utf-8")))
    changed = [name for name in FILES if current[name] != files[name]]
    print(f"Source revision (local only): {revision}")
    if not changed:
        print("The selected public files match the source export.")
        return 0
    scan(files)
    digest = sha(revision + manifest(current) + manifest(files))
    for name in changed:
        print(f"Update: {name}")
        if preview:
            sys.stdout.writelines(
                difflib.unified_diff(
                    current[name].splitlines(True),
                    files[name].splitlines(True),
                    name,
                    name,
                )
            )
    if not approval:
        if preview:
            print(f"Review digest for --apply: {digest}")
        return 1
    if approval != digest:
        raise ValueError("The reviewed revision or working tree has changed")
    # Prepare all replacements before touching a destination. Write the ledger last.
    pending = {}
    try:
        for name in [*changed, MANIFEST]:
            path = destination(root, name)
            data = manifest(files) if name == MANIFEST else files[name]
            temporary = path.with_name(path.name + ".pending")
            with temporary.open("x", encoding="utf-8", newline="\n") as stream:
                pending[path] = temporary
                stream.write(data)
        if verify(root) != current:
            raise ValueError("Working tree changed while preparing the update")
        replaced = {}
        try:
            for path, temporary in pending.items():
                original = path.read_bytes()
                temporary.replace(path)
                replaced[path] = original
        except OSError:
            for path, original in reversed(replaced.items()):
                temporary = pending[path]
                with temporary.open("xb") as stream:
                    stream.write(original)
                temporary.replace(path)
            raise
    finally:
        for temporary in pending.values():
            temporary.unlink(missing_ok=True)
    verify(root)
    git(root, "config", "--local", "runnerlanes.vendorRevision", revision)
    print("Updated. Run the project checks before committing.")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--policy", type=Path, help="Trusted, local-only export settings"
    )
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--preview", action="store_true")
    group.add_argument("--apply", metavar="REVIEWED_DIGEST")
    args = parser.parse_args()
    if args.policy:
        return update(ROOT, args.policy, args.preview, args.apply)
    if args.preview or args.apply:
        parser.error("updates require --policy")
    verify(ROOT)
    print(f"Verified {len(FILES)} distributed files.")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as exc:
        print(
            str(exc)
            if type(exc) is ValueError
            else f"Check failed: {type(exc).__name__}"
        )
        sys.exit(2)
