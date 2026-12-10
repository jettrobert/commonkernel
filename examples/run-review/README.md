# Review a saved coding run

This standalone Python example turns a saved plan, result and event log into a
Markdown review packet. It is tooling produced by a private Gila coding run,
not a Gila interpreter or a required Common Kernel agent architecture.

From the repository root, using Python 3.10 or newer:

```sh
cd examples/run-review
python3 -m planner.report --plan examples/review-report/plan.json --run examples/review-report --output review.md
python3 -m unittest discover -s tests/review_packet -p 'test_*.py'
```

No packages, credentials, network or model calls are required. All supplied inputs
are synthetic. The sample records two requests (4.25 and 2.5 seconds), a $0.0042
estimate, a failed earlier attempt and a passing final check. Passing checks still
leave the decision **pending owner review** and the candidate **not integrated**.

Read the [agent-written guide](docs/task-review-packet.md) and the
[walkthrough](../../docs/glia/reviewing-runs.md). The guide also describes a private
`python3 -m planner report` integration; this public example supplies only the
standalone `python3 -m planner.report` and `python3 planner/report.py` commands.
The renderer and CLI use only the standard library. Inspect free-text fields
before sharing reports: this is not a redaction tool.

The implementation, `test_report.py` and guide are copied unchanged from the
DeepSeek candidate. Packaging, fixtures, independent contract tests, CI and the
walkthrough were supplied by the development assistant. `provenance.json` records
hashes so those boundaries can be checked. The guide preserves the author's
pre-evaluation wording; the development report records the checks actually run. The private harness and operational
recordings are not part of this example.
