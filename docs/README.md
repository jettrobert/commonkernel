# Common Kernel documentation

Common Kernel is an open source Rust execution and observation core for agent
harnesses. It records configuration, model requests, tools, messages and costs
so that a run can be inspected and compared with another run.

The public implementation currently runs locally with Docker and the `ck-agent`
example loop. Runtime specifications configure supported settings for that
implementation. They do not yet provide arbitrary engine replacement.

## Use the current project

- [Quick start and source](https://github.com/jettrobert/commonkernel#try-it-without-a-model-or-api-key)
- [Runtime specifications](runtime-spec.md)
- [Local browser guide](https://github.com/jettrobert/commonkernel/blob/main/web/README.md)
- [Roadmap](roadmap.md)
- [Contributing](https://github.com/jettrobert/commonkernel/blob/main/CONTRIBUTING.md)

## Follow the language work

**New here? Read [Start here: what we are building with Gila](glia/start-here.md).**


[Gila](glia/README.md) is an experimental language for expressing configurable
execution and agent harness behavior. Its development system is separate from
the public core. The [development journal](development/2026-12-08-interpreter.md)
publishes selected results, design choices, limits and next steps from that work.

Public development notes can describe private experiments without exposing
credentials, client information or raw operational recordings. They distinguish
observed results from plans, and reported private checks from publicly
reproducible checks. Read the [documentation workflow](documentation-workflow.md)
for how code changes, docs and reports are reviewed together.
