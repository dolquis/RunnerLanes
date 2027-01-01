"""Use synthetic text in a temporary directory. Never read a developer's policy."""

import contextlib
import io
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import vendor_agents as vendor


class VendorTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.policy = self.root / "policy.toml"
        self.policy.write_text("", encoding="utf-8")
        self.initial = {name: "original\n" for name in vendor.FILES}
        self.name = vendor.FILES[0]
        self.candidate = {**self.initial, self.name: "new\n"}
        for path, data in {
            **self.initial,
            vendor.MANIFEST: vendor.manifest(self.initial),
        }.items():
            file = self.root / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text(data, encoding="utf-8")
        for method in ("scan", "git"):
            mock = patch.object(vendor, method)
            self.addCleanup(mock.stop)
            setattr(self, method, mock.start())
        self.output = io.StringIO()
        capture = contextlib.redirect_stdout(self.output)
        capture.__enter__()
        self.addCleanup(capture.__exit__, None, None, None)

    def run_update(self, revision="a", preview=False, approval=None):
        with patch.object(vendor, "prepare", return_value=(revision, self.candidate)):
            return vendor.update(self.root, self.policy, preview, approval)

    def test_review_then_update(self):
        self.assertEqual(self.run_update(preview=True), 1)
        self.assertEqual(vendor.verify(self.root), self.initial)
        digest = self.output.getvalue().split()[-1]
        with self.assertRaises(ValueError):
            self.run_update(revision="b", approval=digest)
        self.assertEqual(vendor.verify(self.root), self.initial)
        self.assertEqual(self.run_update(approval=digest), 0)
        self.assertEqual(vendor.verify(self.root), self.candidate)
        self.assertEqual(self.run_update(), 0)
        self.git.assert_called_once_with(
            self.root, "config", "--local", "runnerlanes.vendorRevision", "a"
        )

    def test_another_valid_distribution_invalidates_the_review(self):
        self.run_update(preview=True)
        digest = self.output.getvalue().split()[-1]
        other = {**self.initial, self.name: "alternative\n"}
        (self.root / self.name).write_text(other[self.name], encoding="utf-8")
        (self.root / vendor.MANIFEST).write_text(
            vendor.manifest(other), encoding="utf-8"
        )
        with self.assertRaises(ValueError):
            self.run_update(approval=digest)
        self.assertEqual(vendor.verify(self.root), other)

    def test_locked_manifest_restores_initial_files(self):
        self.run_update(preview=True)
        digest = self.output.getvalue().split()[-1]
        replace = Path.replace

        def lock_manifest(path, dest):
            if dest.name == "VENDORED.md":
                raise PermissionError("locked")
            return replace(path, dest)

        with (
            patch.object(Path, "replace", lock_manifest),
            self.assertRaises(PermissionError),
        ):
            self.run_update(approval=digest)
        self.assertEqual(vendor.verify(self.root), self.initial)
        self.assertEqual(list(self.root.rglob("*.pending")), [])
        self.git.assert_not_called()

    def test_local_edit_stops_update(self):
        (self.root / self.name).write_text("local edit", encoding="utf-8")
        with self.assertRaises(ValueError):
            self.run_update(approval="any")
        self.assertEqual(
            (self.root / self.name).read_text(encoding="utf-8"), "local edit"
        )
        self.git.assert_not_called()

    def test_scan_failure_prevents_preview(self):
        self.scan.side_effect = ValueError("scan failed")
        with self.assertRaises(ValueError):
            self.run_update(preview=True)
        self.assertNotIn("+new", self.output.getvalue())
        self.assertEqual(vendor.verify(self.root), self.initial)

    def test_replacement_and_exclusions(self):
        policy = {
            "source": ".",
            "origin": "demo",
            "replace": [{"path": self.name, "old": "original", "new": "public"}],
            "forbid": ["blocked"],
        }
        self.git.side_effect = ["demo", "a", *self.initial.values()]
        _, files = vendor.prepare(policy)
        self.assertEqual(files[self.name], "public\n")
        for text in ["original BLOCKED\n", "different\n", "original original\n"]:
            self.git.side_effect = ["demo", "a", text, *list(self.initial.values())[1:]]
            with self.assertRaises(ValueError):
                vendor.prepare(policy)
        self.git.side_effect = ["other"]
        with self.assertRaises(ValueError):
            vendor.prepare(policy)


if __name__ == "__main__":
    unittest.main()
