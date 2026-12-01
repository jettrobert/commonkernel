//! Turning recorded values into text: times, byte dumps, JSON coloring.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::theme::*;

/// Shown wherever a value has no events behind it (e.g. compactions before M2).
pub const ABSENT: &str = "—";

/// Token counts: 812, 4.2k, 1.3M.
pub fn k(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

/// Dollars from picodollars, or `—` when unknown (never $0 for "unknown"). Four significant
/// digits below $1, so a single cheap call never reads $0.0000.
pub fn usd(v: Option<crate::pricing::Pusd>) -> String {
    v.map_or(ABSENT.into(), crate::pricing::usd_short)
}

/// A short gap between two events: `246 ms` under a second, `1.24 s` above.
pub fn gap(ns: u64) -> String {
    if ns < 1_000_000_000 {
        format!("{} ms", (ns as f64 / 1e6).round())
    } else {
        format!("{:.2} s", ns as f64 / 1e9)
    }
}

/// A duration as seconds with one decimal: `2.4s`.
pub fn secs(ns: u64) -> String {
    format!("{:.1}s", ns as f64 / 1e9)
}

/// Greedy word wrap to `width` columns, keeping the text's own line breaks. Words longer than
/// a line are split, so nothing is ever lost off the edge.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = vec![];
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let mut word = word.to_string();
            loop {
                let len = line.chars().count();
                let sep = usize::from(len > 0);
                if len + sep + word.chars().count() <= width {
                    if sep == 1 {
                        line.push(' ');
                    }
                    line.push_str(&word);
                    break;
                }
                if len > 0 {
                    out.push(std::mem::take(&mut line));
                    continue;
                }
                // A word wider than the whole line: cut it.
                let head: String = word.chars().take(width).collect();
                word = word.chars().skip(width).collect();
                out.push(head);
                if word.is_empty() {
                    break;
                }
            }
        }
        out.push(line);
    }
    out
}

/// One styled line wrapped to `width` columns, keeping each character's style. Breaks after
/// the last space that fits, or mid-word when a word is wider than the line, so nothing is
/// lost off the edge. Spaces are kept, like ratatui's `Wrap { trim: false }`.
pub fn wrap_line(line: &Line<'static>, width: usize) -> Vec<Line<'static>> {
    use unicode_width::UnicodeWidthChar;
    let width = width.max(1);
    let chars: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|s| {
            let style = line.style.patch(s.style);
            s.content.chars().map(move |c| (c, style))
        })
        .collect();
    let mut out = vec![];
    let mut start = 0;
    while start < chars.len() || out.is_empty() {
        // Take characters while they fit; remember the last space as a break point.
        let (mut cols, mut end, mut last_space) = (0, start, None);
        while end < chars.len() {
            let w = chars[end].0.width().unwrap_or(0);
            if cols + w > width {
                break;
            }
            if chars[end].0 == ' ' {
                last_space = Some(end);
            }
            cols += w;
            end += 1;
        }
        if end < chars.len()
            && let Some(sp) = last_space.filter(|&sp| sp > start)
        {
            end = sp + 1;
        }
        if end == start && start < chars.len() {
            end = start + 1; // a single character wider than the line
        }
        out.push(styled(&chars[start..end]));
        start = end;
        if start >= chars.len() {
            break;
        }
    }
    out
}

/// Characters with styles → a line, one span per run of the same style.
fn styled(chars: &[(char, Style)]) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = vec![];
    let mut text = String::new();
    let mut style = chars.first().map_or(Style::new(), |c| c.1);
    for &(c, s) in chars {
        if s != style {
            spans.push(Span::styled(std::mem::take(&mut text), style));
            style = s;
        }
        text.push(c);
    }
    if !text.is_empty() {
        spans.push(Span::styled(text, style));
    }
    Line::from(spans)
}

/// Run-relative time as `mm:ss.mmm`.
pub fn run_time(ts_ns: u64) -> String {
    let ms = ts_ns / 1_000_000;
    format!(
        "{:02}:{:02}.{:03}",
        ms / 60_000,
        (ms / 1000) % 60,
        ms % 1000
    )
}

