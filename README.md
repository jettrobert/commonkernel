<img src="docs/images/common-kernel-mark.png" alt="Common Kernel logo" width="96" height="96" />

# Common Kernel

**An open source Rust execution and observation core for composable agent harnesses.**

Common Kernel makes an agent run inspectable: its configuration, model requests,
tool calls, messages, approvals and costs are recorded together. You can inspect
the same recording in a terminal or a local browser, then change the supported
runtime settings and compare what happened.

The long-term aim is to make the parts of an agent harness explicit and replaceable.
This repository is the working reference implementation: a local Rust host,
Docker execution and the `ck-agent` reference loop. It is an early research
prototype, released under the **MIT license**. Contributions are welcome.

[Project website](https://commonkernel.dev) · [Runtime specification](docs/runtime-spec.md) ·
[Contributing](CONTRIBUTING.md) · [Roadmap](docs/roadmap.md) ·
[Documentation and development journal](docs/README.md)

![Terminal viewer showing synthetic agent runs](docs/images/swarm-view.png)

*The screenshot and quick-start recording use synthetic data.*

## Try it without a model or API key

You need Git, a Rust toolchain and a native C build toolchain. Development is on
macOS; CI also checks Linux. Native Windows support is not implemented.
Python 3 is used by the example workload checks.

```sh
git clone https://github.com/jettrobert/commonkernel.git
cd commonkernel
cargo build --locked

# Create a synthetic recording in this checkout.
cargo run --locked -- seed ./demo.sqlite

# Inspect it in your browser. Open the loopback URL printed by the command.
cargo run --locked -- web --db ./demo.sqlite
```

The browser server stays in the foreground; stop it with Ctrl+C. To inspect the
same recording in the terminal instead:

```sh
cargo run --locked -- replay ./demo.sqlite
```

These commands do not start agents, contact a model or require Docker. SQLite
recordings are ignored by Git. To inspect the supported runtime configuration:

```sh
cargo run --locked -- runtime template
cargo run --locked -- runtime validate runtimes/bounded-reference.json
```

## What works today

- **Local execution:** run commands and the reference agent in Docker containers,
  with configurable model routes, turn limits, budgets and spawning.
- **Recorded evidence:** SQLite events join proxy traffic, process observations,
  messages, shared surfaces, approvals and workload results.
- **Human control:** review configured service writes, answer agent questions,
  send notes and stop runs through the CLI, terminal or browser interface.
- **Model cost accounting:** integer picodollars, a bundled `genai-prices` snapshot
  and local overrides. Unknown pricing remains unknown.
- **Runtime specifications:** validate supported settings, apply them to a run
  and retrieve the effective configuration from its recording.

The ten runtime parts are engine, context assembly, model client, tool routing,
ingress, state, run policy, placement, control hooks and instrumentation.
The [runtime guide](docs/runtime-spec.md#the-ten-parts) identifies which settings
are exposed and which implementations are fixed.

This is not yet a registry of interchangeable engines or a cross-engine
conformance suite. A configurable slot does not imply that arbitrary third-party
code can be substituted there.

## Run a real agent

Real runs require a working Docker installation and a model API key. They can
incur provider charges. Install the CLI from this checkout:

```sh
cargo install --locked --path .
commonkernel --help
```

Create a local `.env` file containing your `DEEPSEEK_API_KEY` (the default provider),
then bind the key by reference and start a bounded run:

```sh
commonkernel keys set model DEEPSEEK_API_KEY --env-file "$PWD/.env"
commonkernel run --runtime runtimes/bounded-reference.json \
  --key @model -- ck-agent "Explain what an agent harness does in three sentences."
```

The example sets four model calls per agent and a $0.50 daily model-spend gate.
Spend gates do not reserve in-flight request costs or include every external tool
charge. The initial container build downloads its dependencies.

`commonkernel install packages/examples` installs a small coding workload.
The [workday example](packages/workday/workloads/day/README-setup.md) demonstrates
persistent surfaces and reports with a generic coordinator. Neither package
contains account credentials or configured external service connections.

By default, runtime data lives in `~/.commonkernel`. Set `COMMONKERNEL_HOME` to a
separate directory when experimenting with another installation. The optional
Cortex knowledge service is separate and is not needed for the quick start.

## Architecture and boundaries

```text
CLI / terminal / local browser
              |
       Rust host + SQLite event log
              |
      proxy, controls and routing
              |
     Docker containers running ck-agent
              |
     configured models and services
```

| Location | Responsibility |
| --- | --- |
| `src/` | Host, proxy, recording, runtime specifications and interfaces |
| `agent/` | Reference agent loop and container image |
| `web/` | Browser assets embedded in the host binary |
| `programs/` | Workload program helpers |
| `packages/` | Generic example workloads and reports |
| `prices/` | Vendored pricing data, provenance and overrides |
| `tests/` | Synthetic fixtures and local fake-upstream integration tests |

The browser binds to loopback and has no remote hosting/authentication layer.
It can control the selected recording's live runs; it is not a read-only viewer.
Docker execution and proxy approvals are not a comprehensive security boundary
for arbitrary commands. Review tool grants and shell access before enabling them.
Recordings can contain prompts, files and tool responses; review them before
sharing. See the [browser guide](web/README.md) for details.

## Development and license

See [CONTRIBUTING.md](CONTRIBUTING.md) for checks and contribution scope.
The ordinary test suite uses synthetic data and local fake upstreams; it does
not require model credentials. Live provider behavior is a separate validation.

Created by Robert Jett. Licensed under [MIT](LICENSE).
Third-party notices are retained for [genai-prices](prices/genai-prices/SOURCE.md),
[DeepSeek format fixtures](tests/fixtures/deepseek_v41/README.md) and
[Inter](web/assets/INTER-LICENSE.txt).
