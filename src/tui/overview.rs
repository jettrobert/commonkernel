//! The three levels above a single run: projects, a project's swarms, a swarm's runs. Every
//! number comes from `catalog` (computed from recorded events); `—` where nothing was recorded.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState, Wrap};

use super::format::{ABSENT, usd};
use super::theme::*;
use crate::catalog::{Column, ProjectFacts, RunFacts, SwarmFacts};

/// At most this many result columns, so the tables still fit; the rest show per run.
const MAX_RESULT_COLUMNS: usize = 3;
const RESULT_WIDTH: u16 = 11;

fn right(text: String) -> Cell<'static> {
    Cell::from(Line::from(text).right_aligned())
}

/// `2026-10-23 17:34` (UTC).
fn when(wall_ns: i64) -> String {
    let t = super::utc(wall_ns);
    format!("{} {}", &t[..10], &t[11..16])
}

/// `10-23 17:34` (UTC), for narrow columns.
fn when_short(wall_ns: i64) -> String {
    when(wall_ns)[5..].to_string()
}

fn agents(r: &RunFacts) -> String {
    r.agents.map_or(ABSENT.into(), |n| n.to_string())
}

/// A result value for a narrow column: sums signed (money, points), means plain.
fn metric(v: Option<f64>, c: &Column) -> String {
    match v {
        None => ABSENT.into(),
        Some(v) if c.aggregate == "sum" => format!("{v:+.2}"),
        Some(v) => format!("{v:.3}"),
    }
}

fn result_columns(columns: &[Column]) -> &[Column] {
    &columns[..columns.len().min(MAX_RESULT_COLUMNS)]
}

fn done(r: &RunFacts) -> String {
    r.done.map_or(ABSENT.into(), |(d, n)| format!("{d}/{n}"))
}

fn failed(r: &RunFacts) -> Cell<'static> {
    if r.failed.is_empty() {
        Cell::from("0").fg(DIM)
    } else {
        Cell::from(r.failed.iter().cloned().collect::<Vec<_>>().join(" ")).fg(RED)
    }
}

pub fn draw_projects(
    f: &mut Frame,
    area: Rect,
    block: Block<'static>,
    projects: &[ProjectFacts],
    table: &mut TableState,
) {
    let rows = projects.iter().map(|p| {
        let runs: Vec<&RunFacts> = p.runs().collect();
        let spent: Vec<i128> = runs.iter().filter_map(|r| r.spend_pusd).collect();
        Row::new(vec![
            Cell::from(p.name.clone()),
            right(p.swarms.len().to_string()),
            right(runs.len().to_string()),
            right(usd((!spent.is_empty()).then(|| spent.iter().sum()))),
            Cell::from(
                runs.iter()
                    .map(|r| r.summary.started_wall_ns)
                    .max()
                    .map_or(ABSENT.into(), when),
            )
            .fg(DIM),
        ])
        .fg(TEXT)
    });
    let t = Table::new(
        rows,
        [
            Constraint::Fill(1),
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Length(10),
            Constraint::Length(18),
        ],
    )
    .header(Row::new(["project", "swarms", "runs", "spent", "last run (UTC)"]).fg(DIM))
    .block(block.title(" projects "))
    .row_highlight_style(Style::new().bg(SEL));
    f.render_stateful_widget(t, area, table);
}

