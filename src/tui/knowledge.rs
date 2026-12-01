//! "What did this agent know?" on one screen (`k` on an agent): the knowledge it was last given,
//! rendered as written; each time what it was given changed (which documents moved to which
//! version); and the changes it proposed, with their decisions. All of it is recorded
//! (`knowledge.given` raw = the exact text in its system prompt); this only gathers it.

use std::collections::BTreeMap;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::format::run_time;
use super::theme::*;
use crate::event::Event;
use crate::model::{ActorKind, RunView};

/// (breadcrumb, header facts, lines) for a text view, or None when the agent was given no
/// knowledge and proposed none.
pub fn text(rv: &RunView, actor: usize) -> Option<(String, String, Vec<Line<'static>>)> {
    let a = &rv.actors[actor];
    if a.kind != ActorKind::Agent {
        return None;
    }
    // Before 2026-10-24 the launcher gave every agent the same knowledge, once.
    let given: Vec<_> = rv
        .events
        .iter()
        .filter(|r| {
            matches!(r.event, Event::KnowledgeGiven { .. })
                && (r.actor == a.name || r.actor == "launcher")
        })
        .collect();
    let proposals: Vec<_> = rv
        .events
        .iter()
        .filter(|r| matches!(r.event, Event::KnowledgeProposal { .. }) && r.actor == a.name)
        .collect();
    if given.is_empty() && proposals.is_empty() {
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

    // The latest brief, whole: what the agent was working from at the end.
    match given.last() {
        Some(last) => {
            let Event::KnowledgeGiven { project, docs, .. } = &last.event else {
                unreachable!()
            };
            lines.push(head(format!(
                "what it knew last (given at {}, from {project}'s knowledge base)",
                run_time(last.ts_ns)
            )));
            lines.push(dim(format!(
                "  {}",
                docs.iter()
                    .map(|d| format!("{} v{} ({})", d.name, d.version, d.kind))
                    .collect::<Vec<_>>()
                    .join(" · ")
            )));
            lines.push(Line::default());
            let brief = String::from_utf8_lossy(&last.raw);
            if brief.trim().is_empty() {
                lines.push(dim(
                    "  (empty: the knowledge base had nothing for it)".into()
                ));
            } else {
                lines.extend(super::markdown::render(&brief));
            }
        }
        None => lines.push(head("it was given no knowledge".into())),
    }

    // Each change in what it was given: the documents that are new, gone, or at a new version.
    if given.len() > 1 {
        lines.push(Line::default());
        lines.push(head(format!(
            "how it changed ({} times given)",
            given.len()
        )));
        let mut before: BTreeMap<String, String> = BTreeMap::new();
        for (i, r) in given.iter().enumerate() {
            let Event::KnowledgeGiven { docs, bytes, .. } = &r.event else {
                unreachable!()
            };
            let now: BTreeMap<String, String> = docs
                .iter()
                .map(|d| (d.name.clone(), d.version.clone()))
                .collect();
            let mut what = vec![];
            for (name, v) in &now {
                match before.get(name) {
                    None if i > 0 => what.push(format!("+ {name} v{v}")),
                    Some(old) if old != v => what.push(format!("{name} v{old} → v{v}")),
                    _ => {}
                }
            }
            for name in before.keys().filter(|n| !now.contains_key(*n)) {
                what.push(format!("− {name}"));
            }
            let what = match i {
                0 => format!("{} documents", now.len()),
                _ if what.is_empty() => "same documents, different text".into(),
                _ => what.join(", "),
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {:>8}  ", run_time(r.ts_ns)),
                    Style::new().fg(DIM),
                ),
                Span::styled(what, Style::new().fg(TEXT)),
                Span::styled(format!("  ({bytes} B)"), Style::new().fg(DIM)),
            ]));
            before = now;
        }
    }

    // What it proposed, and what became of each proposal.
    if !proposals.is_empty() {
        lines.push(Line::default());
        lines.push(head(format!("changes it proposed ({})", proposals.len())));
        for p in &proposals {
            let Event::KnowledgeProposal {
                doc,
                change,
                reason,
                ..
            } = &p.event
            else {
                unreachable!()
            };
            let decision = rv.events.iter().find_map(|r| match &r.event {
                Event::KnowledgeDecision {
                    proposal,
                    approved,
                    by,
                    reason,
                    ..
                } if *proposal == p.id => Some((*approved, by.clone(), reason.clone())),
                _ => None,
            });
            let (status, color) = match &decision {
                Some((true, by, _)) => (format!("applied by {by}"), GREEN),
                Some((false, by, _)) => (format!("rejected by {by}"), RED),
                None => ("waiting for review".to_string(), AMBER),
            };
            lines.push(Line::default());
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {:>8}  ", run_time(p.ts_ns)),
                    Style::new().fg(DIM),
                ),
                Span::styled(format!("{change} {doc}"), Style::new().fg(TEXT).bold()),
                Span::styled(format!("  {status}"), Style::new().fg(color)),
            ]));
            if !reason.is_empty() {
                lines.push(dim(format!("            why: {reason}")));
            }
            if let Some((false, _, why)) = &decision
                && !why.is_empty()
            {
                lines.push(dim(format!("            rejected because: {why}")));
            }
            for l in String::from_utf8_lossy(&p.raw).lines() {
                lines.push(Line::from(Span::styled(
                    format!("            {l}"),
                    Style::new().fg(TEXT),
                )));
            }
        }
    }

    let facts = format!("given {}× · {} proposed", given.len(), proposals.len());
    Some((format!("knowledge · {}", a.name), facts, lines))
}
