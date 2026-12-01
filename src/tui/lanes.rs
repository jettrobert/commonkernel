//! The trace as lanes on a shared time axis, with an inspector below for the selected event.
//!
//! Lanes, top to bottom: infrastructure (launcher), then per agent a container band spanning
//! the container's life with its process lanes (one per pid) and the agent's own lane (its
//! requests as the proxy received them) nested inside, then the proxy.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};

use super::draw::detail_lines;
use super::format::run_time;
use super::theme::*;
use crate::event::Event;
use crate::model::{ActorKind, RunView, TraceItem};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaneKey {
    /// Everything one actor did that has no finer lane (launcher, proxy, an agent's requests).
    Actor(String),
    /// An agent's container lifecycle events; drawn as a band over its lifetime.
    Container(String),
    /// One process inside an agent's container.
    Process(String, u32),
}

pub struct Lane {
    pub key: LaneKey,
    label: String,
}

/// Which lane event `i` is drawn on.
pub fn lane_key(rv: &RunView, i: usize) -> LaneKey {
    let r = &rv.events[i];
    match &r.event {
        Event::ContainerRun { agent, .. }
        | Event::ContainerStart { agent, .. }
        | Event::ContainerExit { agent, .. }
        | Event::ContainerRemoved { agent, .. } => LaneKey::Container(agent.clone()),
        e => match e.pid() {
            Some(pid) => LaneKey::Process(r.actor.clone(), pid),
            None => LaneKey::Actor(r.actor.clone()),
        },
    }
}

/// The lanes this trace needs, in display order.
pub fn lanes(rv: &RunView, items: &[TraceItem]) -> Vec<Lane> {
    let mut keys: Vec<LaneKey> = vec![];
    for it in items {
        let k = lane_key(rv, it.event);
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    let is_agent = |name: &str| {
        rv.actors
            .iter()
            .any(|a| a.name == name && a.kind == ActorKind::Agent)
    };
    // (group, agent, place in the agent's block). Groups: infrastructure, agents, proxy.
    // Within an agent's block: container band, its processes, then the agent's own lane.
    // The sort is stable, so ties keep first-appearance order.
    keys.sort_by_key(|k| match k {
        LaneKey::Actor(a) if a == "proxy" => (2, String::new(), 0),
        LaneKey::Actor(a) if !is_agent(a) => (0, String::new(), 0),
        LaneKey::Container(a) => (1, a.clone(), 0),
        LaneKey::Process(a, _) => (1, a.clone(), 1),
        LaneKey::Actor(a) => (1, a.clone(), 2),
    });
    keys.into_iter()
        .map(|key| {
            let label = match &key {
                LaneKey::Actor(a) if is_agent(a) => format!("  {a}"),
                LaneKey::Actor(a) => a.clone(),
                LaneKey::Container(_) => "container".into(),
                LaneKey::Process(a, pid) => format!("  pid {pid} {}", process_name(rv, a, *pid)),
            };
            Lane { key, label }
        })
        .collect()
}

/// The program a pid ran last (basename of its exec), or empty.
fn process_name(rv: &RunView, actor: &str, pid: u32) -> String {
    rv.events
        .iter()
        .rev()
        .find_map(|r| match &r.event {
            Event::Exec { pid: p, argv, .. } if *p == pid && r.actor == actor => {
                argv.first().cloned()
            }
            _ => None,
        })
        .map(|a| a.rsplit('/').next().unwrap_or(&a).to_string())
        .unwrap_or_default()
}

/// The item on lane `key` closest in time to the item at `from`.
pub fn nearest_on_lane(
    rv: &RunView,
    items: &[TraceItem],
    from: usize,
    key: &LaneKey,
) -> Option<usize> {
    let t = rv.events[items.get(from)?.event].ts_ns;
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| lane_key(rv, it.event) == *key)
        .min_by_key(|(_, it)| rv.events[it.event].ts_ns.abs_diff(t))
        .map(|(i, _)| i)
}

