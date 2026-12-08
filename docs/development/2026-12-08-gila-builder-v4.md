# Development journal: giving the Gila builder a workable repair loop

This follows the [first coding pilot](2026-12-08-gila-coding.md). Those eighteen
trials produced no accepted code. After reviewing the failure evidence and the
proposed changes, Robert asked for the changes to be built and another live pilot
run against the same diagnostic task. This report concerns the private
implementation; it does not publish a language release or an autonomous swarm.

## What the previous failures taught us

The first experiment stopped at malformed patch metadata. The second exposed a
compiler-output capture bug. Both were corrected. In the third, the model received
the actual Rust diagnostic but continued proposing an invalid map-key lookup.
One run repeated an identical reply; another reached its last attempt with only
814 output tokens available for a complete patch, tests and documentation.

Those observations justify improving the builder. They do not establish that a
particular model, language or repair approach is generally incapable of coding.

## What changed, and where the decisions live

The model now has thinking enabled at high effort. Each request has its own
16,384-output-token ceiling, under a separate estimated trial spending allowance.
The model and resource settings live in a builder profile. They are not Gila
language rules. The launcher checks the known aggregate spend before starting a
new pilot and refuses to proceed with uncertain earlier usage.

Context includes the original source, package information and a representative
existing test. A repair request explicitly identifies the previous candidate as
failed, includes the exact diagnostic and asks for the relevant correction.
Each proposal includes a concise contribution explanation alongside its patch.

These changes are evaluated together. This experiment cannot isolate the causal
benefit of reasoning, prompt changes, context or token allowances individually.
The task and evaluator remain unchanged; this is an inspected development task,
not an unseen benchmark.

## Follow the Gila program

The model operation returns an ordinary `Proposal` record with `summary` and
`patch` fields. The Gila function passes the patch to the workspace operation.
The host retains the original response and reconstructs a canonical diff after
applying it. It does not repair the proposed source code.

The evaluator reconstructs the candidate in a fresh workspace, compiles Rust,
runs existing and added tests, and checks the executable's behavior. Its report
includes whether this candidate repeated the preceding failed candidate with
the same normalized failure. Gila chooses to stop on that repeated failure.
Another harness could choose another supplied model; this one does not escalate
silently. The stop policy is ordinary harness code.

A passing development result becomes a candidate with its agent-authored
explanation, tests and documentation. Separate final cases run once outside the
repair loop. The model does not see their feedback during the scored trial.
No new language syntax was needed: records, functions, conditionals and recursion
already express these decisions.

## Verification and outcome

Offline verification passed: 26 Rust test functions, eight documentation/export
tests, ten deployment tests and twenty-four coding/model tests, plus formatting,
locked build and Clippy. Tests cover full feedback delivery, repeated failed
candidates, explanation validation, independent output ceilings, reasoning usage,
truncated final-answer evidence and aggregate spending checks.

Remote compile-and-repair calibration passed, including a check that the actual
compiler failure reached the next model request. That used scripted proposals
and is separate from model-written coding success.

The live pilot then completed six trials on Modal:

| Trial | Attempt allowance | Outcome |
| --- | --- | --- |
| 1 | One | Output limit reached; incomplete proposal rejected. |
| 1 | Up to three | Output limit reached; incomplete proposal rejected. |
| 2 | One | Patch failed to apply: it treated a new documentation file as existing. |
| 2 | Up to three | Output limit reached; incomplete proposal rejected. |
| 3 | One | Output limit reached; incomplete proposal rejected. |
| 3 | Up to three | First proposal passed development checks and all three final cases. |

**One of six trials produced a verified candidate.** It contains an agent-written
Rust checker change, five regression test functions and a diagnostic reference
page. The checker lists missing field names alphabetically while preserving the
error code and source span. The model also changed the map's recorded keys to
string slices, making its lookup type-consistent. No human repaired the proposed
Rust, tests or documentation.

The successful trial needed no repair, so this result does not demonstrate that
the revised live repair loop improved a failed candidate. Four trials exhausted
the output allowance, which also covers reasoning tokens. These failures remain
part of the result. The candidate has not been adopted into the interpreter.

The six trials cost an estimated US$0.125854 in model usage. Including the three
earlier pilots, the estimate is US$0.237847. These are conservative model-price
estimates, not provider invoices, and exclude Modal compute. All raw results remain
private; the figures and check outcomes here are reported private-build evidence.

## What this can establish

The passing result establishes that this configured builder produced one change
satisfying the selected executable checks, with tests and documentation, under
its observed allowance. A new frozen task is required to assess transfer.
Documentation quality, implementation choices and maintainer understanding remain
review questions beyond the automatic rubric.

Context assembly and external operations still use Python bindings. The accepted
bootstrap direction is for agents to build their Gila replacements as concrete
work items. This slice does not introduce durable missions, session recovery,
remote steering or autonomous publication. A human and coding assistant operate
the experiment and prepare the selected public report.
