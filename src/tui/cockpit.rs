//! Drawing the cockpit (see `crate::cockpit` for what's in it), and opening a contribution as
//! readable text.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Cell, Paragraph, Row, Table, TableState};

use super::Right;
use super::format::{highlight_json, usd};
use super::markdown;
use super::theme::*;
use crate::cockpit::{Cockpit, Entry, GROUPS, Group, Kind};
use crate::event::Event;
use crate::model::RunView;
use crate::pricing::usd_short;

fn pane(title: String, focused: bool) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if focused { AMBER } else { BORDER }))
        .title(title)
}

/// `4m12s` (or `1h03m`).
pub fn elapsed(ns: i64) -> String {
    let s = (ns / 1_000_000_000).max(0);
    if s >= 3600 {
        format!("{}h{:02}m", s / 3600, s / 60 % 60)
    } else {
        format!("{}m{:02}s", s / 60, s % 60)
    }
}

/// The log entries shown with these filters (deliverable writes and agents talking always),
/// newest first.
pub fn shown_log<'a>(m: &'a Cockpit, filters: &'a [bool; 4]) -> impl Iterator<Item = &'a Entry> {
    m.log.iter().filter(move |e| {
        e.deliverable
            || e.talk
            || GROUPS
                .iter()
                .position(|g| *g == e.group)
                .is_some_and(|k| filters[k])
    })
}

/// Everything the cockpit draws from, and where it is.
pub struct Panes<'a> {
    pub m: &'a Cockpit,
    /// The right-hand pane has the focus.
    pub feed: bool,
    pub right: Right,
    pub filters: &'a [bool; 4],
    pub agents: &'a mut TableState,
    pub contributions: &'a mut TableState,
    pub log: &'a mut TableState,
    pub approvals: &'a mut TableState,
    pub deliverable: Option<&'a (String, Vec<Line<'static>>)>,
    pub deliverable_scroll: &'a mut usize,
}

