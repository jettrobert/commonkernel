//! The report screen: the pages a report program rendered, one selected and shown as
//! Markdown, with the marks the program declared bound to keys. The kernel knows nothing of
//! what the pages mean (see `crate::report`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState, Wrap};

use super::theme::*;
use crate::report::Rendered;

pub fn draw_report(
    f: &mut Frame,
    area: Rect,
    block: Block<'static>,
    r: &Rendered,
    table: &mut TableState,
    scroll: &mut u16,
    at: &str,
) {
    let [left, right] =
        Layout::horizontal([Constraint::Length(30), Constraint::Fill(1)]).areas(area);
    let rows = r.pages.iter().map(|p| {
        let indented = p.title.starts_with(' ');
        Row::new(vec![Cell::from(p.title.clone()).fg(if indented {
            DIM
        } else {
            TEXT
        })])
    });
    let t = Table::new(rows, [Constraint::Fill(1)])
        .block(block.clone().title(format!(" {} ", r.title)))
        .row_highlight_style(Style::new().bg(SEL));
    f.render_stateful_widget(t, left, table);

    let page = table.selected().and_then(|i| r.pages.get(i));
    let (title, lines) = match page {
        Some(p) => (format!(" {} ", p.name), super::markdown::render(&p.text)),
        None => (" (no pages) ".to_string(), vec![]),
    };
    // The marks on this page, as the footer of the pane: `c communicated · n check-on`.
    let keys: Vec<String> = page
        .map(|p| {
            r.marks_on(&p.name)
                .map(|m| format!("{} {}", m.key, m.name))
                .collect()
        })
        .unwrap_or_default();
    let hint = format!(
        " {}← → {at} ",
        if keys.is_empty() {
            String::new()
        } else {
            format!("{} · ", keys.join(" · "))
        }
    );
    let outer = block
        .title(title)
        .title_bottom(Line::from(Span::styled(hint, Style::new().fg(DIM))).right_aligned());
    let inner = outer.inner(right);
    f.render_widget(outer, right);
    let max = lines.len().saturating_sub(inner.height as usize) as u16;
    *scroll = (*scroll).min(max);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((*scroll, 0)),
        inner,
    );
}
