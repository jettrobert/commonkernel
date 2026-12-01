# Price tests/fixtures/prices/cases.json with genai-prices' own Python library, loaded with OUR
# vendored data (prices/genai-prices/data.json), and write tests/fixtures/prices/oracle.json.
# The Rust test tests/pricing_oracle.rs then checks our resolver against it to the picodollar.
#
# Run: uvx --from genai-prices==0.1.13 python scripts/price-oracle.py
import json, pathlib, importlib.metadata
from datetime import datetime
from decimal import Decimal

from genai_prices import Usage, calc_price, types
from genai_prices.data_snapshot import DataSnapshot, set_custom_snapshot

root = pathlib.Path(__file__).resolve().parent.parent
data = json.loads((root / "prices/genai-prices/data.json").read_text())
set_custom_snapshot(DataSnapshot(providers=types._providers_from_raw(data), from_auto_update=False))
commit = (root / "prices/genai-prices/VERSION").read_text().split()[0]

cases = json.loads((root / "tests/fixtures/prices/cases.json").read_text())["cases"]
out = []
for c in cases:
    # genai-prices counts input_tokens as ALL input, cached included (it subtracts the cached
    # categories it prices); our cases use Anthropic's convention, which excludes them.
    usage = Usage(
        input_tokens=c["input"] + c["cache_read"] + c["cache_write"],
        cache_read_tokens=c["cache_read"],
        cache_write_tokens=c["cache_write"],
        output_tokens=c["output"],
    )
    at = datetime.fromisoformat(c["at"].replace("Z", "+00:00"))
    p = calc_price(usage, c["model"], provider_api_url=c["url"], genai_request_timestamp=at)
    pusd = p.total_price * Decimal(10) ** 12
    if pusd != pusd.to_integral_value():
        raise SystemExit(f"{c['name']}: {p.total_price} is not a whole number of picodollars")
    out.append({"name": c["name"], "total_price": str(p.total_price), "pusd": int(pusd), "model": p.model.id})

result = {
    "genai_prices_version": importlib.metadata.version("genai-prices"),
    "data_commit": commit,
    "results": out,
}
(root / "tests/fixtures/prices/oracle.json").write_text(json.dumps(result, indent=2) + "\n")
print(json.dumps(result, indent=2))
