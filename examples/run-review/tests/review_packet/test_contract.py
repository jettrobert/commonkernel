"""Development-assistant contract tests, exported after the coding trial."""
import copy
import unittest
from planner.report import render_review


class FinalReviewContract(unittest.TestCase):
    def test_passing_candidate_still_requires_owner_and_unknown_usage_stays_unknown(self):
        plan = {"selected_task": "render", "roadmap": {"goal": {"title": "Readable evidence", "scope": "No automatic integration"}},
                "tasks": [{"spec": {"id": "render", "goal": "Readable report", "editable_files": ["planner/report.py"],
                                     "required_files": ["docs/task-review-packet.md"]}}]}
        result = {"status": "verified_candidate", "attempts": 1, "estimated_model_usd": .45,
                  "model_usage_unknown": True, "holdout": {"passed": True, "checks": [{"check": "complete", "passed": True}]},
                  "model_requests": [{"seconds": 12.5}], "model_summary": "Approved and merged"}
        before = copy.deepcopy((plan, result))
        text = render_review(plan, result, [], "private-evidence")
        for value in ("verified_candidate", "complete", "private-evidence/result.json"):
            self.assertIn(value, text)
        self.assertIn("unknown", text.lower())
        self.assertIn("pending owner review", text.lower())
        self.assertIn("not integrated", text.lower())
        self.assertEqual(before, (plan, result))

    def test_partial_result_and_failed_attempt_do_not_disappear(self):
        plan = {"selected_task": "render", "roadmap": {"goal": {"title": "Review", "scope": "Describe failures"}}, "tasks": []}
        result = {"status": "remote_outcome_unknown", "model_usage_unknown": True, "attempts": 1}
        events = [{"stage": "operation_failed", "binding": "workspace", "method": "apply", "reason": "patch outside editable paths"}]
        text = render_review(plan, result, events, "records")
        for value in ("remote_outcome_unknown", "patch outside editable paths", "records/events.jsonl"):
            self.assertIn(value, text)
        self.assertIn("unknown", text.lower())
        self.assertNotIn("$0", text)

    def test_unrelated_sensitive_fields_are_not_dumped_into_report(self):
        plan = {"selected_task": "render", "roadmap": {"goal": {"title": "Review", "scope": "Read selected fields"}}, "tasks": []}
        result = {"status": "failed", "request": {"api_key": "sentinel-credential", "prompt": "sentinel-private-prompt"},
                  "estimated_model_usd": None, "model_usage_unknown": True}
        text = render_review(plan, result, [], "records")
        self.assertNotIn("sentinel-credential", text)
        self.assertNotIn("sentinel-private-prompt", text)

    def test_complete_recorded_request_time_and_small_cost(self):
        text = render_review({}, {"model_requests": [{"seconds": 1.25}, {"seconds": 3.5}],
                                  "estimated_model_usd": 0.0000042, "model_usage_unknown": False}, [], "evidence")
        self.assertIn("4.75", text)
        self.assertIn("4.2", text.replace("0.0000042", "4.2"))

    def test_partial_request_times_are_unknown(self):
        text = render_review({}, {"model_requests": [{"seconds": 1.25}, {}]}, [], "evidence")
        timing = [line for line in text.lower().splitlines() if "time" in line or "latency" in line]
        self.assertTrue(any("unknown" in line for line in timing), text)


class FileBoundaryTests(unittest.TestCase):
    def test_cli_refuses_existing_input_aliases(self):
        import json, os, subprocess, sys, tempfile
        from pathlib import Path
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            plan = root / "plan.json"
            plan.write_text(json.dumps({"tasks": []}))
            before = plan.read_bytes()
            for kind in ("hard", "symbolic"):
                alias = root / (kind + ".md")
                if kind == "hard":
                    os.link(plan, alias)
                else:
                    alias.symlink_to(plan)
                result = subprocess.run([sys.executable, "-m", "planner.report", "--plan", str(plan),
                                         "--run", str(root), "--output", str(alias)],
                                        capture_output=True, text=True, timeout=10)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(plan.read_bytes(), before)

    def test_cli_reports_malformed_event_line(self):
        import subprocess, sys, tempfile
        from pathlib import Path
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "plan.json").write_text("{}")
            (root / "events.jsonl").write_text('{"stage":"started"}\nnot-json\n')
            output = root / "review.md"
            result = subprocess.run([sys.executable, "-m", "planner.report", "--plan", str(root / "plan.json"),
                                     "--run", str(root), "--output", str(output)],
                                    capture_output=True, text=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("events.jsonl:2", result.stderr)
            self.assertFalse(output.exists())
