//! Rendering. Layout is always header (2 lines) / body / footer (1 line); the body shows
//! whichever view is on top of the stack.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, Paragraph, Row, Scrollbar, ScrollbarOrientation,
    ScrollbarState, Table,
};

use super::config;
use super::format::{
    ABSENT, hex_dump, highlight_json, k, run_time, secs, text_dump, usd, utc, wrap_line, wrap_text,
};
use super::lanes;
use super::overview;
use super::theme::*;
use super::trace::{Tone, label};
use super::{App, View, Wrapped};
use crate::friction;
use crate::log::Record;
use crate::model::{Actor, ActorKind, Block as ContentBlock, RunView, Stats, Status, Turn};

pub fn draw(f: &mut Frame, app: &mut App) {
    // An open answer page follows its item's latest form (an agent's update in place).
    app.sync_answer();
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(f.area());
    // Borders (2) + table header row (1) leave this many visible rows.
    app.page = body.height.saturating_sub(3).max(1) as usize;

    draw_header(f, app, header.inner(Margin::new(1, 0)));

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BORDER));
    let projects = &app.projects;
    let lanes_layout = app.lanes;
    let wrap = app.wrap;
    // The conversation on an answer page's item, live from the cockpit beneath it (the page's
    // own copy is from when it opened); looked up before the stack is borrowed to draw. The
    // item itself follows its latest form too (an agent's update in place).
    let answer_thread: Option<Vec<(String, String)>> = match app.stack.last() {
        Some(View::Answer { item, .. }) => app.stack.iter().rev().find_map(|v| match v {
            View::Cockpit { model, .. } => model
                .waiting
                .iter()
                .find(|w| w.id == item.id)
                .map(|w| w.thread.clone()),
            _ => None,
        }),
        _ => None,
    };
    match app.stack.last_mut().expect("stack is never empty") {
        View::Projects { table } => overview::draw_projects(f, body, block, projects, table),
        View::Cockpit {
            model,
            feed,
            right,
            filters,
            agents,
            contributions,
            log,
            approvals,
            deliverable,
            deliverable_scroll,
            ..
        } => super::cockpit::draw(
            f,
            body,
            super::cockpit::Panes {
                m: model,
                feed: *feed,
                right: *right,
                filters,
                agents,
                contributions,
                log,
                approvals,
                deliverable: deliverable.as_ref(),
                deliverable_scroll,
            },
        ),
        View::Swarms { project, table } => {
            overview::draw_swarms(f, body, block, &projects[*project], table)
        }
        View::Runs {
            project,
            swarm,
            table,
        } => {
            let p = &projects[*project];
            overview::draw_runs(f, body, block, &p.swarms[*swarm], &p.columns, table)
        }
        View::Actors {
            rv,
            table,
            config_open,
            config_table,
        } => {
            let block = block.title(format!(" {} ", rv.run_id));
            let inner = block.inner(body);
            f.render_widget(block, body);
            // The run's configuration: one line, or its settings when expanded.
            let settings = if *config_open {
                config::settings(rv)
            } else {
                vec![]
            };
            // Expanded, the config takes what it needs, leaving a few lines for the agents; a
            // scrollbar shows when it still doesn't fit.
            let config_h = if *config_open {
                (settings.len() as u16 + 1)
                    .min(inner.height.saturating_sub(5))
                    .max(2)
            } else {
                1
            };
            let [cfg, _, agents] = Layout::vertical([
                Constraint::Length(config_h),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .areas(inner);
            if *config_open {
                let rows = settings.iter().map(|s| {
                    Row::new(vec![
                        Cell::from(s.label.clone()).fg(DIM),
                        Cell::from(s.value.clone()).fg(TEXT),
                        Cell::from(
                            s.target
                                .map_or(String::new(), |i| format!("→ event {}", rv.events[i].id)),
                        )
                        .fg(DIM),
                    ])
                });
                let t = Table::new(
                    rows,
                    [
                        Constraint::Length(16),
                        Constraint::Fill(1),
                        Constraint::Length(14),
                    ],
                )
                .header(Row::new(["config", "", "took effect"]).fg(DIM))
                .row_highlight_style(Style::new().bg(SEL));
                f.render_stateful_widget(t, cfg, config_table);
                if settings.len() + 1 > cfg.height as usize {
                    scrollbar(
                        f,
                        cfg.inner(Margin::new(0, 0)),
                        settings.len(),
                        config_table.selected().unwrap_or(0),
                    );
                }
            } else {
                f.render_widget(config::summary(rv), cfg);
            }
            let rows = rv.actors.iter().map(actor_row);
            let widths = [
                Constraint::Fill(1),
                Constraint::Length(8),
                Constraint::Length(9),
                Constraint::Length(5),
                Constraint::Length(7),
                Constraint::Length(7),
                Constraint::Length(6),
                Constraint::Length(5),
                Constraint::Length(4),
                Constraint::Length(5),
                Constraint::Length(7),
                Constraint::Length(7),
            ];
            let header = [
                "actor", "status", "cost", "turns", "in", "out", "cache", "tools", "err", "cmpct",
                "alive", "parent",
            ];
            // The agents table loses its highlight while the config has focus.
            let highlight = if *config_open {
                Style::new()
            } else {
                Style::new().bg(SEL)
            };
            let t = Table::new(rows, widths)
                .header(Row::new(header).fg(DIM))
                .row_highlight_style(highlight);
            f.render_stateful_widget(t, agents, table);
            scrollbar(f, body, rv.actors.len(), table.selected().unwrap_or(0));
        }
        View::Agent { rv, actor, table } => {
            let a = &rv.actors[*actor];
            let (first, last) = actor_span(rv, a);
            // Row 0 is the agent's whole timeline; each turn below is a slice of it.
            let whole = Row::new(vec![
                Cell::from("whole timeline"),
                Cell::from(format!("{}–{}", run_time(first), run_time(last))).fg(DIM),
                Cell::from(format!("{} events", a.events.len())),
            ])
            .fg(TEXT);
            let rows = std::iter::once(whole).chain(a.turns.iter().map(|t| turn_row(rv, a, t)));
            let widths = [
                Constraint::Length(14),
                Constraint::Length(19),
                Constraint::Length(10),
                Constraint::Length(7),
                Constraint::Length(6),
                Constraint::Length(6),
                Constraint::Length(9),
                Constraint::Length(6),
                Constraint::Length(19),
                Constraint::Fill(1),
            ];
            let header = [
                "", "span", "result", "in", "out", "cache", "cost", "lat", "context", "tools",
            ];
            let block = block.title(match &a.stats.container {
                Some(c) => format!(" {} · container {c} ", a.name),
                None => format!(" {} ", a.name),
            });
            let inner = block.inner(body);
            f.render_widget(block, body);
            // The span strip: the agent's whole life as one line, each turn at its true place.
            let [strip, _, rest] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Fill(1),
            ])
            .areas(inner);
            let selected = table.selected().unwrap_or(0);
            f.render_widget(span_strip(rv, a, selected, strip.width as usize), strip);
            let t = Table::new(rows, widths)
                .header(Row::new(header).fg(DIM))
                .row_highlight_style(Style::new().bg(SEL));
            f.render_stateful_widget(t, rest, table);
            scrollbar(f, body, a.turns.len() + 1, selected);
        }
        View::Trace {
            rv,
            actor,
            turn,
            items,
            table,
        } => {
            let a = &rv.actors[*actor];
            let scope = match turn {
                Some(t) => format!("turn #{}", a.turns[*t].n),
                None => "whole timeline".into(),
            };
            if lanes_layout {
                let title = format!(" {} · {scope} · lanes ", a.name);
                lanes::draw_lanes(f, body, rv, title, items, table.selected().unwrap_or(0));
                draw_footer(f, app, footer.inner(Margin::new(1, 0)));
                return;
            }
            // Width left for the event column: borders, the t and raw columns, and spacing.
            let text_w = (body.width as usize).saturating_sub(20).max(10);
            let rows = items.iter().map(|item| {
                let r = &rv.events[item.event];
                if let Some(index) = item.block
                    && let Some(b) = find_block(rv, *actor, item.event, index)
                {
                    let lines = block_lines(&b, text_w, BLOCK_ROW_LINES);
                    let height = lines.len() as u16;
                    return Row::new(vec![
                        Cell::from(run_time(r.ts_ns)).fg(DIM),
                        Cell::from(lines),
                        right(format!("{}fr", b.frames.len())).fg(DIM),
                    ])
                    .height(height);
                }
                let (text, tone) = label(rv, *actor, item.event);
                let color = match tone {
                    Tone::Agent => TEXT,
                    Tone::Error => RED,
                    Tone::Mechanics => DIM,
                };
                let mut spans = vec![Span::raw("  ".repeat(item.depth as usize))];
                // Work another actor did on this one's behalf is tagged with who did it.
                if r.actor != a.name {
                    spans.push(Span::styled(
                        format!("[{}] ", r.actor),
                        Style::new().fg(PURPLE),
                    ));
                }
                spans.push(Span::styled(text, Style::new().fg(color)));
                Row::new(vec![
                    Cell::from(run_time(r.ts_ns)).fg(DIM),
                    Cell::from(Line::from(spans)),
                    right(format!("{}B", r.raw.len())).fg(DIM),
                ])
            });
            let widths = [
                Constraint::Length(9),
                Constraint::Fill(1),
                Constraint::Length(7),
            ];
            let t = Table::new(rows, widths)
                .header(Row::new(["t", "event", "raw"]).fg(DIM))
                .block(block.title(format!(" {} · {scope} ", a.name)))
                .row_highlight_style(Style::new().bg(SEL));
            f.render_stateful_widget(t, body, table);
            scrollbar(f, body, items.len(), table.selected().unwrap_or(0));
        }
        View::Friction {
            rv,
            findings,
            table,
        } => {
            let rows = findings.iter().map(|f| {
                let color = match f.kind {
                    friction::Kind::Spend => TEXT,
                    friction::Kind::Duplicate | friction::Kind::SameCall => AMBER,
                    friction::Kind::Failure => RED,
                    friction::Kind::Stall => PURPLE,
                };
                Row::new(vec![
                    Cell::from(f.kind.label()).fg(color),
                    Cell::from(Line::from(vec![
                        Span::styled(f.title.clone(), Style::new().fg(TEXT)),
                        Span::styled(format!("  {}", f.detail), Style::new().fg(DIM)),
                    ])),
                    maybe(
                        f.cost
                            .filter(|_| f.kind != friction::Kind::Spend)
                            .map(crate::pricing::usd_short),
                    )
                    .fg(AMBER),
                    right(format!("{} ev", f.events.len())).fg(DIM),
                ])
            });
            let t = Table::new(
                rows,
                [
                    Constraint::Length(10),
                    Constraint::Fill(1),
                    Constraint::Length(11),
                    Constraint::Length(7),
                ],
            )
            .header(Row::new(["", "finding", "cost", "evidence"]).fg(DIM))
            .block(block.title(format!(" {} · friction ", rv.run_id)))
            .row_highlight_style(Style::new().bg(SEL));
            f.render_stateful_widget(t, body, table);
            scrollbar(f, body, findings.len(), table.selected().unwrap_or(0));
        }
        View::Evidence {
            rv,
            title,
            events,
            table,
        } => events_table(f, body, block, rv, title, events, table),
        View::Report {
            rendered,
            table,
            scroll,
            at,
            ..
        } => super::report::draw_report(
            f,
            body,
            block,
            rendered,
            table,
            scroll,
            &at.format("%a %-d %b").to_string(),
        ),
        View::Surfaces { rv, ops, table } => {
            let title = "surfaces · every operation, in time order";
            events_table(f, body, block, rv, title, ops, table)
        }
        View::Detail {
            record,
            lines,
            scroll,
            hscroll,
            wrapped,
            ..
        } => {
            let title = format!(" {} · event {} ", record.run_id, record.id);
            let view = Readable {
                lines,
                scroll,
                hscroll,
                wrapped,
            };
            readable(f, body, block.title(title), view, wrap);
        }
        View::Answer {
            item,
            refs,
            names,
            options,
            option,
            text,
            scroll,
            followed,
            ..
        } => {
            let thread = answer_thread.unwrap_or_else(|| item.thread.clone());
            // Follow the highlight once per change of selection.
            let follow = *followed != *option;
            *followed = *option;
            answer_page(
                f, body, block, item, refs, names, options, *option, text, scroll, follow, &thread,
            )
        }
        View::Text {
            crumb,
            lines,
            scroll,
            hscroll,
            wrapped,
            ..
        } => {
            let title = format!(" {crumb} ");
            let view = Readable {
                lines,
                scroll,
                hscroll,
                wrapped,
            };
            readable(f, body, block.title(title), view, wrap);
        }
    }

    draw_footer(f, app, footer.inner(Margin::new(1, 0)));
}

