//! Semantic browser adapter. It reads the same App stack as Ratatui, never a rendered
//! character buffer. Commands go back through App's existing navigation/action handlers.
mod commands;
#[cfg(test)]
mod tests;
mod views;

use super::{App, View, theme};
use ratatui::style::{Color, Modifier};
use ratatui::text::Line;
use serde_json::{Value, json};

fn tone(color: Option<Color>) -> &'static str {
    match color {
        Some(theme::AMBER) => "amber",
        Some(theme::RED) => "red",
        Some(theme::GREEN) => "green",
        Some(theme::TEAL) => "teal",
        Some(theme::PURPLE | theme::THINK) => "purple",
        Some(theme::BLUE) => "blue",
        Some(theme::DIM | theme::BORDER) => "muted",
        _ => "ink",
    }
}
fn lines(lines: &[Line<'_>]) -> Value {
    json!(
        lines
            .iter()
            .map(|line| line
                .spans
                .iter()
                .map(|s| json!({
                    "text":s.content, "tone":tone(s.style.fg),
                    "bold":s.style.add_modifier.contains(Modifier::BOLD),
                    "italic":s.style.add_modifier.contains(Modifier::ITALIC)
                }))
                .collect::<Vec<_>>())
            .collect::<Vec<_>>()
    )
}
fn cell(text: impl ToString) -> Value {
    json!({"text":text.to_string()})
}
fn colored(text: impl ToString, tone: &str) -> Value {
    json!({"text":text.to_string(),"tone":tone})
}
fn row(id: impl ToString, cells: Vec<Value>) -> Value {
    json!({"id":id.to_string(),"cells":cells})
}
fn table(
    name: &str,
    headers: &[&str],
    rows: Vec<Value>,
    selected: Option<usize>,
    numeric: &[usize],
) -> Value {
    paged(name, headers, rows.len(), selected, numeric, |i| {
        rows[i].clone()
    })
}
// A long trace builds JSON only for its visible page, not every recorded syscall.
fn paged(
    name: &str,
    headers: &[&str],
    total: usize,
    selected: Option<usize>,
    numeric: &[usize],
    make: impl Fn(usize) -> Value,
) -> Value {
    let selected = selected.filter(|s| *s < total);
    let start = selected.unwrap_or(0) / 200 * 200;
    let selected_id = selected.map(|i| make(i)["id"].clone());
    let rows: Vec<_> = (start..(start + 200).min(total))
        .map(|i| {
            let mut r = make(i);
            r["index"] = json!(i);
            r
        })
        .collect();
    json!({"pane":name,"headers":headers,"rows":rows,"selected":selected_id,"numeric":numeric,"total":total,"start":start})
}
fn crumb(app: &App, view: &View) -> String {
    match view {
        View::Projects { .. } => "Projects".into(),
        View::Swarms { project, .. } => app.projects[*project].name.clone(),
        View::Runs { project, swarm, .. } => app.projects[*project].swarms[*swarm].name.clone(),
        View::Cockpit { .. } => "Cockpit".into(),
        View::Actors { rv, .. } => rv.run_id.clone(),
        View::Agent { rv, actor, .. } => rv.actors[*actor].name.clone(),
        View::Trace {
            rv, actor, turn, ..
        } => turn
            .map(|t| format!("Turn #{}", rv.actors[*actor].turns[t].n))
            .unwrap_or_else(|| "Whole timeline".into()),
        View::Detail { record, .. } => format!("Event {} · {}", record.id, record.event.kind()),
        View::Text { crumb, .. } => crumb.clone(),
        View::Friction { .. } => "Friction".into(),
        View::Evidence { .. } => "Evidence".into(),
        View::Surfaces { .. } => "Surfaces".into(),
        View::Answer { item, .. } => format!("Answer {}", item.id),
        View::Report { name, at, .. } => format!("{name} · {at}"),
    }
}
impl App {
    pub fn browser_sync(&mut self) {
        self.sync_answer();
    }
    pub fn browser_raw(&self) -> Option<Vec<u8>> {
        match self.stack.last()? {
            View::Detail { record, .. } => Some(record.raw.clone()),
            _ => None,
        }
    }
    pub fn browser_view(&self) -> Value {
        let crumbs: Vec<_> = self
            .stack
            .iter()
            .enumerate()
            .map(|(i, v)| json!({"label":crumb(self,v),"depth":i}))
            .collect();
        let scope = crumbs
            .iter()
            .map(|c| c["label"].as_str().unwrap_or_default())
            .collect::<Vec<_>>()
            .join(" / ");
        let mut view = views::view(self);
        view["scope"] = json!(scope);
        view["breadcrumbs"] = json!(crumbs);
        view["source"] = json!(
            std::path::Path::new(&self.source)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        );
        view["notice"] = json!(self.error.as_ref().or(self.notice.as_ref()));
        view["wrap"] = json!(self.wrap);
        view["guard"] = json!(self.browser_guard());
        view["input"] = self
            .input
            .as_ref()
            .map(|i| json!({"prompt":i.prompt,"text":i.buffer}))
            .unwrap_or(Value::Null);
        view["confirm"] = match &self.confirm {
            Some(super::Confirm::Stop { agent, .. }) => json!({"agent":agent}),
            Some(super::Confirm::StopAndQuit { .. }) => json!({"agent":null}),
            None => Value::Null,
        };
        view
    }
}
