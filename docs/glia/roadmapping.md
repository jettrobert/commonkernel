# Roadmapping in Gila

A coding harness decides what happens after a model returns a patch. A roadmap
answers an earlier question: why work on that patch in the first place?

The first roadmapping prototype connects a saved direction to an executable
selection policy. It runs locally in the private Gila development build, using
the existing interpreter. It is not yet a public package, visual editor or
continuously running swarm.

## Direction, selection and execution

These are three separate pieces:

| Piece | What it describes |
| --- | --- |
| Roadmap | The desired outcomes, their priority, their boundaries and what counts as completion. |
| Selection policy | Which goal is eligible to pursue next. |
| Execution composition | How the work happens: a coding loop, multiple workers, branching sessions or another arrangement. |

The roadmap contains no required agent count. Selecting a goal does not allocate
a worker or reserve a task. The same direction can be passed to different
execution compositions.

The prototype's chosen autonomy policy is: the project owner approves direction;
agents can choose and carry out substeps within that scope; changes of direction
require an owner decision. This is a configurable development policy, not a
universal rule imposed by the language. The original roadmap slice supplies
direction and selection; the [planner](planning.md) adds task proposals.

## What goes into a goal

Consider a goal called **Explain missing record fields**:

| Part | Example |
| --- | --- |
| Objective | Tell the programmer exactly which fields a record literal omitted. |
| Scope | Preserve valid programs and other diagnostics; include tests and documentation. |
| Completion criteria | The message names the absent fields alphabetically, preserves the error code and source location, and passes the specified checks and review. |
| Status | Approved to work on. |
| Dependencies | None. |

A goal also has a stable identifier. Moving it in the priority order does not
give it a new identity. A proposed goal is visible but inactive. A paused goal
does not start new work under the default policy.

**Approved is not completed.** A model-written candidate, passing tests and
accepted work are different states. The roadmap records acceptance separately,
with an evidence reference and a fingerprint of the goal's requirements.

If the requirements change, the old acceptance no longer satisfies the new goal.
This applies to dependent goals too. Reordering or pausing work does not change
what its requirements meant. Acceptance records report an operator decision;
the act of recording one does not independently verify its evidence.

## Follow one selection

Suppose the priority order is:

1. Write an adapter, after the diagnostic work is accepted.
2. Improve record diagnostics.
3. Build a visual editor, currently proposed.

The selector inspects the first goal. Its dependency is incomplete, so the
selector records that reason and continues. It selects diagnostics. When that
goal is accepted, the adapter can become eligible. The visual editor stays
inactive until its direction is approved.

Pausing diagnostics in this example leaves no eligible goal. The program returns
a waiting result. It does not invent new work to keep workers busy.

## Where Gila fits

The roadmap's contents are data. The rules for acting on those contents are code.
The current authoring format is JSON; the selection policy is a Gila program.
A future editor or conversational interface can change the same data.

The program begins with:

```gila
fn main(store: Store) -> Result<Choice, String> {
    let count = store.count()?;
    choose(store, 0, count)
}
```

`Store` is a supplied resource, not a built-in language type. `count` reads the
number of goals. `choose` scans them in priority order. Its helper checks approval,
current acceptance and dependencies using ordinary functions, records,
conditionals and recursion. `Choice` is a record declared by this program.

The host binding reads saved facts and records selection explanations. It also
handles files and fingerprints. Gila makes the selection decision. An alternate
Gila policy can choose differently against the same stored facts; the prototype
tests that separation. No new Rust interpreter syntax was required.

The existing language subset has no general list value, so the binding exposes
indexed reads. This is a bootstrap implementation choice, not the final design
of collections or persistence in Gila.

## Passing the direction to a runner

Selection produces a handoff containing:

- The chosen goal's objective, scope and completion criteria.
- The autonomy agreement.
- The exact roadmap revision and selection-policy identity.
- The reason for the choice and reasons other goals were skipped.

The current coding harness can consume this handoff at a local checkpoint.
It verifies that its requested goal is selected and that its executable task is
explicitly bound to that goal, then includes the goal in model context. The task
binding identifies an available implementation and evaluator; it does not prove
that the implementation fulfills the goal's prose.

Later checkpoints compare revisions. If the owner changes the roadmap, the run
stops before its next dispatched operation and must select again. An already
running request can finish and incur cost; this is not instantaneous cancellation
or reversal of completed effects.

## What is verified, and what remains

Thirteen offline roadmap tests pass in the private build. They execute the Gila
selector, exercise priority, pause, proposals, dependencies, stale acceptance and
revision checks, and pass a selected goal through the existing coding harness.
A test changes direction during a simulated model request and verifies that its
reply is not applied. These are reported private-build checks, not evidence of
an autonomous planning agent or tests available in the public checkout.

The original coding integration used one fixed diagnostic task. The
[first planner](planning.md) now supplies task definitions and named evaluators.
Selecting a goal still does not make arbitrary requirements executable: the first
shipped evaluator covers record diagnostics. Broader evaluation adapters,
persistent work claims, remote steering and consolidated progress remain ahead.

Natural-language scope is also not a mathematical guarantee. The current
mechanisms enforce concrete selection, revision and task-binding checks; tests
and review assess whether the actual work meets the intended objective.

The local profile accepts at most 64 KiB of roadmap input, and interpreter fuel,
recursion and host-call limits apply. Exceeding a limit is an error, not a claim
that the roadmap has no eligible work. There is no universal goal or agent count.

For the relationship between Gila, its interpreter and the coding harness, read
[Start here](start-here.md). The [coding report](../development/2026-12-08-gila-builder-v4.md)
describes the narrower live experiment on which this first runner integration builds.