/// One thing waiting for you, to answer in place (see `View::Answer`): the question or
/// write in full, its context, the board entries it points at, the options (one picked),
/// and your own words at the bottom.
#[allow(clippy::too_many_arguments)]
fn answer_page(
    f: &mut Frame,
    body: Rect,
    block: Block<'static>,
    item: &crate::cockpit::WaitingWrite,
    refs: &[(String, String)],
    names: &std::collections::HashMap<String, String>,
    options: &[String],
    option: Option<usize>,
    text: &str,
    scroll: &mut usize,
    follow: bool,
    thread: &[(String, String)],
) {
    use ratatui::widgets::Paragraph;
    let title = match (item.is_question(), item.is_access()) {
        (true, _) => format!(" {} asks you · question {} ", item.agent, item.id),
        (_, true) => format!(" {} wants access · request {} ", item.agent, item.id),
        _ => format!(
            " {} wants {} {} · action {} ",
            item.agent,
            item.service,
            super::write::label(&item.tool, &item.args),
            item.id
        ),
    };
    // The box at the bottom grows with what's typed (wrapped; never off the right edge), up
    // to six lines; past that it shows the end, where the cursor is.
    let prompt = match (item.is_question(), option.is_some()) {
        (true, true) => "your own words (optional, added to the option) › ",
        (true, false) => "your answer › ",
        (false, _) => "note or reason › ",
    };
    let dim = Style::new().fg(DIM);
    let typed_lines = typed_lines(prompt, text, "", body.width);
    let [top, input] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(input_box_height(&typed_lines)),
    ])
    .areas(body);
    let outer = block.title(title);
    let inner = outer.inner(top);
    f.render_widget(outer, top);
    let mut lines: Vec<Line<'static>> = vec![];
    let mut picked_line: Option<usize> = None;
    lines.push(Line::from(Span::styled(
        format!(
            "{} ago{}",
            super::cockpit::elapsed(crate::recorder::now_wall_ns() - item.wall_ns),
            match &item.carried_from {
                Some(r) =>
                    format!(" · left waiting by {r}; this run's coordinator gets your answer"),
                None => String::new(),
            }
        ),
        dim,
    )));
    if let Some(why) = &item.recheck {
        lines.push(Line::from(Span::styled(
            format!(
                "⟲ not yours yet: {} must re-check it first ({why}); it reaches you once confirmed. \
                 Rejecting it here still works.",
                item.agent
            ),
            Style::new().fg(AMBER),
        )));
    }
    lines.push(Line::default());
    if item.is_question() || item.is_access() {
        lines.extend(super::markdown::render(&item.reason));
        let context = item.context();
        if !context.is_empty() {
            lines.push(Line::default());
            lines.push(Line::from(Span::styled(
                "context",
                Style::new().fg(TEAL).bold(),
            )));
            lines.extend(super::markdown::render(&context));
        }
    } else {
        if !item.reason.is_empty() {
            lines.push(Line::from(vec![
                Span::styled("why: ", dim),
                Span::styled(item.reason.clone(), Style::new().fg(TEXT)),
            ]));
        }
        for r in &item.reviews {
            lines.push(Line::from(Span::styled(
                format!("review: {r}"),
                Style::new().fg(TEAL),
            )));
        }
        lines.push(Line::default());
        lines.extend(super::write::lines(&item.tool, &item.args, names));
        lines.push(Line::default());
        lines.extend(super::write::case_lines(&item.args));
    }
    for (key, value) in refs {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!("board · {key}"),
            Style::new().fg(AMBER).bold(),
        )));
        lines.extend(super::markdown::render(value));
    }
    let missing: Vec<String> = item
        .keys()
        .into_iter()
        .filter(|k| !refs.iter().any(|(r, _)| r == k))
        .collect();
    if !missing.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("(no board entry at {})", missing.join(", ")),
            dim,
        )));
    }
    if !thread.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            format!("chat with {}", item.agent),
            Style::new().fg(TEAL).bold(),
        )));
        lines.extend(chat_bubbles(thread, inner.width as usize));
    }
    if !options.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "options",
            Style::new().fg(TEAL).bold(),
        )));
        for (i, o) in options.iter().enumerate() {
            let picked = option == Some(i);
            let style = match picked {
                true => Style::new().fg(TEXT).bg(SEL).bold(),
                false => Style::new().fg(TEXT),
            };
            if picked {
                picked_line = Some(lines.len());
            }
            lines.push(Line::from(vec![
                Span::styled(if picked { " ▶ " } else { "   " }, Style::new().fg(TEAL)),
                Span::styled(format!("{}  ", i + 1), dim),
                Span::styled(o.clone(), style),
            ]));
        }
    }
    // Wrap, remembering where the picked option landed; the page follows the highlight (a
    // long case pushed the options below the fold and ↑↓ seemed dead, 2026-10-27).
    let mut wrapped_all: Vec<Line<'static>> = vec![];
    let mut picked_wrapped: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        if picked_line == Some(i) {
            picked_wrapped = Some(wrapped_all.len());
        }
        wrapped_all.extend(super::format::wrap_line(l, inner.width as usize));
    }
    let height = inner.height as usize;
    if follow
        && let Some(p) = picked_wrapped
        && height > 0
    {
        if p < *scroll {
            *scroll = p;
        } else if p >= *scroll + height {
            *scroll = p + 1 - height;
        }
    }
    *scroll = (*scroll).min(wrapped_all.len().saturating_sub(height));
    let wrapped: Vec<Line<'static>> = wrapped_all.into_iter().skip(*scroll).take(height).collect();
    f.render_widget(Paragraph::new(wrapped), inner);
    input_box(f, input, &typed_lines);
}

