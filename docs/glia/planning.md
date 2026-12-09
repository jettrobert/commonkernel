# How a goal becomes coding work

A roadmap describes a desired outcome. A coding task describes a change that can
actually be attempted and checked. The planner connects them by producing a saved,
inspectable proposal: what should change, why that serves the goal, and what
evidence will be needed.

The first version is implemented in the private Gila development system. Its
complete handoff has been checked with recorded planning replies, known patches
and real Rust builds and tests. Live planning quality has not been measured. This
is a development report and architectural walkthrough, not a public installation
guide or a claim that the autonomous development system is finished.

## Begin with an approved direction

Imagine the goal is:

> Explain incomplete records clearly. Name the missing fields, preserve existing
> language behavior, and include regression tests and documentation.

The [roadmap selector](roadmapping.md) first checks whether this goal is approved,
unpaused and eligible given its dependencies. Selection passes along the goal's
objective, scope, completion criteria and revision.

The selected development policy lets the composition choose and carry out
substeps within approved scope, while bringing changes of direction back to the
owner. This is a configured working agreement. Gila does not require every
program to use it.

## Give the planner the actual working conditions

The model receives the goal together with selected source files from a fixed
commit. It also receives an **execution profile**: the files it may propose
editing, the tests and documentation it must supply, available evaluators and
resource allowances. That profile is supplied by the operator and bound to the
goal's exact requirements. The planner does not author its own profile in this
composition.

This distinction matters. A goal can say “improve diagnostics”; a profile makes
some of the practical boundaries explicit. Neither one proves that every
possible proposed edit is sensible.

The first model interface makes one planning request. The reply has three parts:

- A rationale explaining the proposed decomposition.
- Questions or unresolved choices.
- Tasks with behavior, relevant files, evidence requirements and dependencies.

One coherent diagnostic change can be one task. Code, regression tests,
documentation and a maintainer explanation belong together in that task. There
is no requirement to inflate a small goal into a fixed number of tasks or agents.

## Inspect the proposed task

A simplified task from the example looks like this:

```yaml
id: explain-missing-fields
goal: Name the record and its missing fields, sorted alphabetically.
why: The checker already knows the declared and supplied fields.
editable_files:
  - crates/gila-lang/src/check.rs
  - crates/gila-host/tests/missing_fields.rs
  - docs/diagnostics.md
required_files:
  - crates/gila-host/tests/missing_fields.rs
  - docs/diagnostics.md
evaluator: record-diagnostics-v1
depends_on: []
```

This is readable task data, not Gila syntax. The full task also records context
files, exact behavior to preserve, the resolved source commit and a patch size
allowance. The host supplies the commit and allowance from the execution profile.

Mechanical inspection rejects malformed task structures, repeated IDs, unsafe
paths, unknown dependencies and dependency cycles. A requested evaluator that
is unavailable, edits outside the profile, omitted documentation obligations or
an explicit question produces a saved plan marked **needs direction**. It starts
no coding task.

Passing those checks means the task is mechanically executable. It does not mean
the computer has proved that it correctly interprets the owner's intention. A
model can fail to notice its own bad assumption. The rationale, proposal and
remaining questions stay visible for that reason; owner review remains pending.

## Where Gila makes the decision

The planning program uses the same functions, records and Result handling already
available in Gila:

```gila
fn main(context: Context, model: Model, plans: Plans) -> Result<String, String> {
    let request = context.assemble()?;
    let proposal = model.complete(request)?;
    let report = plans.inspect(proposal)?;
    if report.runnable {
        choose(plans, 0, report.count)
    } else {
        plans.wait(report.reason)
    }
}
```

`Context`, `Model` and `Plans` are supplied host resources. `Inspection` is a
record declared in the program, containing `runnable`, `count` and `reason`.
`choose` is another Gila function: it walks indexed tasks and selects the first
one without dependencies. If none is ready, it saves a waiting result.