/// One project's swarms side by side. Per run, averaged over the swarm's runs: spend, search
/// credits, and the results its workloads declare as columns. From the latest run: items done
/// and failed agents.
pub fn draw_swarms(
    f: &mut Frame,
    area: Rect,
    block: Block<'static>,
    project: &ProjectFacts,
    table: &mut TableState,
) {
    let rows = project.swarms.iter().map(|s| {
        let last = s.runs.first();
        let mut cells = vec![
            Cell::from(s.name.clone()),
            Cell::from(
                last.and_then(|r| r.method.clone())
                    .unwrap_or_else(|| ABSENT.into()),
            ),
            right(last.map_or(ABSENT.into(), agents)),
            right(s.runs.len().to_string()),
            right(usd(s.spend_per_run())),
            right(
                s.credits_per_run()
                    .filter(|c| *c > 0.0)
                    .map_or(ABSENT.into(), |c| format!("{c:.0}")),
            ),
            right(last.map_or(ABSENT.into(), done)),
            last.map_or(Cell::from(ABSENT).fg(DIM), failed),
        ];
        for c in result_columns(&project.columns) {
            cells.push(right(metric(s.metric(&c.name), c)));
        }
        Row::new(cells).fg(if s.runs.is_empty() { DIM } else { TEXT })
    });
    let mut widths = vec![
        Constraint::Fill(1),
        Constraint::Length(10),
        Constraint::Length(6),
        Constraint::Length(4),
        Constraint::Length(9),
        Constraint::Length(7),
        Constraint::Length(5),
        Constraint::Length(8),
    ];
    let mut header: Vec<String> = [
        "swarm", "method", "agents", "runs", "$/run", "credits", "done", "failed",
    ]
    .map(String::from)
    .to_vec();
    for c in result_columns(&project.columns) {
        widths.push(Constraint::Length(RESULT_WIDTH));
        header.push(c.label.clone());
    }
    let t = Table::new(rows, widths)
        .header(Row::new(header).fg(DIM))
        .block(block.title(format!(" {} › swarms ", project.name)))
        .row_highlight_style(Style::new().bg(SEL));
    f.render_stateful_widget(t, area, table);
}

/// One swarm's runs, under the recipe it runs with (its configuration).
pub fn draw_runs(
    f: &mut Frame,
    area: Rect,
    block: Block<'static>,
    swarm: &SwarmFacts,
    columns: &[Column],
    table: &mut TableState,
) {
    let block = block.title(format!(" {} › runs ", swarm.name));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let recipe = match &swarm.recipe {
        Some(r) => Line::from(vec![
            Span::styled("recipe  ", Style::new().fg(DIM)),
            Span::styled(r.run_args.join(" "), Style::new().fg(TEXT)),
            Span::styled(format!("  ({})", r.path().display()), Style::new().fg(DIM)),
        ]),
        None => Line::from(Span::styled(
            "no saved recipe: these runs were filed under this name (imported or run by hand)",
            Style::new().fg(DIM),
        )),
    };
    let [head, _, body] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Fill(1),
    ])
    .areas(inner);
    f.render_widget(Paragraph::new(recipe).wrap(Wrap { trim: false }), head);

    let rows = swarm.runs.iter().map(|r| {
        let mut cells = vec![
            Cell::from(r.label.clone()),
            // The id too: it's what the CLI takes (actions, close, kill, say).
            Cell::from(r.summary.run_id.clone()).fg(DIM),
            Cell::from(when_short(r.summary.started_wall_ns)).fg(DIM),
            right(agents(r)),
            right(usd(r.spend_pusd)),
            right(if r.search_credits > 0.0 {
                format!("{:.0}", r.search_credits)
            } else {
                ABSENT.into()
            }),
            right(done(r)),
            failed(r),
            right(if r.results > 0 {
                r.results.to_string()
            } else {
                ABSENT.into()
            }),
        ];
        for c in result_columns(columns) {
            cells.push(right(metric(r.metrics.get(&c.name).copied(), c)));
        }
        Row::new(cells).fg(TEXT)
    });
    let mut widths = vec![
        Constraint::Min(17),
        Constraint::Length(21),
        Constraint::Length(11),
        Constraint::Length(6),
        Constraint::Length(9),
        Constraint::Length(7),
        Constraint::Length(5),
        Constraint::Fill(1),
        Constraint::Length(7),
    ];
    let mut header: Vec<String> = [
        "run", "id", "UTC", "agents", "spent", "credits", "done", "failed", "results",
    ]
    .map(String::from)
    .to_vec();
    for c in result_columns(columns) {
        widths.push(Constraint::Length(RESULT_WIDTH));
        header.push(c.label.clone());
    }
    let t = Table::new(rows, widths)
        .header(Row::new(header).fg(DIM))
        .row_highlight_style(Style::new().bg(SEL));
    f.render_stateful_widget(t, body, table);
}
