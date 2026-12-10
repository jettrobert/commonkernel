import copy
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from planner.report import render_review


PLAN = {"selected_task": "example-report", "roadmap": {"goal": {"title": "Explain a run", "scope": "Reports only"}},
        "tasks": [{"spec": {"id": "example-report", "goal": "Render", "editable_files": ["planner/report.py"],
                             "required_files": ["tests/review_packet/test_report.py", "docs/task-review-packet.md"]}}]}


class ReportTests(unittest.TestCase):
    def test_failed_check_overrides_claim(self):
        result = {"status": "holdout_failed", "attempts": 2, "estimated_model_usd": .03,
                  "model_usage_unknown": False, "holdout": {"passed": False, "checks": [{"check": "truth", "passed": False}]},
                  "model_summary": "All checks passed!"}
        events = [{"stage": "development_checks_finished", "passed": False, "feedback": "first attempt was wrong"}]
        original = copy.deepcopy((PLAN, result, events))
        text = render_review(PLAN, result, events, "evidence")
        for value in ("Explain a run", "Reports only", "holdout_failed", "truth", "first attempt was wrong",
                      "planner/report.py", "docs/task-review-packet.md", "0.03", "evidence/result.json", "evidence/events.jsonl"):
            self.assertIn(value, text)
        self.assertIn("pending owner review", text.lower())
        self.assertIn("not integrated", text.lower())
        self.assertEqual(original, (PLAN, result, events))

    def test_missing_result_is_unknown(self):
        text = render_review(PLAN, None, [], "evidence")
        self.assertIn("missing", text.lower())
        self.assertIn("unknown", text.lower())
        self.assertIn("pending owner review", text.lower())
        self.assertNotIn("$0", text)

    def test_tiny_cost_and_timing(self):
        result = {"status": "verified_candidate", "attempts": 2, "model_usage_unknown": False,
                  "estimated_model_usd": 0.0042, "model_requests": [{"seconds": 4.25}, {"seconds": 2.5}]}
        text = render_review(PLAN, result, [], "evidence")
        self.assertIn("0.0042", text)
        self.assertIn("6.75", text)

    def test_uncertain_usage_is_unknown(self):
        result = {"status": "failed", "model_usage_unknown": True, "estimated_model_usd": 0.01,
                  "model_requests": [{"seconds": 1.0}]}
        text = render_review(PLAN, result, [], "evidence")
        self.assertIn("unknown", text.lower())
        self.assertNotIn("$0.01", text)

    def test_missing_events_visible(self):
        text = render_review(PLAN, {"status": "failed"}, [], "evidence")
        self.assertIn("missing", text.lower())

    def test_cli_and_overwrite_protection(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "plan.json").write_text(json.dumps(PLAN))
            (root / "run").mkdir()
            (root / "run/result.json").write_text(json.dumps({"status": "failed", "model_usage_unknown": True}))
            (root / "run/events.jsonl").write_text(json.dumps({"stage": "operation_failed", "reason": "CLI evidence"}) + "\n")
            before = (root / "plan.json").read_bytes()
            process = subprocess.run([sys.executable, "-m", "planner.report", "--plan", str(root / "plan.json"),
                                      "--run", str(root / "run"), "--output", str(root / "review.md")],
                                     capture_output=True, text=True, timeout=10)
            self.assertEqual(process.returncode, 0, process.stderr)
            text = (root / "review.md").read_text()
            self.assertIn("CLI evidence", text)
            self.assertEqual(before, (root / "plan.json").read_bytes())
            bad = subprocess.run([sys.executable, "-m", "planner.report", "--plan", str(root / "plan.json"),
                                  "--run", str(root / "run"), "--output", str(root / "plan.json")],
                                 capture_output=True, text=True, timeout=10)
            self.assertNotEqual(bad.returncode, 0)
            self.assertEqual(before, (root / "plan.json").read_bytes())

    def test_wrong_json_root_is_clear_error(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "plan.json").write_text("[]")
            (root / "run").mkdir()
            process = subprocess.run([sys.executable, "-m", "planner.report", "--plan", str(root / "plan.json"),
                                      "--run", str(root / "run"), "--output", str(root / "review.md")],
                                     capture_output=True, text=True, timeout=10)
            self.assertNotEqual(process.returncode, 0)
            self.assertIn("object", process.stderr.lower())


if __name__ == "__main__":
    unittest.main()
