# Runtime specs

The first integrated runtime spec brings the earlier registry's ten-part description into the Rust execution path. A spec is a JSON file that selects supported settings for the local reference agent. It can be validated, used to start a run, and read back from that run's recording.

## Try the read-only commands

From this repository:

```sh
cargo run --locked -- runtime template
cargo run --locked -- runtime validate runtimes/bounded-reference.json
```

The checked-in example limits each agent to four model calls and sets the proxy's existing daily model-spend cap to $0.50. Validation checks configuration; it does not resolve credentials, contact a model, certify the engine or execute a run.

After installing this source build, the same commands start with `commonkernel`. Building/testing the checkout does not update an already installed binary.

## Use a spec

```sh
cargo run --locked -- run --runtime runtimes/bounded-reference.json \
  --key @model --max-turns 6 -- ck-agent "Your task"
```

This is a real run command and needs the usual configured key and Docker environment. The selected spec supplies four turns; the later `--max-turns 6` overrides it. Flags are applied left to right, so a later `--runtime` replaces the settings it governs. Repeatable settings such as `--tools` and `--surface` follow existing CLI behavior: the spec supplies a list and later flags append.

Workloads also work: `--runtime <file> --workload <name>` uses the workload's default `ck-agent` command. Saved recipes may contain `--runtime`; use an absolute file path in a saved recipe if it must work from different working directories. A future packaging step can add portable runtime names; this version does not pretend file paths are a registry.

The spec currently supports only `ck-agent` on the local Docker launcher. A spec naming OpenCode, a hosted service, a remote launcher or an unsupported slot state fails explicitly. Running an arbitrary command without `--runtime` remains supported as before.

## Read what actually ran

```sh
cargo run --locked -- runtime show <run-id>
cargo run --locked -- runtime show <run-id> --db /absolute/path/to/recording.sqlite
```

`run.config.runtime_spec` stores the resolved spec after command-line overrides. Editing the input JSON later cannot change the recording. The TUI's existing configuration view also shows the spec name and all ten slots, linked to the recorded configuration event.

The name is a human label, not a content identifier. The schema version identifies the format; the stored contents identify the effective configuration. The complete `run.config` still contains other settings, image information and machine-specific execution evidence outside the portable spec.

Older runs and runs started without `--runtime` have no spec field. Their original configuration remains readable; `runtime show` reports the absence rather than inferring a historical spec from today's code.

## The ten parts

| Slot | Implemented mechanism | Exposed settings in this version |
|---|---|---|
| engine | `ck-agent` | Fixed implementation |
| context_assembly | Agent conversation history and optional Cortex brief | `knowledge`: null, `start`, `turn` |
| model_client | Anthropic-compatible Messages API | `model`, `upstream` |
| tool_routing | Kernel proxy and registered services | `tools`, `shell` |
| ingress | Existing `commonkernel run` path | Fixed entry path; workload/task remain normal run inputs |
| state | SQLite recording and declared surfaces | `surfaces`; other state settings remain normal run options |
| run_policy | Existing proxy/account/turn/spawn controls | `cap_usd`, `budget_usd`, `max_turns`, `spawn` |
| placement | Local Docker launcher | Fixed implementation |
| control_hooks | Existing approval and message mechanisms | `approve`, `messages` |
| instrumentation | Existing event/proxy/strace recording | Fixed implementation |

The identifiers describe available mechanisms. For example, `ck-agent.history+cortex` does not mean Cortex is active when `knowledge` is null.

`free` means the implementation exposes settings for that part. It does **not** mean any third-party implementation can be dropped into the slot. The shared vocabulary also contains `fixed`, `opaque` and `locked`; validation rejects states that misdescribe this local implementation. A future engine adapter will need its own truthful capabilities.

## Format and limits

The versioned format is `commonkernel.runtime/v1`, with `name`, ten `slots`, and typed `granules`. Unknown fields, unsupported parts, invalid limits and credential-bearing upstream URLs are rejected. Monetary amounts are decimal strings, parsed into the same integer picodollars as run flags.

Credentials are not part of the spec. Supply key references through the existing CLI/role bindings. The additional provider routes, search credentials, knowledge-approval policy, local mounts, task/workload and several other run settings remain in the existing run interface; this first spec does not replace the entire recipe format.

The spend controls have their existing meanings: `cap_usd` is the proxy's daily model-spend gate; `budget_usd` is each starting agent's model-call budget. They do not cover every external tool charge or reserve the final cost of in-flight requests. `shell` exposes the existing shell tool; the spec adds no new network-isolation guarantee.

This reuses the older ten-slot model and exposed-setting idea. It is not a direct importer for Supabase `runtime_specs`, the earlier display's `runtime/v1` text, or the cell's JavaScript fork descriptors. Cross-engine adapters, inheritance and conformance execution remain separate integration work.

Implementation: `src/runtime_spec.rs`; CLI wiring in `src/main.rs`; validation and recording in `src/run.rs`; optional backward-compatible field in `src/event.rs`; display in `src/tui/config.rs`.