/// A thread as chat bubbles: yours in a box on the right, the agent's in a box on the left
/// (Robert, 2026-10-27: "like a chat"). Each bubble is at most 70 % of the width, its text
/// wrapped inside; the lines returned already fit `width`, so the page's own wrap leaves
/// them alone.
pub fn chat_bubbles(thread: &[(String, String)], width: usize) -> Vec<Line<'static>> {
    let width = width.max(12);
    let bubble = (width * 7 / 10).clamp(12, width);
    let mut out = vec![];
    for (from, text) in thread {
        let yours = from == "you";
        let colour = Style::new().fg(if yours { TEAL } else { PURPLE });
        let pad = if yours { width - bubble } else { 0 };
        let indent = " ".repeat(pad);
        let inner_w = bubble - 4;
        let mut body: Vec<Line<'static>> = vec![];
        for l in super::markdown::render(text) {
            body.extend(super::format::wrap_line(&l, inner_w));
        }
        let title = format!("─ {from} ");
        let fill = "─".repeat((bubble - 2).saturating_sub(title.chars().count()));
        out.push(Line::from(vec![
            Span::raw(indent.clone()),
            Span::styled(format!("╭{title}{fill}╮"), colour),
        ]));
        for l in body {
            let used: usize = l
                .spans
                .iter()
                .map(|s| unicode_width::UnicodeWidthStr::width(s.content.as_ref()))
                .sum();
            let mut spans = vec![Span::raw(indent.clone()), Span::styled("│ ", colour)];
            spans.extend(l.spans);
            spans.push(Span::raw(" ".repeat(inner_w.saturating_sub(used))));
            spans.push(Span::styled(" │", colour));
            out.push(Line::from(spans));
        }
        out.push(Line::from(vec![
            Span::raw(indent),
            Span::styled(format!("╰{}╯", "─".repeat(bubble - 2)), colour),
        ]));
    }
    out
}

/// What's being typed, as wrapped lines for a box `width` wide (borders included): the
/// prompt, the text, the cursor, then a dim hint. Every typed box in the TUI goes through
/// here, so none runs off the right edge (Robert, 2026-10-27: the note to the coordinator
/// didn't wrap).
pub fn typed_lines(prompt: &str, text: &str, hint: &str, width: u16) -> Vec<Line<'static>> {
    let typed = Line::from(vec![
        Span::styled(prompt.to_string(), Style::new().fg(AMBER).bold()),
        Span::styled(text.to_string(), Style::new().fg(TEXT)),
        Span::styled("▏", Style::new().fg(TEAL)),
        Span::styled(hint.to_string(), Style::new().fg(DIM)),
    ]);
    super::format::wrap_line(&typed, width.saturating_sub(2).max(1) as usize)
}

/// The box grows with what's typed, up to six lines, plus its borders.
pub fn input_box_height(lines: &[Line<'static>]) -> u16 {
    lines.len().clamp(1, 6) as u16 + 2
}

/// The typed box drawn into `area`: bordered; past six lines it shows the end, where the
/// cursor is.
pub fn input_box(f: &mut Frame, area: Rect, lines: &[Line<'static>]) {
    let box_ = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::new().fg(TEAL));
    let inner = box_.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(box_, area);
    let visible = inner.height as usize;
    let shown: Vec<Line<'static>> = lines
        .iter()
        .skip(lines.len().saturating_sub(visible))
        .cloned()
        .collect();
    f.render_widget(Paragraph::new(shown), inner);
}

/// A list of events from anywhere in a run, each with its time, actor and trace label.
fn events_table(
    f: &mut Frame,
    body: Rect,
    block: Block<'static>,
    rv: &RunView,
    title: &str,
    events: &[usize],
    table: &mut ratatui::widgets::TableState,
) {
    let rows = events.iter().map(|&i| {
        let r = &rv.events[i];
        let (text, tone) = label(rv, rv.owner[i], i);
        let color = match tone {
            Tone::Agent => TEXT,
            Tone::Error => RED,
            Tone::Mechanics => DIM,
        };
        Row::new(vec![
            Cell::from(run_time(r.ts_ns)).fg(DIM),
            Cell::from(rv.actors[rv.owner[i]].name.clone()).fg(PURPLE),
            Cell::from(text).fg(color),
            right(format!("{}B", r.raw.len())).fg(DIM),
        ])
    });
    let t = Table::new(
        rows,
        [
            Constraint::Length(9),
            Constraint::Length(9),
            Constraint::Fill(1),
            Constraint::Length(7),
        ],
    )
    .header(Row::new(["t", "agent", "event", "raw"]).fg(DIM))
    .block(block.title(format!(" {title} ")))
    .row_highlight_style(Style::new().bg(SEL));
    f.render_stateful_widget(t, body, table);
    scrollbar(f, body, events.len(), table.selected().unwrap_or(0));
}

fn right(text: String) -> Cell<'static> {
    Cell::from(Line::from(text).right_aligned())
}

