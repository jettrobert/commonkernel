//! The terminal UI: a stack of views over the event log.
//!
//! Projects → Swarms → Runs → Actors → Agent (timeline, turns) → Trace → event → raw bytes.
//! Enter pushes a more detailed view onto the stack;
//! Esc pops it. Each view keeps its own selection, so popping back lands exactly where you
//! left. `m` toggles mechanics in traces; the setting is shared by every trace you open.

pub mod browser;
mod cockpit;
mod config;
mod draw;
mod format;
mod knowledge;
mod lanes;
mod markdown;
mod output;
mod overview;
mod rebuild;
mod report;
mod talk;
mod theme;
mod trace;
mod write;

use std::rc::Rc;

use anyhow::Result;
use ratatui::crossterm::event::{self, Event as TermEvent, KeyCode, KeyEventKind, MouseEventKind};
use ratatui::text::Line;
use ratatui::widgets::TableState;

use crate::catalog::{self, ProjectFacts, Recipe};
use crate::friction::{self, Finding};
use crate::log::{LogReader, Record};
use crate::model::{ActorKind, RunView, TraceItem};

pub use draw::draw;
pub use format::utc;

/// One level of the drill-down.
pub enum View {
    /// A run as it happens (refreshing while live): agents and sub-swarms, contributions,
    /// spend, progress, and the kill switch.
    Cockpit {
        run_id: String,
        rv: Rc<RunView>,
        model: Box<crate::cockpit::Cockpit>,
        /// Which pane ↑↓ and Enter act on: the agents (false) or the right-hand pane (true).
        feed: bool,
        /// What the right-hand pane shows.
        right: Right,
        /// Log groups shown (in `cockpit::GROUPS` order).
        filters: [bool; 4],
        agents: TableState,
        contributions: TableState,
        log: TableState,
        /// Which waiting write is selected in the approvals pane.
        approvals: TableState,
        /// The deliverable as it stands, rendered (None: the run declared none).
        deliverable: Option<(String, Vec<Line<'static>>)>,
        deliverable_scroll: usize,
        refreshed: std::time::Instant,
        /// How long to wait between refreshes: about a second, or twice what the last one
        /// took, so a big run doesn't keep a reader busy without pause.
        wait: std::time::Duration,
        /// A refresh being built in the background (a big run takes seconds to read and
        /// rebuild; the screen stays responsive meanwhile and swaps the result in).
        pending: Option<std::sync::mpsc::Receiver<Refresh>>,
    },
    /// Every project, most recently active first.
    Projects { table: TableState },
    /// One project's swarms, side by side: the place to compare coordination methods.
    Swarms { project: usize, table: TableState },
    /// One swarm's runs, newest first, under its saved recipe.
    Runs {
        project: usize,
        swarm: usize,
        table: TableState,
    },
    /// One run: its configuration (one line, or expanded with `c`), then a row per agent and
    /// the shared infrastructure rows.
    Actors {
        rv: Rc<RunView>,
        table: TableState,
        /// The config section is expanded; ↑↓ and Enter act on its settings.
        config_open: bool,
        config_table: TableState,
    },
    /// One agent: row 0 is its whole timeline, then one row per turn.
    Agent {
        rv: Rc<RunView>,
        actor: usize,
        table: TableState,
    },
    /// An actor's events: its whole timeline (`turn: None`) or one turn's slice.
    Trace {
        rv: Rc<RunView>,
        actor: usize,
        /// Index into the actor's `turns`.
        turn: Option<usize>,
        items: Vec<TraceItem>,
        table: TableState,
    },
    /// One event: its columns, payload and raw bytes.
    Detail {
        record: Box<Record>,
        hex: bool,
        /// Sections that need the rest of the run (context diff, follow the file, credential
        /// uses), shown above the event's own fields. Kept when `x` rebuilds the rest.
        context: Vec<Line<'static>>,
        lines: Vec<Line<'static>>,
        scroll: usize,
        /// Columns scrolled right, when wrapping is off.
        hscroll: usize,
        wrapped: Wrapped,
    },
    /// The run's friction report: one row per finding.
    Friction {
        rv: Rc<RunView>,
        findings: Vec<Finding>,
        table: TableState,
    },
    /// A report a package rendered over the project's facts (`d`): its pages, one shown;
    /// the marks it declares are bound to keys (see `crate::report`).
    Report {
        project: String,
        name: String,
        /// The package and declaration it was found in: a refresh or a day change re-runs
        /// the same program (the installed set may differ from what opened it).
        package: Box<crate::package::Package>,
        spec: crate::package::ReportSpec,
        at: chrono::NaiveDate,
        rendered: crate::report::Rendered,
        table: TableState,
        scroll: u16,
        refreshed: std::time::Instant,
    },
    /// Every surface operation of the run, in time order (`s` from the actors list).
    Surfaces {
        rv: Rc<RunView>,
        ops: Vec<usize>,
        table: TableState,
    },
    /// The events behind one finding, in time order.
    Evidence {
        rv: Rc<RunView>,
        title: String,
        events: Vec<usize>,
        table: TableState,
    },
    /// A block of text to read whole: an assembled content block (thinking, answer, tool
    /// input) with the frames it was built from.
    /// One thing waiting for you, to answer in place: a question (its context, the board
    /// entries it points at, its options) or a write (its reason and arguments). ↑↓ picks an
    /// option, typing adds your own words, Enter sends.
    Answer {
        run_id: String,
        item: crate::cockpit::WaitingWrite,
        /// The board entries the question points at, as the run stands: (key, text).
        refs: Vec<(String, String)>,
        /// id → name, from the run's own reads (`cockpit::names`).
        names: std::collections::HashMap<String, String>,
        /// The options shown (a question's own; a write's are approve / reject).
        options: Vec<String>,
        option: Option<usize>,
        text: String,
        scroll: usize,
        /// Which of the waiting items this is, and how many there are (Tab: the next one).
        index: usize,
        total: usize,
        /// The option the page last scrolled to show: it follows a change of selection, not
        /// every redraw (otherwise the wheel could never reach the top of a long case).
        followed: Option<usize>,
    },
    Text {
        /// Breadcrumb segment.
        crumb: String,
        /// Header facts.
        facts: String,
        lines: Vec<Line<'static>>,
        scroll: usize,
        hscroll: usize,
        wrapped: Wrapped,
    },
}

/// The lines of a detail or text view as drawn: wrapped to the width once, and again only when
/// the width, the wrap setting or the lines change, so scrolling draws just what's on screen
/// instead of re-wrapping the whole event on every key.
#[derive(Default)]
pub struct Wrapped {
    /// (width, wrapping on, the lines to draw).
    pub cache: Option<(u16, bool, Vec<Line<'static>>)>,
}

pub struct App {
    /// Shown in the header: where the log came from (a file path today).
    pub source: String,
    log: Box<dyn LogReader>,
    /// Projects › swarms › runs, with their numbers (see `catalog`).
    pub projects: Vec<ProjectFacts>,
    /// Saved swarms, kept to rebuild `projects` as new runs appear.
    recipes: Vec<Recipe>,
    /// Projects created before any swarm (`commonkernel project add`).
    declared: Vec<String>,
    /// When `projects` was last rebuilt.
    catalog_at: std::time::Instant,
    /// Never empty; the bottom is always `Projects`.
    stack: Vec<View>,
    /// Traces show mechanics (syscalls, network, proxy plumbing) as well as agent-level events.
    mechanics: bool,
    /// Traces are drawn as process lanes on a time axis with an inspector, instead of a list.
    lanes: bool,
    /// Detail and text views wrap long lines (on) or scroll sideways (off). Nothing is clipped
    /// either way.
    wrap: bool,
    /// Rows per page, updated by `draw` from the body height.
    page: usize,
    /// Last error from loading, shown in the footer.
    error: Option<String>,
    /// A question waiting for y/n (the kill switch, quitting while this process's run is live).
    pub confirm: Option<Confirm>,
    /// Text being typed in the footer (a reason, a note), if any.
    pub input: Option<Input>,
    /// The run this process started (`commonkernel run` with the cockpit), and whether it's
    /// over: quitting while it's live asks to stop it first, so no containers are left behind.
    pub own_run: Option<(String, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
    /// Shown in the footer after an action (e.g. who was stopped).
    pub notice: Option<String>,
    /// Why this process's run failed, once it has (shown in the cockpit instead of only in
    /// the run's .out file).
    pub own_run_error: Option<std::sync::Arc<std::sync::Mutex<Option<String>>>>,
}

/// What the cockpit's right-hand pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Right {
    Contributions,
    Log,
    Deliverable,
    /// Writes to outside services waiting for you: approve, reject with a reason, or send
    /// the agent a note (`x` in the cockpit).
    Approvals,
}

/// What an answer page takes from the cockpit beneath it: the run, what waits, id → name.
type CockpitBelow = (
    Rc<RunView>,
    Vec<crate::cockpit::WaitingWrite>,
    std::collections::HashMap<String, String>,
);

/// A line of text being typed in the footer, and what it's for.
pub struct Input {
    pub prompt: String,
    pub buffer: String,
    pub purpose: InputFor,
}

pub enum InputFor {
    /// Reject this action with the typed reason.
    Reject { id: i64 },
    /// Approve this action with the typed note.
    ApproveNote { id: i64 },
    /// A note to this agent of this run (`all` for everyone).
    Note { run_id: String, to: String },
    /// A question to the agent about one of its waiting actions (`?` on the answer page).
    Ask {
        run_id: String,
        to: String,
        about: i64,
    },
    /// A report's mark (a key on a surface only the person writes): written as you, and with
    /// `tell`, the live coordinator is messaged.
    ReportMark {
        project: String,
        mark: crate::report::Mark,
    },
}

/// One line of the connections report, coloured: headings bold, gaps amber.
fn connection_line(l: String) -> Line<'static> {
    use ratatui::style::{Modifier, Style};
    let style = if l.starts_with(|c: char| c.is_ascii_uppercase()) {
        Style::new().fg(theme::TEXT).add_modifier(Modifier::BOLD)
    } else if l.contains("never granted") || l.starts_with("    @") || l.ends_with("(no key)") {
        Style::new().fg(theme::AMBER)
    } else {
        Style::new().fg(theme::TEXT)
    };
    Line::from(ratatui::text::Span::styled(l, style))
}

/// A cockpit refresh built in the background.
pub struct Refresh {
    rv: RunView,
    model: crate::cockpit::Cockpit,
    /// (name, Markdown), rendered on the screen's thread.
    deliverable: Option<(String, String)>,
    /// How long reading and rebuilding took.
    took: std::time::Duration,
}

/// What's selected in the cockpit, by identity: the agent's name, and the recorded event behind
/// the selected contribution and log entry. Kept across a refresh.
struct Anchors {
    agent: Option<String>,
    contribution: Option<i64>,
    log: Option<i64>,
}

impl Anchors {
    fn take(
        m: &crate::cockpit::Cockpit,
        rv: &RunView,
        filters: &[bool; 4],
        agents: &TableState,
        contributions: &TableState,
        log: &TableState,
    ) -> Anchors {
        let id = |event: usize| rv.events.get(event).map(|r| r.id);
        Anchors {
            agent: agents
                .selected()
                .and_then(|i| m.agents.get(i))
                .map(|a| a.name.clone()),
            contribution: contributions
                .selected()
                .and_then(|i| m.contributions.get(i))
                .and_then(|c| id(c.event)),
            log: log
                .selected()
                .and_then(|i| cockpit::shown_log(m, filters).nth(i))
                .and_then(|e| id(e.event)),
        }
    }