pub fn draw(f: &mut Frame, area: Rect, p: Panes) {
    let Panes {
        m,
        feed,
        right: showing,
        filters,
        agents,
        contributions,
        log,
        approvals,
        deliverable,
        deliverable_scroll,
    } = p;
    let [top, bottom] = Layout::vertical([Constraint::Fill(1), Constraint::Length(4)]).areas(area);
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(44), Constraint::Percentage(56)]).areas(top);
    let [spend_area, progress_area] =
        Layout::horizontal([Constraint::Percentage(44), Constraint::Percentage(56)]).areas(bottom);

    // Agents and sub-swarms, as a tree.
    let rows = m.agents.iter().map(|a| {
        let indent = if a.depth == 0 {
            String::new()
        } else {
            format!("{}└ ", "  ".repeat(a.depth - 1))
        };
        let (mark, color) = if a.running {
            ("●", GREEN)
        } else if a.failed {
            ("✗", RED)
        } else {
            ("✓", DIM)
        };
        let spend = match (a.spent, a.budget) {
            (s, Some(b)) => format!("{} / {}", usd(s), usd_short(b)),
            (s, None) => usd(s),
        };
        Row::new(vec![
            Cell::from(format!("{indent}{}", a.name)),
            Cell::from(Line::from(vec![
                Span::styled(format!("{mark} "), Style::new().fg(color)),
                Span::raw(a.state.clone()),
            ])),
            Cell::from(Line::from(a.turns.to_string()).right_aligned()),
            Cell::from(Line::from(spend).right_aligned()).fg(AMBER),
        ])
        .fg(if a.running { TEXT } else { DIM })
    });
    let t = Table::new(
        rows,
        [
            Constraint::Min(12),
            Constraint::Length(20),
            Constraint::Length(5),
            Constraint::Length(15),
        ],
    )
    .header(Row::new(["agent", "now", "turns", "spent / budget"]).fg(DIM))
    .block(pane(
        format!(" agents & sub-swarms · {} ", m.agents.len()),
        !feed,
    ))
    .row_highlight_style(Style::new().bg(SEL));
    f.render_stateful_widget(t, left, agents);

    // The right-hand pane: contributions, the log, or the deliverable.
    let start = m.started_wall_ns;
    let star = |d: bool| {
        if d {
            Span::styled("★ ", Style::new().fg(AMBER))
        } else {
            Span::raw("")
        }
    };
    // Agents talking to each other stand out: a ✉ and bold teal, a colour nothing else uses.
    let talk_line = |line: &str| {
        Line::from(vec![
            Span::styled("✉ ", Style::new().fg(TEAL).add_modifier(Modifier::BOLD)),
            Span::styled(
                line.to_string(),
                Style::new().fg(TEAL).add_modifier(Modifier::BOLD),
            ),
        ])
    };
    match showing {
        Right::Log => {
            let rows = shown_log(m, filters).map(|e| {
                let color = match e.group {
                    Group::Agents => PURPLE,
                    Group::Writes => TEXT,
                    Group::Research => DIM,
                    Group::Problems => RED,
                };
                let line = match e.talk {
                    true => talk_line(&e.line),
                    false => Line::from(vec![
                        star(e.deliverable),
                        Span::styled(e.line.clone(), Style::new().fg(color)),
                    ]),
                };
                Row::new(vec![
                    Cell::from(elapsed(e.wall_ns - start)).fg(DIM),
                    Cell::from(e.agent.clone()).fg(PURPLE),
                    Cell::from(line),
                ])
            });
            let on: Vec<String> = GROUPS
                .iter()
                .enumerate()
                .map(|(k, g)| {
                    format!(
                        "{}{} {}",
                        if filters[k] { "■" } else { "□" },
                        k + 1,
                        g.label()
                    )
                })
                .collect();
            let t = Table::new(
                rows,
                [
                    Constraint::Length(6),
                    Constraint::Length(12),
                    Constraint::Fill(1),
                ],
            )
            .block(pane(
                format!(" log · {} · ★ deliverable · ✉ talk ", on.join("  ")),
                feed,
            ))
            .row_highlight_style(Style::new().bg(SEL));
            f.render_stateful_widget(t, right, log);
        }
        Right::Deliverable => {
            let (name, lines) = deliverable.cloned().unwrap_or_default();
            let block = pane(format!(" deliverable · {name} "), feed);
            let inner = block.inner(right);
            f.render_widget(block, right);
            let wrapped: Vec<Line<'static>> = lines
                .iter()
                .flat_map(|l| super::format::wrap_line(l, inner.width as usize))
                .collect();
            *deliverable_scroll =
                (*deliverable_scroll).min(wrapped.len().saturating_sub(inner.height as usize));
            let visible: Vec<Line<'static>> = wrapped
                .into_iter()
                .skip(*deliverable_scroll)
                .take(inner.height as usize)
                .collect();
            f.render_widget(Paragraph::new(visible), inner);
        }
        Right::Approvals => {
            // The writes waiting, and the selected one in full: who, why, what exactly.
            let [list, detail] =
                Layout::vertical([Constraint::Percentage(45), Constraint::Fill(1)]).areas(right);
            let rows = m.waiting.iter().map(|w| {
                let what = match (w.is_question(), w.is_access()) {
                    (true, _) => Cell::from("? question").fg(TEAL),
                    (_, true) => Cell::from("? access").fg(TEAL),
                    _ if w.is_batch() => Cell::from(format!(
                        "{} {}",
                        w.service,
                        super::write::label(&w.tool, &w.args)
                    ))
                    .fg(AMBER),
                    _ => Cell::from(format!(
                        "{} {}",
                        w.service,
                        super::write::label(&w.tool, &w.args)
                    ))
                    .fg(AMBER),
                };
                // ⟲: its agent must re-check it first; not yours yet (dim).
                let row = Row::new(vec![
                    Cell::from(w.id.to_string()).fg(DIM),
                    Cell::from(match (&w.carried_from, &w.recheck) {
                        (_, Some(_)) => format!("{} ⟲", w.agent),
                        (Some(_), None) => format!("{} ↩", w.agent),
                        (None, None) => w.agent.clone(),
                    })
                    .fg(PURPLE),
                    what,
                    Cell::from(w.reason.clone()).fg(TEXT),
                ]);
                match w.recheck {
                    Some(_) => row.fg(DIM),
                    None => row,
                }
            });
            let t = Table::new(
                rows,
                [
                    Constraint::Length(7),
                    Constraint::Length(12),
                    Constraint::Length(30),
                    Constraint::Fill(1),
                ],
            )
            .header(Row::new(["action", "agent", "write / question", "why"]).fg(DIM))
            .block(pane(
                format!(" waiting for you · {} ", m.waiting.len()),
                feed,
            ))
            .row_highlight_style(Style::new().bg(SEL));
            f.render_stateful_widget(t, list, approvals);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_style(Style::new().fg(BORDER));
            let inner = block.inner(detail);
            f.render_widget(block, detail);
            let selected = approvals.selected().and_then(|i| m.waiting.get(i));
            let mut lines: Vec<Line<'static>> = vec![];
            match selected {
                None => lines.push(Line::from(Span::styled(
                    "nothing waiting: writes and questions agents ask for appear here (reads run on their own)",
                    Style::new().fg(DIM),
                ))),
                Some(w) if w.is_question() => {
                    lines.push(Line::from(vec![
                        Span::styled(format!("{} ", w.agent), Style::new().fg(PURPLE).bold()),
                        Span::styled("asks you", Style::new().fg(TEAL).bold()),
                        Span::styled(
                            format!(
                                "  · {} ago",
                                elapsed(crate::recorder::now_wall_ns() - w.wall_ns)
                            ),
                            Style::new().fg(DIM),
                        ),
                    ]));
                    lines.push(Line::from(Span::styled(
                        w.reason.clone(),
                        Style::new().fg(TEXT).bold(),
                    )));
                    let options = w.options();
                    if !options.is_empty() {
                        lines.push(Line::default());
                        for (i, o) in options.iter().enumerate() {
                            lines.push(Line::from(vec![
                                Span::styled(format!("  {}  ", i + 1), Style::new().fg(TEAL).bold()),
                                Span::styled(o.clone(), Style::new().fg(TEXT)),
                            ]));
                        }
                    }
                    lines.push(Line::default());
                    lines.push(Line::from(Span::styled(
                        match options.is_empty() {
                            true => "y: type an answer · n: decline (reason typed)".to_string(),
                            false => "1-9: pick an option · y: type your own answer · n: decline".to_string(),
                        },
                        Style::new().fg(DIM),
                    )));
                }
                Some(w) => {
                    lines.push(Line::from(vec![
                        Span::styled(format!("{} ", w.agent), Style::new().fg(PURPLE).bold()),
                        Span::styled(
                            format!("wants {} {}", w.service, w.tool),
                            Style::new().fg(AMBER).bold(),
                        ),
                        Span::styled(
                            format!(
                                "  · {} ago",
                                elapsed(crate::recorder::now_wall_ns() - w.wall_ns)
                            ),
                            Style::new().fg(DIM),
                        ),
                    ]));
                    if !w.reason.is_empty() {
                        lines.push(Line::from(vec![
                            Span::styled("why: ", Style::new().fg(DIM)),
                            Span::styled(w.reason.clone(), Style::new().fg(TEXT)),
                        ]));
                    }
                    for r in &w.reviews {
                        lines.push(Line::from(Span::styled(
                            format!("review: {r}"),
                            Style::new().fg(TEAL),
                        )));
                    }
                    lines.push(Line::default());
                    lines.extend(super::write::lines(&w.tool, &w.args, &m.names));
                    lines.push(Line::default());
                    lines.extend(super::write::case_lines(&w.args));
                }
            }
            let wrapped: Vec<Line<'static>> = lines
                .iter()
                .flat_map(|l| super::format::wrap_line(l, inner.width as usize))
                .take(inner.height as usize)
                .collect();
            f.render_widget(Paragraph::new(wrapped), inner);
        }
        Right::Contributions => {
            let rows = m.contributions.iter().map(|c| {
                let color = match c.kind {
                    Kind::Wrote => TEXT,
                    Kind::Spawned => PURPLE,
                    Kind::Looked => DIM,
                    Kind::Problem => RED,
                    Kind::Talk => TEAL,
                };
                let line = match c.kind {
                    Kind::Talk => talk_line(&c.line),
                    _ => Line::from(vec![
                        star(c.deliverable),
                        Span::styled(c.line.clone(), Style::new().fg(color)),
                    ]),
                };
                Row::new(vec![
                    Cell::from(elapsed(c.wall_ns - start)).fg(DIM),
                    Cell::from(c.agent.clone()).fg(PURPLE),
                    Cell::from(line),
                ])
            });
            let t = Table::new(
                rows,
                [
                    Constraint::Length(6),
                    Constraint::Length(12),
                    Constraint::Fill(1),
                ],
            )
            .block(pane(
                format!(" contributions, newest first · {} ", m.contributions.len()),
                feed,
            ))
            .row_highlight_style(Style::new().bg(SEL));
            f.render_stateful_widget(t, right, contributions);
        }
    }

    // Spend.
    let limit = m.budgets.or(m.cap);
    let bar_w = spend_area.width.saturating_sub(16) as usize;
    let filled = limit.filter(|l| *l > 0).map_or(0, |l| {
        ((m.spent as f64 / l as f64).min(1.0) * bar_w as f64).round() as usize
    });
    let mut spend = vec![Line::from(vec![
        Span::styled(
            usd(Some(m.spent)),
            Style::new().fg(AMBER).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            match (m.budgets, m.cap) {
                (Some(b), Some(c)) => {
                    format!(" of {} in budgets · {}/day cap", usd_short(b), usd_short(c))
                }
                (None, Some(c)) => format!(" · {}/day cap", usd_short(c)),
                _ => String::new(),
            },
            Style::new().fg(DIM),
        ),
    ])];
    if limit.is_some() {
        spend.push(Line::from(vec![
            Span::styled("█".repeat(filled), Style::new().fg(AMBER)),
            Span::styled("░".repeat(bar_w - filled), Style::new().fg(BORDER)),
            Span::styled(format!(" · {:.0} credits", m.credits), Style::new().fg(DIM)),
        ]));
    }
    f.render_widget(
        Paragraph::new(spend).block(pane(" spend ".into(), false)),
        spend_area,
    );

    // Progress.
    let running = m.agents.iter().filter(|a| a.running).count();
    let end = m.ended_wall_ns.unwrap_or_else(crate::recorder::now_wall_ns);
    let progress = vec![
        Line::from(format!(
            "{} agents ({running} running) · spawned {}{}",
            m.agents.len(),
            m.spawned,
            m.spawn_max
                .map_or(String::new(), |x| format!(" of {x} allowed"))
        )),
        Line::from(vec![
            Span::raw(format!(
                "{} searches · {} fetches · {} writes · ",
                m.searches, m.fetches, m.writes
            )),
            Span::styled(
                format!(
                    "{} {}",
                    elapsed(end - start),
                    if m.ended_wall_ns.is_some() {
                        "· over"
                    } else {
                        "· live"
                    }
                ),
                Style::new().fg(if m.ended_wall_ns.is_some() {
                    DIM
                } else {
                    GREEN
                }),
            ),
        ]),
    ];
    f.render_widget(
        Paragraph::new(progress)
            .fg(TEXT)
            .block(pane(" progress ".into(), false)),
        progress_area,
    );
}