/// A detail or text view's lines and where it is scrolled to.
struct Readable<'a> {
    lines: &'a [Line<'static>],
    scroll: &'a mut usize,
    hscroll: &'a mut usize,
    wrapped: &'a mut Wrapped,
}

/// Lines to read in full: wrapped to the width (default), or scrolled sideways with wrapping
/// off. Wrapping happens once per width (see `Wrapped`) and only the rows on screen are drawn,
/// so a 500 KB event scrolls as fast as a short one.
fn readable(f: &mut Frame, area: Rect, block: Block<'static>, v: Readable, wrap: bool) {
    let inner = block.inner(area);
    f.render_widget(block, area);
    let fresh = matches!(&v.wrapped.cache, Some((w, on, _)) if *w == inner.width && *on == wrap);
    if !fresh {
        let drawn = if wrap {
            v.lines
                .iter()
                .flat_map(|l| wrap_line(l, inner.width as usize))
                .collect()
        } else {
            v.lines.to_vec()
        };
        v.wrapped.cache = Some((inner.width, wrap, drawn));
    }
    let drawn = &v.wrapped.cache.as_ref().expect("filled above").2;
    let total = drawn.len();
    let height = inner.height as usize;
    *v.scroll = (*v.scroll).min(total.saturating_sub(height));
    if !wrap {
        let widest = drawn.iter().map(|l| l.width()).max().unwrap_or(0);
        *v.hscroll = (*v.hscroll).min(widest.saturating_sub(inner.width as usize));
    }
    let visible: Vec<Line<'static>> = drawn.iter().skip(*v.scroll).take(height).cloned().collect();
    let h = if wrap {
        0
    } else {
        (*v.hscroll).min(u16::MAX as usize) as u16
    };
    f.render_widget(Paragraph::new(visible).scroll((0, h)), inner);
    scrollbar(f, area, total.saturating_sub(height) + 1, *v.scroll);
}

/// The first and last event times of an actor's whole timeline.
pub(super) fn actor_span(rv: &RunView, a: &Actor) -> (u64, u64) {
    let t = |i: Option<&usize>| i.map_or(0, |&i| rv.events[i].ts_ns);
    (t(a.events.first()), t(a.events.last()))
}

/// A turn's span: from its request to the last frame of its reply, or its last tool call or
/// result if those come later. What follows (the next request's connect, the agent's exit,
/// container teardown) belongs to the gaps between turns.
pub(super) fn turn_span(rv: &RunView, a: &Actor, t: &Turn) -> (u64, u64) {
    use crate::event::Event;
    let start = rv.events[a.events[t.request]].ts_ns;
    let end = a.events[t.slice.clone()]
        .iter()
        .map(|&i| &rv.events[i])
        .filter(|r| {
            matches!(
                r.event,
                Event::HttpResponse { .. }
                    | Event::SseChunk { .. }
                    | Event::ToolCall { .. }
                    | Event::ToolResult { .. }
            )
        })
        .map(|r| r.ts_ns)
        .max()
        .unwrap_or(start);
    (start, end.max(start))
}

/// The agent's life as one bar: turns as segments at their true positions, gaps as a thin
/// line. Row 0 (whole timeline) selected lights every turn; otherwise only the selected one.
fn span_strip(rv: &RunView, a: &Actor, selected_row: usize, width: usize) -> Line<'static> {
    let (t0, t1) = actor_span(rv, a);
    let start = run_time(t0);
    let end = run_time(t1);
    let bar_w = width.saturating_sub(start.len() + end.len() + 2).max(1);
    let t1 = t1.max(t0 + 1);
    let col = |ts: u64| {
        ((ts.clamp(t0, t1) - t0) as f64 / (t1 - t0) as f64 * (bar_w - 1) as f64).round() as usize
    };
    let mut cells: Vec<(char, Style)> = vec![('─', Style::new().fg(BORDER)); bar_w];
    for (k, t) in a.turns.iter().enumerate() {
        let (s, e) = turn_span(rv, a, t);
        let lit = selected_row == 0 || selected_row == k + 1;
        let style = Style::new().fg(if lit { AMBER } else { DIM });
        for c in &mut cells[col(s)..=col(e)] {
            *c = ('█', style);
        }
    }
    let mut spans = vec![Span::styled(format!("{start} "), Style::new().fg(DIM))];
    spans.extend(
        cells
            .into_iter()
            .map(|(c, s)| Span::styled(c.to_string(), s)),
    );
    spans.push(Span::styled(format!(" {end}"), Style::new().fg(DIM)));
    Line::from(spans)
}

/// Most lines a block takes in a trace row; the rest is one Enter away.
const BLOCK_ROW_LINES: usize = 12;

/// The assembled block whose first frame is event `first`.
pub(super) fn find_block(
    rv: &RunView,
    actor: usize,
    first: usize,
    index: u64,
) -> Option<ContentBlock> {
    let a = &rv.actors[actor];
    let pos = a.events.binary_search(&first).ok()?;
    let turn = rv.turn_at(actor, pos)?;
    rv.blocks(actor, turn)
        .into_iter()
        .find(|b| b.index == index)
}

fn block_heading(b: &ContentBlock) -> Span<'static> {
    match b.kind.as_str() {
        "thinking" => Span::styled(
            "thinking",
            Style::new().fg(THINK).add_modifier(Modifier::ITALIC),
        ),
        "text" => Span::styled("answer", Style::new().fg(GREEN)),
        "tool_use" => Span::styled(
            format!("tool_use {}", b.name.as_deref().unwrap_or("?")),
            Style::new().fg(PURPLE),
        ),
        other => Span::styled(other.to_string(), Style::new().fg(TEXT)),
    }
}

fn block_style(b: &ContentBlock) -> Style {
    match b.kind.as_str() {
        "thinking" => Style::new().fg(THINK).add_modifier(Modifier::ITALIC),
        "text" => Style::new().fg(TEXT),
        _ => Style::new().fg(DIM),
    }
}

/// A block as trace-row lines: heading, then the text wrapped, at most `max` lines in all.
fn block_lines(b: &ContentBlock, width: usize, max: usize) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(vec![
        block_heading(b),
        Span::styled(
            format!(" · {} chars", b.text.chars().count()),
            Style::new().fg(DIM),
        ),
    ])];
    let body = wrap_text(&b.text, width.saturating_sub(2));
    let room = max.saturating_sub(1);
    let shown = if body.len() > room {
        room.saturating_sub(1)
    } else {
        body.len()
    };
    for l in &body[..shown] {
        lines.push(Line::from(Span::styled(format!("  {l}"), block_style(b))));
    }
    if shown < body.len() {
        lines.push(Line::from(Span::styled(
            format!("  … {} more lines · ⏎ to read all", body.len() - shown),
            Style::new().fg(DIM),
        )));
    }
    lines
}

