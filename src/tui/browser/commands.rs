use crate::tui::{App, InputFor, Right, View};
use anyhow::{Context, Result, bail, ensure};
use ratatui::crossterm::event::KeyCode;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub struct Command {
    scope: String,
    #[serde(default)]
    guard: String,
    #[serde(flatten)]
    op: Operation,
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Operation {
    Key {
        key: String,
    },
    Select {
        pane: String,
        row: String,
        #[serde(default)]
        open: bool,
    },
    Pane {
        name: String,
    },
    Back {
        depth: usize,
    },
    Text {
        text: String,
    },
    Option {
        index: usize,
    },
    Page {
        pane: String,
        delta: isize,
    },
}
impl App {
    pub(super) fn browser_guard(&self) -> String {
        if let Some(input) = &self.input {
            return match &input.purpose {
                InputFor::Reject { id } | InputFor::ApproveNote { id } => id.to_string(),
                InputFor::Ask { about, .. } => about.to_string(),
                InputFor::Note { run_id, to } => format!("note:{run_id}:{to}"),
                InputFor::ReportMark { project, mark } => format!("mark:{project}:{}", mark.name),
            };
        }
        match self.stack.last() {
            Some(View::Answer { item, .. }) => item.id.to_string(),
            Some(View::Cockpit {
                model,
                right: Right::Approvals,
                approvals,
                ..
            }) => approvals
                .selected()
                .and_then(|i| model.waiting.get(i))
                .map(|w| w.id.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
    pub fn browser_command(&mut self, value: Value) -> Result<()> {
        let command: Command = serde_json::from_value(value)?;
        let scope = self
            .stack
            .iter()
            .map(|v| super::crumb(self, v))
            .collect::<Vec<_>>()
            .join(" / ");
        ensure!(command.scope == scope, "View changed. Try again.");
        self.page = 20;
        match command.op {
            Operation::Key { key } => {
                // A poll can replace a held action in the selected slot. Never approve,
                // reject, or answer a different action just because its index matches.
                ensure!(
                    command.guard == self.browser_guard(),
                    "Selection changed. Review the current item."
                );
                let key = decode(&key)?;
                if key != KeyCode::Char('q') {
                    self.handle(key);
                }
            }
            Operation::Select { pane, row, open } => {
                ensure!(
                    self.input.is_none() && self.confirm.is_none(),
                    "Finish or cancel the current input."
                );
                let snapshot = self.browser_view();
                let table = if pane == "agents" {
                    &snapshot["agents"]
                } else if pane == "config" {
                    &snapshot["config"]
                } else {
                    &snapshot["table"]
                };
                let picked = table["rows"]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|r| r["id"].as_str() == Some(row.as_str())));
                let index = picked
                    .and_then(|r| r["index"].as_u64())
                    .map(|i| i as usize)
                    .or_else(|| match self.stack.last() {
                        // Lane markers can select an event beyond the table's current
                        // page. Resolve its recorded identity, never a client-supplied index.
                        Some(View::Trace { rv, items, .. }) => items.iter().position(|t| {
                            format!(
                                "{}:{}",
                                rv.events[t.event].id,
                                t.block.map(|n| n.to_string()).unwrap_or_default()
                            ) == row
                        }),
                        _ => None,
                    })
                    .context("Row changed or is outside the current page")?;
                self.browser_select(&pane, index)?;
                if open {
                    self.open();
                }
            }
            Operation::Pane { name } => {
                ensure!(
                    self.input.is_none() && self.confirm.is_none(),
                    "Finish or cancel the current input."
                );
                if let Some(View::Cockpit {
                    right,
                    feed,
                    deliverable,
                    ..
                }) = self.stack.last_mut()
                {
                    *right = match name.as_str() {
                        "Contributions" => Right::Contributions,
                        "Log" => Right::Log,
                        "Waiting" => Right::Approvals,
                        "Deliverable" => {
                            ensure!(deliverable.is_some(), "No deliverable recorded");
                            Right::Deliverable
                        }
                        _ => bail!("Unknown pane"),
                    };
                    *feed = true;
                } else {
                    bail!("Not a cockpit");
                }
            }
            Operation::Back { depth } => {
                ensure!(
                    self.input.is_none() && self.confirm.is_none(),
                    "Finish or cancel the current input."
                );
                ensure!(depth < self.stack.len(), "Invalid breadcrumb");
                while self.stack.len() > depth + 1 {
                    self.back();
                }
            }
            Operation::Text { text } => {
                ensure!(text.len() <= 32 * 1024, "Text is too long");
                ensure!(
                    command.guard == self.browser_guard(),
                    "Input changed. Try again."
                );
                if let Some(input) = self.input.as_mut() {
                    input.buffer = text;
                } else if let Some(View::Answer { text: current, .. }) = self.stack.last_mut() {
                    *current = text;
                } else {
                    bail!("No text input is open");
                }
            }
            Operation::Option { index } => {
                ensure!(
                    command.guard == self.browser_guard(),
                    "Item changed. Review it again."
                );
                if let Some(View::Answer {
                    options, option, ..
                }) = self.stack.last_mut()
                {
                    ensure!(index < options.len(), "Invalid option");
                    *option = Some(index);
                } else {
                    bail!("No answer page open");
                }
            }
            Operation::Page { pane, delta } => {
                ensure!(delta == 1 || delta == -1, "Invalid page");
                if let Some(View::Cockpit { feed, .. }) = self.stack.last_mut() {
                    *feed = pane != "agents";
                }
                self.move_by(delta * 200);
            }
        }
        self.sync_answer();
        Ok(())
    }
    fn browser_select(&mut self, pane: &str, index: usize) -> Result<()> {
        match self.stack.last_mut().expect("view exists") {
            View::Cockpit {
                feed,
                right,
                agents,
                contributions,
                log,
                approvals,
                ..
            } => {
                *feed = pane != "agents";
                if !*feed {
                    agents.select(Some(index));
                } else {
                    match right {
                        Right::Contributions => contributions.select(Some(index)),
                        Right::Log => log.select(Some(index)),
                        Right::Approvals => approvals.select(Some(index)),
                        Right::Deliverable => bail!("No selectable deliverable row"),
                    }
                }
            }
            View::Actors {
                config_open: true,
                config_table,
                ..
            } if pane == "config" => config_table.select(Some(index)),
            View::Projects { table }
            | View::Swarms { table, .. }
            | View::Runs { table, .. }
            | View::Actors { table, .. }
            | View::Agent { table, .. }
            | View::Trace { table, .. }
            | View::Friction { table, .. }
            | View::Evidence { table, .. }
            | View::Surfaces { table, .. } => table.select(Some(index)),
            View::Report { table, scroll, .. } => {
                table.select(Some(index));
                *scroll = 0;
            }
            _ => bail!("No selectable row"),
        }
        Ok(())
    }
}
fn decode(key: &str) -> Result<KeyCode> {
    Ok(match key {
        "Enter" => KeyCode::Enter,
        "Escape" => KeyCode::Esc,
        "Tab" => KeyCode::Tab,
        "ArrowUp" => KeyCode::Up,
        "ArrowDown" => KeyCode::Down,
        "ArrowLeft" => KeyCode::Left,
        "ArrowRight" => KeyCode::Right,
        "PageUp" => KeyCode::PageUp,
        "PageDown" => KeyCode::PageDown,
        "Home" => KeyCode::Home,
        "End" => KeyCode::End,
        "Backspace" => KeyCode::Backspace,
        other => {
            let mut cs = other.chars();
            let c = cs.next().ok_or_else(|| anyhow::anyhow!("Empty key"))?;
            ensure!(cs.next().is_none(), "Unknown key");
            KeyCode::Char(c)
        }
    })
}
