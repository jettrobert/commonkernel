//! "What the model read and wrote" for one turn: the exact prompt and output text rebuilt from
//! the recording in the provider's published format, counted with its tokenizer, and checked
//! against the billed usage. A reconstruction, never observed on the wire, and labelled so.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::{Map, Value};

use super::theme::*;
use crate::formats::{self, deepseek_v41 as v41};
use crate::model::RunView;
use crate::wire;

/// (breadcrumb, header facts, lines) for turn `turn_idx` of `actor`.
pub fn text(
    rv: &RunView,
    actor: usize,
    turn_idx: usize,
) -> Option<(String, String, Vec<Line<'static>>)> {
    let a = &rv.actors[actor];
    let turn = a.turns.get(turn_idx)?;
    let crumb = format!("read & wrote (turn #{})", turn.n);
    let dim = |t: String| Line::from(Span::styled(t, Style::new().fg(DIM)));
    let bold = |t: String| {
        Line::from(Span::styled(
            t,
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        ))
    };
    let model = turn.model.clone().unwrap_or_else(|| "unknown".into());
    let Some(format) = formats::for_model(&model) else {
        let lines = vec![dim(format!(
            "no published prompt format is known for model {model:?}, so nothing can be rebuilt"
        ))];
        return Some((crumb, model, lines));
    };
    let body = wire::http_json(&rv.events[a.events[turn.request]].raw)?;
    // Thinking is on unless the request turned it off; the request sets no effort, so the
    // format's default applies.
    let thinking = body.pointer("/thinking/type").and_then(|t| t.as_str()) != Some("disabled");
    let prompt = v41::encode_prompt(
        &v41::from_messages_api(&body),
        thinking,
        v41::DEFAULT_EFFORT,
    );

    // The reply, from the recorded stream frames.
    let blocks = rv.blocks(actor, turn);
    let join = |kind: &str| -> String {
        blocks
            .iter()
            .filter(|b| b.kind == kind)
            .map(|b| b.text.as_str())
            .collect()
    };
    let calls: Vec<(String, Map<String, Value>)> = blocks
        .iter()
        .filter(|b| b.kind == "tool_use")
        .map(|b| {
            (
                b.name.clone().unwrap_or_default(),
                serde_json::from_str(&b.text).unwrap_or_default(),
            )
        })
        .collect();
    let reply = v41::encode_reply(&join("thinking"), &join("text"), &calls, thinking);

    let mut lines = vec![
        bold(format!(
            "what the model read and wrote · turn #{} · reconstruction",
            turn.n
        )),
        dim(format!(
            "format {} (encoding.py @{}, published by DeepSeek) · {}",
            format.name,
            &format.revision[..7],
            format.why
        )),
        dim(format!(
            "rebuilt from this turn's recorded request and reply frames; not observed on the wire · {} mode, reasoning effort {} (format default; the request set none)",
            if thinking { "thinking" } else { "chat" },
            v41::DEFAULT_EFFORT
        )),
        Line::default(),
    ];

    match formats::tokenizer_cached(format) {
        Some(tok) => {
            let n = |s: &str| formats::count(tok, s);
            let read_n = n(&prompt.text());
            let wrote_n = n(&reply.text());
            let usage = turn.usage;
            let check = |rebuilt: usize, billed: Option<u64>, note: &str| match billed {
                Some(b) if rebuilt as u64 == b => {
                    Span::styled(format!("= billed {b}{note} ✓"), Style::new().fg(GREEN))
                }
                Some(b) => Span::styled(
                    format!("≠ billed {b}{note} (off by {})", rebuilt as i64 - b as i64),
                    Style::new().fg(RED),
                ),
                None => Span::styled("no billed usage recorded".to_string(), Style::new().fg(DIM)),
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("check  read   {read_n:>6} tokens "),
                    Style::new().fg(TEXT),
                ),
                check(
                    read_n,
                    usage.map(|u| u.total_in()),
                    &usage.map_or(String::new(), |u| {
                        format!(" ({} + {} cached)", u.input + u.cache_write, u.cache_read)
                    }),
                ),
            ]));
            // DeepSeek doesn't bill the end-of-sentence token, so compare without it.
            let wrote_billable = wrote_n.saturating_sub(n(v41::EOS));
            lines.push(Line::from(vec![
                Span::styled(
                    format!("       wrote  {wrote_billable:>6} tokens "),
                    Style::new().fg(TEXT),
                ),
                check(
                    wrote_billable,
                    usage.filter(|_| turn.complete).map(|u| u.output),
                    "",
                ),
                Span::styled("  (+1 end token, not billed)", Style::new().fg(DIM)),
            ]));
            lines.push(Line::default());
            lines.push(dim("read, by origin (each part counted on its own, so the sum can differ by a token or two)".into()));
            for (origin, label) in [
                (
                    v41::Origin::Ours,
                    "ours: system prompt, tool schemas, messages, earlier replies",
                ),
                (
                    v41::Origin::Provider,
                    "added by DeepSeek: reasoning effort line, tool-call instructions",
                ),
                (
                    v41::Origin::Format,
                    "format: special tokens, role markers, tool-call markup",
                ),
            ] {
                let t: usize = prompt
                    .0
                    .iter()
                    .filter(|p| p.origin == origin)
                    .map(|p| n(&p.text))
                    .sum();
                lines.push(Line::from(vec![
                    Span::styled(format!("  {t:>6}  "), Style::new().fg(TEXT)),
                    Span::styled(label.to_string(), Style::new().fg(origin_color(origin))),
                ]));
            }
            lines.push(dim("wrote, by part".into()));
            let markup: usize = reply
                .0
                .iter()
                .filter(|p| p.origin == v41::Origin::Format)
                .map(|p| n(&p.text))
                .sum::<usize>()
                - n(v41::EOS)
                - if thinking { n("</think>") } else { 0 };
            let values: usize = calls
                .iter()
                .map(|(name, args)| {
                    n(name)
                        + args
                            .iter()
                            .map(|(k, v)| {
                                n(k) + n(&v
                                    .as_str()
                                    .map(String::from)
                                    .unwrap_or_else(|| v41::to_json(v)))
                            })
                            .sum::<usize>()
                })
                .sum();
            for (count, label) in [
                (n(&join("thinking")), "thinking"),
                (if thinking { n("</think>") } else { 0 }, "</think>"),
                (n(&join("text")), "answer"),
                (markup, "tool-call markup"),
                (values, "tool names, parameter names and values"),
                (n(v41::EOS), "end token (not billed)"),
            ] {
                lines.push(Line::from(vec![
                    Span::styled(format!("  {count:>6}  "), Style::new().fg(TEXT)),
                    Span::styled(label.to_string(), Style::new().fg(DIM)),
                ]));
            }
        }
        None => lines.push(Line::from(Span::styled(
            format!(
                "token counts need {}'s tokenizer: run `commonkernel formats fetch`",
                format.name
            ),
            Style::new().fg(AMBER),
        ))),
    }

    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled(
            "── read ",
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
        Span::styled("ours ", Style::new().fg(origin_color(v41::Origin::Ours))),
        Span::styled(
            "added by DeepSeek ",
            Style::new().fg(origin_color(v41::Origin::Provider)),
        ),
        Span::styled("format", Style::new().fg(origin_color(v41::Origin::Format))),
    ]));
    lines.extend(styled(&prompt));
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "── wrote",
        Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
    )));
    lines.extend(styled(&reply));
    Some((crumb, format!("{} · {}", format.name, model), lines))
}

fn origin_color(o: v41::Origin) -> ratatui::style::Color {
    match o {
        v41::Origin::Ours => TEXT,
        v41::Origin::Provider => AMBER,
        v41::Origin::Format => DIM,
    }
}

/// Pieces as screen lines, split at newlines, each span colored by its origin.
fn styled(r: &v41::Rendered) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = vec![Line::default()];
    for p in &r.0 {
        let style = Style::new().fg(origin_color(p.origin));
        for (i, part) in p.text.split('\n').enumerate() {
            if i > 0 {
                lines.push(Line::default());
            }
            if !part.is_empty() {
                lines
                    .last_mut()
                    .expect("never empty")
                    .spans
                    .push(Span::styled(part.to_string(), style));
            }
        }
    }
    lines
}
