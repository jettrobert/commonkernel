# Start here: what we are building with Gila

We are building a language for describing how an agent works. We are also building
one small agent in that language, so that it can eventually help build the language
itself. Those are two separate pieces of work, and keeping them separate makes the
project much easier to follow.

**The first coding objective was to improve one Gila error message, with working
tests and documentation.** The latest pilot produced one model-written candidate that passed the selected
checks, including tests and documentation. Five other trials failed. The broader
autonomous development system does not yet exist; this candidate has not been
adopted into the interpreter.

## The names, in one place

| Name | What it is | What it does in this experiment |
| --- | --- | --- |
| **Common Kernel** | The public open-source project. | Receives selected contributions and readable development reports through PRs. |
| **Gila** | The experimental language. | Expresses the coding workflow: request a proposal, check it, repair it or stop. |
| **Rust interpreter** | The program that reads and executes Gila source. | Checks the Gila program's types, then runs its instructions. |
| **Python host** | The current implementation of the operations supplied to Gila. | Assembles context, calls the model, handles workspaces and runs checks. |
| **DeepSeek** | The model currently connected to this coding workflow. | Proposes changes to source code, tests and documentation. |
| **Modal** | The service providing remote computers for this experiment. | Runs the controller and isolated workspaces where proposed code is compiled and tested. |
| **GitBook** | The reading and publishing interface for public documentation. | Publishes documentation that has reached the public repository's main branch. |

The private Gila development repository is separate from the public Common Kernel
repository. Gila is not currently a released public package. Selected explanations
can be public without publishing private implementation history or credentials.

## A language, a program and the model are different things

Rust is the language in which the interpreter is written. Gila is the language
that interpreter understands. A Gila source file is a program the interpreter runs.

The coding agent is one such Gila program. Its name is `patch_repair`, describing
its behavior rather than its model. DeepSeek supplies answers when that program
requests inference. DeepSeek is not built into Gila's parser or type system.

A **harness** is the program organizing the work around a model: deciding what it
sees, what happens to its answer and what to do next. In this first harness,
some of that behavior is still implemented by Python operations. The Gila program
owns the visible retry-and-finish sequence.

There are two code-writing activities here: we write the Gila harness; the model
running inside it currently proposes **Rust changes to the Gila interpreter**.
Later, agents should also write Gila programs and adapters. That later step has
not already happened merely because the present agent runs under Gila.

## Follow the one task we are trying to complete

Suppose a Gila program declares a record—a value with named fields:

```gila
struct Point { x: Int, y: Int, z: Int }

fn main() -> Point {
    Point { z: 1 }
}
```

The record needs three fields, but the program supplies only `z`. Gila correctly
rejects it today. Its error message is currently generic:

```text
record literal must supply every field
```

The task asks the coding agent to change the Rust checker so it instead says:

```text
record `Point` is missing fields: x, y
```

It must preserve the error code and highlighted source location, keep valid
programs working, and include regression tests and a short explanation for users.
This is a real change to the language implementation, although it adds no syntax.

Here is one attempt from beginning to end:

```text
Task and selected source
          |
          v
Gila asks the model for a proposal
          |
          v
Model returns a patch and explanation
          |
          v
Fresh Modal workspace applies the patch and runs checks
          |
          +-- failed --> Gila requests a repair, or stops if stuck
          |
          +-- passed --> separate final checks --> candidate for review
```

A **patch** describes edits to files. A **workspace** is a fresh copy of the source
where those edits can be tried. The actual model-generated Rust is compiled and
tested on Modal; its claim that a fix works is not the test result.

The model sees development failures during repair. **Final checks** are separate
cases run on the completed candidate. Their details are withheld during that
trial. These are limited executable tests, not proof that every behavior is correct.

Passing produces a candidate to inspect. It does not automatically merge a public
PR or replace the interpreter running the controller.

## Why Python is still here

An **adapter** translates an interaction into the form another system expects.
For example, a model adapter constructs a provider's request and interprets its
response. A **binding** selects which implementation supplies an operation to a
particular program.

The Gila harness receives bindings for context, model, workspace, checks and run
control. These five names belong to this harness; they are not a compulsory list
of parts every Gila program must have.

Python currently implements those operations because the small Gila subset is
already sufficient to control the loop, but does not yet provide all the tools
we want for writing adapters. Robert accepted this bootstrap arrangement and
asked that agents build their own Gila adapters.

The intended next step is to move actual request construction and response
handling into Gila. General host operations can still provide network transport
and credential injection. We will use that concrete adapter program to discover
which language capabilities are missing, explaining each addition before building
it. Merely wrapping an unchanged Python adapter would not demonstrate this move.

## What works, and what we are still trying to prove

| Question | Current answer |
| --- | --- |
| Can the interpreter execute the small Gila subset? | Yes. Local checks cover functions, records, conditions, results and supplied host calls. |
| Does that subset work on Modal? | Yes. Thirteen synthetic cases matched local execution. |
| Can the coding harness apply patches, compile Rust and return errors? | Yes. Local and remote checks exercise those steps. |
| Can the live model complete the diagnostic task? | Yes, once in the revised six-trial pilot. Five trials failed; the preceding eighteen trials also failed. This establishes one checked candidate, not reliable autonomous development. |
| Can agents build and adopt their own Gila adapters? | Planned work, not completed capability. |
| Is an autonomous swarm working through a backlog? | No. Durable progress, recovery, ongoing task selection and remote steering remain to be built. |

The distinction between a working harness and a successful coding agent matters.
Known patches let us test the machinery. Only a model-written patch passing the
independent checks demonstrates success on the coding task.

The early failures exposed patch-format and error-capture bugs, then a model that
repeated an invalid Rust expression. The revised builder adds reasoning, clearer
repair instructions, useful test context and explicit stopping on repeated failure.
Its resource settings are adjustable experiment choices, not language rules.

## Where this is going

The near-term sequence is: obtain a checked model-written contribution; use that
builder for a concrete Gila adapter task; then build the persistence, communication
and coordination needed for continuing work. Progress in any one stage should
not be described as completion of the whole system.

The larger aim is that agent behavior can be expressed and revised as code.
A pool of agents, a frequently forking session, or a mixture should be possible.
The current coding loop is one example used to develop the language, not the
permanent definition of an agent or a fixed swarm structure.

## Where to read next

- [Gila: the direction](README.md) explains the broader architectural ambition.
- [The revised builder report](../development/2026-12-08-gila-builder-v4.md) records the current experiment and evidence.
- [The earlier coding report](../development/2026-12-08-gila-coding.md) preserves the failed trials and what they taught us.

This page is the conceptual starting point. Journals record what happened;
implementation reports distinguish what is built from what remains proposed.
The private code and raw evidence are not available from this public checkout.

[How a goal becomes coding work](planning.md) walks through the first planner,
task handoff, evaluation bindings and local steering checks.