/// The text view of one block: (breadcrumb, header facts, lines). Everything comes from the
/// recorded frames; the output-token count is the whole reply's, as `usage` reports it.
pub fn block_text(
    rv: &RunView,
    actor: usize,
    first: usize,
    index: u64,
) -> Option<(String, String, Vec<Line<'static>>)> {
    let a = &rv.actors[actor];
    let turn = rv.turn_at(actor, a.events.binary_search(&first).ok()?)?;
    let b = rv
        .blocks(actor, turn)
        .into_iter()
        .find(|b| b.index == index)?;
    let name = block_heading(&b).content.to_string();
    let crumb = name.clone();
    let provider = turn.provider.as_deref().unwrap_or("provider unknown");
    let model = turn.model.as_deref().unwrap_or("model unknown");
    let facts = format!("{provider} · {model}");
    let ids = |i: usize| rv.events[b.frames[i]].id;
    let out = turn.usage.filter(|_| turn.complete).map(|u| u.output);
    let mut lines = vec![
        Line::from(vec![
            block_heading(&b),
            Span::styled(
                format!(
                    " · block {} · {} chars from {} frames (events {}–{})",
                    b.index,
                    b.text.chars().count(),
                    b.frames.len(),
                    ids(0),
                    ids(b.frames.len() - 1)
                ),
                Style::new().fg(DIM),
            ),
        ]),
        Line::from(Span::styled(
            match out {
                Some(n) => format!(
                    "turn #{} output: {n} tokens for the whole reply (usage does not split it by block)",
                    turn.n
                ),
                None => format!("turn #{} output: no final usage recorded", turn.n),
            },
            Style::new().fg(DIM),
        )),
        Line::default(),
    ];
    for l in b.text.split('\n') {
        lines.push(Line::from(Span::styled(l.to_string(), block_style(&b))));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "frames, in arrival order",
        Style::new().fg(DIM),
    )));
    for &i in &b.frames {
        let r = &rv.events[i];
        let frame = crate::wire::sse_frame(&r.raw);
        let delta = frame.as_ref().and_then(|f| {
            ["/delta/thinking", "/delta/text", "/delta/partial_json"]
                .iter()
                .find_map(|p| f.data.pointer(p).and_then(|v| v.as_str()).map(String::from))
        });
        let shown = match delta {
            Some(text) => Span::styled(format!("{text:?}"), Style::new().fg(TEXT)),
            // The start frame opens the block; any text it carried is already in the text above.
            None => Span::styled("block start", Style::new().fg(DIM)),
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("  event {:<6} {}  ", r.id, run_time(r.ts_ns)),
                Style::new().fg(DIM),
            ),
            shown,
        ]));
    }
    Some((crumb, facts, lines))
}

/// A value that may have no events behind it: dim `—` when absent.
fn maybe(v: Option<String>) -> Cell<'static> {
    match v {
        Some(v) => right(v),
        None => right(ABSENT.into()).fg(DIM),
    }
}

fn status_cell(s: Status) -> Cell<'static> {
    match s {
        Status::Running => Cell::from("running").fg(GREEN),
        Status::Exited(0) => Cell::from("done").fg(DIM),
        Status::Exited(code) => Cell::from(format!("exit {code}")).fg(RED),
        Status::Infra => Cell::from("shared").fg(DIM),
    }
}

fn actor_row(a: &Actor) -> Row<'static> {
    let s: &Stats = &a.stats;
    if a.kind == ActorKind::Infra {
        // Shared machinery: no turns or tokens of its own. Styled apart from the agents.
        let mut cells = vec![
            Cell::from(a.name.clone()).fg(DIM).italic(),
            status_cell(s.status),
        ];
        cells.extend((0..10).map(|_| maybe(None)));
        return Row::new(cells);
    }
    Row::new(vec![
        Cell::from(a.name.clone()),
        status_cell(s.status),
        maybe(s.cost.map(|c| usd(Some(c)))).fg(AMBER),
        right(s.turns.to_string()),
        right(k(s.tokens_in)),
        right(k(s.tokens_out)),
        maybe(s.cache_pct.map(|p| format!("{p:.0}%"))),
        maybe(s.tool_calls.map(|n| n.to_string())),
        right(s.errors.to_string()).fg(if s.errors > 0 { RED } else { DIM }),
        maybe(s.compactions.map(|n| n.to_string())),
        maybe(s.alive_ns.map(|ns| run_time(ns)[..5].to_string())).fg(DIM),
        maybe(s.parent.clone()),
    ])
    .fg(TEXT)
}

fn turn_row(rv: &RunView, a: &Actor, t: &Turn) -> Row<'static> {
    let result = match (t.status, t.stop_reason.as_deref(), t.complete) {
        (Some(code), _, _) if code != 200 => Cell::from(format!("http {code}")).fg(RED),
        (_, Some(stop), true) => {
            Cell::from(stop.to_string()).fg(if stop == "tool_use" { PURPLE } else { GREEN })
        }
        (Some(200), _, false) => Cell::from("streaming").fg(AMBER),
        _ => Cell::from(ABSENT).fg(DIM),
    };
    let u = t.usage;
    Row::new(vec![
        Cell::from(format!("turn #{}", t.n)),
        // From the turn's request to its last event.
        {
            let (s, e) = turn_span(rv, a, t);
            Cell::from(format!("{}–{}", run_time(s), run_time(e))).fg(DIM)
        },
        result,
        maybe(u.map(|u| k(u.total_in()))),
        maybe(u.filter(|_| t.complete).map(|u| k(u.output))),
        maybe(
            u.filter(|u| u.total_in() > 0)
                .map(|u| format!("{:.0}%", 100.0 * u.cache_read as f64 / u.total_in() as f64)),
        ),
        maybe(t.cost.map(|c| usd(Some(c)))).fg(AMBER),
        maybe(t.latency_ns.map(secs)).fg(DIM),
        Cell::from(context_bar(t, 12)),
        Cell::from(t.tools.join(", ")).fg(DIM),
    ])
    .fg(TEXT)
}

