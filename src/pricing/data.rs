//! The vendored genai-prices data (`prices/genai-prices/data.json`, schema v2) and the rules
//! for reading it, transcribed from their Python package (`genai_prices/types.py`):
//!
//! - provider: the first whose `api_pattern` regex is found in the upstream URL;
//! - model: the first in that provider whose `match` matches the lower-cased model name
//!   (`equals`, `starts_with`, `ends_with`, `contains`, `regex`, `or`, `and`, case-insensitive);
//! - price entry: the last entry whose `constraint` is active at the request time, else the
//!   first. `start_date`: the request's UTC date is on or after it. `start_time`/`end_time`: the
//!   UTC time of day is in [start, end), wrapping past midnight when end < start.

use std::sync::OnceLock;

use serde_json::{Map, Value};

/// The pinned upstream commit, its time, and when we fetched it (`prices/genai-prices/VERSION`).
pub fn version() -> (&'static str, &'static str, &'static str) {
    let v = include_str!("../../prices/genai-prices/VERSION");
    let mut lines = v.lines();
    (
        lines.next().unwrap_or("?"),
        lines.next().unwrap_or("?"),
        lines.next().unwrap_or("?"),
    )
}

pub struct Provider {
    pub id: String,
    api_pattern: Option<regex::Regex>,
    pub models: Vec<Model>,
}

pub struct Model {
    pub id: String,
    pub name: Option<String>,
    matcher: Value,
    pub context_window: Option<u64>,
    pub entries: Vec<Entry>,
}

/// One price entry: its prices (`$/Mtok` etc., as written) and its constraint.
pub struct Entry {
    pub constraint: Option<Constraint>,
    pub prices: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Constraint {
    StartDate {
        year: i32,
        month: u32,
        day: u32,
    },
    /// Seconds since UTC midnight.
    TimeOfDay {
        start: u32,
        end: u32,
    },
}

impl Constraint {
    /// Days since 1970-01-01 (for StartDate) or seconds since midnight (for TimeOfDay).
    pub fn active(&self, days: i64, secs: u32) -> bool {
        match *self {
            Constraint::StartDate { year, month, day } => days >= days_from_civil(year, month, day),
            Constraint::TimeOfDay { start, end } => {
                if end < start {
                    secs >= start || secs < end
                } else {
                    start <= secs && secs < end
                }
            }
        }
    }

