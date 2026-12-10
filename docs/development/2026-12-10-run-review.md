# Development report: a readable run reviewer

A standalone reporting example is ready for maintainer review. DeepSeek wrote its
Python implementation, regression tests and usage guide during private Gila coding
work on 9–10 December 2026. The development assistant supplied the task contract,
review feedback, independent checks and publication packaging.

This is an assisted contribution. **None of the original live runs completed as
an autonomous success.** Their failed verdicts are preserved. A separately checked
artifact can still be useful; it must not be confused with a successful live run.

## What the task needed

The previous reporter guessed a top-level latency field that the producer does
not write. The revised context included excerpts from the actual producer, a
field-by-field read contract and synthetic plan/result/event files. Recorded
model-call time comes from `model_requests[].seconds`. Complete receipts can be
summed; incomplete usage leaves the total unknown. The fixtures are not real
recordings and do not establish that an agent succeeded.

The public contribution is deliberately a small example, with no provider,
private harness or language dependency. Its commands and walkthrough are in
[Reviewing a coding run](../glia/reviewing-runs.md).

## What happened in the private runs

These outcomes are reported from private evidence; operational recordings are not
published. The amounts are token-based estimates, not invoices, and exclude Modal
compute. All runs below fit a combined $0.12 estimated model allowance.

| Revision | Model calls | Outcome | Estimated model cost |
| --- | ---: | --- | ---: |
| Result contract and fixtures | 3 | Patches tried to create an existing documentation file; none applied. | $0.0311028 |
| Full existing-file context | 1 | Repeated diff output exhausted the response allowance. | $0.0225927 |
| Focused reporting task | 1 | Trailing characters made the response invalid JSON. | $0.0078768 |
| Low-reasoning variant | 1 | Output allowance was consumed before a final answer. | $0.0213993 |
| Direct output plus review feedback | 2 | Model repaired a malformed diff; seven candidate tests and three independent cases passed, but private CLI argument forwarding failed. | $0.0189930 |
| Focused private CLI repair | 1 | Complete proposal followed by stray protocol tags; strict parser rejected the response. | $0.0044199 |

Total: **nine model calls, $0.1063845 estimated**. Two additional image-startup
failures happened before worker dispatch; they made no model calls. The failed
records remain unchanged. Context, task scope and model settings changed between
runs, so this is not a controlled comparison of models or prompting strategies.

Before the full-context run, the final evaluator was versioned to correct an
inconsistent expectation: it demanded timing even when usage was uncertain. The
new version tests complete timing, tiny costs and partial receipts separately.
Earlier evaluator versions and results were retained. These checks are regression
validation, not an unseen coding benchmark.

## What assistance was required

The assistant separated repository documentation-index maintenance from the model's
coding assignment, reviewed an earlier implementation, and made a focused task for
the CLI defect. For the final repair, it parsed the one complete JSON object and
removed only the three trailing protocol-closing tags. **No proposed source lines
were edited.** The malformed-response run still says failed. The extracted patch
was then applied and checked separately in fresh isolated Modal workspaces.

The standalone reporter and its seven regression tests are copied unchanged from
the model candidate. The guide also contains the model's CLI explanation. The
public example excludes the private planner integration. The assistant wrote the
public wrapper documentation, fixtures, seven independent contract tests and CI.
[Provenance hashes](../../examples/run-review/provenance.json) identify the three
unchanged agent-written files.

## Verification and limits

The public example passed **14 tests** in a network-blocked Modal sandbox with no
model key. Both standalone invocation forms produced identical Markdown from the
synthetic fixture, including $0.0042, 6.75 seconds, the earlier failure, and
**pending owner review / not integrated**. Public CI repeats the tests on Python
3.10 and 3.14 without inference or credentials.

The separately extracted private CLI repair passed 13 candidate tests, four
independent development cases and five final cases. That verification does not
change the failed live-run verdict and does not prove autonomous reliability.
The private integration tests and raw traces are not public artifacts.

The reporter is a readable view of supplied records. It does not verify their
origin, prove arbitrary model decisions correct, or approve a contribution.
Numeric output uses six significant digits; empty and absent event files are
currently displayed alike. Selected free text still needs inspection before
sharing. These limits are visible review considerations, not hidden guarantees.

The PR asks whether this small reporting example is useful and understandable.
Robert's understanding and acceptance remain pending. No roadmap goal was marked
accepted, and no code was automatically integrated or merged.