/// How full the context window was for this request: cached input, then uncached input,
/// then free space, followed by the percentage. Nothing when the window size is unknown.
fn context_bar(t: &Turn, width: usize) -> Line<'static> {
    let (Some(u), Some(window)) = (t.usage, t.context_window) else {
        return Line::from(Span::styled(ABSENT, Style::new().fg(DIM)));
    };
    let cells = |n: u64| ((n as f64 / window as f64) * width as f64).round() as usize;
    let cached = cells(u.cache_read).min(width);
    let fresh = cells(u.input + u.cache_write).min(width - cached);
    let pct = 100.0 * u.total_in() as f64 / window as f64;
    Line::from(vec![
        Span::styled("█".repeat(cached), Style::new().fg(GREEN)),
        Span::styled("█".repeat(fresh), Style::new().fg(AMBER)),
        Span::styled("░".repeat(width - cached - fresh), Style::new().fg(BORDER)),
        Span::styled(format!(" {pct:.1}%"), Style::new().fg(DIM)),
    ])
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let [top, crumbs] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);

    let facts = match app.stack.last().expect("stack is never empty") {
        View::Cockpit { run_id, model, .. } => {
            // The run's label (its date, V<n>) when the catalog knows it; the id otherwise.
            let label = app
                .projects
                .iter()
                .flat_map(|p| p.runs())
                .find(|r| r.summary.run_id == *run_id)
                .map(|r| r.label.clone())
                .unwrap_or_else(|| run_id.clone());
            match &model.project {
                Some((p, s)) => format!("cockpit · {p} › {s} · {label} ({run_id})"),
                None => format!("cockpit · {label} ({run_id})"),
            }
        }
        View::Projects { .. } => {
            let runs: usize = app.projects.iter().map(|p| p.runs().count()).sum();
            format!("{} projects · {runs} runs", app.projects.len())
        }
        View::Swarms { project, .. } => {
            let p = &app.projects[*project];
            format!("{} swarms · {} runs", p.swarms.len(), p.runs().count())
        }
        View::Runs { project, swarm, .. } => {
            let s = &app.projects[*project].swarms[*swarm];
            match s.runs.len() {
                1 => "1 run".to_string(),
                n => format!("{n} runs"),
            }
        }
        View::Actors { rv, .. } => run_facts(rv),
        View::Agent { rv, actor, .. } => {
            let a = &rv.actors[*actor];
            let s = &a.stats;
            let mut facts = format!(
                "{} · {} · {} turn{} · {} in / {} out",
                status_text(s.status),
                usd(s.cost),
                s.turns,
                if s.turns == 1 { "" } else { "s" },
                k(s.tokens_in),
                k(s.tokens_out)
            );
            if let Some(off) = rv.clock_offsets.get(&a.name) {
                let ms = format!("{:+.2}", *off as f64 / 1e6).replace('-', "−");
                facts.push_str(&format!(" · clock adjusted {ms} ms (container VM vs. Mac)"));
            }
            facts
        }
        View::Trace { rv, actor, .. } => {
            if rv.actors[*actor].kind == ActorKind::Infra {
                "all events".into()
            } else if app.mechanics {
                "mechanics: ON".into()
            } else {
                "mechanics: OFF".into()
            }
        }
        View::Detail { record, .. } => format!("{} raw bytes", record.raw.len()),
        View::Text { facts, .. } => facts.clone(),
        View::Report { rendered, name, .. } => format!(
            "report {name} · {} page{}",
            rendered.pages.len(),
            if rendered.pages.len() == 1 { "" } else { "s" }
        ),
        View::Answer { item, .. } => match item.is_question() {
            true => "a question for you".to_string(),
            false => "a write waiting for your approval".to_string(),
        },
        View::Friction { findings, .. } => format!("{} findings", findings.len()),
        View::Evidence { events, .. } => format!("{} events", events.len()),
        View::Surfaces { ops, .. } => format!("{} surface operations", ops.len()),
    };
    // When the line is short, the facts on the right win: the source path is dropped.
    let source = format!(" · {}", app.source);
    let room = (top.width as usize).saturating_sub(facts.chars().count() + 2);
    let left = if room >= "commonkernel".len() + source.chars().count() {
        source
    } else {
        String::new()
    };
    f.render_widget(
        Line::from(vec![
            Span::styled("commonkernel", Style::new().fg(TEXT).bold()),
            Span::styled(left, Style::new().fg(DIM)),
        ]),
        top,
    );
    f.render_widget(
        Line::from(Span::styled(facts, Style::new().fg(TEXT))).right_aligned(),
        top,
    );

    // Breadcrumb: one segment per stack level, the current one bright.
    let mut spans = vec![];
    for (i, view) in app.stack.iter().enumerate() {
        let label = match view {
            View::Projects { .. } => "projects".to_string(),
            View::Report { name, at, .. } => format!("{name} {at}"),
            View::Cockpit { .. } => "cockpit".to_string(),
            View::Swarms { project, .. } => app.projects[*project].name.clone(),
            View::Runs { project, swarm, .. } => app.projects[*project].swarms[*swarm].name.clone(),
            View::Actors { rv, .. } => rv.run_id.clone(),
            View::Agent { rv, actor, .. } => rv.actors[*actor].name.clone(),
            View::Trace {
                rv, actor, turn, ..
            } => match turn {
                Some(t) => format!("turn #{}", rv.actors[*actor].turns[*t].n),
                None if rv.actors[*actor].kind == ActorKind::Infra => {
                    rv.actors[*actor].name.clone()
                }
                None => "whole timeline".into(),
            },
            View::Detail { record, .. } => format!("event {} {}", record.id, record.event.kind()),
            View::Text { crumb, .. } => crumb.clone(),
            View::Answer { item, .. } => format!("answer {}", item.id),
            View::Friction { .. } => "friction".into(),
            View::Evidence { .. } => "evidence".into(),
            View::Surfaces { .. } => "surfaces".into(),
        };
        if i > 0 {
            spans.push(Span::styled(" › ", Style::new().fg(DIM)));
        }
        let style = if i + 1 == app.stack.len() {
            Style::new().fg(TEXT)
        } else {
            Style::new().fg(DIM)
        };
        spans.push(Span::styled(label, style));
    }
    f.render_widget(Line::from(spans), crumbs);
}

pub(super) fn status_text(s: Status) -> String {
    match s {
        Status::Running => "running".into(),
        Status::Exited(0) => "done".into(),
        Status::Exited(c) => format!("exit {c}"),
        Status::Infra => "shared".into(),
    }
}