pub fn draw_lanes(
    f: &mut Frame,
    area: Rect,
    rv: &RunView,
    title: String,
    items: &[TraceItem],
    selected: usize,
) {
    let all = lanes(rv, items);
    let [top, bottom] = Layout::vertical([
        Constraint::Length(all.len() as u16 + 3),
        Constraint::Fill(1),
    ])
    .areas(area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BORDER));

    let Some(sel) = items.get(selected) else {
        f.render_widget(block.title(title), area);
        return;
    };
    let sel_rec = &rv.events[sel.event];
    let sel_key = lane_key(rv, sel.event);
    let label_w = all
        .iter()
        .map(|l| l.label.chars().count())
        .max()
        .unwrap_or(0)
        + 1;
    let inner = top.inner(Margin::new(1, 1));
    let axis_w = (inner.width as usize).saturating_sub(label_w + 1).max(1);
    let t0 = items.first().map_or(0, |it| rv.events[it.event].ts_ns);
    let t1 = items
        .last()
        .map_or(0, |it| rv.events[it.event].ts_ns)
        .max(t0 + 1);
    let column = |ts: u64| {
        ((ts.clamp(t0, t1) - t0) as f64 / (t1 - t0) as f64 * (axis_w - 1) as f64).round() as usize
    };

    let mut lines = vec![];
    for lane in &all {
        let mut cells: Vec<(char, Style)> = vec![('─', Style::new().fg(BORDER)); axis_w];
        // The container band: from started to exited, or to the end of the trace if it hasn't.
        if let LaneKey::Container(agent) = &lane.key {
            let when = |pick: fn(&Event) -> bool| {
                items
                    .iter()
                    .map(|it| &rv.events[it.event])
                    .find(|r| pick(&r.event) && r.event.on_behalf_of() == Some(agent.as_str()))
                    .map(|r| r.ts_ns)
            };
            let from = when(|e| matches!(e, Event::ContainerStart { .. }))
                .or_else(|| when(|e| matches!(e, Event::ContainerRun { .. })));
            if let Some(from) = from {
                let to = when(|e| matches!(e, Event::ContainerExit { .. })).unwrap_or(t1);
                for c in &mut cells[column(from)..=column(to).max(column(from))] {
                    *c = ('━', Style::new().fg(TEAL));
                }
            }
        }
        for it in items {
            let r = &rv.events[it.event];
            if lane_key(rv, it.event) == lane.key {
                cells[column(r.ts_ns)] = ('●', Style::new().fg(layer_color(&r.layer)));
            }
        }
        if sel_key == lane.key {
            cells[column(sel_rec.ts_ns)] = (
                '◆',
                Style::new().fg(TEXT).bg(SEL).add_modifier(Modifier::BOLD),
            );
        }
        let label_style = if sel_key == lane.key {
            Style::new().fg(TEXT)
        } else {
            Style::new().fg(DIM)
        };
        let mut spans = vec![Span::styled(
            format!("{:<label_w$} ", lane.label),
            label_style,
        )];
        spans.extend(
            cells
                .into_iter()
                .map(|(c, s)| Span::styled(c.to_string(), s)),
        );
        lines.push(Line::from(spans));
    }
    // Axis: start and end times, with the selected event's time under its marker.
    let mut axis = vec![' '; axis_w];
    let mut put = |at: usize, text: &str| {
        for (i, c) in text.chars().enumerate() {
            if at + i < axis.len() {
                axis[at + i] = c;
            }
        }
    };
    let start = run_time(t0);
    let end = run_time(t1);
    put(0, &start);
    put(axis_w.saturating_sub(end.len()), &end);
    // The selected time goes under its marker, kept clear of the start and end labels; it is
    // left out when the selection sits on (or right next to) either end.
    let sel_t = run_time(sel_rec.ts_ns);
    let lo = start.len() + 1;
    let hi = axis_w.saturating_sub(end.len() + 1 + sel_t.len());
    if lo <= hi {
        let at = column(sel_rec.ts_ns).clamp(lo, hi);
        if column(sel_rec.ts_ns) + 1 >= lo && column(sel_rec.ts_ns) <= hi + sel_t.len() {
            put(at, &sel_t);
        }
    }
    lines.push(Line::from(vec![
        Span::raw(" ".repeat(label_w + 1)),
        Span::styled(axis.into_iter().collect::<String>(), Style::new().fg(DIM)),
    ]));
    f.render_widget(Paragraph::new(lines).block(block.clone().title(title)), top);

    let inspector = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BORDER))
        .title(format!(
            " event {} · {} · ⏎ full detail ",
            sel_rec.id,
            sel_rec.event.kind()
        ));
    // Wrapped, so long raw lines aren't cut at the edge; ⏎ opens the full, scrollable detail.
    f.render_widget(
        Paragraph::new(detail_lines(sel_rec, false))
            .wrap(Wrap { trim: false })
            .block(inspector),
        bottom,
    );
}
