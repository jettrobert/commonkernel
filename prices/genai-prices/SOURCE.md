# genai-prices data (vendored)

- Upstream: https://github.com/pydantic/genai-prices (MIT, see LICENSE here)
- File: `prices/new_data/v2/data.json` — **not** `prices/data.json`, which upstream stopped
  updating on 2026-07-25 and which still prices DeepSeek Flash at the old flat $0.14/$0.28.
- Pinned commit, commit time, fetch date: see `VERSION` (one per line). `run.config` records the
  commit, so a replayed run says which price data priced it.
- Schema: `prices/new_data/v2/data.schema.json` at the same commit.

Refresh: `scripts/refresh-prices.sh` (replaces `data.json`, `LICENSE` and `VERSION` with the
current upstream main). Then run `cargo test`: the golden and oracle tests show any change.

Our resolver is `src/pricing/`. Local corrections for gaps upstream documents live in
`prices/overlay.json`, not in this file.
