# Reviewing a coding run

A coding agent can say that it finished while its checks say something else.
This example makes the recorded evidence readable before a maintainer decides
what to accept. It proposes a Markdown report, not an automatic approval.

The [standalone example](../../examples/run-review/README.md) contains an
agent-written Python module, tests and guide. Gila controlled the private
patch-and-repair run that produced them. Python currently implements the report;
this contribution adds no language syntax or kernel requirement.

## Follow one example

From the public repository root:

```sh
cd examples/run-review
python3 -m planner.report --plan examples/review-report/plan.json --run examples/review-report --output review.md
```

All inputs in that command are invented fixtures. The command reads three files:

1. `plan.json` describes the intended goal, scope, selected task and expected files.
2. `result.json` records the outcome, attempts, final checks and model receipts.
3. `events.jsonl` records the sequence, including an earlier failed attempt.

`main()` loads those inputs and calls `render_review()`. The renderer selects the
known reporting fields and returns Markdown without changing its inputs. The CLI
writes that Markdown to the requested output file. It refuses an output that
would overwrite an input.

The fixture has two model receipts: 4.25 seconds and 2.5 seconds. Their cumulative
recorded model-call time is **6.75 seconds**. This is not total task duration.
Its estimated model cost is **$0.0042**, and its final check passed. The earlier
failure still appears. The owner decision remains **pending owner review** and
**not integrated**. Missing or incomplete usage does not become a zero cost or a
known timing total.

Read the [module](../../examples/run-review/planner/report.py),
[agent-written tests](../../examples/run-review/tests/review_packet/test_report.py)
and [agent-written guide](../../examples/run-review/docs/task-review-packet.md).
The guide's `planner report` command refers to private CLI integration; use the
standalone command above in this public checkout.

## Why this boundary

A report is a projection of evidence: it makes selected facts easier to inspect.
It does not rerun checks, prove the recording truthful, accept a goal, integrate a
patch or publish anything. Only an explicit human decision can close this
project's understanding review. That is the policy of this development workflow,
not a universal Gila language rule.

We kept the module independent of the private runtime so readers can inspect and
run it without Modal, a provider account or a Gila installation. A richer UI can
consume the same evidence later. This first version keeps ordinary Markdown,
explicit paths and the Python standard library.

Arbitrary result fields are not dumped into reports, but selected free text can
still contain private material or misleading Markdown. Inspect it before sharing.
Numeric display uses six significant digits. An empty events file is currently
reported the same way as a missing events file. This tool is not a sanitizer, an
evidence signature verifier or a durable session system. Check outcomes describe the supplied cases, not correctness for every
possible input.

## Review the contribution

The private model run and its failures are described in the
[development report](../development/2026-12-10-run-review.md). Its operational
records stay private; the example and tests are publicly reproducible. CI runs
those tests without live inference. The [change record](../changes/2026-12-10-run-review.json)
identifies the implementation, docs and verification.

Robert's understanding and acceptance remain pending. The review decision is
whether this report exposes enough evidence to judge a coding contribution and
whether its implementation is clear enough to maintain.