/// Totals across agents, all summed from the same per-agent stats the rows show.
pub(super) fn run_facts(rv: &RunView) -> String {
    let agents: Vec<&Actor> = rv.agents().collect();
    let count = |f: fn(Status) -> bool| agents.iter().filter(|a| f(a.stats.status)).count();
    let done = count(|s| s == Status::Exited(0));
    let failed = count(|s| matches!(s, Status::Exited(c) if c != 0));
    let running = count(|s| s == Status::Running);
    let cost = agents
        .iter()
        .try_fold(0i128, |sum, a| a.stats.cost.map(|c| sum + c));
    let turns: usize = agents.iter().map(|a| a.stats.turns).sum();
    let n = agents.len();
    let check = rv
        .events
        .iter()
        .find_map(|r| match &r.event {
            crate::event::Event::CheckSummary { items, done, .. } => {
                Some(format!(" · check {done}/{items}"))
            }
            _ => None,
        })
        .unwrap_or_default();
    format!(
        "{n} agent{} · {done} done · {failed} failed · {running} running · {} · {turns} turn{}{check}",
        if n == 1 { "" } else { "s" },
        usd(cost),
        if turns == 1 { "" } else { "s" },
    )
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    // Text being typed (a reason, a note, a question) takes a wrapped box at the bottom of
    // the screen, over the footer and what's above it, so it grows instead of running off.
    if let Some(input) = &app.input {
        let whole = f.area();
        let lines = typed_lines(
            &input.prompt,
            &input.buffer,
            "   ⏎ send · esc cancel",
            whole.width,
        );
        let height = input_box_height(&lines).min(whole.height);
        let at = Rect::new(
            whole.x,
            whole.y + whole.height.saturating_sub(height),
            whole.width,
            height,
        );
        input_box(f, at, &lines);
        let _ = area;
        return;
    }
    if let Some(err) = &app.error {
        f.render_widget(Span::styled(err.as_str(), Style::new().fg(RED)), area);
        return;
    }
    // A question waiting for an answer, or what just happened, takes the footer.
    if let Some(c) = &app.confirm {
        let q = match c {
            super::Confirm::Stop {
                agent: Some(agent), ..
            } => format!(
                "stop (can't be undone): a = {agent} and its sub-agents · r = the whole run · or c = close the run instead (finish and end) · any other key cancels"
            ),
            super::Confirm::Stop { agent: None, .. } => {
                "stop (can't be undone): r = the whole run · or c = close the run instead (the coordinator finishes and ends) · any other key cancels".into()
            }
            super::Confirm::StopAndQuit { .. } => {
                "the run is still going: stop it and quit? y/n".into()
            }
        };
        f.render_widget(Span::styled(q, Style::new().fg(AMBER).bold()), area);
        return;
    }
    if let Some(n) = &app.notice {
        f.render_widget(Span::styled(n.as_str(), Style::new().fg(TEXT)), area);
        return;
    }
    let answer_hint;
    let keys = match app.stack.last().expect("stack is never empty") {
        View::Answer { index, total, .. } => {
            answer_hint = format!(
                "{} of {} waiting · Tab next · ↑↓ option · type · ⏎ send and move on · ? ask the agent · PgUp/PgDn · esc back",
                index + 1,
                total
            );
            answer_hint.as_str()
        }
        View::Report { .. } => {
            "↑↓ page · ← → day · the page's mark keys (bottom right) · PgUp/PgDn · r re-run · esc back · q quit"
        }
        View::Cockpit { feed: false, .. } => {
            "↑↓ agent · ⏎ its turns · tab right pane · l log · v deliverable · a actors · X stop…"
        }
        View::Cockpit {
            right: super::Right::Log,
            ..
        } => {
            "↑↓ entry · ⏎ open · 1 agents 2 writes 3 research 4 problems · l contributions · v deliverable · X stop…"
        }
        View::Cockpit {
            right: super::Right::Deliverable,
            ..
        } => {
            "↑↓ scroll · tab agents · l log · v contributions · x approvals · X stop… · esc back · q quit"
        }
        View::Cockpit {
            right: super::Right::Approvals,
            ..
        } => {
            "↑↓ action · y approve · n reject (type why) · t note to its agent · Y approve all · T note to the coordinator · x back · q quit"
        }
        View::Cockpit { .. } => {
            "↑↓ contribution · ⏎ read it · tab agents · l log · v deliverable · X stop… · q quit"
        }
        View::Detail { hex, .. } => match (*hex, app.wrap) {
            (true, true) => "↑↓ scroll · PgUp/PgDn · g/G · x text · w no-wrap · esc back · q quit",
            (false, true) => "↑↓ scroll · PgUp/PgDn · g/G · x hex · w no-wrap · esc back · q quit",
            (true, false) => "↑↓ ←→ scroll · g/G · x text · w wrap · esc back · q quit",
            (false, false) => "↑↓ ←→ scroll · g/G · x hex · w wrap · esc back · q quit",
        },

        View::Text { .. } if app.wrap => {
            "↑↓ scroll · PgUp/PgDn · g/G · w no-wrap · esc back · q quit"
        }
        View::Text { .. } => "↑↓ ←→ scroll · g/G · w wrap · esc back · q quit",
        View::Trace { .. } if app.lanes => {
            "←→ time · ↑↓ lane · g/G · ⏎ raw bytes · l list · m mechanics · esc back · q quit"
        }
        View::Trace { turn: Some(_), .. } => {
            "↑↓ move · g/G · ⏎ open · r read & wrote · l lanes · m mechanics · esc back · q quit"
        }
        View::Trace { .. } => {
            "↑↓ move · PgUp/PgDn · g/G · ⏎ open · l lanes · m mechanics · esc back · q quit"
        }
        View::Actors {
            config_open: true, ..
        } => "↑↓ setting · ⏎ where it took effect · c close config · esc back · q quit",
        View::Actors { .. } => {
            "↑↓/jk move · ⏎ open · o output · c config · f friction · s surfaces · p cockpit · esc back · q quit"
        }
        View::Friction { .. } => "↑↓ move · ⏎ evidence · esc back · q quit",
        View::Evidence { .. } | View::Surfaces { .. } => {
            "↑↓ move · ⏎ event detail · esc back · q quit"
        }
        // Say what Enter opens here, and that mechanics can be set before opening it.
        View::Agent { .. } if app.mechanics => {
            "↑↓/j move · ⏎ open trace · o output · r read & wrote · k knowledge · t talk · m mechanics: ON · esc back · q quit"
        }
        View::Agent { .. } => {
            "↑↓/j move · ⏎ open trace · o output · r read & wrote · k knowledge · t talk · m mechanics: OFF · esc back · q quit"
        }
        View::Projects { .. } => {
            "↑↓/jk move · ⏎ open · c connections (services) · esc back · q quit"
        }
        _ => "↑↓/jk move · PgUp/PgDn · g/G top/bottom · ⏎ open · esc back · q quit",
    };
    f.render_widget(Span::styled(keys, Style::new().fg(DIM)), area);
}

fn scrollbar(f: &mut Frame, area: Rect, len: usize, pos: usize) {
    let mut state = ScrollbarState::new(len).position(pos);
    f.render_stateful_widget(
        Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .thumb_style(Style::new().fg(DIM))
            .track_style(Style::new().add_modifier(Modifier::DIM)),
        area.inner(Margin::new(0, 1)),
        &mut state,
    );
}

/// The lines of the detail view: every column of the row, the payload, then the raw bytes.
pub fn detail_lines(r: &Record, hex: bool) -> Vec<Line<'static>> {
    let field = |name: &str, value: String| {
        Line::from(vec![
            Span::styled(format!("{name:<10}"), Style::new().fg(DIM)),
            Span::styled(value, Style::new().fg(TEXT)),
        ])
    };
    let (kind, payload) = r.event.to_columns();
    let mut lines = vec![
        field("id", r.id.to_string()),
        field("t", run_time(r.ts_ns)),
        field("wall", utc(r.wall_ns)),
        field("run", r.run_id.clone()),
        field("actor", r.actor.clone()),
        Line::from(vec![
            Span::styled(format!("{:<10}", "layer"), Style::new().fg(DIM)),
            Span::styled(r.layer.clone(), Style::new().fg(layer_color(&r.layer))),
        ]),
        field("kind", kind),
        field(
            "caused_by",
            r.caused_by.map_or("—".into(), |c| c.to_string()),
        ),
        Line::default(),
        Line::from(Span::styled("payload", Style::new().fg(DIM))),
    ];
    // Undecodable payloads may not even be JSON; show them as stored.
    let pretty = serde_json::from_str::<serde_json::Value>(&payload)
        .map(|v| serde_json::to_string_pretty(&v).expect("Value always serializes"))
        .unwrap_or(payload);
    lines.extend(highlight_json(&pretty));
    lines.push(Line::default());
    let label = format!(
        "raw · {} bytes · {}",
        r.raw.len(),
        if hex { "hex" } else { "text" }
    );
    lines.push(Line::from(Span::styled(label, Style::new().fg(DIM))));
    lines.extend(if hex {
        hex_dump(&r.raw)
    } else {
        text_dump(&r.raw)
    });
    // JSON inside the bytes, laid out to read. The exact bytes stay above.
    if let Some(v) = json_in_raw(&r.raw) {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "raw · the JSON above, pretty-printed (keys in the order sent)",
            Style::new().fg(DIM),
        )));
        lines.extend(highlight_json(
            &serde_json::to_string_pretty(&v).expect("Value always serializes"),
        ));
    }
    lines
}

