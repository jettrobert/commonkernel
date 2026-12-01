# Common Kernel contributor guidance

Common Kernel is an MIT-licensed Rust execution and observation core for agent harnesses.
Read README.md, docs/runtime-spec.md and web/README.md for the implemented boundaries.

## Working rules

- Keep mechanisms independent from workload policy. Put application-specific behavior
  in packages rather than hard-coding it in the kernel.
- Every UI value must come from recorded events; unknown data remains unknown.
- Never commit credentials, real recordings, account configuration or private client data.
  Use synthetic fixtures. Keep source and third-party license notices intact.
- Keep modules small and comment why non-obvious behavior exists.
- Preserve compatibility with older recordings when extending event payloads.
- Runtime specs currently configure ck-agent on local Docker. Do not claim arbitrary
  component replacement or cross-engine conformance.
- Submit changes through pull requests. A maintainer reviews and merges them.

## Checks

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --manifest-path agent/Cargo.toml
```

Python 3 is needed for workload checks. Network tests use local fake upstream servers.
Do not run a live model, connect business tools, or spend API credits as a side effect
of ordinary checks. Build changes to agent/ and web/ are embedded in the host binary;
rebuild/reinstall to use them. Packages are installed separately.
