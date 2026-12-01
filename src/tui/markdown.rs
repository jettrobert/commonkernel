//! Markdown, rendered for the terminal: headings, lists, quotes, rules, fenced code, and inline
//! **bold**, *italic*, `code` and [links](url). Enough to read a report comfortably; anything it
//! doesn't know is shown as written, so nothing is hidden.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::theme::*;

pub fn render(text: &str) -> Vec<Line<'static>> {
    let mut out = vec![];
    let mut in_code = false;
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            let lang = trimmed.trim_start_matches('`');
            out.push(Line::from(Span::styled(
                if in_code && !lang.is_empty() {
                    format!("── {lang} ")
                } else {
                    "──".into()
                },
                Style::new().fg(BORDER),
            )));
            continue;
        }
        if in_code {
            out.push(Line::from(Span::styled(
                raw.to_string(),
                Style::new().fg(GREEN),
            )));
            continue;
        }
        let indent = &raw[..raw.len() - trimmed.len()];
        let line = if let Some(h) = heading(trimmed) {
            let (level, title) = h;
            let style = match level {
                1 => Style::new().fg(AMBER).add_modifier(Modifier::BOLD),
                2 => Style::new().fg(PURPLE).add_modifier(Modifier::BOLD),
                _ => Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
            };
            let mut spans = inline(title, style);
            if level <= 2 {
                out.push(Line::from(""));
            }
            spans.insert(0, Span::raw(indent.to_string()));
            Line::from(spans)
        } else if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            Line::from(Span::styled("─".repeat(40), Style::new().fg(BORDER)))
        } else if let Some(rest) = trimmed.strip_prefix("> ") {
            let mut spans = vec![Span::styled(format!("{indent}│ "), Style::new().fg(BORDER))];
            spans.extend(inline(
                rest,
                Style::new().fg(DIM).add_modifier(Modifier::ITALIC),
            ));
            Line::from(spans)
        } else if let Some(rest) = ["- ", "* ", "+ "]
            .iter()
            .find_map(|b| trimmed.strip_prefix(b))
        {
            let mut spans = vec![Span::styled(format!("{indent}• "), Style::new().fg(AMBER))];
            spans.extend(inline(rest, Style::new().fg(TEXT)));
            Line::from(spans)
        } else if let Some((n, rest)) = numbered(trimmed) {
            let mut spans = vec![Span::styled(
                format!("{indent}{n}. "),
                Style::new().fg(AMBER),
            )];
            spans.extend(inline(rest, Style::new().fg(TEXT)));
            Line::from(spans)
        } else {
            let mut spans = vec![Span::raw(indent.to_string())];
            spans.extend(inline(trimmed, Style::new().fg(TEXT)));
            Line::from(spans)
        };
        out.push(line);
    }
    out
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.chars().take_while(|c| *c == '#').count();
    (1..=6)
        .contains(&level)
        .then(|| line[level..].strip_prefix(' '))
        .flatten()
        .map(|t| (level, t))
}

fn numbered(line: &str) -> Option<(&str, &str)> {
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    line[digits..]
        .strip_prefix(". ")
        .map(|rest| (&line[..digits], rest))
}

/// Inline styles within one line, on top of `base`.
fn inline(text: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = vec![];
    let mut buf = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let flush = |buf: &mut String, spans: &mut Vec<Span<'static>>, style: Style| {
        if !buf.is_empty() {
            spans.push(Span::styled(std::mem::take(buf), style));
        }
    };
    // The text from `from` up to the closing `marker`, if it closes on this line.
    let until = |from: usize, marker: &str| -> Option<(String, usize)> {
        let m: Vec<char> = marker.chars().collect();
        (from..chars.len().saturating_sub(m.len() - 1))
            .find(|&j| chars[j..j + m.len()] == m[..] && j > from)
            .map(|j| (chars[from..j].iter().collect(), j + m.len()))
    };
    while i < chars.len() {
        let rest: String = chars[i..].iter().take(2).collect();
        if rest == "**"
            && let Some((inner, next)) = until(i + 2, "**")
        {
            flush(&mut buf, &mut spans, base);
            spans.push(Span::styled(inner, base.add_modifier(Modifier::BOLD)));
            i = next;
        } else if chars[i] == '`'
            && let Some((inner, next)) = until(i + 1, "`")
        {
            flush(&mut buf, &mut spans, base);
            spans.push(Span::styled(inner, Style::new().fg(GREEN)));
            i = next;
        } else if chars[i] == '['
            && let Some((label, after)) = until(i + 1, "](")
            && let Some((url, next)) = until(after, ")")
        {
            flush(&mut buf, &mut spans, base);
            spans.push(Span::styled(label, base.add_modifier(Modifier::UNDERLINED)));
            spans.push(Span::styled(format!(" ({url})"), Style::new().fg(DIM)));
            i = next;
        } else if (chars[i] == '*' || chars[i] == '_')
            && chars.get(i + 1).is_some_and(|c| !c.is_whitespace())
            && let Some((inner, next)) = until(i + 1, &chars[i].to_string())
        {
            flush(&mut buf, &mut spans, base);
            spans.push(Span::styled(inner, base.add_modifier(Modifier::ITALIC)));
            i = next;
        } else {
            buf.push(chars[i]);
            i += 1;
        }
    }
    flush(&mut buf, &mut spans, base);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn blocks_render_readably() {
        let md = "# Proposal\nNiche: **code review** for `rust` repos, see [docs](https://x.io).\n- cheap\n  - nested\n1. first\n> a quote\n---\n```rust\nfn main() {}\n```";
        let out = text(&render(md));
        assert_eq!(
            out,
            [
                "",
                "Proposal",
                "Niche: code review for rust repos, see docs (https://x.io).",
                "• cheap",
                "  • nested",
                "1. first",
                "│ a quote",
                "────────────────────────────────────────",
                "── rust ",
                "fn main() {}",
                "──",
            ]
        );
        let line = &render(md)[2];
        assert!(
            line.spans.iter().any(
                |s| s.content == "code review" && s.style.add_modifier.contains(Modifier::BOLD)
            )
        );
    }

    #[test]
    fn unclosed_markers_are_left_as_written() {
        assert_eq!(text(&render("2 * 3 and **open")), ["2 * 3 and **open"]);
    }
}
