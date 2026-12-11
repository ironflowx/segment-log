"""The charts of docs/evidence/issue234 and issue235 match the tables of their records."""
import importlib.util
import unittest
from pathlib import Path

EVIDENCE = Path(__file__).resolve().parent.parent / "docs/evidence"


def load(issue):
    spec = importlib.util.spec_from_file_location(f"{issue}_chart", EVIDENCE / issue / "chart.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class ChartTests(unittest.TestCase):
    def test_the_images_match_their_tables(self):
        for issue in ("issue234", "issue235"):
            chart = load(issue)
            self.assertEqual(chart.IMAGE.read_text(encoding="utf-8"), chart.image(), f"stale: run {issue}/chart.py")

    def test_a_changed_number_changes_the_image(self):
        for issue, before, after in (("issue234", "| 149.2 (", "| 151.7 ("), ("issue235", "| 114 (107", "| 123 (107")):
            chart = load(issue)
            table = (EVIDENCE / issue / "README.md").read_text(encoding="utf-8")
            self.assertEqual(table.count(before), 1)
            self.assertNotEqual(chart.image(table.replace(before, after)), chart.image(table))


if __name__ == "__main__":
    unittest.main()