    fn restore(
        self,
        m: &crate::cockpit::Cockpit,
        rv: &RunView,
        filters: &[bool; 4],
        agents: &mut TableState,
        contributions: &mut TableState,
        log: &mut TableState,
    ) {
        let id = |event: usize| rv.events.get(event).map(|r| r.id);
        if let Some(name) = self.agent
            && let Some(i) = m.agents.iter().position(|a| a.name == name)
        {
            agents.select(Some(i));
        }
        if let Some(want) = self.contribution
            && let Some(i) = m
                .contributions
                .iter()
                .position(|c| id(c.event) == Some(want))
        {
            contributions.select(Some(i));
        }
        if let Some(want) = self.log
            && let Some(i) = cockpit::shown_log(m, filters).position(|e| id(e.event) == Some(want))
        {
            log.select(Some(i));
        }
    }
}

/// A question waiting in the footer.
pub enum Confirm {
    /// The stop menu (`X` in the cockpit): `a` stops `agent` (the selected one, if any) and its
    /// sub-agents, `r` the whole run, `c` closes the run (the coordinator is told to finish and
    /// end; nothing is stopped), any other key cancels. Deliberate keys, none of them a
    /// navigation key, because a stopped agent can't be resumed.
    Stop {
        run_id: String,
        agent: Option<String>,
    },
    /// Stop this process's live run, then quit (y/n).
    StopAndQuit { run_id: String },
}

impl App {
    /// A log on its own: its runs grouped by how they were filed.
    pub fn new(source: impl Into<String>, log: Box<dyn LogReader>) -> Result<Self> {
        Self::with_recipes(source, log, &[], &[])
    }

    /// The home log, with the saved swarms (shown even before their first run).
    pub fn with_recipes(
        source: impl Into<String>,
        log: Box<dyn LogReader>,
        recipes: &[Recipe],
        declared: &[String],
    ) -> Result<Self> {
        let projects = catalog::overview(log.as_ref(), recipes, declared)?;
        Ok(Self {
            source: source.into(),
            log,
            recipes: recipes.to_vec(),
            declared: declared.to_vec(),
            catalog_at: std::time::Instant::now(),
            projects,
            stack: vec![View::Projects {
                table: TableState::new().with_selected(0),
            }],
            mechanics: false,
            lanes: false,
            wrap: true,
            page: 10,
            error: None,
            confirm: None,
            input: None,
            own_run: None,
            notice: None,
            own_run_error: None,
        })
    }

    /// Handle one key. Returns false when the app should quit.
    /// Open the cockpit on a run (it may not have recorded anything yet).
    pub fn open_cockpit(&mut self, run_id: &str) {
        let rv = Rc::new(RunView::build(
            run_id,
            self.log.events_lean(run_id).unwrap_or_default(),
        ));
        let model = crate::cockpit::build(&rv);
        let deliverable = self.deliverable_lines(&rv);
        // A finished run with a deliverable opens on it: it's what the run was for.
        let right = if model.ended_wall_ns.is_some() && deliverable.is_some() {
            Right::Deliverable
        } else {
            Right::Contributions
        };
        self.stack.push(View::Cockpit {
            run_id: run_id.into(),
            model: Box::new(model),
            rv,
            feed: right == Right::Deliverable,
            right,
            // By default: agents, and money & problems (deliverable writes always show).
            filters: [true, false, false, true],
            agents: TableState::new().with_selected(0),
            contributions: TableState::new().with_selected(0),
            log: TableState::new().with_selected(0),
            approvals: TableState::new().with_selected(0),
            deliverable,
            deliverable_scroll: 0,
            refreshed: std::time::Instant::now(),
            wait: std::time::Duration::from_millis(900),
            pending: None,
        });
    }

    fn deliverable_lines(&self, rv: &RunView) -> Option<(String, Vec<Line<'static>>)> {
        crate::cockpit::deliverable_text(rv, self.log.as_ref())
            .map(|(name, md)| (name, markdown::render(&md)))
    }