The model proposes the decomposition. Python currently parses its structured
reply, validates paths and graphs, supplies repository facts, and saves artifacts.
Gila chooses whether to proceed or wait and which ready task to select. This is
the current bootstrap boundary, not a claim that all planning logic already lives
in Gila. Replacing the Gila selection policy changes its behavior without changing
the host's task-selection code; an offline test exercises that distinction.

The language gained no new syntax for planning. General list values are still
absent, so the host exposes indexed task operations. A planner is an ordinary
composition rather than a privileged language feature.

## Make evaluation an input, too

Previously, the coding runner loaded one diagnostic task and contained its
acceptance cases directly. It now accepts a task specification and a named
evaluator. The supplied evaluation definition contains executable Gila examples,
expected exit codes and expected JSON result fields.

`record-diagnostics-v1` is the first shipped definition. It runs the Rust build
and test suite, then checks concrete diagnostic examples: missing field names,
their order, the diagnostic code, source location and valid-record behavior.
Different CLI behavior can have a different definition. Other kinds of workload
will need another evaluation adapter; a planner cannot make that adapter exist by
naming it.

Builder-written tests are useful, but they are not the only judge. Separate
acceptance cases test the requested behavior. Development failures can guide a
repair. Final cases are withheld from the model's supplied context and are not
returned for another repair within the same scored trial. These reused cases
should not be mistaken for a fresh unseen benchmark on every run.

The saved plan fingerprints both the evaluator definition and its implementation.
Changing either invalidates the handoff at a checkpoint. This keeps a result tied
to the criteria that were actually selected. It is a policy of this composition,
not a prohibition on other programs designing or revising their own evaluators.

## Follow the handoff through one complete run

The first offline walkthrough follows this sequence:

1. The selector chooses the approved diagnostic goal in a synthetic roadmap.
2. A recorded planning reply proposes `explain-missing-fields`.
3. The Gila planner saves an executable plan with its source, goal, profile and
   evaluator identities.
4. The executor checks those identities and reconstructs the source snapshot.
5. The existing patch-and-repair program receives the task. A deliberately wrong
   calibration patch fails actual checks; a known replacement passes.
6. Separate final cases run once, producing a candidate patch, tests,
   documentation, an explanation and recorded evidence.

The synthetic goal's approval is fixture data. It does not approve or complete
anything on the real project roadmap. The replies and patches in this walkthrough
are hand-authored calibration material. Real builds and tests establish that the
machinery works; they do not establish that a model can plan or solve a new goal.

The successful result is **a verified candidate awaiting owner review**. Tests do
not mark the roadmap complete, adopt the patch, publish a PR or establish that a
maintainer understands it. Required documentation is currently checked for
nonempty content; its accuracy and usefulness still need review.

## Keep steering connected

The plan pins the roadmap revision. A later pause, priority change or requirements
edit stops further work at the next local checkpoint. Profile, plan and evaluator
changes also stop the handoff. A model request already in flight can finish and
incur cost; this version has no remote cancellation protocol.

Plans can describe dependencies, but the first executor runs only tasks without
unfinished dependencies. It refuses to guess the source state that a preceding
task might produce. Integrating an accepted predecessor and planning against that
actual commit must come before dependent execution.

Task structure is separate from execution topology. A future executor could use
a pool, branching sessions, a serial process or a mixture. This increment adds no
fixed worker population, distributed claims, persistent queue or autonomous
communication service. Local fingerprints detect revisions; they are not an
authentication system against someone able to rewrite all local inputs.

## What has been verified

Private offline checks exercise the actual Gila planning and coding programs,
real Rust compilation, repair feedback, final evaluation, invalid plans,
unsupported evaluators, stale inputs, steering during a simulated inference,
dependency blocking and a separately supplied evaluator. A replacement Gila policy
can choose to wait against the same host facts.

An opt-in live planning binding exists, using an explicitly supplied model and
budget. No live planning experiment or Modal deployment was performed for this
increment. The existing Modal pilot entrypoint still needs a plan-aware launch
path before this becomes a continuously operating remote development composition.

For the earlier measured coding experiment, see the
[builder report](../development/2026-12-08-gila-builder-v4.md). For the distinction
between the language, host and model, see [Start here](start-here.md).
