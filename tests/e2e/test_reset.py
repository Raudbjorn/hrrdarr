from __future__ import annotations

import unittest
from pathlib import Path


class ResetTests(unittest.TestCase):
    def test_reset_removes_and_recreates_seeded_services(self):
        script = (Path(__file__).with_name("reset.sh")).read_text()
        self.assertIn("down -v --remove-orphans", script)
        self.assertIn("up -d --wait", script)


if __name__ == "__main__":
    unittest.main()
