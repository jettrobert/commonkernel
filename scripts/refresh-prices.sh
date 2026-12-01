#!/bin/sh
# Replace the vendored genai-prices data with upstream main's prices/new_data/v2/data.json.
# Then run `cargo test`: the golden and oracle tests show what changed.
set -eu
dir="$(cd "$(dirname "$0")/.." && pwd)/prices/genai-prices"
sha=$(curl -sf https://api.github.com/repos/pydantic/genai-prices/commits/main | python3 -c 'import json,sys; c=json.load(sys.stdin); print(c["sha"], c["commit"]["committer"]["date"])')
commit=${sha% *}; date=${sha#* }
base="https://raw.githubusercontent.com/pydantic/genai-prices/$commit"
curl -sf -o "$dir/data.json" "$base/prices/new_data/v2/data.json"
curl -sf -o "$dir/LICENSE" "$base/LICENSE"
printf '%s\n%s\n%s\n' "$commit" "$date" "$(date -u +%Y-%m-%d)" > "$dir/VERSION"
echo "genai-prices data pinned at $commit ($date)"