/// Wall-clock nanoseconds as a UTC ISO-8601 string. Always UTC, so output doesn't depend on
/// the machine's time zone (and snapshot tests stay stable).
pub fn utc(wall_ns: i64) -> String {
    let secs = wall_ns.div_euclid(1_000_000_000);
    let ms = wall_ns.rem_euclid(1_000_000_000) / 1_000_000;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

// Days since 1970-01-01 → (year, month, day). Howard Hinnant's algorithm; avoids pulling in a
// date library for one conversion.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// Bytes as text, one screen line per `\n`. Other control bytes are shown as visible symbols
/// (`\r` as ␍, tab as →) so nothing in the raw data is hidden.
pub fn text_dump(raw: &[u8]) -> Vec<Line<'static>> {
    let text = String::from_utf8_lossy(raw);
    text.split('\n')
        .map(|l| {
            let shown: String = l
                .chars()
                .map(|c| match c {
                    '\r' => '␍',
                    '\t' => '→',
                    c if c.is_control() => '·',
                    c => c,
                })
                .collect();
            Line::from(Span::styled(shown, Style::new().fg(TEXT)))
        })
        .collect()
}

/// Classic hex dump: offset, 16 bytes in hex, then the same bytes as ASCII.
pub fn hex_dump(raw: &[u8]) -> Vec<Line<'static>> {
    raw.chunks(16)
        .enumerate()
        .map(|(i, chunk)| {
            let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
            let ascii: String = chunk
                .iter()
                .map(|&b| {
                    if b.is_ascii_graphic() || b == b' ' {
                        b as char
                    } else {
                        '.'
                    }
                })
                .collect();
            Line::from(vec![
                Span::styled(format!("{:04x}  ", i * 16), Style::new().fg(DIM)),
                Span::styled(format!("{:<48}", hex.join(" ")), Style::new().fg(TEXT)),
                Span::styled(format!(" {ascii}"), Style::new().fg(DIM)),
            ])
        })
        .collect()
}

/// Colors pretty-printed JSON line by line (Ratatui has no syntax highlighter).
pub fn highlight_json(json: &str) -> Vec<Line<'static>> {
    json.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            let mut spans = vec![Span::raw(" ".repeat(indent))];
            if let Some(colon) = trimmed.find("\": ").filter(|_| trimmed.starts_with('"')) {
                spans.push(Span::styled(
                    trimmed[..colon + 1].to_string(),
                    Style::new().fg(GREEN),
                ));
                spans.push(Span::styled(": ", Style::new().fg(DIM)));
                spans.push(json_value(&trimmed[colon + 3..]));
            } else {
                spans.push(json_value(trimmed));
            }
            Line::from(spans)
        })
        .collect()
}

fn json_value(v: &str) -> Span<'static> {
    let color = if v.starts_with('"') {
        BLUE
    } else if v.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        Color::Rgb(165, 214, 255)
    } else if v.starts_with("true") || v.starts_with("false") || v.starts_with("null") {
        RED
    } else {
        DIM
    };
    Span::styled(v.to_string(), Style::new().fg(color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(run_time(1_232_000_000), "00:01.232");
        assert_eq!(run_time(61_005_000_000), "01:01.005");
        assert_eq!(utc(1_792_691_401_031_000_000), "2026-10-22T17:50:01.031Z");
        assert_eq!(utc(0), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn wrap_keeps_every_character() {
        let text = "We need answer exactly six words.\nCount: Hi1 there2 supercalifragilistic";
        let lines = wrap_text(text, 10);
        assert!(lines.iter().all(|l| l.chars().count() <= 10), "{lines:?}");
        let joined: String = lines.concat();
        let original: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        assert_eq!(joined.replace(' ', ""), original);
    }

    #[test]
    fn hex_dump_shows_every_byte() {
        let lines = hex_dump(b"POST /\r\n");
        assert_eq!(lines.len(), 1);
        let text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.starts_with("0000  50 4f 53 54 20 2f 0d 0a"));
        assert!(text.ends_with(" POST /.."));
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn wraps_at_spaces_and_cuts_long_words() {
        let l = Line::from("aaa bbb ccc");
        assert_eq!(text(&wrap_line(&l, 7)), ["aaa ", "bbb ccc"]);
        assert_eq!(
            text(&wrap_line(&Line::from("abcdefgh"), 3)),
            ["abc", "def", "gh"]
        );
        assert_eq!(
            text(&wrap_line(&Line::from(""), 5)),
            [""],
            "an empty line stays a line"
        );
    }

    #[test]
    fn styles_survive_the_wrap() {
        let l = Line::from(vec![
            Span::styled("red ", Style::new().fg(Color::Red)),
            Span::raw("plain"),
        ]);
        let w = wrap_line(&l, 4);
        assert_eq!(text(&w), ["red ", "plai", "n"]);
        assert_eq!(w[0].spans[0].style.fg, Some(Color::Red));
        assert_eq!(w[1].spans[0].style.fg, None);
    }
}