    /// Called between keys: refresh a live cockpit about once a second.
    pub fn tick(&mut self) {
        // A report follows the board and the log while it's open (its program is re-run).
        if let Some(View::Report { refreshed, .. }) = self.stack.last()
            && refreshed.elapsed() > std::time::Duration::from_secs(30)
        {
            self.refresh_report();
            return;
        }
        // On the projects list, keep it current (new runs appear as they're recorded).
        if matches!(self.stack.last(), Some(View::Projects { .. }))
            && self.catalog_at.elapsed() > std::time::Duration::from_secs(2)
        {
            self.refresh_catalog();
            return;
        }
        let process_done = self
            .own_run
            .as_ref()
            .is_some_and(|(_, done)| done.load(std::sync::atomic::Ordering::SeqCst));
        let log = self.log.as_ref();
        let source = std::path::PathBuf::from(&self.source);
        // The cockpit on top, or the one beneath an answer page: the page shows the item's
        // thread and latest form live from it, so it keeps refreshing while the page is open.
        let at = match self.stack.last() {
            Some(View::Cockpit { .. }) => Some(self.stack.len() - 1),
            Some(View::Answer { .. }) => self
                .stack
                .iter()
                .rposition(|v| matches!(v, View::Cockpit { .. })),
            _ => None,
        };
        let Some(View::Cockpit {
            run_id,
            rv,
            model,
            refreshed,
            right,
            feed,
            deliverable,
            filters,
            agents,
            contributions,
            log: log_table,
            pending,
            wait,
            ..
        }) = at.and_then(|i| self.stack.get_mut(i))
        else {
            return;
        };
        // A refresh finished in the background: swap it in, keeping the selection on the same
        // entries (new ones arrive at the top, which would otherwise move what's selected).
        if let Some(rx) = pending {
            match rx.try_recv() {
                Ok(fresh) => {
                    let anchors =
                        Anchors::take(model, rv, filters, agents, contributions, log_table);
                    *rv = Rc::new(fresh.rv);
                    **model = fresh.model;
                    *deliverable = fresh
                        .deliverable
                        .map(|(name, md)| (name, markdown::render(&md)));
                    anchors.restore(model, rv, filters, agents, contributions, log_table);
                    *pending = None;
                    *refreshed = std::time::Instant::now();
                    *wait = fresh
                        .took
                        .saturating_mul(2)
                        .max(std::time::Duration::from_millis(900));
                    if model.ended_wall_ns.is_some() && deliverable.is_some() {
                        *right = Right::Deliverable;
                        *feed = true;
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => *pending = None,
            }
        }
        if model.ended_wall_ns.is_some() || pending.is_some() || refreshed.elapsed() < *wait {
            return;
        }
        if source.is_file() {
            // Read and rebuild on another thread, with its own connection to the log.
            let (tx, rx) = std::sync::mpsc::channel();
            let run = run_id.clone();
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                let Ok(log) = crate::log::SqliteLog::open_existing(&source) else {
                    return;
                };
                let Ok(events) = log.events_lean(&run) else {
                    return;
                };
                let rv = RunView::build(&run, events);
                let model = crate::cockpit::build(&rv);
                let deliverable = crate::cockpit::deliverable_text(&rv, &log);
                let _ = tx.send(Refresh {
                    rv,
                    model,
                    deliverable,
                    took: started.elapsed(),
                });
            });
            *pending = Some(rx);
            return;
        }
        // A log that isn't a file (tests, an in-memory log): refresh here.
        if let Ok(events) = log.events_lean(run_id) {
            let anchors = Anchors::take(model, rv, filters, agents, contributions, log_table);
            *rv = Rc::new(RunView::build(run_id, events));
            **model = crate::cockpit::build(rv);
            *deliverable = crate::cockpit::deliverable_text(rv, log)
                .map(|(name, md)| (name, markdown::render(&md)));
            anchors.restore(model, rv, filters, agents, contributions, log_table);
            if model.ended_wall_ns.is_some() && deliverable.is_some() {
                *right = Right::Deliverable;
                *feed = true;
            }
        }
        *refreshed = std::time::Instant::now();
        if process_done && model.ended_wall_ns.is_none() {
            let why = self
                .own_run_error
                .as_ref()
                .and_then(|e| e.lock().unwrap().clone());
            match why {
                Some(e) => self.error = Some(format!("the run failed: {e}")),
                None => {
                    self.notice = Some(
                        "the run process has finished without recording an end (see its .out file)"
                            .into(),
                    )
                }
            }
        }
    }

