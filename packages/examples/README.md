# examples

Small workloads for trying commonkernel.

- `stubs-py`: 20 small Python functions, each a stub with its own tests; `.reference/` proves
  the tests (all pass on it, all fail on the stubs). Templates: `stubs-all`, `stubs-partition`,
  `stubs-shuffle`.
- Needs `@model` (DeepSeek): `commonkernel keys set model DEEPSEEK_API_KEY --env-file <path>`.
