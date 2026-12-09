import importlib.util
import unittest
from pathlib import Path

CHART = Path(__file__).resolve().parent.parent / "docs/evidence/read-write-speed/chart.py"
spec = importlib.util.spec_from_file_location("read_chart", CHART)
chart = importlib.util.module_from_spec(spec)
spec.loader.exec_module(chart)


class ReadChartTests(unittest.TestCase):
    def test_rows_take_the_p50_columns_without_their_ranges(self):
        table = "text\n\n| Log | Read | Before p50 | After p50 |\n|---|---|---|---|\n| 43 segments | Scan | 191.5 (191.4–192.0) | 2.2 (2.2–2.2) |\n\nmore"
        self.assertEqual(chart.rows(table), [("43 segments", "Scan", "191.5", "2.2")])

    def test_the_images_match_the_table(self):
        for path, svg in chart.images().items():
            self.assertEqual(path.read_text(encoding="utf-8"), svg, f"{path.name} is stale: run {CHART.name}")


if __name__ == "__main__":
    unittest.main()
