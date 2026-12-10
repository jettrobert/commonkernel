"""Render a readable Markdown review packet from saved plan/run evidence.

Standard library only. Reads nothing implicitly; never mutates inputs.
"""
import argparse
import json
import math
import os
import sys
from pathlib import Path


def _num(value):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    if not math.isfinite(value) or value < 0:
        return None
    return value


def _fmt(value):
    return format(value, "g")


def _cost(result):
    if not isinstance(result, dict):
        return "unknown"
    if result.get("model_usage_unknown") is True:
        return "unknown (usage uncertain)"
    value = _num(result.get("estimated_model_usd"))
    return "unknown" if value is None else "$" + _fmt(value)


def _timing(result):
    if not isinstance(result, dict):
        return "unknown"
    if result.get("model_usage_unknown") is True:
        return "unknown (usage uncertain)"
    requests = result.get("model_requests")
    if not isinstance(requests, list) or not requests:
        return "unknown"
    total = 0.0
    for request in requests:
        seconds = _num(request.get("seconds")) if isinstance(request, dict) else None
        if seconds is None:
            return "unknown (incomplete receipts)"
        total += seconds
    return _fmt(total) + " s recorded model-call time"


def _checks(checks):
    lines = []
    if not isinstance(checks, list):
        return lines
    for check in checks:
        if not isinstance(check, dict):
            continue
        name = check.get("check")
        name = name if isinstance(name, str) and name else "unnamed check"
        passed = check.get("passed")
        state = "passed" if passed is True else ("failed" if passed is False else "unknown")
        lines.append("- `%s`: %s" % (name, state))
    return lines


def _task(plan):
    if not isinstance(plan, dict):
        return None
    selected = plan.get("selected_task")
    tasks = plan.get("tasks")
    if not isinstance(tasks, list):
        return None
    for task in tasks:
        spec = task.get("spec") if isinstance(task, dict) else None
        if isinstance(spec, dict) and spec.get("id") == selected:
            return spec
    return None


def _files(spec, key):
    values = spec.get(key) if isinstance(spec, dict) else None
    if not isinstance(values, list):
        return "unknown"
    names = [v for v in values if isinstance(v, str) and v]
    return ", ".join("`%s`" % v for v in names) if names else "none recorded"


def render_review(plan, result, events, evidence_dir):
    plan = plan if isinstance(plan, dict) else {}
    roadmap = plan.get("roadmap") if isinstance(plan.get("roadmap"), dict) else {}
    goal = roadmap.get("goal") if isinstance(roadmap.get("goal"), dict) else {}
    spec = _task(plan)
    base = str(evidence_dir).rstrip("/") or "."
    out = ["# Review packet", ""]
    out.append("**Decision: pending owner review. Code is not integrated.**")
    out.append("")
    out.append("## Goal and scope")
    out.append("- Goal: %s" % (goal.get("title") or "unknown"))
    if goal.get("objective"):
        out.append("- Objective: %s" % goal["objective"])
    out.append("- Scope: %s" % (goal.get("scope") or "unknown"))
    out.append("- Selected task: %s" % (plan.get("selected_task") or "unknown"))
    if spec:
        out.append("- Task goal: %s" % (spec.get("goal") or "unknown"))
    out.append("")
    out.append("## Intended files")
    out.append("- Editable: %s" % _files(spec, "editable_files"))
    out.append("- Required tests/docs: %s" % _files(spec, "required_files"))
    out.append("")
    out.append("## Recorded run")
    if result is None:
        out.append("- Result: missing (no result.json supplied); outcome unknown.")
    elif not isinstance(result, dict):
        out.append("- Result: malformed; outcome unknown.")
    else:
        out.append("- Status: %s" % (result.get("status") or "unknown"))
        attempts = result.get("attempts")
        out.append("- Attempts: %s" % (attempts if isinstance(attempts, int) and not isinstance(attempts, bool) else "unknown"))
        if result.get("error"):
            out.append("- Error: %s" % result["error"])
        if result.get("failure_type"):
            out.append("- Failure type: %s" % result["failure_type"])
        holdout = result.get("holdout") if isinstance(result.get("holdout"), dict) else None
        if holdout is not None:
            passed = holdout.get("passed")
            state = "passed" if passed is True else ("failed" if passed is False else "unknown")
            out.append("- Final checks: %s" % state)
            if holdout.get("feedback"):
                out.append("- Final feedback: %s" % holdout["feedback"])
            out.extend(_checks(holdout.get("checks")))
        else:
            out.append("- Final checks: unknown (not recorded)")
    out.append("")
    out.append("## Cost and timing")
    out.append("- Estimated model cost: %s" % _cost(result))
    out.append("- Recorded model-call time: %s" % _timing(result))
    if isinstance(result, dict) and _num(result.get("elapsed_seconds")) is not None:
        out.append("- Outer elapsed time: %s s" % _fmt(result["elapsed_seconds"]))
    out.append("")
    out.append("## Events")
    if not isinstance(events, list) or not events:
        out.append("- Events: missing (no events.jsonl supplied).")
    else:
        for event in events:
            if not isinstance(event, dict):
                continue
            stage = event.get("stage") or "unknown"
            line = "- %s" % stage
            if event.get("attempt") is not None:
                line += " (attempt %s)" % event["attempt"]
            if event.get("passed") is False:
                line += ": failed"
            elif event.get("passed") is True:
                line += ": passed"
            out.append(line)
            if event.get("reason"):
                out.append("  - reason: %s" % event["reason"])
            if event.get("feedback"):
                out.append("  - feedback: %s" % event["feedback"])
            out.extend("  " + c for c in _checks(event.get("checks")))
    out.append("")
    out.append("## Evidence")
    out.append("- [result.json](%s/result.json)" % base)
    out.append("- [events.jsonl](%s/events.jsonl)" % base)
    out.append("")
    out.append("## Decision requested")
    out.append("Owner review is pending; the code is not integrated. Inspect the evidence before sharing.")
    out.append("")
    return "\n".join(out)


def _same(a, b):
    try:
        return os.path.samefile(a, b)
    except OSError:
        return False


def _load_json(path):
    data = json.loads(Path(path).read_text())
    if not isinstance(data, dict):
        raise ValueError("%s: JSON root must be an object" % path)
    return data


def _load_events(path):
    events = []
    for number, line in enumerate(Path(path).read_text().splitlines(), 1):
        if not line.strip():
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError as exc:
            raise ValueError("%s:%d: invalid JSON: %s" % (path, number, exc))
        if not isinstance(event, dict):
            raise ValueError("%s:%d: event must be an object" % (path, number))
        events.append(event)
    return events


def main(argv=None):
    parser = argparse.ArgumentParser(description="Render a Markdown review packet.")
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--run", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    result_path = args.run / "result.json"
    events_path = args.run / "events.jsonl"
    inputs = [args.plan, result_path, events_path]
    for path in inputs:
        if _same(args.output, path):
            print("error: --output must not overwrite an input file", file=sys.stderr)
            return 2
    try:
        plan = _load_json(args.plan)
        result = _load_json(result_path) if result_path.exists() else None
        events = _load_events(events_path) if events_path.exists() else []
    except (OSError, ValueError) as exc:
        print("error: %s" % exc, file=sys.stderr)
        return 2
    text = render_review(plan, result, events, str(args.run))
    try:
        args.output.write_text(text)
    except OSError as exc:
        print("error: %s" % exc, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
