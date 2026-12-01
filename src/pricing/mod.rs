//! What a model call cost, computed exactly from recorded token counts.
//!
//! Prices come from pydantic/genai-prices' data (vendored in `prices/genai-prices/`, pinned
//! by commit) read the way their library reads it (`data.rs`), plus a few clearly labelled
//! local rules for gaps they document (`prices/overlay.json`). Money is integer picodollars
//! (`money.rs`); nothing in the money path is a float.
//!
//! Each category of tokens is priced at its own rate, using the wire format's own meaning of
//! the counts: in the Anthropic Messages format (what we call DeepSeek with) `input_tokens`
//! *excludes* cached tokens. Verified on run-20261023-113941: input + cache_read equals the
//! rebuilt prompt exactly on all 12 turns (e.g. 170 + 384 = 554). OpenAI-format usage counts
//! cached tokens inside `prompt_tokens`; `Tokens::from_openai` subtracts them.
//!
//! A `Quote` says how every picodollar was arrived at: model matched, entry in force, rate per
//! category, and any rule or gap that applied. The proxy records one per reply.

pub mod data;
pub mod money;

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use money::{PUSD_PER_USD, Pusd, usd_exact, usd_short};

/// Token counts by billing category. `input` is input *not* served from cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
}

impl Tokens {
    /// Anthropic Messages usage: the categories are already disjoint.
    pub fn from_anthropic(u: &crate::wire::Usage) -> Tokens {
        Tokens {
            input: u.input,
            cache_read: u.cache_read,
            cache_write: u.cache_write,
            output: u.output,
        }
    }

    /// OpenAI chat usage: `prompt_tokens` includes the cached ones, so subtract them.
    pub fn from_openai(prompt_tokens: u64, cached_tokens: u64, completion_tokens: u64) -> Tokens {
        Tokens {
            input: prompt_tokens.saturating_sub(cached_tokens),
            cache_read: cached_tokens,
            cache_write: 0,
            output: completion_tokens,
        }
    }

    pub fn total_in(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }
}

/// One priced category of a quote.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostLine {
    /// e.g. `input (not cached)`, `cache read`, `output`.
    pub category: String,
    /// The price key in the data, e.g. `input_mtok`.
    pub price_key: String,
    pub tokens: u64,
    /// The price as written in the data, e.g. `0.3` ($ per million tokens).
    pub rate: String,
    pub pusd_per_token: i64,
    pub pusd: i64,
}

/// How one reply's cost was computed. Recorded by the proxy (`cost` event) and recomputed for
/// older runs that predate it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    pub provider: Option<String>,
    pub requested_model: String,
    /// The price-data model that priced it, after any `billed_as` rule.
    pub priced_model: Option<String>,
    pub priced_model_name: Option<String>,
    /// Which entry was in force, e.g. `entry 5 of 5 · 06:00–10:00 UTC`.
    pub entry: Option<String>,
    /// Request time, UTC.
    pub at: String,
    pub lines: Vec<CostLine>,
    /// None when no price applies (unknown provider or model).
    pub total_pusd: Option<i64>,
    /// Something in the entry wasn't priced (see notes); the total may be low.
    pub incomplete: bool,
    /// Every rule, assumption or gap that affected this number.
    pub notes: Vec<String>,
    /// Which price data: `genai-prices <commit> (<commit time>) + overlay`.
    pub data: String,
    pub context_window: Option<u64>,
}

impl Quote {
    pub fn total(&self) -> Option<Pusd> {
        self.total_pusd.map(Pusd::from)
    }
}

/// `prices/overlay.json`: local rules on top of the vendored data.
#[derive(Debug, Clone, Deserialize)]
pub struct Rule {
    pub kind: String,
    pub provider: String,
    pub model: Option<String>,
    pub from: String,
    pub billed_as: Option<String>,
    pub why: String,
    pub source: String,
    #[serde(default)]
    pub upstream_issue: Option<String>,
}

pub fn overlay() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let v: Value = serde_json::from_str(include_str!("../../prices/overlay.json"))
            .expect("overlay parses");
        serde_json::from_value(v["rules"].clone()).expect("overlay rules parse")
    })
}

fn rule_from_days(r: &Rule) -> i64 {
    let mut p = r.from.split('-').map(|x| x.parse::<u32>().unwrap_or(1));
    let (y, m, d) = (
        p.next().unwrap_or(1970),
        p.next().unwrap_or(1),
        p.next().unwrap_or(1),
    );
    data::days_from_civil(y as i32, m, d)
}

/// Which price data this build carries, as recorded in `run.config` and every quote.
pub fn data_label() -> String {
    let (sha, time, _) = data::version();
    format!(
        "genai-prices {} ({time}) + {} local rules",
        &sha[..7.min(sha.len())],
        overlay().len()
    )
}