    pub fn describe(&self) -> String {
        match *self {
            Constraint::StartDate { year, month, day } => {
                format!("from {year:04}-{month:02}-{day:02}")
            }
            Constraint::TimeOfDay { start, end } => {
                let hm = |s: u32| format!("{:02}:{:02}", s / 3600, s / 60 % 60);
                format!("{}–{} UTC", hm(start), hm(end))
            }
        }
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y as i64 - 1 } else { y as i64 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_date(s: &str) -> Option<Constraint> {
    let mut p = s.split('-');
    Some(Constraint::StartDate {
        year: p.next()?.parse().ok()?,
        month: p.next()?.parse().ok()?,
        day: p.next()?.parse().ok()?,
    })
}

/// `01:00:00Z` → seconds since midnight UTC. (The data writes UTC times; other offsets would
/// need converting and are rejected rather than misread.)
fn parse_time(s: &str) -> Option<u32> {
    let t = s
        .strip_suffix('Z')
        .or_else(|| s.strip_suffix("+00:00"))
        .unwrap_or(s);
    let mut p = t.split(':');
    let h: u32 = p.next()?.parse().ok()?;
    let m: u32 = p.next()?.parse().ok()?;
    let sec: u32 = p
        .next()
        .map_or(Some(0), |x| x.split('.').next()?.parse().ok())?;
    (s.ends_with('Z') || s.ends_with("+00:00") || !s.contains(['+', '-']))
        .then_some(h * 3600 + m * 60 + sec)
}

fn is_match(m: &Value, text: &str) -> bool {
    let Some(obj) = m.as_object() else {
        return false;
    };
    let s = |k: &str| obj.get(k).and_then(|v| v.as_str()).map(str::to_lowercase);
    if let Some(v) = s("equals") {
        return text == v;
    }
    if let Some(v) = s("starts_with") {
        return text.starts_with(&v);
    }
    if let Some(v) = s("ends_with") {
        return text.ends_with(&v);
    }
    if let Some(v) = s("contains") {
        return text.contains(&v);
    }
    if let Some(v) = obj.get("regex").and_then(|v| v.as_str()) {
        return regex::Regex::new(v).is_ok_and(|r| r.is_match(text));
    }
    if let Some(list) = obj.get("or").and_then(|v| v.as_array()) {
        return list.iter().any(|c| is_match(c, text));
    }
    if let Some(list) = obj.get("and").and_then(|v| v.as_array()) {
        return list.iter().all(|c| is_match(c, text));
    }
    false
}

/// The parsed data, loaded once from the copy compiled into the binary.
pub fn providers() -> &'static [Provider] {
    static DATA: OnceLock<Vec<Provider>> = OnceLock::new();
    DATA.get_or_init(|| {
        let raw: Vec<Value> =
            serde_json::from_str(include_str!("../../prices/genai-prices/data.json"))
                .expect("vendored genai-prices data parses");
        raw.iter().map(parse_provider).collect()
    })
}

fn parse_provider(p: &Value) -> Provider {
    Provider {
        id: p["id"].as_str().unwrap_or_default().to_string(),
        api_pattern: p["api_pattern"]
            .as_str()
            .and_then(|r| regex::Regex::new(r).ok()),
        models: p["models"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| Model {
                id: m["id"].as_str().unwrap_or_default().to_string(),
                name: m["name"].as_str().map(String::from),
                matcher: m["match"].clone(),
                context_window: m["context_window"].as_u64(),
                entries: match &m["prices"] {
                    Value::Array(list) => list
                        .iter()
                        .map(|e| Entry {
                            constraint: e.get("constraint").and_then(|c| {
                                if let Some(d) = c.get("start_date").and_then(|v| v.as_str()) {
                                    parse_date(d)
                                } else {
                                    Some(Constraint::TimeOfDay {
                                        start: parse_time(c.get("start_time")?.as_str()?)?,
                                        end: parse_time(c.get("end_time")?.as_str()?)?,
                                    })
                                }
                            }),
                            prices: e["prices"].as_object().cloned().unwrap_or_default(),
                        })
                        .collect(),
                    Value::Object(single) => vec![Entry {
                        constraint: None,
                        prices: single.clone(),
                    }],
                    _ => vec![],
                },
            })
            .collect(),
    }
}

/// The provider for an upstream URL (`api_pattern`), or by id.
pub fn provider_for_url(url: &str) -> Option<&'static Provider> {
    providers()
        .iter()
        .find(|p| p.api_pattern.as_ref().is_some_and(|r| r.is_match(url)))
}

pub fn provider_by_id(id: &str) -> Option<&'static Provider> {
    providers().iter().find(|p| p.id == id)
}

impl Provider {
    pub fn find_model(&self, model_ref: &str) -> Option<&Model> {
        let r = model_ref.to_lowercase();
        self.models.iter().find(|m| is_match(&m.matcher, &r))
    }
}

impl Model {
    /// Index of the entry in force: the last active one, else the first. `skip` lets the local
    /// overlay rule out entries (e.g. peak windows at weekends).
    pub fn entry_at(&self, days: i64, secs: u32, skip: &dyn Fn(&Entry) -> bool) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        Some(
            (0..self.entries.len())
                .rev()
                .find(|&i| {
                    let e = &self.entries[i];
                    !skip(e) && e.constraint.as_ref().is_none_or(|c| c.active(days, secs))
                })
                .unwrap_or(0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepseek_flash_resolves_like_genai_prices() {
        let p = provider_for_url("https://api.deepseek.com/anthropic/v1/messages").unwrap();
        assert_eq!(p.id, "deepseek");
        let m = p.find_model("deepseek-v4-flash").unwrap();
        assert_eq!(m.id, "deepseek-v4-flash");
        let fri = days_from_civil(2026, 10, 23);
        let none = |_: &Entry| false;
        // 09:04 UTC: inside the 06:00-10:00 peak window, the last entry.
        assert_eq!(m.entry_at(fri, 9 * 3600 + 4 * 60, &none), Some(4));
        // 10:56 UTC: off-peak, the 2026-09-10 entry.
        assert_eq!(m.entry_at(fri, 10 * 3600 + 56 * 60, &none), Some(2));
        // Before 2026-08-17 off-peak: the first, unconstrained entry.
        assert_eq!(
            m.entry_at(days_from_civil(2026, 8, 1), 12 * 3600, &none),
            Some(0)
        );
        // Window ends are exclusive.
        assert_eq!(m.entry_at(fri, 10 * 3600, &none), Some(2));
    }
}
