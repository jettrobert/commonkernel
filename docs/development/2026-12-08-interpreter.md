# 8 December 2026: an interpreter, then control flow

Status: implemented and checked locally in the private Glia development build.
This report describes work by a human and a coding assistant. It is not the
output of an autonomous Glia swarm; that system does not exist yet.

## What changed

The first slice parses, checks and executes typed functions and can call a
synthetic host tool. Its CLI returns either a value or a diagnostic with a stable
code and source span. A later type error prevents earlier tool calls from running,
because the entire program is checked before execution begins.

The next slice adds Boolean values, primitive equality, local blocks, `if`/`else`
and exhaustive matching on `Result`. A program can now distinguish a tool's
success from its denial and choose its own response. Missing or repeated Result
arms fail checking with `G0009`. Only the selected branch executes.

## Decisions

Permission behavior belongs to configuration. Under the fixed fixture policy,
the program cannot enable an initially denied echo binding. Under the
program-controlled fixture policy, the same Glia source enables its binding and
uses it. Both policies run through the same interpreter.

The interpreter receives a host schema rather than hardcoding the echo interface.
A test supplies an unrelated resource and another test returns a native value
of the wrong type. The former works; the latter is rejected before subsequent
Glia code consumes it.

## Verification

The local offline suite passes 21 Rust test functions, including a runner for
ten CLI conformance cases. Coverage includes denied effects, checked inactive
branches, lexical scope, error propagation, equality call ordering, arithmetic
overflow, malformed input, bounded recursion/materialization, invalid host
results and structured diagnostics. Formatting and Clippy with warnings denied
also pass. No model or cloud calls are part of these checks.

These are **reported private-build results**, not a claim that the public source
contains this interpreter or that readers can reproduce its tests from this
repository. The public PR's documentation checks are separately reproducible:

```sh
python3 scripts/check-docs.py
python3 -m unittest discover -s tests/docs -p 'test_*.py'
```

## Limits

The host API is synchronous and in-process. Native host code is trusted; Glia's
fuel and value limits do not constrain arbitrary native blocking or allocation.
`match` currently handles `Ok(name)` and `Err(name)`, not general pattern matching.
There are no persistent sessions, model adapters, live evaluations or Modal
deployment. The example authority policies are implemented in Rust, while
general policy compositions written in Glia remain future work.

## Next

Add structured values and reusable source modules, then explicit serializable
continuation state. Those pieces are needed to express a development loop and
branching computation without giving every continuation an agent identity.
Every implemented increment will include documentation and a record of what
was actually checked.
