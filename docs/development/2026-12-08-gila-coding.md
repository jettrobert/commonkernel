# Development journal: Gila and a coding experiment we can inspect

The language is now called **Gila**, after the gila monster. Earlier reports use
its working name, Glia. Common Kernel remains the public project. This selected
report describes a separate private development implementation; it is not a
public language release or an autonomous-swarm claim.

## What the harness controls

A harness is a program deciding what a model sees, what happens to its response,
when to try again and what counts as finished. The first Gila coding harness is
called `patch_repair`, independently of the model bound to it.

It starts with a record holding attempt zero, an empty previous patch and empty
feedback. Its visible sequence is:

```text
admit attempt -> assemble context -> ask model -> apply patch -> run checks
                                                              |
                          next attempt <- failed checks -------+
                                                              |
                                candidate <- passed checks ----+
```

Invalid patches also produce feedback for another attempt. An operational model
failure stops the run. Recursion calls the same function with a new state record;
this does not require a new loop syntax or borrowing system. The initial host
profile limits attempts and resources; those are this experiment's choices.

The interpreter calls five supplied resources: context assembly, model inference,
workspace changes, checks and run control. A typed, numbered JSON pipe connects
it to the supervisor. Python initially implements the external operations; the
retry/finish decisions are Gila code. There is no native operation hiding the
entire agent loop.

## The task is real; the evidence must say what it measures

The frozen starting checker reports only "record literal must supply every
field" when a program omits record fields. The coding task asks for a diagnostic
that names the record and exactly the missing fields, sorted alphabetically,
while preserving the error code and source span. A candidate must also include
regression tests and documentation.

Each proposal is a complete patch against the same starting revision. It is
applied to a fresh copy. An evaluator reconstructs it separately, compiles the
Rust project, runs its existing and added tests, then checks the executable's
actual output. The model does not award itself a pass.

There are three different experiments here:

| Experiment | What it can establish |
| --- | --- |
| Baseline, reference fix and deliberately wrong fixes | Whether the evaluator distinguishes those concrete behaviors. |
| Known replies through the real harness, patch application and compiler | Whether repair, stopping and failure reporting work. |
| Fresh live model runs against the fixed task | Whether that model/harness configuration solved this task under its allowance. |

Scripted reference patches are not evidence of model coding ability. They let us
inject specific failures reliably. The model receives only the selected source
files and task, not the calibration patches or evaluator implementation.

Development-check feedback is available during repair. Separate withheld cases
run once on the final candidate. Their details are not fed back into the same
scored trial. One deliberately overfitted patch passes development checks but
fails final checks, demonstrating why that distinction matters. These tests are
not a proof against every malicious candidate or a complete specification.

## Execution and credentials

For generated code, the controller creates isolated Modal workspaces. The model
key, controller and evaluator implementation are outside those workspaces, and
workspace outbound networking is blocked. The operator's ignored local `.env`
file supplies the dedicated credential; the launcher injects it through a runtime
secret. This separates credential configuration from a requirement to create a
named secret in a particular hosting dashboard. The key still reaches the remote
controller that makes the model request.

The live pilot compares three one-attempt trials with three trials permitted up
to three attempts. Both groups receive the same task, model settings, total
output-token allowance, estimated spending ceiling and time ceiling. Actual
usage can differ, so it must be reported alongside success. All initiated trials
are retained, including failures. A small experiment on one diagnostic task does
not establish general coding ability, a causal benefit from Gila, or a reliable
estimate of future success.

## Verification status

Reported private local verification passed: the existing 26 Rust test functions,
all thirteen CLI cases, eight documentation/export tests, ten deployment tests
and nineteen coding/model tests. Calibration executes real Rust builds. It
rejects the unchanged checker, incorrect and uncompilable patches, accepts a
reference fix, and rejects an overfitted final candidate. The actual Gila harness
completes the failed-check/repair sequence. Additional tests cover attempt limits,
model failure, stopping, deadlines, out-of-scope patches, wrong host types,
credential parsing and budget admission.

