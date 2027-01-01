"""Offline checks for RunnerLanes documentation, client instructions and project roles."""

import argparse
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path, PureWindowsPath

ROOT = Path(__file__).resolve().parents[1]
SKILL = "review-runnerlanes-routing"
READ_TOOLS = {"Read", "Grep", "Glob"}
EDIT_TOOLS = {"Edit", "Write", "NotebookEdit"}
READ_ONLY = (READ_TOOLS, EDIT_TOOLS | {"Bash", "PowerShell"})
LOCAL_CHECKS = (READ_TOOLS | {"Bash"}, EDIT_TOOLS)
RUST_EDITS = (READ_TOOLS | {"Edit", "Write"}, {"NotebookEdit", "Bash", "PowerShell"})
ROLES = {
    "ci-verifier": LOCAL_CHECKS,
    "diff-auditor": READ_ONLY,
    "quality-gate-runner": LOCAL_CHECKS,
    "rust-implementer": RUST_EDITS,
    "security-reviewer": READ_ONLY,
    "spec-auditor": READ_ONLY,
}
LINK = re.compile(r"\[[^\]\n]*\]\(([^()\s]+)\)")


def check_links(root, document):
    issues = []
    fenced = False
    for number, line in enumerate(document.read_text(encoding="utf-8").splitlines(), 1):
        if line.lstrip().startswith(("```", "~~~")):
            fenced = not fenced
        if fenced:
            continue
        for url in LINK.findall(line):
            target = re.split(r"[?#]", url, maxsplit=1)[0]
            if (
                not target
                or re.match(r"^[a-z]+:", target, re.IGNORECASE)
                or target.startswith("//")
            ):
                continue
            if PureWindowsPath(target).drive:
                issues.append(
                    f"{document.relative_to(root)}:{number} machine-specific link"
                )
                continue
            path = (document.parent / target).resolve()
            if not path.is_relative_to(root) or not path.exists():
                issues.append(
                    f"{document.relative_to(root)}:{number} missing or out-of-tree link"
                )
    return issues


def frontmatter(text):
    # These project files use single-line scalar fields only.
    if not text.startswith("---\n"):
        raise ValueError("missing front matter")
    header, body = text[4:].split("\n---\n", 1)
    fields = {}
    for line in header.splitlines():
        if line.strip():
            key, value = line.split(": ", 1)
            if key in fields:
                raise ValueError("duplicate front matter field")
            fields[key] = value
    return fields, body.strip()


def check(root):
    issues = []

    def read(path):
        return (root / path).read_text(encoding="utf-8")

    def require(ok, message):
        if not ok:
            issues.append(message)

    require(len(read("AGENTS.md").encode()) <= 16 * 1024, "AGENTS.md exceeds 16 KiB")
    claude = read("CLAUDE.md")
    require(
        len(claude.encode()) <= 3600 and len(claude.splitlines()) <= 40,
        "CLAUDE.md too large",
    )
    require(
        claude.splitlines().count("@AGENTS.md") == 1, "Import AGENTS.md exactly once"
    )

    docs = {
        p for p in (root / "docs").glob("*.md") if not p.is_symlink() and p.is_file()
    }
    index = read("docs/README.md")
    for doc in sorted(docs):
        if doc.name != "README.md":
            require(doc.name in LINK.findall(index), f"Index missing docs/{doc.name}")
    # Local overrides can contain private instructions. Only open the named public guides.
    guides = (
        "README.md",
        "README.ja.md",
        "AGENTS.md",
        "CLAUDE.md",
        "CONTRIBUTING.md",
        "SECURITY.md",
    )
    for path in (*(root / name for name in guides), *sorted(docs)):
        if path.is_file() and not path.is_symlink():
            issues.extend(check_links(root, path))

    paired = set(ROLES)
    for client, suffix in ((".claude", "md"), (".codex", "toml")):
        found = {
            path.stem
            for path in (root / client / "agents").glob(f"*.{suffix}")
            if not path.is_symlink() and path.is_file()
        }
        require(
            found == ROLES.keys(), f"{client} role list differs from the project roles"
        )
        paired &= found
    for role in sorted(paired):
        meta, body = frontmatter(read(f".claude/agents/{role}.md"))
        spec = tomllib.loads(read(f".codex/agents/{role}.toml"))
        require(
            meta.keys()
            <= {"name", "description", "tools", "disallowedTools", "maxTurns"},
            f"{role}: unexpected Claude settings",
        )
        require(
            spec.keys() == {"name", "description", "developer_instructions"},
            f"{role}: unexpected Codex settings",
        )
        require(meta["name"] == spec["name"] == role, f"{role}: name mismatch")
        require(
            meta["description"] == spec["description"], f"{role}: description mismatch"
        )
        instructions = spec.get("developer_instructions")
        require(
            body and isinstance(instructions, str) and body == instructions.strip(),
            f"{role}: instructions differ",
        )
        allowed, denied = ROLES[role]
        tools = {tool.strip() for tool in meta.get("tools", "").split(",")}
        blocked = {tool.strip() for tool in meta.get("disallowedTools", "").split(",")}
        require(tools == allowed, f"{role}: unexpected tool permissions")
        require(blocked == denied, f"{role}: unexpected tool denials")

    skill = f"skills/{SKILL}/SKILL.md"
    require(
        read(f".agents/{skill}") == read(f".claude/{skill}"),
        "Routing skill copies differ",
    )
    for client in (".agents", ".claude"):
        issues.extend(check_links(root, root / client / "skills/AGENTS.md"))
        path = root / client / skill
        fields, body = frontmatter(path.read_text(encoding="utf-8"))
        require(
            fields["name"] == SKILL and fields["description"] and body,
            "Invalid routing skill",
        )
        issues.extend(check_links(root, path))

    environment = tomllib.loads(read(".codex/environments/environment.toml"))
    wrapper = "python3 -B scripts/worktree_setup.py "
    require(
        environment["setup"]["script"] == wrapper + "setup"
        and [x["command"] for x in environment["actions"]]
        == [wrapper + key for key in ("clippy", "test", "example")],
        "Codex actions must use the isolated worktree checks",
    )
    for path in (".codex/hooks.json", ".claude/settings.json"):
        hooks = json.loads(read(path))["hooks"]["PostToolUse"]
        require(
            "check_agent_tools.py" in json.dumps(hooks),
            f"{path}: missing document check",
        )
        require(
            "post-edit-docs-lint.py" in json.dumps(hooks),
            f"{path}: missing shared hook",
        )
    return issues


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--hook", action="store_true", help="Send an advisory after an edit"
    )
    args = parser.parse_args()
    try:
        issues = check(ROOT)
    except (OSError, ValueError, KeyError, TypeError, RuntimeError) as error:
        issues = [f"Missing or malformed project file ({type(error).__name__})"]
    if args.hook:
        if issues:
            print(
                json.dumps(
                    {
                        "hookSpecificOutput": {
                            "hookEventName": "PostToolUse",
                            "additionalContext": "\n".join(issues[:5]),
                        }
                    }
                )
            )
        return 0
    if issues:
        print("\n".join(issues))
        return 1
    for args in (
        ["vendor_agents.py"],
        ["check_agent_instruction_size.py"],
        ["check_agent_definitions.py"],
        ["docs-lint.py", "--strict", "decisive"],
    ):
        result = subprocess.run(
            [sys.executable, "-B", "-X", "utf8", ROOT / "scripts" / args[0], *args[1:]],
            cwd=ROOT,
            check=False,
        )
        if result.returncode:
            return result.returncode
    print("RunnerLanes documentation and agent checks passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