/// The cost of one reply: `upstream_url` picks the provider, `model` the model as requested,
/// `wall_ns` the request's send time (which rates were in force), `tokens` what was used.
pub fn quote(upstream_url: &str, model: &str, wall_ns: i64, tokens: Tokens) -> Quote {
    let days = wall_ns.div_euclid(86_400_000_000_000);
    let secs = (wall_ns.rem_euclid(86_400_000_000_000) / 1_000_000_000) as u32;
    let mut q = Quote {
        provider: None,
        requested_model: model.to_string(),
        priced_model: None,
        priced_model_name: None,
        entry: None,
        at: crate::tui::utc(wall_ns),
        lines: vec![],
        total_pusd: None,
        incomplete: false,
        notes: vec![],
        data: data_label(),
        context_window: None,
    };
    let Some(provider) = data::provider_for_url(upstream_url) else {
        q.notes.push(format!("no price data for {upstream_url}"));
        return q;
    };
    q.provider = Some(provider.id.clone());
    let rules: Vec<&Rule> = overlay()
        .iter()
        .filter(|r| r.provider == provider.id)
        .collect();

    // A retired model name billed as another model (local rule).
    let mut model_ref = model.to_lowercase();
    for r in rules.iter().filter(|r| r.kind == "billed_as") {
        if r.model.as_deref() == Some(model_ref.as_str())
            && days >= rule_from_days(r)
            && let Some(to) = &r.billed_as
        {
            q.notes.push(format!(
                "local rule: {model_ref} billed as {to} since {} ({})",
                r.from, r.source
            ));
            model_ref = to.clone();
        }
    }
    let Some(m) = provider.find_model(&model_ref) else {
        q.notes
            .push(format!("no price for model {model_ref} at {}", provider.id));
        return q;
    };
    q.priced_model = Some(m.id.clone());
    q.priced_model_name = m.name.clone();
    q.context_window = m.context_window;

    // Weekends off-peak (local rule): daily windows don't apply on Saturday or Sunday.
    // 1970-01-01 was a Thursday, so (days + 4) % 7 is 0 on Sunday and 6 on Saturday.
    let weekday = (days + 4).rem_euclid(7);
    let weekend_rule = rules.iter().find(|r| {
        r.kind == "weekdays_only_windows"
            && days >= rule_from_days(r)
            && (weekday == 0 || weekday == 6)
    });
    let is_window =
        |e: &data::Entry| matches!(e.constraint, Some(data::Constraint::TimeOfDay { .. }));
    let upstream_pick = m.entry_at(days, secs, &|_| false);
    let pick = match weekend_rule {
        Some(_) => m.entry_at(days, secs, &is_window),
        None => upstream_pick,
    };
    let Some(i) = pick else {
        q.notes.push(format!("{} has no prices", m.id));
        return q;
    };
    if let Some(r) = weekend_rule
        && pick != upstream_pick
    {
        q.notes.push(format!(
            "local rule: weekend, so off-peak all day (genai-prices would charge the peak rate here; {})",
            r.upstream_issue.as_deref().unwrap_or(&r.source)
        ));
    }
    let entry = &m.entries[i];
    q.entry = Some(format!(
        "entry {} of {}{}",
        i + 1,
        m.entries.len(),
        entry
            .constraint
            .as_ref()
            .map_or(String::new(), |c| format!(" · {}", c.describe()))
    ));
    if is_window(entry) && rules.iter().any(|r| r.kind == "weekdays_only_windows") {
        q.notes.push(
            "peak window: Chinese public holidays are off-peak all day but aren't checked here; on one, this is overpriced"
                .into(),
        );
    }

    // Each category at its own rate. A category without its own price is billed at the input
    // rate, as genai-prices does (it only subtracts priced sub-categories from input).
    let has = |k: &str| entry.prices.get(k).is_some_and(|v| !v.is_null());
    let mut input_tokens = tokens.input;
    if !has("cache_read_mtok") && tokens.cache_read > 0 {
        input_tokens += tokens.cache_read;
        q.notes
            .push("cache reads billed at the input rate: the entry has no cache-read price".into());
    }
    if !has("cache_write_mtok") {
        input_tokens += tokens.cache_write;
    }
    let mut total: Pusd = 0;
    for (key, value) in &entry.prices {
        if value.is_null() {
            continue;
        }
        let (category, count, scale) = match key.as_str() {
            "input_mtok" => ("input (not cached)", input_tokens, 6),
            "cache_read_mtok" => ("cache read", tokens.cache_read, 6),
            "cache_write_mtok" => ("cache write", tokens.cache_write, 6),
            "output_mtok" => ("output", tokens.output, 6),
            // $ per thousand requests: this is one request.
            "requests_kcount" => ("request", 1, 9),
            other => {
                q.incomplete = true;
                q.notes.push(format!(
                    "{other} is priced but our usage doesn't count it; not included"
                ));
                continue;
            }
        };
        let (rate, rate_text) = match value {
            Value::Object(tiered) => {
                // Tier chosen by total input tokens: the highest tier whose start is below it.
                let mut chosen = tiered.get("base").cloned().unwrap_or(Value::Null);
                for t in tiered
                    .get("tiers")
                    .and_then(|t| t.as_array())
                    .into_iter()
                    .flatten()
                    .rev()
                {
                    if tokens.total_in() > t["start"].as_u64().unwrap_or(u64::MAX) {
                        chosen = t["price"].clone();
                        q.notes
                            .push(format!("{key}: tier from {} input tokens", t["start"]));
                        break;
                    }
                }
                (chosen.to_string(), chosen.to_string())
            }
            v => (v.to_string(), v.to_string()),
        };
        let Some((per_token, exact)) = money::scaled(&rate, scale) else {
            q.incomplete = true;
            q.notes.push(format!("{key}: price {rate} unreadable"));
            continue;
        };
        if !exact {
            q.notes.push(format!(
                "{key}: {rate} rounded to the nearest picodollar per token"
            ));
        }
        let cost = per_token * count as Pusd;
        total += cost;
        q.lines.push(CostLine {
            category: category.into(),
            price_key: key.clone(),
            tokens: count,
            rate: rate_text,
            pusd_per_token: per_token as i64,
            pusd: cost as i64,
        });
    }
    q.total_pusd = Some(total as i64);
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEEPSEEK: &str = "https://api.deepseek.com/anthropic/v1/messages";

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
        (data::days_from_civil(y, mo, d) * 86_400 + (h * 3600 + mi * 60 + s) as i64) * 1_000_000_000
    }

    fn tokens(input: u64, cache_read: u64, output: u64) -> Tokens {
        Tokens {
            input,
            cache_read,
            cache_write: 0,
            output,
        }
    }

    /// The brief's golden values: the two recorded M1 runs.
    #[test]
    fn golden_peak_and_off_peak_runs() {
        // run-20261023-090446: Friday 09:04 UTC, inside the 06:00-10:00 peak window.
        let q = quote(
            DEEPSEEK,
            "deepseek-v4-flash",
            at(2026, 10, 23, 9, 4, 46),
            tokens(36, 0, 120),
        );
        assert_eq!(q.total(), Some(154_800_000)); // $0.0001548
        assert_eq!(q.priced_model.as_deref(), Some("deepseek-flash"));
        assert_eq!(q.entry.as_deref(), Some("entry 3 of 3 · 06:00–10:00 UTC"));
        assert!(
            q.notes
                .iter()
                .any(|n| n.contains("billed as deepseek-flash"))
        );
        assert!(q.notes.iter().any(|n| n.contains("holidays")));
        // run-20261023-105633: Friday 10:56 UTC, off-peak.
        let q = quote(
            DEEPSEEK,
            "deepseek-v4-flash",
            at(2026, 10, 23, 10, 56, 33),
            tokens(36, 0, 108),
        );
        assert_eq!(q.total(), Some(70_200_000)); // $0.0000702
        assert_eq!(q.entry.as_deref(), Some("entry 1 of 3"));
    }

    #[test]
    fn weekend_peak_window_is_off_peak_by_local_rule() {
        // Saturday 2026-10-24 07:00 UTC: a peak window, but weekends are off-peak.
        let q = quote(
            DEEPSEEK,
            "deepseek-v4-flash",
            at(2026, 10, 24, 7, 0, 0),
            tokens(36, 0, 120),
        );
        assert_eq!(q.total(), Some(36 * 150_000 + 120 * 600_000));
        assert!(q.notes.iter().any(|n| n.starts_with("local rule: weekend")));
    }

    #[test]
    fn cache_hit_turn_prices_each_category_at_its_own_rate() {
        // run-20261023-113941 turn 2: Friday 11:39 UTC, off-peak, 384 tokens from cache.
        let q = quote(
            DEEPSEEK,
            "deepseek-v4-flash",
            at(2026, 10, 23, 11, 39, 43),
            tokens(170, 384, 71),
        );
        assert_eq!(q.total(), Some(170 * 150_000 + 384 * 3_000 + 71 * 600_000)); // 69,252,000
        let read = q.lines.iter().find(|l| l.category == "cache read").unwrap();
        assert_eq!((read.tokens, read.pusd_per_token), (384, 3_000));
    }

    #[test]
    fn before_the_v41_switch_uses_the_data_history() {
        // 2026-09-01 12:00 UTC (a Tuesday, off-peak): V4 Flash's 2026-08-17 off-peak rate, no alias.
        let q = quote(
            DEEPSEEK,
            "deepseek-v4-flash",
            at(2026, 9, 1, 12, 0, 0),
            tokens(1_000, 0, 1_000),
        );
        assert_eq!(q.priced_model.as_deref(), Some("deepseek-v4-flash"));
        assert_eq!(q.total(), Some(1_000 * 220_000 + 1_000 * 660_000));
    }

    #[test]
    fn unknown_provider_or_model_has_no_total() {
        assert_eq!(
            quote("https://example.com", "x", 0, Tokens::default()).total(),
            None
        );
        assert_eq!(
            quote(DEEPSEEK, "not-a-deepseek-model", 0, Tokens::default()).total(),
            None
        );
    }

    #[test]
    fn openai_usage_subtracts_cached_tokens() {
        let t = Tokens::from_openai(554, 384, 71);
        assert_eq!((t.input, t.cache_read, t.output), (170, 384, 71));
    }
}
