import importlib.util
import re
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("release_prep", Path(__file__).with_name("release-prep.py"))
prep = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prep)


class ReleasePrepTests(unittest.TestCase):
    def setUp(self):
        # The real files, so that a version string that moves fails here and not at a release.
        self.files = prep.read()
        self.files["CHANGELOG.md"] = "# Changelog\n\n## Unreleased\n\n### Fixed\n\n- A fix.\n"

    def test_every_version_string_moves_and_the_changelog_is_dated(self):
        changed = prep.prepare(self.files, "99.0.1", "2026-12-09")
        self.assertEqual(set(changed), {path for path, _ in prep.EDITS} | {"CHANGELOG.md"})
        for path, shape in prep.EDITS:
            self.assertIn(shape.format("99.0.1"), changed[path])
        self.assertRegex(
            changed["CHANGELOG.md"],
            r"\n## 99\.0\.1 - 2026-12-09\n\n- \*\*Speaks protocol versions:\*\* \d.*\.\n\n### Fixed\n",
        )

    def test_a_stale_version_string_is_refused(self):
        self.files["README.md"] = self.files["README.md"].replace("**Status: ", "**Status: 9", 1)
        with self.assertRaisesRegex(ValueError, "README.md"):
            prep.prepare(self.files, "99.0.1", "2026-12-09")

    def test_a_changelog_with_nothing_unreleased_is_refused(self):
        self.files["CHANGELOG.md"] = "# Changelog\n"
        with self.assertRaisesRegex(ValueError, "Unreleased"):
            prep.prepare(self.files, "99.0.1", "2026-12-09")

    def test_an_api_break_is_refused_in_a_patch_release(self):
        self.files["CHANGELOG.md"] = "# Changelog\n\n## Unreleased\n\n### API breaks\n\n- A break.\n\n## 0.0.1\n"
        major, minor = re.search(r'\nversion = "(\d+)\.(\d+)\.', self.files["Cargo.toml"]).groups()
        with self.assertRaisesRegex(ValueError, "API breaks"):
            prep.prepare(self.files, f"{major}.{minor}.999", "2026-12-09")

    def test_an_api_break_is_released_in_a_minor_release(self):
        self.files["CHANGELOG.md"] = "# Changelog\n\n## Unreleased\n\n### API breaks\n\n- A break.\n"
        self.assertIn("### API breaks", prep.prepare(self.files, "99.0.0", "2026-12-09")["CHANGELOG.md"])

    def test_a_bad_version_is_refused(self):
        for version in ("v1.0.0", "1.0", ""):
            with self.assertRaisesRegex(ValueError, "not a version"):
                prep.prepare(self.files, version, "2026-12-09")

    def test_a_prepared_tree_passes_the_release_check(self):
        self.files.update(prep.prepare(self.files, "99.0.1", "2026-12-09"))
        prep.check(self.files, "99.0.1")

    def test_the_release_check_refuses_each_stale_version_string(self):
        self.files.update(prep.prepare(self.files, "99.0.1", "2026-12-09"))
        for path, shape in prep.EDITS:
            stale = self.files[path].replace(shape.format("99.0.1"), shape.format("99.0.0"), 1)
            with self.subTest(path=path, shape=shape), self.assertRaisesRegex(ValueError, re.escape(path)):
                prep.check({**self.files, path: stale}, "99.0.1")

    def test_the_release_check_refuses_a_changelog_without_the_version(self):
        self.files.update(prep.prepare(self.files, "99.0.1", "2026-12-09"))
        self.files["CHANGELOG.md"] = "# Changelog\n\n## Unreleased\n"
        with self.assertRaisesRegex(ValueError, "CHANGELOG.md"):
            prep.check(self.files, "99.0.1")


if __name__ == "__main__":
    unittest.main()
