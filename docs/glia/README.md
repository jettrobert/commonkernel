# Gila: the direction

New to the project? Read [Start here: what we are building with Gila](start-here.md) first.

Gila is an experimental, Rust-like language for expressing the machinery of an
agent harness as code. Its first implementation is a small interpreter written
in Rust. The language and its semantics are still being developed.

The ambition is configurability at the level of code: how context is assembled,
what gets executed, how results are assessed, how authority changes, and how
computation continues. A familiar agent loop is one possible program. A pool of
agents, a session exploring many continuations, or a mixture should also be
expressible. A fixed number of agents is not a language primitive.

The [roadmapping guide](roadmapping.md) explains how a saved direction and an
ordinary Gila selection policy can guide a development composition.

## Mechanisms and choices

A model provider is a binding, not the identity of a harness. Hosting, evaluation,
communication and publication are interfaces and composition choices. They
should not become compulsory merely because a development workload uses them.

Authority policy is also a choice. One host may give a program fixed access;
another may let the program issue, delegate or change its own permissions. The
current fixture tests both fixed and program-controlled authorization. A claimed
guarantee must describe the actual policy being used.

The current interpreter resolves types and checks the whole program before
calling a host. Host schemas describe resources and methods; the interpreter
does not contain a privileged model vendor or password-manager operation.
Bindings identify resources, and the selected host defines their behavior.

## What exists

The private development build supports named functions, typed Boolean/integer/
string values, local variables and blocks, checked integer addition, primitive
equality, `if`/`else`, `Result`, `?`, exhaustive Result matching, named typed records and injected host
interfaces. Its local CLI provides checking, execution and structured errors.

For example, the development fixture can handle a denied operation in Gila:

```gila
use fixtures::echo::{Echo, EchoError};

fn main(echo: Echo) -> String {
    match echo.call("hello") {
        Ok(text) => text,
        Err(_) => "tool unavailable",
    }
}
```

Both arms are checked before execution; only the matching arm runs. This example
executes in the private development build. There is no public Gila installation
command or released package yet. See the [development report](../development/2026-12-08-interpreter.md)
for the earlier stage, and the [records walkthrough](../development/2026-12-08-records.md)
for that language increment and its design decisions. The [remote execution report](../development/2026-12-08-modal.md)
records the subsequent fake-tool Modal deployment: thirteen remote cases matched
local execution without adding a language feature.

The [coding experiment](../development/2026-12-08-gila-coding.md) adds a private
patch-and-repair harness and a real-code evaluator. Its report distinguishes
calibration from live model performance; the general language remains incomplete.

## What remains

Reusable source modules, closures, explicit continuation state,
durable execution, general agent compositions, reusable model/evaluation libraries,
communication and an autonomous contribution publisher remain ahead. A narrow
DeepSeek binding and remote code evaluator exist for the coding experiment. The local
interpreter is not the completed Gila 0 system.

The intended development process starts with executable checks, then uses that
seed to build a development composition which can propose and evaluate further
improvements. Selected reusable mechanisms can enter Common Kernel through
focused public PRs with documentation and reproducible public checks.

[How a goal becomes coding work](planning.md) walks through the first planner,
task handoff, evaluation bindings and local steering checks.