    /// A key while text is being typed in the footer.
    fn typed(&mut self, code: KeyCode) {
        let Some(input) = self.input.as_mut() else {
            return;
        };
        match code {
            KeyCode::Esc => {
                self.input = None;
                self.notice = Some("cancelled".into());
            }
            KeyCode::Backspace => {
                input.buffer.pop();
            }
            KeyCode::Char(c) => input.buffer.push(c),
            KeyCode::Enter => {
                let Input {
                    buffer, purpose, ..
                } = self.input.take().expect("checked above");
                let text = buffer.trim().to_string();
                let db = std::path::PathBuf::from(&self.source);
                let done = match purpose {
                    InputFor::Reject { id: _ } if text.is_empty() => Err(anyhow::anyhow!(
                        "a rejection needs a reason (the agent reads it)"
                    )),
                    InputFor::Reject { id } => crate::service::decide(&db, id, false, &text)
                        .map(|_| format!("rejected {id}: {text}")),
                    InputFor::ApproveNote { id } => crate::service::decide(&db, id, true, &text)
                        .map(|_| format!("approved {id}")),
                    InputFor::Note { run_id, to } if text.is_empty() => Err(anyhow::anyhow!(
                        "nothing typed; no note sent to {to} in {run_id}"
                    )),
                    InputFor::Note { run_id, to } => crate::message::say(&db, &run_id, &to, &text)
                        .map(|_| format!("note sent to {to}; it reaches them at their next step")),
                    InputFor::Ask { to, .. } if text.is_empty() => {
                        Err(anyhow::anyhow!("nothing typed; no question sent to {to}"))
                    }
                    InputFor::Ask { run_id, to, about } => {
                        crate::message::say_about(&db, &run_id, &to, &text, Some(about)).map(|_| {
                            format!(
                                "asked {to} about {about}; its answer appears here when it replies"
                            )
                        })
                    }
                    InputFor::ReportMark { project, mark } => {
                        crate::report::mark(&db, &project, &mark, &text)
                    }
                };
                match done {
                    Ok(n) => self.notice = Some(n),
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
                self.refresh_report();
            }
            _ => {}
        }
    }

    fn answer(&mut self, code: KeyCode) -> bool {
        let Some(c) = self.confirm.take() else {
            return true;
        };
        let key = |k: char| code == KeyCode::Char(k);
        if let Confirm::Stop { run_id, .. } = &c
            && key('c')
        {
            let db = std::path::PathBuf::from(&self.source);
            match crate::control::close(&db, run_id, "") {
                Ok(to) => self.notice = Some(format!("closed: {to} is told to finish and end")),
                Err(e) => self.error = Some(format!("{e:#}")),
            }
            return true;
        }
        // What to stop (None: cancelled): (run, one agent or the whole run, quit after).
        let target = match c {
            Confirm::Stop { run_id, agent } if key('a') && agent.is_some() => {
                Some((run_id, agent, false))
            }
            Confirm::Stop { run_id, .. } if key('r') => Some((run_id, None, false)),
            Confirm::StopAndQuit { run_id } if key('y') || key('Y') => Some((run_id, None, true)),
            _ => None,
        };
        let Some((run_id, agent, quit)) = target else {
            self.notice = Some("cancelled: nothing stopped".into());
            return true;
        };
        let db = std::path::PathBuf::from(&self.source);
        match crate::control::kill(&db, &run_id, agent.as_deref(), "you") {
            Ok(stopped) if stopped.is_empty() => {
                self.notice = Some("nothing running to stop".into())
            }
            Ok(stopped) => self.notice = Some(format!("stopped {}", stopped.join(", "))),
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        !quit
    }

    pub fn handle(&mut self, code: KeyCode) -> bool {
        if self.confirm.is_some() {
            return self.answer(code);
        }
        if self.input.is_some() {
            self.typed(code);
            return true;
        }
        self.notice = None;
        if matches!(self.stack.last(), Some(View::Answer { .. })) {
            return self.answer_key(code);
        }
        if matches!(self.stack.last(), Some(View::Report { .. })) && self.report_key(code) {
            return true;
        }
        if let Some(View::Cockpit {
            run_id,
            model,
            feed,
            right,
            filters,
            agents,
            approvals,
            deliverable,
            deliverable_scroll,
            ..
        }) = self.stack.last_mut()
        {
            match code {
                KeyCode::Tab => {
                    *feed = !*feed;
                    return true;
                }
                KeyCode::Char('l') => {
                    *right = if *right == Right::Log {
                        Right::Contributions
                    } else {
                        Right::Log
                    };
                    *feed = true;
                    return true;
                }
                KeyCode::Char('x') => {
                    *right = if *right == Right::Approvals {
                        Right::Contributions
                    } else {
                        Right::Approvals
                    };
                    *feed = true;
                    return true;
                }
                // In the approvals pane: y approve, n reject (reason typed), t a note to the
                // agent (typed), Y approve every one. On a question: 1-9 pick an option, y
                // types an answer, Y skips it (a question can't be approved).
                KeyCode::Char(c @ ('y' | 'n' | 't' | 'Y' | '1'..='9'))
                    if *feed && *right == Right::Approvals =>
                {
                    let run = run_id.clone();
                    let selected = approvals
                        .selected()
                        .and_then(|i| model.waiting.get(i))
                        .cloned();
                    let db = std::path::PathBuf::from(&self.source);
                    match (c, selected) {
                        ('Y', _) => {
                            let mut n = 0;
                            for w in model
                                .waiting
                                .iter()
                                .filter(|w| !w.is_question() && w.recheck.is_none())
                            {
                                if crate::service::decide(&db, w.id, true, "approved all").is_ok() {
                                    n += 1;
                                }
                            }
                            self.notice = Some(format!("approved {n}; the run makes the calls"));
                        }
                        (_, None) => self.notice = Some("nothing is waiting".into()),
                        ('y', Some(w)) if w.is_question() => {
                            self.input = Some(Input {
                                prompt: format!("answer {} ({}): ", w.id, w.agent),
                                buffer: String::new(),
                                purpose: InputFor::ApproveNote { id: w.id },
                            })
                        }
                        (d @ '1'..='9', Some(w)) if w.is_question() => {
                            let n = d.to_digit(10).unwrap_or(0) as usize;
                            match w.options().get(n.saturating_sub(1)) {
                                Some(o) => match crate::service::decide(&db, w.id, true, o) {
                                    Ok(_) => self.notice = Some(format!("answered {}: {o}", w.id)),
                                    Err(e) => self.error = Some(format!("{e:#}")),
                                },
                                None => {
                                    self.notice =
                                        Some(format!("question {} has no option {n}", w.id))
                                }
                            }
                        }
                        ('1'..='9', Some(_)) => {}
                        ('y', Some(w)) => match crate::service::decide(&db, w.id, true, "") {
                            Ok(_) => {
                                self.notice =
                                    Some(format!("approved {}: {} {}", w.id, w.service, w.tool))
                            }
                            Err(e) => self.error = Some(format!("{e:#}")),
                        },
                        ('n', Some(w)) => {
                            self.input = Some(Input {
                                prompt: format!(
                                    "reject {} ({} {}), reason: ",
                                    w.id, w.service, w.tool
                                ),
                                buffer: String::new(),
                                purpose: InputFor::Reject { id: w.id },
                            })
                        }
                        ('t', Some(w)) => {
                            self.input = Some(Input {
                                prompt: format!("note to {} about action {}: ", w.agent, w.id),
                                buffer: String::new(),
                                purpose: InputFor::Note {
                                    run_id: run,
                                    to: w.agent.clone(),
                                },
                            })
                        }
                        _ => {}
                    }
                    return true;
                }
                // Anywhere in the cockpit: a note to the coordinator (the first agent) or all.
                KeyCode::Char('T') => {
                    let to = model
                        .agents
                        .first()
                        .map_or("all".to_string(), |a| a.name.clone());
                    self.input = Some(Input {
                        prompt: format!("note to {to}: "),
                        buffer: String::new(),
                        purpose: InputFor::Note {
                            run_id: run_id.clone(),
                            to,
                        },
                    });
                    return true;
                }
                KeyCode::Char('v') => {
                    if deliverable.is_some() {
                        *right = if *right == Right::Deliverable {
                            Right::Contributions
                        } else {
                            Right::Deliverable
                        };
                        *feed = true;
                    } else {
                        self.notice =
                            Some("this run declared no deliverable (--deliverable)".into());
                    }
                    return true;
                }
                KeyCode::Char(c @ '1'..='4') if *right == Right::Log => {
                    let k = c as usize - '1' as usize;
                    filters[k] = !filters[k];
                    return true;
                }
                KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
                    if *feed && *right == Right::Deliverable =>
                {
                    let step: isize = match code {
                        KeyCode::Up => -1,
                        KeyCode::Down => 1,
                        KeyCode::PageUp => -(self.page as isize),
                        _ => self.page as isize,
                    };
                    *deliverable_scroll = (*deliverable_scroll as isize + step).max(0) as usize;
                    return true;
                }
                KeyCode::Char('X') => {
                    // The agent selected in the agents pane, if that's where you are.
                    let agent = (!*feed)
                        .then(|| agents.selected().and_then(|i| model.agents.get(i)))
                        .flatten()
                        .map(|a| a.name.clone());
                    self.confirm = Some(Confirm::Stop {
                        run_id: run_id.clone(),
                        agent,
                    });
                    return true;
                }
                _ => {}
            }
        }
        // Quitting while this process's own run is still going: stop it first?
        if code == KeyCode::Char('q')
            && let Some((run_id, done)) = &self.own_run
            && !done.load(std::sync::atomic::Ordering::SeqCst)
        {
            self.confirm = Some(Confirm::StopAndQuit {
                run_id: run_id.clone(),
            });
            return true;
        }
        let page = self.page as isize;
        // In lanes, ←→ walk through time and ↑↓ change lane, instead of back/open and rows.
        if self.lanes && matches!(self.stack.last(), Some(View::Trace { .. })) {
            match code {
                KeyCode::Left | KeyCode::Char('h') => return self.step(-1),
                KeyCode::Right => {
                    return self.step(1);
                }
                KeyCode::Up | KeyCode::Char('k') => return self.change_lane(-1),
                KeyCode::Down | KeyCode::Char('j') => return self.change_lane(1),
                _ => {}
            }
        }
        // With wrapping off, ←→ scroll a detail sideways instead of back/open.
        if !self.wrap
            && let View::Detail { hscroll, .. } | View::Text { hscroll, .. } = self.top()
        {
            match code {
                KeyCode::Left => {
                    *hscroll = hscroll.saturating_sub(8);
                    return true;
                }
                KeyCode::Right => {
                    *hscroll += 8;
                    return true;
                }
                _ => {}
            }
        }
        // On an agent, `k` reads its knowledge (↑ still moves) and `t` its conversation.
        if code == KeyCode::Char('k') && matches!(self.stack.last(), Some(View::Agent { .. })) {
            self.open_knowledge();
            return true;
        }
        if code == KeyCode::Char('t') && matches!(self.stack.last(), Some(View::Agent { .. })) {
            self.open_talk();
            return true;
        }
        match code {
            KeyCode::Char('q') => return false,
            KeyCode::Char('w') => {
                if matches!(
                    self.stack.last(),
                    Some(View::Detail { .. } | View::Text { .. })
                ) {
                    self.wrap = !self.wrap;
                }
            }
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Left => self.back(),
            KeyCode::Enter | KeyCode::Right => self.open(),
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.move_by(page),
            KeyCode::Char('g') | KeyCode::Home => self.move_by(isize::MIN / 2),
            KeyCode::Char('G') | KeyCode::End => self.move_by(isize::MAX / 2),
            KeyCode::Char('x') => self.toggle_hex(),
            KeyCode::Char('m') => self.toggle_mechanics(),
            KeyCode::Char('r') => self.open_rebuild(),
            KeyCode::Char('o') => self.open_output(),
            // The digest of the project at hand: selected on the projects screen, or the one
            // the swarm, runs or cockpit on screen belong to.
            KeyCode::Char('d') => {
                let project = match self.stack.last() {
                    Some(View::Projects { table }) => table
                        .selected()
                        .and_then(|i| self.projects.get(i))
                        .map(|p| p.name.clone()),
                    Some(View::Swarms { project, .. } | View::Runs { project, .. }) => {
                        self.projects.get(*project).map(|p| p.name.clone())
                    }
                    Some(View::Cockpit { run_id, .. }) => self
                        .projects
                        .iter()
                        .find(|p| p.runs().any(|r| r.summary.run_id == *run_id))
                        .map(|p| p.name.clone()),
                    _ => None,
                };
                match project {
                    Some(p) => self.open_report(&p, None, crate::report::today()),
                    None => self.notice = Some("pick a project first (d works on the projects screen, a swarm, its runs or a cockpit)".into()),
                }
            }
            KeyCode::Char('c') => match self.top() {
                View::Actors { config_open, .. } => *config_open = !*config_open,
                // On the projects screen: the connections (services possible, missing, given).
                View::Projects { .. } => match crate::service::connections(self.log.as_ref()) {
                    Ok(lines) => self.stack.push(View::Text {
                        crumb: "connections".into(),
                        facts: "registered services, roles packages need, runs that granted them"
                            .into(),
                        lines: lines.into_iter().map(connection_line).collect(),
                        scroll: 0,
                        hscroll: 0,
                        wrapped: Wrapped::default(),
                    }),
                    Err(e) => self.error = Some(format!("{e:#}")),
                },
                _ => {}
            },
            KeyCode::Char('p') => {
                // Back to the cockpit of the run this process started, from anywhere; or the
                // cockpit of the run whose actors are open.
                let target = match (&self.own_run, self.stack.last()) {
                    (Some((id, _)), _) => Some(id.clone()),
                    (None, Some(View::Actors { rv, .. })) => Some(rv.run_id.clone()),
                    _ => None,
                };
                if let Some(id) = target {
                    // Already there: nothing to do. Otherwise reuse the open one if any.
                    let open_at = self
                        .stack
                        .iter()
                        .rposition(|v| matches!(v, View::Cockpit { run_id, .. } if *run_id == id));
                    match open_at {
                        Some(i) => self.stack.truncate(i + 1),
                        None => self.open_cockpit(&id),
                    }
                }
            }
            KeyCode::Char('a') => {
                // The cockpit's run in the detailed actors list (config, friction, surfaces).
                if let Some(View::Cockpit { run_id, .. }) = self.stack.last() {
                    let id = run_id.clone();
                    match self.log.events(&id) {
                        Ok(events) => self.stack.push(View::Actors {
                            rv: Rc::new(RunView::build(&id, events)),
                            table: TableState::new().with_selected(0),
                            config_open: false,
                            config_table: TableState::new().with_selected(0),
                        }),
                        Err(e) => self.error = Some(format!("{e:#}")),
                    }
                }
            }
            KeyCode::Char('f') => {
                if let Some(View::Actors { rv, .. }) = self.stack.last() {
                    let rv = rv.clone();
                    self.stack.push(View::Friction {
                        findings: friction::report(&rv),
                        rv,
                        table: TableState::new().with_selected(0),
                    });
                }
            }
            KeyCode::Char('s') => {
                if let Some(View::Actors { rv, .. }) = self.stack.last() {
                    let rv = rv.clone();
                    let ops = (0..rv.events.len())
                        .filter(|&i| {
                            matches!(rv.events[i].event, crate::event::Event::SurfaceOp { .. })
                        })
                        .collect();
                    self.stack.push(View::Surfaces {
                        rv,
                        ops,
                        table: TableState::new().with_selected(0),
                    });
                }
            }
            KeyCode::Char('l') => {
                if matches!(self.stack.last(), Some(View::Trace { .. })) {
                    self.lanes = !self.lanes;
                }
            }
            _ => {}
        }
        true
    }

    /// `t` on an agent: the messages it sent and received, and who peeked at whom.
    fn open_talk(&mut self) {
        let Some(View::Agent { rv, actor, .. }) = self.stack.last() else {
            return;
        };
        match talk::text(rv, *actor) {
            Some((crumb, facts, lines)) => self.stack.push(View::Text {
                crumb,
                facts,
                lines,
                scroll: 0,
                hscroll: 0,
                wrapped: Wrapped::default(),
            }),
            None => {
                let name = rv.actors[*actor].name.clone();
                self.error = Some(format!("{name} sent and received no messages"));
            }
        }
    }

    /// `k` on an agent: the knowledge it was given, readable, and the changes it proposed.
    fn open_knowledge(&mut self) {
        let Some(View::Agent { rv, actor, .. }) = self.stack.last() else {
            return;
        };
        match knowledge::text(rv, *actor) {
            Some((crumb, facts, lines)) => self.stack.push(View::Text {
                crumb,
                facts,
                lines,
                scroll: 0,
                hscroll: 0,
                wrapped: Wrapped::default(),
            }),
            None => {
                let name = rv.actors[*actor].name.clone();
                self.error = Some(format!("{name} was given no knowledge and proposed none"));
            }
        }
    }

    /// The nearest cockpit on the stack: what waits in it, and its names.
    fn cockpit_below(&self) -> Option<CockpitBelow> {
        self.stack.iter().rev().find_map(|v| match v {
            View::Cockpit { rv, model, .. } => {
                Some((rv.clone(), model.waiting.clone(), model.names.clone()))
            }
            _ => None,
        })
    }

    /// Open the i-th waiting item of the nearest cockpit on its own page (replacing an answer
    /// page already on top: Tab, or the next item after a decision). Skips items this process
    /// already decided (the cockpit learns at its next refresh).
    fn open_answer(&mut self, i: usize) -> bool {
        let Some((rv, waiting, names)) = self.cockpit_below() else {
            return false;
        };
        let Some(item) = waiting.get(i).cloned() else {
            return false;
        };
        let keys = item.keys();
        let refs: Vec<(String, String)> = if keys.is_empty() {
            vec![]
        } else {
            crate::surface::at_end(self.log.as_ref(), &rv.run_id, &rv.events)
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, k, _, _)| keys.contains(k))
                .map(|(_, k, _, t)| (k, t))
                .collect()
        };
        let options = answer_options(&item);
        let page = View::Answer {
            run_id: rv.run_id.clone(),
            item,
            refs,
            names,
            option: (!options.is_empty()).then_some(0),
            options,
            text: String::new(),
            scroll: 0,
            index: i,
            total: waiting.len(),
            followed: None,
        };
        if matches!(self.stack.last(), Some(View::Answer { .. })) {
            *self.stack.last_mut().expect("checked") = page;
        } else {
            self.stack.push(page);
        }
        true
    }

