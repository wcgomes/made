#!/usr/bin/env python3
"""Tests for browser-notices.py and for the notices that it wrote."""

from __future__ import annotations

import base64
import hashlib
import importlib.util
import io
import json
import tarfile
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("browser_notices", HERE / "browser-notices.py")
notices = importlib.util.module_from_spec(spec)
spec.loader.exec_module(notices)

LOCK = """lockfileVersion: '9.0'

importers:

  .:
    dependencies:
      root-only:
        specifier: ^1.0.0
        version: 1.0.0

  packages/dashboard:
    dependencies:
      '@scope/ui':
        specifier: ^1.0.0
        version: 1.0.0(react@19.0.0)
    devDependencies:
      build-tool:
        specifier: ^1.0.0
        version: 1.0.0

packages:

  '@scope/ui@1.0.0':
    resolution: {integrity: sha512-A==}

  react@19.0.0:
    resolution: {integrity: sha512-B==}

snapshots:

  '@scope/ui@1.0.0(react@19.0.0)':
    dependencies:
      '@types/react': 19.0.0
      other: react@19.0.0
    optionalDependencies:
      native: 1.0.0

  react@19.0.0: {}
"""


class LockTest(unittest.TestCase):
    def test_only_what_the_dashboard_runs_is_followed(self) -> None:
        importers = notices.lock_blocks(LOCK, "importers")
        self.assertEqual(sorted(importers), [".", "packages/dashboard"])
        wanted = notices.dependencies(importers["packages/dashboard"], 4)
        self.assertEqual(wanted, [("@scope/ui", "1.0.0(react@19.0.0)")])
        snapshots = notices.lock_blocks(LOCK, "snapshots")
        self.assertEqual(snapshots["react@19.0.0"], [])
        found = notices.dependencies(snapshots[notices.package_key(*wanted[0])], 4)
        self.assertEqual([notices.package_key(*pair) for pair in found], ["@types/react@19.0.0", "react@19.0.0"])


class PackageTest(unittest.TestCase):
    def test_an_archive_is_opened_only_with_the_hash_of_the_lock(self) -> None:
        with tempfile.TemporaryDirectory() as raw:
            archive = Path(raw) / "@scope+ui-1.0.0.tgz"
            with tarfile.open(archive, "w:gz") as files:
                for name, text in (("package.json", '{"license": "MIT"}'), ("LICENSE", "the text"), ("license.js", "no")):
                    member = tarfile.TarInfo(f"package/{name}")
                    member.size = len(text)
                    files.addfile(member, io.BytesIO(text.encode()))
            integrity = base64.b64encode(hashlib.sha512(archive.read_bytes()).digest()).decode()
            component = notices.package("@scope/ui", "1.0.0", integrity, Path(raw))
            self.assertEqual((component.license, component.texts), ("MIT", ["the text"]))
            with self.assertRaisesRegex(SystemExit, "hash mismatch"):
                notices.package("@scope/ui", "1.0.0", "A==", Path(raw))


class WriteTest(unittest.TestCase):
    def test_a_text_appears_once_for_all_its_components(self) -> None:
        def component(name: str, declared: str, *texts: str):
            return notices.Component(name, "1", declared, "https://example.invalid", list(texts))

        text = notices.write("9", "APACHE", [("Parts", [
            component("a", "MIT", "same  text"), component("b", "MIT", "same\ntext"),
            component("c", "MIT"), component("d", "MIT OR Apache-2.0")])])
        self.assertIn("For: a 1, b 1\n", text)
        self.assertIn("For: c 1\n", text)
        self.assertNotIn("For: d 1", text)
        with self.assertRaises(SystemExit):
            notices.write("9", "APACHE", [("Parts", [component("e", "Zlib")])])


class CommittedTest(unittest.TestCase):
    def test_the_committed_file_is_for_the_pinned_version_and_names_every_part(self) -> None:
        text = notices.NOTICES.read_text(encoding="utf-8")
        version = json.loads(notices.PINS.read_text(encoding="utf-8"))["version"]
        self.assertTrue(text.startswith(f"Third-party notices for agent-browser {version}\n"))
        for part in ("Mozilla Public License", "https://github.com/dequelabs/axe-core/tree/v", "React DevTools",
                     "\nrustls ", "\nreact ", "\nnext ", "\nGeist font", "SIL OPEN FONT LICENSE"):
            self.assertIn(part, text)


if __name__ == "__main__":
    unittest.main()
