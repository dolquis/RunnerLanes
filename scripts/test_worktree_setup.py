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

WORKSPACES = ("", "tools/dependencies", "services/github")


class CheckoutTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()

    def test_setup_and_clients_leave_serena_unconfigured(self):
        (self.root / ".git").touch()
        for args in ([], ["setup"], ["codex"], ["claude"]):
            with (
                self.subTest(args=args),
                patch.dict(os.environ, {}, clear=True),
                patch.object(sys, "argv", ["worktree_setup.py", *args]),
                patch.object(setup, "checkout", return_value=self.root),
                patch.object(setup, "cargo_dirs") as validate,
                patch.object(setup, "sync_graph") as sync,
                patch.object(setup.subprocess, "call", return_value=0) as launch,
                patch.object(setup.subprocess, "run") as run,
            ):
                self.assertEqual(setup.main(), 0)
                env = validate.call_args.args[1]
                self.assertNotIn("SERENA_HOME", env)
                self.assertFalse((self.root / ".serena").exists())
                sync.assert_called_once_with(self.root, env)
                run.assert_not_called()
                if args in (["codex"], ["claude"]):
                    launch.assert_called_once_with(args, cwd=self.root, env=env)
                else:
                    launch.assert_not_called()

    def test_removed_index_action_fails_before_checkout(self):
        with (
            patch.object(sys, "argv", ["worktree_setup.py", "index"]),
            patch.object(sys, "stderr"),
            patch.object(setup, "checkout") as checkout,
            self.assertRaises(SystemExit) as error,
        ):
            setup.main()
        self.assertEqual(error.exception.code, 2)
        checkout.assert_not_called()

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
        shared = self.root / "shared"
        shared.write_text("preserve", encoding="utf-8")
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
        for workspace in WORKSPACES:
            root = self.root / (workspace or "root").replace("/", "-")
            manifest = root / workspace / "Cargo.toml"
            manifest.parent.mkdir(parents=True)
            manifest.touch()
            with (
                self.subTest(workspace=workspace),
                patch.object(
                    setup.subprocess,
                    "check_output",
                    return_value=b'{"build_directory":"../shared"}',
                ),
                self.assertRaises(ValueError),
            ):
                setup.cargo_dirs(root, {})

    def test_checkout_examines_the_output_of_each_workspace(self):
        planner = self.root / "crates/planner/Cargo.toml"
        planner.parent.mkdir(parents=True)
        planner.touch()
        for workspace in WORKSPACES:
            directory = f"{workspace}/target".lstrip("/")

            def output(*args, directory=directory):
                if "rev-parse" in args:
                    return str(self.root)
                return "tracked" if args[1:] == ("ls-files", "--", directory) else ""

            with (
                self.subTest(workspace=workspace),
                patch.object(setup.Path, "cwd", return_value=self.root),
                patch.object(setup, "output", side_effect=output),
                self.assertRaisesRegex(ValueError, f"Tracked files in {directory}$"),
            ):
                setup.checkout()


if __name__ == "__main__":
    unittest.main()