/// An entry opened (a contribution or a log line): what was written, readable (Markdown
/// rendered, JSON indented); for anything else, the event and its raw bytes.
pub fn event_text(rv: &RunView, event: usize, agent: &str) -> (String, String, Vec<Line<'static>>) {
    let r = &rv.events[event];
    let readable = |text: &str| -> Vec<Line<'static>> {
        match serde_json::from_str::<serde_json::Value>(text) {
            Ok(v) if v.is_object() || v.is_array() => {
                highlight_json(&serde_json::to_string_pretty(&v).unwrap_or_default())
            }
            _ => markdown::render(text),
        }
    };
    let head = |t: String| {
        vec![
            Line::from(Span::styled(t, Style::new().fg(DIM))),
            Line::from(""),
        ]
    };
    let (crumb, lines) = match &r.event {
        Event::SurfaceOp {
            surface, key, op, ..
        } => {
            let raw: serde_json::Value = serde_json::from_slice(&r.raw).unwrap_or_default();
            let value = raw["request"]["value"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let mut l = head(format!("{} {op} {surface}/{key}", r.actor));
            l.extend(if value.is_empty() {
                vec![Line::from(
                    raw["reply"].as_str().unwrap_or_default().to_string(),
                )]
            } else {
                readable(&value)
            });
            (format!("{surface}/{key}"), l)
        }
        Event::OutputFile { agent, path, .. } => {
            let mut l = head(format!("{agent} ended with {path}"));
            l.extend(readable(&String::from_utf8_lossy(&r.raw)));
            (path.clone(), l)
        }
        Event::AgentOutput { agent, .. } => {
            let mut l = head(format!("{agent}'s final answer"));
            l.extend(markdown::render(&String::from_utf8_lossy(&r.raw)));
            (format!("{agent} answer"), l)
        }
        Event::AgentSpawn {
            parent,
            child,
            task,
            ..
        } => {
            let mut l = head(format!("{parent} spawned {child} with this task:"));
            l.extend(markdown::render(task));
            (format!("spawn {child}"), l)
        }
        _ => {
            let mut l = head(format!("{} · {}", r.event.kind(), r.event.summary()));
            l.extend(readable(&String::from_utf8_lossy(&r.raw)));
            (r.event.kind(), l)
        }
    };
    (crumb, format!("{agent} · {}", r.event.kind()), lines)
}
