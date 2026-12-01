# Research direction

The goal is a common description of agent harness components that can support
comparison and, eventually, replacement without concealing differences between
implementations.

## Implemented foundation

- A Rust host, local Docker execution and the `ck-agent` reference loop.
- SQLite event recording, proxy observations, controls and terminal/browser views.
- A versioned ten-part runtime spec for the settings this implementation supports.
- Generic workload packages, shared surfaces and recorded evaluation results.

## Open work

- Define component contracts and honest capability declarations for other engines.
- Separate portable configuration from engine-specific and machine-specific settings.
- Add conformance checks that test behavior rather than just accepting a JSON shape.
- Make controlled comparisons between configurations easier to reproduce and inspect.
- Improve packaging, contributor onboarding and operating-system coverage.

These are research directions, not implemented compatibility claims or promised
delivery dates. Proposals should name the behavior they enable, the evidence that
would demonstrate it, and the boundaries that remain.
