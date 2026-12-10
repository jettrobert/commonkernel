# Review packet renderer

`planner/report.py` turns a saved plan and run directory into a Markdown review
packet. It uses only the standard library and does not import the runtime or
provider modules.

## Usage

```
python3 -m planner.report --plan plan.json --run evidence --output review.md
python3 planner/report.py --plan plan.json --run evidence --output review.md
python3 -m planner report --plan plan.json --run evidence --output review.md
```

The `planner` module delegates `report` to `planner.report.main` before the
parent parser validates arguments, so `--plan`, `--run` and `--output` are
accepted by the `report` subcommand and `report --help` shows the report
options. The `plan` and `calibrate` subcommands keep their own validation.

The `--run` directory is read for `result.json` and `events.jsonl` when present.
Missing files are shown as missing/unknown, not as success or zero. Malformed
JSON or a non-object JSON root fails with a clear error. The output path may not
overwrite the plan, result or events file (checked with `samefile`, so hard links
and symlinks are refused too).

## Example

Using `examples/review-report/` (synthetic values, not a real run):

```
python3 -m planner.report --plan examples/review-report/plan.json \
  --run examples/review-report --output /tmp/review.md
```

The report shows the goal, scope, selected task, intended files, recorded status,
attempts, checks and failures, cost and recorded model-call time, event feedback,
and links to `result.json` and `events.jsonl`.

## Unknowns and limits

- Missing or uncertain usage is reported as unknown; a tiny known cost keeps its
  precision (e.g. `$0.0042`).
- Recorded model-call time is the sum of valid `model_requests[].seconds`; it is
  not full elapsed time and cannot prove unrecorded requests never happened.
- Only a boolean `true` counts as a passed check; missing outcomes are unknown.
- Model claims never override check failures.
- The report always states **pending owner review** and **not integrated**.
- Markdown rendering is not redaction; inspect a report before sharing.

Tests are proposed in `tests/review_packet/test_report.py`; they have not been
run by the evaluator yet.
