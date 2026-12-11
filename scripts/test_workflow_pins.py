import re
import unittest
from pathlib import Path

WORKFLOWS = Path(__file__).resolve().parent.parent / ".github" / "workflows"


class WorkflowPinTests(unittest.TestCase):
    def test_every_action_is_pinned_to_a_commit(self):
        # A tag can be moved to other code. Dependabot reads the version in the comment (issue 238).
        uses = [
            (path.name, line.strip())
            for path in sorted(WORKFLOWS.glob("*.y*ml"))
            for line in path.read_text(encoding="utf-8").splitlines()
            if re.match(r"\s*(- )?uses:", line)
        ]
        self.assertTrue(uses)
        pinned = re.compile(r"uses: [\w./-]+@[0-9a-f]{40} # v\d+\.\d+(\.\d+)?$")
        self.assertEqual([], [use for use in uses if not pinned.search(use[1])])


if __name__ == "__main__":
    unittest.main()