    /// The mouse wheel: on the answer page it scrolls the text (the highlight stays where it
    /// is); elsewhere it moves through the list like ↑↓ by `delta` rows.
    pub fn wheel(&mut self, delta: isize) {
        if let Some(View::Answer { scroll, .. }) = self.stack.last_mut() {
            *scroll = (*scroll as isize + delta).max(0) as usize;
            return;
        }
        if self.input.is_some() || self.confirm.is_some() {
            return;
        }
        self.move_by(delta);
    }

    /// A key on the answer page: ↑↓ pick an option, Tab the next waiting item, PgUp/PgDn
    /// scroll, typing is your own words, `?` asks the agent about it, Enter sends (the
    /// option, your words, or both) and moves on to the next item, Esc goes back.
    /// A report on its own screen: `name` (or the project's default), rendered now for `at`.
    pub fn open_report(&mut self, project: &str, name: Option<&str>, at: chrono::NaiveDate) {
        let (package, name, spec) = match crate::report::find(project, name) {
            Ok(f) => f,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return;
            }
        };
        self.open_report_with(project, &package, &name, &spec, at);
    }

    /// The same, with the report already found (tests hand in a package of their own).
    pub fn open_report_with(
        &mut self,
        project: &str,
        package: &crate::package::Package,
        name: &str,
        spec: &crate::package::ReportSpec,
        at: chrono::NaiveDate,
    ) {
        match crate::report::render(self.log.as_ref(), package, name, spec, project, at) {
            Ok(rendered) => {
                if let Some(View::Report {
                    rendered: r,
                    table,
                    scroll,
                    refreshed,
                    at: a,
                    ..
                }) = self.stack.last_mut()
                {
                    // Keep the page by name across a refresh or a day change.
                    let keep = table
                        .selected()
                        .and_then(|i| r.pages.get(i))
                        .and_then(|p| rendered.pages.iter().position(|q| q.name == p.name))
                        .unwrap_or(0);
                    *r = rendered;
                    table.select(Some(keep));
                    *scroll = 0;
                    *a = at;
                    *refreshed = std::time::Instant::now();
                } else {
                    self.stack.push(View::Report {
                        project: project.into(),
                        name: name.into(),
                        package: Box::new(package.clone()),
                        spec: spec.clone(),
                        at,
                        rendered,
                        table: TableState::new().with_selected(0),
                        scroll: 0,
                        refreshed: std::time::Instant::now(),
                    });
                }
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// Re-run the report on screen (after a mark, on the clock, on `r`).
    fn refresh_report(&mut self) {
        self.rerun_report(None);
    }

    /// Re-run the report on screen with the program it was opened with, for `at` (or its
    /// current date).
    fn rerun_report(&mut self, at: Option<chrono::NaiveDate>) {
        let Some(View::Report {
            project,
            name,
            package,
            spec,
            at: current,
            ..
        }) = self.stack.last()
        else {
            return;
        };
        let (project, name, package, spec, at) = (
            project.clone(),
            name.clone(),
            (**package).clone(),
            spec.clone(),
            at.unwrap_or(*current),
        );
        self.open_report_with(&project, &package, &name, &spec, at);
    }

    /// Keys on a report: ← → walk the window (a day), the report's own mark keys type a
    /// mark for the selected page, r re-runs it. Others fall through (↑↓, esc, q).
    fn report_key(&mut self, code: KeyCode) -> bool {
        let Some(View::Report {
            project,
            name,
            at,
            rendered,
            table,
            scroll,
            ..
        }) = self.stack.last_mut()
        else {
            return false;
        };
        let (project, at) = (project.clone(), *at);
        let _ = name;
        let page = table
            .selected()
            .and_then(|i| rendered.pages.get(i))
            .map(|p| p.name.clone());
        match code {
            KeyCode::Left => {
                self.rerun_report(Some(at.pred_opt().unwrap_or(at)));
                true
            }
            KeyCode::Right => {
                let next = at.succ_opt().unwrap_or(at).min(crate::report::today());
                self.rerun_report(Some(next));
                true
            }
            KeyCode::PageUp => {
                *scroll = scroll.saturating_sub(10);
                true
            }
            KeyCode::PageDown => {
                *scroll += 10;
                true
            }
            KeyCode::Char('r') => {
                self.refresh_report();
                true
            }
            KeyCode::Char(c) => {
                let Some(page) = page else { return false };
                let mark = rendered
                    .marks_on(&page)
                    .find(|m| m.key.starts_with(c))
                    .cloned();
                let Some(mark) = mark else { return false };
                self.input = Some(Input {
                    prompt: if mark.prompt.is_empty() {
                        format!("{}: ", mark.name)
                    } else {
                        mark.prompt.clone()
                    },
                    buffer: String::new(),
                    purpose: InputFor::ReportMark { project, mark },
                });
                true
            }
            _ => false,
        }
    }

    /// Keep an open answer page on the item's latest form: the agent may have updated it in
    /// place (new options, a changed write) while the page was open, and the cockpit beneath
    /// refreshes from the log. Called before drawing and before a key on the page.
    pub fn sync_answer(&mut self) {
        let live = match self.stack.last() {
            Some(View::Answer { item, .. }) => {
                let id = item.id;
                self.stack.iter().rev().find_map(|v| match v {
                    View::Cockpit { model, .. } => {
                        model.waiting.iter().find(|w| w.id == id).cloned()
                    }
                    _ => None,
                })
            }
            _ => None,
        };
        let Some(live) = live else { return };
        if let Some(View::Answer {
            item,
            options,
            option,
            ..
        }) = self.stack.last_mut()
            && live.args != item.args
        {
            *item = live;
            *options = answer_options(item);
            *option = option
                .map(|o| o.min(options.len().saturating_sub(1)))
                .filter(|_| !options.is_empty());
        }
    }

    fn answer_key(&mut self, code: KeyCode) -> bool {
        self.sync_answer();
        // Tab: the next waiting item (after the last, back to the first).
        if code == KeyCode::Tab {
            if let Some(View::Answer { index, total, .. }) = self.stack.last() {
                let next = if *total == 0 {
                    0
                } else {
                    (*index + 1) % *total
                };
                if !self.open_answer(next) {
                    self.notice = Some("nothing else is waiting".into());
                }
            }
            return true;
        }
        // ?: a question to the agent about this item, typed in the footer.
        if code == KeyCode::Char('?')
            && let Some(View::Answer {
                run_id, item, text, ..
            }) = self.stack.last()
            && text.is_empty()
        {
            self.input = Some(Input {
                prompt: format!("ask {} about {}: ", item.agent, item.id),
                buffer: String::new(),
                purpose: InputFor::Ask {
                    run_id: run_id.clone(),
                    to: item.agent.clone(),
                    about: item.id,
                },
            });
            return true;
        }
        let db = std::path::PathBuf::from(&self.source);
        let Some(View::Answer {
            item,
            options,
            option,
            text,
            scroll,
            ..
        }) = self.stack.last_mut()
        else {
            return true;
        };
        match code {
            KeyCode::Esc => {
                self.stack.pop();
                self.notice = Some("nothing sent".into());
            }
            KeyCode::Up => {
                *option = option
                    .map(|o| o.saturating_sub(1))
                    .or((!options.is_empty()).then_some(0));
            }
            KeyCode::Down => {
                *option = option
                    .map(|o| (o + 1).min(options.len().saturating_sub(1)))
                    .or((!options.is_empty()).then_some(0));
            }
            KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
            KeyCode::PageDown => *scroll += 10,
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Char(c) => text.push(c),
            KeyCode::Enter => {
                let typed = text.trim().to_string();
                let picked = option.and_then(|o| options.get(o)).cloned();
                let (approved, reason) = if item.is_question() {
                    let answer = match (picked, typed.is_empty()) {
                        (Some(o), true) => o,
                        (Some(o), false) => format!("{o} — {typed}"),
                        (None, false) => typed,
                        (None, true) => {
                            self.notice = Some("pick an option (↑↓) or type an answer".into());
                            return true;
                        }
                    };
                    (true, answer)
                } else {
                    let reject = *option == Some(1);
                    if reject && typed.is_empty() {
                        self.notice =
                            Some("a rejection needs a reason (the agent reads it)".into());
                        return true;
                    }
                    if item.is_access() && !reject && typed.is_empty() {
                        self.notice = Some(
                            "type the connection's registered name to grant (commonkernel tools list)"
                                .into(),
                        );
                        return true;
                    }
                    (!reject, typed)
                };
                let (id, what) = (
                    item.id,
                    if item.is_question() {
                        "answered"
                    } else if approved {
                        "approved"
                    } else {
                        "rejected"
                    },
                );
                let (index, total) = match self.stack.last() {
                    Some(View::Answer { index, total, .. }) => (*index, *total),
                    _ => (0, 0),
                };
                match crate::service::decide(&db, id, approved, &reason) {
                    Ok(_) => {
                        self.notice = Some(format!(
                            "{what} {id}: {}",
                            if reason.is_empty() {
                                "(no note)".into()
                            } else {
                                reason
                            }
                        ));
                        // On to the next waiting item; back to the cockpit after the last.
                        let next = if index + 1 < total { index + 1 } else { 0 };
                        if total <= 1 || !self.open_answer(next) {
                            self.stack.pop();
                        }
                    }
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            _ => {}
        }
        true
    }

    fn top(&mut self) -> &mut View {
        self.stack.last_mut().expect("stack is never empty")
    }

    fn open(&mut self) {
        let mechanics = self.mechanics;
        let next = match self.stack.last().expect("stack is never empty") {
            // An agent opens its turns; a contribution opens what was written, readable.
            View::Cockpit {
                run_id,
                model,
                feed: false,
                agents,
                ..
            } => {
                let Some(row) = agents.selected().and_then(|i| model.agents.get(i)) else {
                    return;
                };
                // The cockpit's view of the run is lean (no byte-level trace); an agent's
                // page wants all of it.
                let full = match self.log.events(run_id) {
                    Ok(events) => Rc::new(RunView::build(run_id, events)),
                    Err(e) => {
                        self.error = Some(format!("{e:#}"));
                        return;
                    }
                };
                let Some(actor) = full.actors.iter().position(|a| a.name == row.name) else {
                    return;
                };
                View::Agent {
                    rv: full,
                    actor,
                    table: TableState::new().with_selected(0),
                }
            }
            View::Cockpit {
                rv,
                model,
                right,
                filters,
                contributions,
                log,
                approvals,
                ..
            } => {
                // Something waiting for you opens the answer page.
                if *right == Right::Approvals {
                    let Some(i) = approvals.selected() else {
                        return;
                    };
                    self.open_answer(i);
                    return;
                }
                let picked = match right {
                    Right::Approvals => None,
                    Right::Contributions => contributions
                        .selected()
                        .and_then(|i| model.contributions.get(i))
                        .map(|c| (c.event, c.agent.clone())),
                    Right::Log => log
                        .selected()
                        .and_then(|i| cockpit::shown_log(model, filters).nth(i))
                        .map(|e| (e.event, e.agent.clone())),
                    Right::Deliverable => None,
                };
                let Some((event, agent)) = picked else {
                    return;
                };
                let (crumb, facts, lines) = cockpit::event_text(rv, event, &agent);
                View::Text {
                    crumb,
                    facts,
                    lines,
                    scroll: 0,
                    hscroll: 0,
                    wrapped: Wrapped::default(),
                }
            }
            View::Projects { table } => {
                let Some(project) = table.selected().filter(|&p| p < self.projects.len()) else {
                    return;
                };
                View::Swarms {
                    project,
                    table: TableState::new().with_selected(0),
                }
            }
            View::Swarms { project, table } => {
                let Some(swarm) = table
                    .selected()
                    .filter(|&s| s < self.projects[*project].swarms.len())
                else {
                    return;
                };
                View::Runs {
                    project: *project,
                    swarm,
                    table: TableState::new().with_selected(0),
                }
            }
            View::Runs {
                project,
                swarm,
                table,
            } => {
                let runs = &self.projects[*project].swarms[*swarm].runs;
                let Some(run) = table
                    .selected()
                    .and_then(|i| runs.get(i))
                    .map(|r| &r.summary)
                else {
                    return;
                };
                // A run opens in its cockpit (live or finished); `a` there opens its actors list.
                let id = run.run_id.clone();
                self.open_cockpit(&id);
                return;
            }
            // Expanded config: Enter opens the event where the selected setting took effect.
            View::Actors {
                rv,
                config_open: true,
                config_table,
                ..
            } => {
                let settings = config::settings(rv);
                let Some(i) = config_table
                    .selected()
                    .and_then(|s| settings.get(s))
                    .and_then(|s| s.target)
                else {
                    return;
                };
                let record = Box::new(rv.events[i].clone());
                let context = draw::context_lines(rv, rv.owner[i], i);
                View::Detail {
                    lines: [context.clone(), draw::detail_lines(&record, false)].concat(),
                    context,
                    record,
                    hex: false,
                    scroll: 0,
                    hscroll: 0,
                    wrapped: Wrapped::default(),
                }
            }
            View::Actors { rv, table, .. } => {
                let Some(actor) = table.selected().filter(|&a| a < rv.actors.len()) else {
                    return;
                };
                match rv.actors[actor].kind {
                    ActorKind::Agent => View::Agent {
                        rv: rv.clone(),
                        actor,
                        table: TableState::new().with_selected(0),
                    },
                    ActorKind::Infra => trace_view(rv, actor, None, mechanics),
                }
            }
            View::Agent { rv, actor, table } => {
                let row = table.selected().unwrap_or(0);
                // Row 0 is the whole timeline; row n is turn n.
                trace_view(rv, *actor, row.checked_sub(1), mechanics)
            }
            View::Trace {
                rv,
                actor,
                items,
                table,
                ..
            } => {
                let Some(item) = table.selected().and_then(|i| items.get(i)) else {
                    return;
                };
                // An assembled block opens as text to read whole, with its frames listed.
                if let Some(index) = item.block {
                    let Some((crumb, facts, lines)) =
                        draw::block_text(rv, *actor, item.event, index)
                    else {
                        return;
                    };
                    self.error = None;
                    self.stack.push(View::Text {
                        crumb,
                        facts,
                        lines,
                        scroll: 0,
                        hscroll: 0,
                        wrapped: Wrapped::default(),
                    });
                    return;
                }
                let record = Box::new(rv.events[item.event].clone());
                // Text first when the bytes are UTF-8; hex otherwise.
                let hex = std::str::from_utf8(&record.raw).is_err();
                let context = draw::context_lines(rv, *actor, item.event);
                View::Detail {
                    lines: [context.clone(), draw::detail_lines(&record, hex)].concat(),
                    context,
                    record,
                    hex,
                    scroll: 0,
                    hscroll: 0,
                    wrapped: Wrapped::default(),
                }
            }
            View::Friction {
                rv,
                findings,
                table,
                ..
            } => {
                let Some(f) = table.selected().and_then(|i| findings.get(i)) else {
                    return;
                };
                View::Evidence {
                    rv: rv.clone(),
                    title: f.title.clone(),
                    events: f.events.clone(),
                    table: TableState::new().with_selected(0),
                }
            }
            View::Surfaces { rv, ops, table }
            | View::Evidence {
                rv,
                events: ops,
                table,
                ..
            } => {
                let Some(&i) = table.selected().and_then(|s| ops.get(s)) else {
                    return;
                };
                let record = Box::new(rv.events[i].clone());
                let context = draw::context_lines(rv, rv.owner[i], i);
                View::Detail {
                    lines: [context.clone(), draw::detail_lines(&record, false)].concat(),
                    context,
                    record,
                    hex: false,
                    scroll: 0,
                    hscroll: 0,
                    wrapped: Wrapped::default(),
                }
            }
            View::Detail { .. } | View::Text { .. } | View::Answer { .. } | View::Report { .. } => {
                return;
            }
        };
        self.error = None;
        self.stack.push(next);
    }

    /// What an agent produced, gathered on one screen: from the actors list (selected row) or
    /// from inside an agent.
    fn open_output(&mut self) {
        let target = match self.stack.last() {
            Some(View::Actors {
                rv,
                table,
                config_open: false,
                ..
            }) => table.selected().map(|a| (rv.clone(), a)),
            Some(View::Agent { rv, actor, .. } | View::Trace { rv, actor, .. }) => {
                Some((rv.clone(), *actor))
            }
            _ => None,
        };
        let Some((rv, actor)) = target.filter(|(rv, a)| *a < rv.actors.len()) else {
            return;
        };
        if let Some((crumb, facts, lines)) = output::output_text(&rv, actor) {
            self.stack.push(View::Text {
                crumb,
                facts,
                lines,
                scroll: 0,
                hscroll: 0,
                wrapped: Wrapped::default(),
            });
        }
    }

    /// "What the model read and wrote" for the selected turn (agent view) or this turn (trace).
    fn open_rebuild(&mut self) {
        let target = match self.stack.last() {
            Some(View::Agent { rv, actor, table }) => table
                .selected()
                .and_then(|row| row.checked_sub(1))
                .map(|t| (rv.clone(), *actor, t)),
            Some(View::Trace {
                rv,
                actor,
                turn: Some(t),
                ..
            }) => Some((rv.clone(), *actor, *t)),
            _ => None,
        };
        let Some((rv, actor, t)) = target else { return };
        if let Some((crumb, facts, lines)) = rebuild::text(&rv, actor, t) {
            self.stack.push(View::Text {
                crumb,
                facts,
                lines,
                scroll: 0,
                hscroll: 0,
                wrapped: Wrapped::default(),
            });
        }
    }

    fn back(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
        }
        // Back at the top: runs recorded since the lists were built show up.
        if matches!(self.stack.last(), Some(View::Projects { .. })) {
            self.refresh_catalog();
        }
    }

    /// Rebuild projects › swarms › runs from the log (new runs, new results).
    fn refresh_catalog(&mut self) {
        if let Ok(p) = catalog::overview(self.log.as_ref(), &self.recipes, &self.declared) {
            self.projects = p;
        }
        self.catalog_at = std::time::Instant::now();
        if let Some(View::Projects { table }) = self.stack.last_mut() {
            let n = self.projects.len();
            if table.selected().is_some_and(|s| s >= n) {
                table.select(Some(n.saturating_sub(1)));
            }
        }
    }

    fn toggle_hex(&mut self) {
        if let View::Detail {
            record,
            hex,
            context,
            lines,
            wrapped,
            ..
        } = self.top()
        {
            *hex = !*hex;
            *lines = [context.clone(), draw::detail_lines(record, *hex)].concat();
            *wrapped = Wrapped::default();
        }
    }

    /// Flip mechanics and rebuild every open trace, keeping each one's selection on the same
    /// event (or the nearest earlier one still shown).
    fn toggle_mechanics(&mut self) {
        // From a trace, or from the agent view before opening one (it's one shared setting).
        if !matches!(
            self.stack.last(),
            Some(View::Trace { .. } | View::Agent { .. })
        ) {
            return;
        }
        self.mechanics = !self.mechanics;
        for view in &mut self.stack {
            if let View::Trace {
                rv,
                actor,
                turn,
                items,
                table,
            } = view
            {
                let selected = table
                    .selected()
                    .and_then(|i| items.get(i))
                    .map(|it| it.event);
                *items = rv.trace(*actor, slice(rv, *actor, *turn), self.mechanics);
                let pos = selected.map_or(0, |ev| {
                    items.iter().rposition(|it| it.event <= ev).unwrap_or(0)
                });
                table.select(Some(pos));
            }
        }
    }

    /// Move one event earlier/later in time (lanes). Always returns true (keep running).
    fn step(&mut self, delta: isize) -> bool {
        self.move_by(delta);
        true
    }

    /// Jump to the nearest-in-time event on the lane above/below (lanes).
    fn change_lane(&mut self, delta: isize) -> bool {
        if let View::Trace {
            rv, items, table, ..
        } = self.top()
        {
            let sel = table.selected().unwrap_or(0);
            let all = lanes::lanes(rv, items);
            if let Some(cur) = items.get(sel).and_then(|it| {
                all.iter()
                    .position(|l| l.key == lanes::lane_key(rv, it.event))
            }) {
                let target = (cur as isize + delta).clamp(0, all.len() as isize - 1) as usize;
                if let Some(i) = lanes::nearest_on_lane(rv, items, sel, &all[target].key) {
                    table.select(Some(i));
                }
            }
        }
        true
    }

    fn move_by(&mut self, delta: isize) {
        let projects = &self.projects;
        let (table, len) = match self.stack.last_mut().expect("stack is never empty") {
            View::Projects { table } => (table, projects.len()),
            View::Cockpit {
                model,
                feed,
                right,
                filters,
                agents,
                contributions,
                log,
                approvals,
                ..
            } => match (*feed, *right) {
                (false, _) | (true, Right::Deliverable) => (agents, model.agents.len()),
                (true, Right::Contributions) => (contributions, model.contributions.len()),
                (true, Right::Log) => (log, cockpit::shown_log(model, filters).count()),
                (true, Right::Approvals) => (approvals, model.waiting.len()),
            },
            View::Swarms { project, table } => (table, projects[*project].swarms.len()),
            View::Runs {
                project,
                swarm,
                table,
            } => (table, projects[*project].swarms[*swarm].runs.len()),
            View::Actors {
                rv,
                config_open: true,
                config_table,
                ..
            } => (config_table, config::settings(rv).len()),
            View::Actors { rv, table, .. } => (table, rv.actors.len()),
            View::Agent { rv, actor, table } => (table, rv.actors[*actor].turns.len() + 1),
            View::Trace { items, table, .. } => (table, items.len()),
            View::Friction {
                findings, table, ..
            } => (table, findings.len()),
            View::Evidence { events, table, .. } => (table, events.len()),
            View::Surfaces { ops, table, .. } => (table, ops.len()),
            View::Report {
                rendered, table, ..
            } => (table, rendered.pages.len()),
            // The upper bound depends on wrapping and screen width, so `draw` clamps it.
            View::Detail { scroll, .. } | View::Text { scroll, .. } => {
                *scroll = (*scroll as isize).saturating_add(delta).max(0) as usize;
                return;
            }
            // Its keys are its own (`answer_key`).
            View::Answer { .. } => return,
        };
        if len == 0 {
            return;
        }
        let cur = table.selected().unwrap_or(0) as isize;
        table.select(Some(
            cur.saturating_add(delta).clamp(0, len as isize - 1) as usize
        ));
    }
}

fn slice(rv: &RunView, actor: usize, turn: Option<usize>) -> Option<std::ops::Range<usize>> {
    turn.map(|t| rv.actors[actor].turns[t].slice.clone())
}

fn trace_view(rv: &Rc<RunView>, actor: usize, turn: Option<usize>, mechanics: bool) -> View {
    View::Trace {
        items: rv.trace(actor, slice(rv, actor, turn), mechanics),
        rv: rv.clone(),
        actor,
        turn,
        table: TableState::new().with_selected(0),
    }
}

/// Open the interactive terminal UI on `app` until the user quits. The mouse is captured
/// so the wheel scrolls (without capture the terminal turns the wheel into ↑↓, which pick
/// options on the answer page; Robert, 2026-10-27: "scroll to scroll, ↑↓ to select"); hold
/// Shift (or Option) to select text in the terminal while it's up.
pub fn run(app: App) -> Result<()> {
    use ratatui::crossterm::{event::EnableMouseCapture, execute};
    ratatui::run(|terminal| {
        let _ = execute!(std::io::stdout(), EnableMouseCapture);
        let r = event_loop(terminal, app);
        let _ = execute!(
            std::io::stdout(),
            ratatui::crossterm::event::DisableMouseCapture
        );
        r
    })
}

/// The same, drawing on `/dev/tty` instead of stdout: for `commonkernel run`, whose stdout and
/// stderr are sent to a file while the cockpit is up (so the run's own output can't scribble
/// over the screen). Keys still come from the terminal.
pub fn run_on_tty(app: App, tty: std::fs::File) -> Result<()> {
    use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
    use ratatui::crossterm::{execute, terminal};
    terminal::enable_raw_mode()?;
    let mut out = tty;
    execute!(out, terminal::EnterAlternateScreen, EnableMouseCapture)?;
    let mut t = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(out))?;
    let result = event_loop(&mut t, app);
    let _ = execute!(
        t.backend_mut(),
        DisableMouseCapture,
        terminal::LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();
    result
}

fn event_loop<B: ratatui::backend::Backend>(
    terminal: &mut ratatui::Terminal<B>,
    mut app: App,
) -> Result<()>
where
    B::Error: Send + Sync + 'static,
{
    loop {
        terminal.draw(|f| draw(f, &mut app))?;
        // Wake for keys, and every quarter second so a live cockpit can refresh.
        if event::poll(std::time::Duration::from_millis(250))? {
            match event::read()? {
                TermEvent::Key(key) if key.kind == KeyEventKind::Press => {
                    if !app.handle(key.code) {
                        return Ok(());
                    }
                }
                // The wheel scrolls the page or the list it's over; it never selects.
                TermEvent::Mouse(m) => match m.kind {
                    MouseEventKind::ScrollUp => app.wheel(-3),
                    MouseEventKind::ScrollDown => app.wheel(3),
                    _ => {}
                },
                _ => {}
            }
        } else {
            app.tick();
        }
    }
}

/// What an answer page offers for an item: a question's own options; otherwise the two
/// decisions, worded for the kind of item.
fn answer_options(item: &crate::cockpit::WaitingWrite) -> Vec<String> {
    if item.is_question() {
        item.options()
    } else if item.is_access() {
        vec![
            "Grant: type the connection's registered name (commonkernel tools list)".into(),
            "Decline: type why (the agent reads it)".into(),
        ]
    } else if item.is_batch() {
        vec![
            format!(
                "Approve all {} calls (run in order; stops at the first failure)",
                item.calls_count()
            ),
            "Reject the whole batch (type why; the agent reads it)".into(),
        ]
    } else {
        vec![
            "Approve (your text, if any, goes to the agent as a note)".into(),
            "Reject (type why; the agent reads it)".into(),
        ]
    }
}
