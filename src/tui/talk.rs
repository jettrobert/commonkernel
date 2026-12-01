//! "Who did this agent talk to?" on one screen (`t` on an agent): the messages it sent and
//! received, in time order, when each reached its recipient, what the agent did right after a
//! message reached it (where a change of direction would show), and who looked at whom. All of
//! it is recorded (`message.sent`, `message.delivered`, `agent.peek`); this only gathers it.

use std::collections::HashMap;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::format::run_time;
use super::theme::*;
use crate::event::Event;
use crate::model::{ActorKind, RunView};

/// How many of the agent's actions to show after a message reached it.
const AFTER: usize = 3;

/// (breadcrumb, header facts, lines) for a text view, or None when the agent neither sent nor
/// received a message nor peeked or was peeked at.
pub fn text(rv: &RunView, actor: usize) -> Option<(String, String, Vec<Line<'static>>)> {
    let a = &rv.actors[actor];
    if a.kind != ActorKind::Agent {
        return None;
    }
    let me = a.name.as_str();
    // When each message reached each recipient: message id → [(recipient, ts)].
    let mut delivered: HashMap<i64, Vec<(String, u64)>> = HashMap::new();
    for r in &rv.events {
        if let Event::MessageDelivered { message, .. } = &r.event {
            delivered
                .entry(*message)
                .or_default()
                .push((r.actor.clone(), r.ts_ns));
        }
    }
    let dim = |t: String| Line::from(Span::styled(t, Style::new().fg(DIM)));
    let body = |raw: &[u8]| -> Vec<Line<'static>> {
        String::from_utf8_lossy(raw)
            .lines()
            .map(|l| {
                Line::from(Span::styled(
                    format!("            {l}"),
                    Style::new().fg(TEXT),
                ))
            })
            .collect()
    };
    let (mut sent, mut received, mut peeks) = (0, 0, 0);
    let mut lines = vec![];
    for (i, r) in rv.events.iter().enumerate() {
        let when = format!("  {:>9}  ", run_time(r.ts_ns));
        match &r.event {
            Event::MessageSent {
                to,
                recipients,
                reply_to,
            } if r.actor == me => {
                sent += 1;
                let what = if reply_to.is_some() {
                    "replied"
                } else {
                    "sent"
                };
                let reached: Vec<String> = delivered
                    .get(&r.id)
                    .into_iter()
                    .flatten()
                    .map(|(who, ts)| format!("{who} at {}", run_time(*ts)))
                    .collect();
                lines.push(Line::default());
                lines.push(Line::from(vec![
                    Span::styled(when, Style::new().fg(DIM)),
                    Span::styled(
                        format!("→ {to}"),
                        Style::new().fg(BLUE).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            "  {what} (message {}){}",
                            r.id,
                            reply_to.map_or(String::new(), |m| format!(", answering {m}"))
                        ),
                        Style::new().fg(DIM),
                    ),
                ]));
                lines.push(dim(match reached.is_empty() {
                    true => format!("            not delivered (to {})", recipients.join(", ")),
                    false => format!("            reached {}", reached.join(", ")),
                }));
                lines.extend(body(&r.raw));
            }
            Event::MessageDelivered { message, from } if r.actor == me => {
                received += 1;
                lines.push(Line::default());
                lines.push(Line::from(vec![
                    Span::styled(when, Style::new().fg(DIM)),
                    Span::styled(
                        format!("← {from}"),
                        Style::new().fg(PURPLE).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("  reached {me} (message {message})"),
                        Style::new().fg(DIM),
                    ),
                ]));
                lines.extend(body(&r.raw));
                // What it did next: its following tool calls.
                let next: Vec<String> = rv.events[i + 1..]
                    .iter()
                    .filter(|e| e.actor == me)
                    .filter_map(|e| match &e.event {
                        Event::ToolCall { name, input, .. } => Some(action(name, input)),
                        _ => None,
                    })
                    .take(AFTER)
                    .collect();
                if !next.is_empty() {
                    lines.push(dim(format!("            then: {}", next.join(" · "))));
                }
            }
            Event::AgentPeek { target } if r.actor == me => {
                peeks += 1;
                lines.push(dim(format!("{when}looked at what {target} is doing")));
            }
            Event::AgentPeek { target } if target == me => {
                lines.push(dim(format!(
                    "{when}{} looked at what {me} is doing",
                    r.actor
                )));
            }
            _ => {}
        }
    }
    if lines.is_empty() {
        return None;
    }
    lines.insert(
        0,
        Line::from(Span::styled(
            format!("{me}'s messages and peeks, in time order"),
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        )),
    );
    let facts = format!("{sent} sent · {received} received · {peeks} peeks");
    Some((format!("talk · {me}"), facts, lines))
}

/// One tool call in a few words.
fn action(name: &str, input: &serde_json::Value) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or_default();
    let short = |t: &str| t.chars().take(50).collect::<String>();
    match name {
        "search" => format!("search \"{}\"", short(s("query"))),
        "surface" => format!("{} {}", s("op"), s("key")),
        "fetch" => "fetch".into(),
        "message" => match s("op") {
            "send" => format!("message {}", s("to")),
            op => format!("{op} {}", s("agent")),
        },
        other => other.into(),
    }
}