/// Sections for an event's detail that need the rest of the run, above its own fields:
/// the context diff for an agent's turn request, "follow the file" for an `openat`, and the
/// recorded uses of a credential. Empty for other events.
pub fn context_lines(rv: &RunView, actor: usize, i: usize) -> Vec<Line<'static>> {
    use crate::event::Event;
    let dim = |t: String| Line::from(Span::styled(t, Style::new().fg(DIM)));
    let head = |t: String| {
        Line::from(Span::styled(
            t,
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        ))
    };
    let a = &rv.actors[actor];
    let r = &rv.events[i];
    let mut out = vec![];
    match &r.event {
        Event::HttpRequest { .. } if r.actor == a.name => {
            let Some(t) = a.turns.iter().position(|t| a.events[t.request] == i) else {
                return out;
            };
            match rv.context_diff(actor, t) {
                Some(d) => {
                    let delta = d.cur_bytes as i64 - d.prev_bytes as i64;
                    out.push(head(format!(
                        "context vs turn #{} · body {} B → {} B ({delta:+} B)",
                        d.prev_turn, d.prev_bytes, d.cur_bytes
                    )));
                    let others = if d.changed_keys.is_empty() {
                        "none".to_string()
                    } else {
                        d.changed_keys.join(", ")
                    };
                    out.push(dim(format!(
                        "kept {} messages unchanged · added {} · dropped or rewritten {} · other fields changed: {others}",
                        d.kept,
                        d.added.len(),
                        d.dropped
                    )));
                    for m in &d.added {
                        out.push(Line::from(vec![
                            Span::styled("+ ", Style::new().fg(GREEN)),
                            Span::styled(
                                format!("{}: ", m["role"].as_str().unwrap_or("?")),
                                Style::new().fg(TEXT),
                            ),
                            Span::styled(message_summary(m), Style::new().fg(DIM)),
                        ]));
                    }
                }
                None if t == 0 => out.push(dim(
                    "context: first request of this agent, nothing to compare".into(),
                )),
                None => out.push(dim(
                    "context: a request body isn't JSON, nothing to compare".into(),
                )),
            }
            // Older runs have no recorded cost event: show the replayed calculation here.
            if let Some(q) = a.turns[t]
                .quote
                .as_ref()
                .filter(|_| !a.turns[t].cost_recorded)
            {
                out.push(Line::default());
                out.extend(quote_lines(q, false));
            }
        }
        Event::Cost(q) => out.extend(quote_lines(q, true)),
        Event::Openat {
            pid,
            path,
            flags,
            fd,
        } if *fd >= 0 => {
            out.push(head(format!(
                "follow the file · {path} · fd {fd} · {flags}"
            )));
            let mut steps = vec![];
            let pos = a.events.binary_search(&i).unwrap_or(0);
            for &j in &a.events[pos + 1..] {
                let e = &rv.events[j];
                match &e.event {
                    Event::Read {
                        pid: p,
                        fd: f,
                        bytes,
                    } if p == pid && f == fd => steps.push(format!("read {bytes} B")),
                    Event::Write {
                        pid: p,
                        fd: f,
                        bytes,
                    } if p == pid && f == fd => steps.push(format!("write {bytes} B")),
                    Event::Close { pid: p, fd: f } if p == pid && f == fd => {
                        steps.push(format!("close at {}", run_time(e.ts_ns)));
                        break;
                    }
                    _ => {}
                }
            }
            out.push(dim(if steps.is_empty() {
                "no reads, writes or close recorded".into()
            } else {
                steps.join(" · ")
            }));
            if let Some(call) = rv.inside_tool_call(i) {
                let (text, _) = label(rv, actor, call);
                out.push(dim(format!("during {text} (event {})", rv.events[call].id)));
            }
        }
        Event::Credential { .. } => {
            let uses: Vec<String> = rv
                .events
                .iter()
                .filter(|e| {
                    e.caused_by == Some(r.id) && matches!(e.event, Event::CredentialUse { .. })
                })
                .map(|e| {
                    format!(
                        "event {} at {} · {}",
                        e.id,
                        run_time(e.ts_ns),
                        e.event.summary()
                    )
                })
                .collect();
            out.push(head(format!("uses of this credential · {}", uses.len())));
            if uses.is_empty() {
                out.push(dim(
                    "none recorded (uses are recorded from 2026-10-23 on)".into()
                ));
            }
            out.extend(uses.into_iter().map(dim));
        }
        _ => return out,
    }
    out.push(Line::default());
    out
}

/// How a cost was computed: the data and entry used, each category's tokens × rate, the total,
/// and every rule or gap that applied.
pub fn quote_lines(q: &crate::pricing::Quote, recorded: bool) -> Vec<Line<'static>> {
    use crate::pricing::usd_exact;
    let dim = |t: String| Line::from(Span::styled(t, Style::new().fg(DIM)));
    let mut out = vec![Line::from(vec![
        Span::styled(
            "how this cost was computed",
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if recorded {
                " · recorded by the proxy"
            } else {
                " · recomputed at replay (run predates recorded costs)"
            },
            Style::new().fg(DIM),
        ),
    ])];
    out.push(dim(format!(
        "{} · {} → {} ({}) · {} · request at {}",
        q.provider.as_deref().unwrap_or("no provider"),
        q.requested_model,
        q.priced_model.as_deref().unwrap_or("no price"),
        q.priced_model_name.as_deref().unwrap_or("?"),
        q.entry.as_deref().unwrap_or("no entry"),
        q.at
    )));
    for l in &q.lines {
        out.push(Line::from(vec![
            Span::styled(format!("  {:<20}", l.category), Style::new().fg(TEXT)),
            Span::styled(
                format!(
                    "{:>8} × ${}/M ({} pUSD each) = {}",
                    l.tokens,
                    l.rate,
                    l.pusd_per_token,
                    usd_exact(l.pusd as i128)
                ),
                Style::new().fg(DIM),
            ),
        ]));
    }
    out.push(Line::from(vec![
        Span::styled(format!("  {:<20}", "total"), Style::new().fg(TEXT)),
        Span::styled(
            match q.total() {
                Some(t) => format!(
                    "{} ({} pUSD){}",
                    usd_exact(t),
                    t,
                    if q.incomplete {
                        " · incomplete, see below"
                    } else {
                        ""
                    }
                ),
                None => "no price".into(),
            },
            Style::new().fg(AMBER),
        ),
    ]));
    for n in &q.notes {
        let style = if n.starts_with("local rule") {
            Style::new().fg(TEAL)
        } else {
            Style::new().fg(DIM)
        };
        out.push(Line::from(Span::styled(format!("  · {n}"), style)));
    }
    out.push(dim(format!("  price data: {}", q.data)));
    out.push(Line::default());
    out
}

/// One message of a request, briefly: its text, or each content block's type and gist.
fn message_summary(m: &serde_json::Value) -> String {
    let short = |s: &str| {
        let s = s.replace('\n', " ");
        if s.chars().count() > 100 {
            format!("{}…", s.chars().take(100).collect::<String>())
        } else {
            s
        }
    };
    match &m["content"] {
        serde_json::Value::String(t) => format!("{:?}", short(t)),
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .map(|b| match b["type"].as_str().unwrap_or("?") {
                "text" => format!("text {:?}", short(b["text"].as_str().unwrap_or_default())),
                "thinking" => format!(
                    "thinking ({} chars)",
                    b["thinking"].as_str().unwrap_or_default().chars().count()
                ),
                "tool_use" => format!(
                    "tool_use {} {}",
                    b["name"].as_str().unwrap_or("?"),
                    short(&b["input"].to_string())
                ),
                "tool_result" => {
                    let c = b["content"]
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| b["content"].to_string());
                    format!("tool_result {:?}", short(&c))
                }
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(" · "),
        other => short(&other.to_string()),
    }
}

/// The JSON a recorded message carries: the whole bytes, an SSE frame's `data`, or an HTTP
/// body. None for anything else.
fn json_in_raw(raw: &[u8]) -> Option<serde_json::Value> {
    serde_json::from_slice::<serde_json::Value>(raw)
        .ok()
        .filter(|v| v.is_object() || v.is_array())
        .or_else(|| crate::wire::sse_frame(raw).map(|f| f.data))
        .or_else(|| crate::wire::http_json(raw).filter(|v| v.is_object() || v.is_array()))
}
