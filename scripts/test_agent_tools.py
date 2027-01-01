"""Exercise public checks without editing the checkout or contacting any services."""

import runpy
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import check_agent_tools as checks


class ProjectTests(unittest.TestCase):
    def test_project(self):
        self.assertEqual(checks.check(checks.ROOT), [])

    def test_invalid_links_and_code_samples(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            doc = root / "guide.md"
            doc.write_text(
                "[local](guide.md#example) [remote](https://example.invalid)\n"
                "```md\n[sample](missing.md)\n```\n"
                "[broken](missing.md) [escape](../guide.md)\n",
                encoding="utf-8",
            )
            self.assertEqual(len(checks.check_links(root, doc)), 2)

    def test_missing_git_inventory_never_walks_private_markdown(self):
        lint = runpy.run_path(str(checks.ROOT / "scripts/docs-lint.py"))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "CLAUDE.local.md").write_text(
                "[private](missing.md)", encoding="utf-8"
            )
            config = lint["load_config"](str(root))
            with (
                patch("subprocess.run", side_effect=OSError("git unavailable")),
                patch("os.walk", side_effect=AssertionError("unsafe fallback")),
                self.assertRaisesRegex(SystemExit, "Git file list"),
            ):
                lint["Linter"](config)


class RoleTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        sources = [
            "AGENTS.md",
            "CLAUDE.md",
            "CONTRIBUTING.md",
            ".codex/hooks.json",
            ".claude/settings.json",
            ".codex/environments/environment.toml",
        ]
        for client, ext in ((".codex", "toml"), (".claude", "md")):
            sources.extend(f"{client}/agents/{role}.{ext}" for role in checks.ROLES)
        for client in (".agents", ".claude"):
            sources.extend(
                [
                    f"{client}/skills/AGENTS.md",
                    f"{client}/skills/{checks.SKILL}/SKILL.md",
                ]
            )
        for file in sources:
            dst = self.root / file
            dst.parent.mkdir(parents=True, exist_ok=True)
            src = checks.ROOT / file
            if dst.suffix == ".md" and dst.parent.name != "agents":
                # Leave out links to guides and source files outside this fixture.
                guide = checks.LINK.sub("reference", src.read_text(encoding="utf-8"))
                dst.write_text(guide, encoding="utf-8")
            else:
                shutil.copyfile(src, dst)
        (self.root / "docs").mkdir()
        (self.root / "docs/README.md").write_text("# Test\n", encoding="utf-8")
        self.assertEqual(checks.check(self.root), [])

    def test_private_guide_is_ignored(self):
        (self.root / "CLAUDE.local.md").write_text(
            "[private](missing.md)", encoding="utf-8"
        )
        findings = checks.check(self.root)
        self.assertFalse(any("CLAUDE.local.md" in finding for finding in findings))

    def test_extra_tool_permissions(self):
        for role, tool in (
            ("ci-verifier", "Edit"),
            ("diff-auditor", "Bash"),
            ("quality-gate-runner", "Write"),
            ("rust-implementer", "Bash"),
            ("security-reviewer", "PowerShell"),
            ("spec-auditor", "Write"),
        ):
            with self.subTest(role=role):
                path = self.root / f".claude/agents/{role}.md"
                text = path.read_text(encoding="utf-8")
                path.write_text(
                    text.replace("tools: ", f"tools: {tool}, "), encoding="utf-8"
                )
                self.assertIn(
                    f"{role}: unexpected tool permissions", checks.check(self.root)
                )

    def test_permission_overrides(self):
        path = self.root / ".claude/agents/security-reviewer.md"
        text = path.read_text(encoding="utf-8").replace(", PowerShell", "")
        path.write_text(
            text.replace("tools: ", "permissionMode: bypassPermissions\ntools: "),
            encoding="utf-8",
        )
        with (self.root / ".codex/agents/ci-verifier.toml").open(
            "a", encoding="utf-8"
        ) as file:
            file.write('sandbox_mode = "workspace-write"\n')
        findings = checks.check(self.root)
        self.assertIn("security-reviewer: unexpected tool denials", findings)
        self.assertIn("security-reviewer: unexpected Claude settings", findings)
        self.assertIn("ci-verifier: unexpected Codex settings", findings)

    def test_duplicate_permissions(self):
        with self.assertRaisesRegex(ValueError, "duplicate front matter"):
            checks.frontmatter("---\ntools: Bash\ntools: Read\n---\nText")

    def test_role_drift(self):
        for role in checks.ROLES:
            with self.subTest(role=role):
                path = self.root / f".claude/agents/{role}.md"
                with path.open("a", encoding="utf-8") as file:
                    file.write("\nChanged instructions.\n")
                self.assertIn(f"{role}: instructions differ", checks.check(self.root))

    def test_role_metadata_mismatch(self):
        path = self.root / ".claude/agents/spec-auditor.md"
        text = path.read_text(encoding="utf-8").replace(
            "name: spec-auditor", "name: diff-auditor"
        )
        path.write_text(
            text.replace("description: ", "description: Other "), encoding="utf-8"
        )
        findings = checks.check(self.root)
        self.assertIn("spec-auditor: name mismatch", findings)
        self.assertIn("spec-auditor: description mismatch", findings)

    def test_missing_and_extra_roles(self):
        (self.root / ".claude/agents/spec-auditor.md").unlink()
        (self.root / ".codex/agents/extra.toml").touch()
        findings = checks.check(self.root)
        for client in (".codex", ".claude"):
            self.assertIn(
                f"{client} role list differs from the project roles", findings
            )


if __name__ == "__main__":
    unittest.main()
