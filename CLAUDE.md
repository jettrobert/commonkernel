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
- Center contributions on maintainer understanding: a plain-English problem,
  a small execution walkthrough, design choices, alternatives and a clear decision.
  For Glia work, explain new capabilities before implementation and keep Robert
  informed as choices change. Only Robert can confirm his understanding; an agent
  or successful checks cannot infer it. Material design revisions reopen review.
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

## Documentation

Document every delivered capability or changed behavior with usage, limits and
verification. Keep a changed `docs/changes/*.json` record for implementation
changes; explain existing coverage when restoring already documented behavior.
Run `python3 scripts/check-docs.py` and
`python3 -m unittest discover -s tests/docs -p 'test_*.py'`. Review prose accuracy
and the complete public diff; automated checks are partial.

Selected public reports may describe private agent outputs and experiments. Label
private evidence as reported and distinguish planned, implemented and verified
behavior. Do not publish private history, credentials or raw operational traces.
