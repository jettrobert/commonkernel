# Contributing to Common Kernel

Common Kernel is an early open source project. Issues, reproducible bug reports,
documentation improvements and pull requests are welcome. Robert Jett is the
initial maintainer; review and maintenance can be shared as the contributor
community develops.

## Start here

Try the synthetic demo in the [README](README.md), then read the
[runtime specification](docs/runtime-spec.md). Good initial contributions include
clearer setup instructions, small reproducible fixes, additional synthetic
fixtures and better visibility into recorded behavior.

For a new engine adapter, runtime contract or substantial architecture change,
open an issue describing the use case and proposed interface before implementing
it. The [roadmap](docs/roadmap.md) distinguishes current capabilities from research.

## Check a change

Use the toolchain pinned in `rust-toolchain.toml` and Python 3:

```sh
cargo fmt --check
cargo fmt --manifest-path agent/Cargo.toml --check
cargo test --locked
cargo test --locked --manifest-path agent/Cargo.toml
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --manifest-path agent/Cargo.toml --all-targets -- -D warnings
```

The tests use local fake upstreams. Do not add live model calls, paid services or
business-system writes to the default checks. Explain any optional manual
verification in the pull request. Never attach real recordings without reviewing
and removing private content.

The host embeds the reference agent and browser assets. Rebuild or reinstall it
after changing `agent/`, `programs/` or `web/`. There is no browser Node build step.
Example packages are installed separately.

## Pull requests

- Explain the problem, the resulting behavior and how you verified it.
- Keep application-specific policy in packages rather than the kernel.
- Preserve compatibility with older recordings and label missing evidence honestly.
- Include only synthetic examples, and retain third-party notices.
- Submit changes on a branch for maintainer review.

Contributions are made under this repository's MIT license. No contributor
license agreement is required.

## Documentation

Every delivered capability or changed behavior includes documentation of usage,
limits and verification. Keep implementation, tests and docs in the same PR.
Add a `docs/changes/<change>.json` record for implementation changes, or explain
why existing documentation already covers a correction. See the
[documentation workflow](docs/documentation-workflow.md) for the record format,
GitBook setup, public development reports and the limits of automated checks.

Run `python3 scripts/check-docs.py` and
`python3 -m unittest discover -s tests/docs -p 'test_*.py'`. For committed changes,
use `python3 scripts/check-docs.py --base <base-commit>` to check change coverage.