Remote scripted calibration passed both the repair sequence and the expected
holdout rejection. A later remote check specifically requires actual Rust
compiler diagnostics to reach the harness; a printed log is insufficient.

The first live experiment failed all six trials before compilation. Model replies
used Markdown fences and incorrect diff counts/new-file headers. The adapter now
normalizes that transport format, preserves the original reply, and reconstructs
a standard candidate diff without changing the proposed source code.

The second experiment also failed all six trials. Patches reached compilation,
but an output-capture mistake kept stderr out of the feedback. The model saw
`Build failed:` while the actual Rust type error appeared only in cloud logs.
The final repair trial also exhausted its output allowance and returned an
incomplete reply. The adapter now captures both streams with a combined byte
limit. These two experiments diagnose integration failures; neither estimates
the effectiveness of working compiler-guided repair.

All twelve results remain in the private evidence, including the approximately
USD 0.03504 and USD 0.03791 estimated model usage respectively. These are estimates
from reported tokens at peak uncached rates, not provider invoices. Cloud costs
are separate. No candidate was accepted from either version.

With compiler capture corrected and remotely calibrated, a third experiment also
accepted **zero of three one-attempt trials and zero of three repair trials**.
Eleven admitted patches failed Rust compilation; the remaining final response was
incomplete. Reconstructed request hashes confirmed that all repair requests
contained the recorded compiler feedback. The model continued proposing an
invalid lookup between a string slice and map keys stored as references to
`String`. The setup successfully rejected those proposals; it did not solve the
coding task.

| Final experiment arm | Accepted | Input / output tokens | Mean remote-call time | Estimated API USD |
| --- | --- | --- | --- | --- |
| One attempt | 0/3 | 16,800 / 3,182 | 13.44 seconds | 0.0088584 |
| Up to three attempts | 0/3 | 60,973 / 9,909 | 32.22 seconds | 0.0301827 |

These timings include workspace work and startup but exclude image building.
All three versions together made thirty-six API calls across eighteen trials,
with approximately **USD 0.112 estimated model usage**. No model-generated change
was adopted. The final configuration failed this task; these observations do not
isolate the effects of model choice, context format, prompt or repair allowance.
Changing those settings would require another labelled experiment.

The renamed fixture runner also matched all thirteen local cases on Modal. The
final implementation bundle hash was
`119b130c58382dc7a9ca93ca1c5f2489a4a47e1f19cb2c934d603dc8280cc6d6`.
This identifies the reported private source, not an independent attestation.
The implementation and private evidence are not reproducible from this public
checkout; the public report has its own documentation checks.

This slice does not provide durable sessions, crash recovery, a remote control
service, arbitrary tool-selection agents, automatic merges or automatic adoption
of a successor interpreter. A verified candidate remains a patch for review.

## Architectural choices to understand

The most consequential boundary is between the Gila loop and its supplied
operations. Retry and finish decisions are Gila code. Context formatting, model
HTTP, workspace handling and evaluation are presently Python implementations.
This made the first example runnable with existing language features, but it
leaves significant policy outside Gila. It does not establish where those
behaviors should live permanently. Moving them into Gila should follow a concrete
program and an explanation of the missing language capabilities.

The five resource bindings are this harness's schema, not mandatory kernel parts.
The typed JSON pipe is a synchronous profile, not a durable session protocol.
The selected model, source files, editable paths, attempt counts and token limits
are experiment settings. Existing records and recursion were sufficient; this
slice introduced no new language grammar.

Robert chose patch-and-repair. The implementation filled in these boundaries and
settings, which were not each individually agreed. This report exposes those
choices for discussion. After the walkthrough, Robert accepted the current
arrangement for now, with the direction that agents build their own Gila adapters.

The intended bootstrap path is to move actual provider translation into Gila,
while retaining replaceable host operations for transport and credential injection.
An adapter that delegates all its behavior to Python would not establish that
migration. Agent contributions should identify the language capabilities actually
needed, explain them before implementation, and include contract checks, a binding
example and documentation. A subsequent harness run must use the new adapter.

This is the accepted development direction, not completed agent work. No live
candidate has yet passed, and future language additions still need their own
walkthrough. Publication review remains pending.
