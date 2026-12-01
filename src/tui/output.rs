//! "What did this agent produce?" on one screen (`o`): the files it ended with (as recorded by
//! the check, pretty-printed when JSON), how each checked, its final answer, and anything it
//! wrote to stderr. All of it is already in the run's events; this only gathers it.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::format::{highlight_json, usd};
use super::theme::*;
use crate::event::Event;
use crate::model::{ActorKind, RunView, Status};

/// (breadcrumb, header facts, lines) for a text view, or None for infrastructure rows.
pub fn output_text(rv: &RunView, actor: usize) -> Option<(String, String, Vec<Line<'static>>)> {
    let a = &rv.actors[actor];
    if a.kind != ActorKind::Agent {
        return None;
    }
    let head = |t: String| {
        Line::from(Span::styled(
            t,
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        ))
    };
    let dim = |t: String| Line::from(Span::styled(t, Style::new().fg(DIM)));
    let mut lines = vec![];

    // How each item checked, by item.
    let checks: Vec<(&str, u32, u32)> = rv
        .events
        .iter()
        .filter_map(|r| match &r.event {
            Event::CheckItem {
                agent,
                item,
                tests_passed,
                tests_total,
            } if *agent == a.name => Some((item.as_str(), *tests_passed, *tests_total)),
            _ => None,
        })
        .collect();

    let files: Vec<_> = rv
        .events
        .iter()
        .filter(|r| matches!(&r.event, Event::OutputFile { agent, .. } if *agent == a.name))
        .collect();
    let written = files.iter().filter(|r| !r.raw.is_empty()).count();
    lines.push(head(format!(
        "files it ended with: {written} of {} written",
        files.len()
    )));
    if files.is_empty() {
        lines.push(dim(
            "  none recorded (this run had no workload check)".into()
        ));
    }
    for r in &files {
        let Event::OutputFile {
            item, path, bytes, ..
        } = &r.event
        else {
            continue;
        };
        let check = checks.iter().find(|(i, ..)| i == item).map(|&(_, p, t)| {
            if t > 0 && p == t {
                Span::styled(format!("  check ✓ {p}/{t}"), Style::new().fg(GREEN))
            } else {
                Span::styled(format!("  check ✗ {p}/{t}"), Style::new().fg(RED))
            }
        });
        lines.push(Line::from(""));
        let mut title = vec![Span::styled(
            format!("▸ {path} · {bytes} B"),
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        )];
        title.extend(check);
        lines.push(Line::from(title));
        if r.raw.is_empty() {
            lines.push(Span::styled("  (not written)", Style::new().fg(RED)).into());
            continue;
        }
        let text = String::from_utf8_lossy(&r.raw);
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => lines.extend(highlight_json(
                &serde_json::to_string_pretty(&v).unwrap_or_default(),
            )),
            Err(_) => lines.extend(text.lines().map(|l| Line::from(l.to_string()))),
        }
    }

    // The final answer: the text of its last reply.
    lines.push(Line::from(""));
    lines.push(head("final answer".into()));
    let answer: String = a
        .turns
        .last()
        .map(|t| {
            rv.blocks(actor, t)
                .into_iter()
                .filter(|b| b.kind == "text")
                .map(|b| b.text)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    if answer.trim().is_empty() {
        lines.push(dim(
            match a.turns.last().and_then(|t| t.stop_reason.as_deref()) {
                Some(reason) => format!("  none: its last reply ended with {reason} and no text"),
                None => "  none recorded".into(),
            },
        ));
    } else {
        lines.extend(answer.lines().map(|l| Line::from(l.to_string())));
    }

    let stderr: Vec<&str> = rv
        .events
        .iter()
        .filter_map(|r| match &r.event {
            Event::AgentStderr { agent, line } if *agent == a.name => Some(line.as_str()),
            _ => None,
        })
        .collect();
    if !stderr.is_empty() {
        lines.push(Line::from(""));
        lines.push(head(format!("stderr ({} lines)", stderr.len())));
        lines.extend(
            stderr
                .iter()
                .map(|l| Line::from(Span::styled(l.to_string(), Style::new().fg(RED)))),
        );
    }

    let s = &a.stats;
    let status = match s.status {
        Status::Exited(c) => format!("exited {c}"),
        Status::Running => "running".into(),
        Status::Infra => "infra".into(),
    };
    let facts = format!("{status} · {} turns · {}", s.turns, usd(s.cost));
    Some((format!("{} output", a.name), facts, lines))
}
