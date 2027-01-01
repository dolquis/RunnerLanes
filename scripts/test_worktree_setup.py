"""Synthetic checkout tests for the parallel setup helper."""

import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import worktree_setup as setup


class CheckoutTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()

    def test_separate_homes_and_existing_settings(self):
        names = set()
        for label in ("left", "right"):
            root = self.root / label
            root.mkdir()
            (root / ".git").touch()
            (root / "scripts").mkdir()
            setup.prepare_serena(root)
            home = root / ".serena/home"
            self.assertEqual(setup.local_env(root)["SERENA_HOME"], str(home))
            project = root / ".serena/project.yml"
            text = project.read_text(encoding="utf-8")
            self.assertIn('["rust", "python"]', text)
            names.add(text.splitlines()[0])
            for file in (project, home / "serena_config.yml"):
                file.write_text("preserve", encoding="utf-8")
                setup.prepare_serena(root)
                self.assertEqual(file.read_text(encoding="utf-8"), "preserve")
        self.assertEqual(len(names), 2)

    def test_child_ignores_inherited_output_and_project_paths(self):
        overrides = {"CARGO_TARGET_DIR": "outside", "CARGO_BUILD_BUILD_DIR": "outside"}
        with patch.dict(os.environ, overrides):
            env = setup.local_env(self.root)
            self.assertTrue(overrides.keys().isdisjoint(env))
            self.assertEqual(os.environ["CARGO_TARGET_DIR"], "outside")
            self.assertEqual(env["CLAUDE_PROJECT_DIR"], str(self.root))

    def test_individual_actions_match_guide_and_isolate_outputs(self):
        guide = Path(__file__).resolve().parents[1] / "CONTRIBUTING.md"
        expected = re.findall(
            r"^cargo .+$", guide.read_text(encoding="utf-8"), re.MULTILINE
        )
        self.assertEqual(list(setup.CHECKS.values()), expected)
        inherited = {"CARGO_TARGET_DIR": "outside", "CARGO_BUILD_BUILD_DIR": "outside"}
        for key, command in setup.CHECKS.items():
            with (
                self.subTest(action=key),
                patch.dict(os.environ, inherited),
                patch.object(sys, "argv", ["worktree_setup.py", key]),
                patch.object(setup, "checkout", return_value=self.root),
                patch.object(setup, "cargo_dirs") as validate,
                patch.object(setup.subprocess, "run") as run,
            ):
                self.assertEqual(setup.main(), 0)
                env = validate.call_args.args[1]
                self.assertTrue(inherited.keys().isdisjoint(env))
                run.assert_called_once_with(
                    command.split(), cwd=self.root, env=env, check=True
                )

    def test_reject_linked_state_before_initialization(self):
        (self.root / ".git").touch()
        shared = self.root / "shared"
        shared.write_text("preserve", encoding="utf-8")
        config = self.root / ".serena" / "home" / "serena_config.yml"
        config.parent.mkdir(parents=True)
        config.hardlink_to(shared)
        with self.assertRaisesRegex(ValueError, "serena_config"):
            setup.prepare_serena(self.root)
        db = self.root / ".codegraph/codegraph.db"
        db.parent.mkdir()
        db.hardlink_to(shared)
        with (
            patch.object(setup.shutil, "which", return_value="codegraph"),
            patch.object(setup.subprocess, "run") as run,
            self.assertRaisesRegex(ValueError, "codegraph.db"),
        ):
            setup.sync_graph(self.root, {})
        run.assert_not_called()

    def test_retry_only_a_busy_graph(self):
        import json

        db = self.root / ".codegraph/codegraph.db"
        db.parent.mkdir()
        db.touch()
        for busy in (True, False):
            failure = subprocess.CompletedProcess(
                ["codegraph", "sync"],
                1,
                stdout=b"Sync could not acquire the file lock"
                if busy
                else b"wrong checkout",
            )
            status = json.dumps(
                {"projectPath": str(self.root), "fileCount": 1}
            ).encode()
            with (
                self.subTest(busy=busy),
                patch.object(setup.shutil, "which", return_value="codegraph"),
                patch.object(
                    setup.subprocess, "run", side_effect=[failure, None]
                ) as run,
                patch.object(setup.subprocess, "check_output", return_value=status),
                patch.object(setup.time, "sleep") as sleep,
                patch("builtins.print"),
            ):
                if busy:
                    setup.sync_graph(self.root, {})
                    sleep.assert_called_once()
                    self.assertEqual(run.call_count, 2)
                else:
                    with self.assertRaises(subprocess.CalledProcessError):
                        setup.sync_graph(self.root, {})
                    sleep.assert_not_called()
                    run.assert_called_once()

    def test_reject_shared_build(self):
        (self.root / "Cargo.toml").touch()
        with (
            patch.object(
                setup.subprocess,
                "check_output",
                return_value=b'{"build_directory":"../shared"}',
            ),
            self.assertRaises(ValueError),
        ):
            setup.cargo_dirs(self.root, {})


if __name__ == "__main__":
    unittest.main()
