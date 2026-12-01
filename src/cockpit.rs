//! The cockpit: a run as it happens. Computed from the run's events each time it refreshes
//! (never stored), like every other view:
//!
//! - **agents**: the spawn tree, each agent's current state from its latest events, its turns,
//!   and its spend against its budget;
//! - **contributions**: what agents add to the collective, newest first: surface writes,
//!   appends and claims, files, spawns, final answers, and the searches and fetches behind them;
//! - **spend** and **progress**: totals for the whole run.

use std::collections::BTreeMap;

use crate::event::Event;
use crate::model::{ActorKind, RunView, Status};
use crate::pricing::Pusd;

pub struct AgentRow {
    pub name: String,
    /// 0 for a starting agent, 1 for its children, …
    pub depth: usize,
    /// What it's doing now, read from its latest events.
    pub state: String,
    pub running: bool,
    pub failed: bool,
    pub turns: usize,
    pub spent: Option<Pusd>,
    pub budget: Option<Pusd>,
    /// Index into `RunView::actors`.
    pub actor: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Added to the collective: a surface write/append/claim, a file, a final answer.
    Wrote,
    /// A new agent.
    Spawned,
    /// Research behind it: a search or a fetch.
    Looked,
    /// Refused, failed or stopped.
    Problem,
    /// Agents talking to each other: a message, a broadcast, a reply.
    Talk,
}

pub struct Contribution {
    pub wall_ns: i64,
    pub agent: String,
    pub kind: Kind,
    /// One line: where it went and a glimpse of what.
    pub line: String,
    /// The event it came from (index into `RunView::events`).
    pub event: usize,
    /// A write to the run's deliverable.
    pub deliverable: bool,
}

/// The log's groups (each can be shown or hidden).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// Agents starting, spawning, stopping, ending, answering.
    Agents,
    /// Surface reads and writes, files.
    Writes,
    /// Searches and fetches.
    Research,
    /// Refusals, budget blocks, cut-off replies, errors, lost claims, quiet agents.
    Problems,
}

pub const GROUPS: [Group; 4] = [
    Group::Agents,
    Group::Writes,
    Group::Research,
    Group::Problems,
];

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Agents => "agents",
            Group::Writes => "writes & reads",
            Group::Research => "research",
            Group::Problems => "money & problems",
        }
    }
}

/// One line of the log.
pub struct Entry {
    pub wall_ns: i64,
    pub agent: String,
    pub group: Group,
    pub line: String,
    pub event: usize,
    /// A write to the deliverable: always shown, whatever the filters.
    pub deliverable: bool,
    /// Agents talking to each other: always shown, and drawn to stand out.
    pub talk: bool,
}

/// How long a running agent can go without recording anything before the log calls it quiet.
const QUIET_NS: i64 = 60_000_000_000;

/// A write waiting for a person, as the cockpit shows it. A question to the person is one too
/// (service `you`, tool `ask`; its options are numbered lines in `args`).
#[derive(Debug, Clone)]
pub struct WaitingWrite {
    /// The `service.call` event's id: what a decision names.
    pub id: i64,
    pub agent: String,
    pub service: String,
    pub tool: String,
    /// In the agent's words.
    pub reason: String,
    /// The arguments (or the request), as recorded.
    pub args: String,
    pub reviews: Vec<String>,
    pub wall_ns: i64,
    /// Left waiting by an earlier run (its id) and taken over by this one.
    pub carried_from: Option<String>,
    /// Questions you asked about it (`say --about`, `?` on its page) and the agent's replies:
    /// (from, text), oldest first.
    pub thread: Vec<(String, String)>,
    /// Not yours yet: why its agent must re-check it first (`action.recheck` without a later
    /// `action.confirmed`). Shown, never approved in bulk.
    pub recheck: Option<String>,
}

impl WaitingWrite {
    pub fn is_question(&self) -> bool {
        self.service == "you" && self.tool == "ask"
    }

    /// An agent asking for access to something it can't reach (granted with a connection's name).
    pub fn is_access(&self) -> bool {
        self.service == "you" && self.tool == "access"
    }

    /// Many calls staged as one action (▤): one decision runs or drops them all.
    pub fn is_batch(&self) -> bool {
        self.tool.starts_with("batch ")
    }

    pub fn calls_count(&self) -> usize {
        crate::service::calls_from_raw(&self.args).len()
    }

    /// A question's options, in order (`1. text` lines right after the question).
    pub fn options(&self) -> Vec<String> {
        self.args
            .lines()
            .take_while(|l| !l.trim().is_empty())
            .enumerate()
            .filter_map(|(i, l)| l.strip_prefix(&format!("{}. ", i)).map(String::from))
            .collect()
    }

    /// What the agent read and what each option leads to (`context:` after the options).
    pub fn context(&self) -> String {
        let rest = match self.args.split_once("\ncontext: ") {
            Some((_, r)) => r,
            None => return String::new(),
        };
        rest.split("\nkeys: ")
            .next()
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    /// Board keys the person should read with the question (`keys:` line).
    pub fn keys(&self) -> Vec<String> {
        self.args
            .lines()
            .find_map(|l| l.strip_prefix("keys: "))
            .map(|l| {
                l.split(',')
                    .map(|k| k.trim().to_string())
                    .filter(|k| !k.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }
}

pub struct Cockpit {
    /// Writes to outside services waiting for a person, oldest first.
    pub waiting: Vec<WaitingWrite>,
    /// What the run's own reads called things: id → name (a Slack channel, a Linear team or
    /// user, a HubSpot owner), so a write's `channel: C0AS6BCFYMP` can say which channel.
    pub names: std::collections::HashMap<String, String>,
    pub agents: Vec<AgentRow>,
    pub contributions: Vec<Contribution>,
    /// Everything notable, newest first (see `Group`).
    pub log: Vec<Entry>,
    /// What the run hands over, as declared.
    pub deliverable: Option<String>,
    pub spent: Pusd,
    /// The starting agents' budgets added up (children's come out of these).
    pub budgets: Option<Pusd>,
    pub cap: Option<Pusd>,
    pub credits: f64,
    pub spawned: usize,
    pub spawn_max: Option<usize>,
    pub searches: usize,
    pub fetches: usize,
    pub writes: usize,
    pub started_wall_ns: i64,
    /// When it ended (`run.end`); None while live.
    pub ended_wall_ns: Option<i64>,
    pub project: Option<(String, String)>,
}

/// A short, single-line glimpse of a text.
fn glimpse(text: &str, n: usize) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > n {
        format!("{}…", one.chars().take(n).collect::<String>())
    } else {
        one
    }
}

pub fn build(rv: &RunView) -> Cockpit {
    let mut c = Cockpit {
        waiting: vec![],
        names: names(rv),
        agents: vec![],
        contributions: vec![],
        log: vec![],
        deliverable: None,
        spent: 0,
        budgets: None,
        cap: None,
        credits: 0.0,
        spawned: 0,
        spawn_max: None,
        searches: 0,
        fetches: 0,
        writes: 0,
        // Nothing recorded yet (the run is just starting): count from now.
        started_wall_ns: rv
            .events
            .first()
            .map_or_else(crate::recorder::now_wall_ns, |r| r.wall_ns - r.ts_ns as i64),
        ended_wall_ns: None,
        project: None,
    };
    let mut budget_of: BTreeMap<String, Pusd> = BTreeMap::new();
    let mut killed: Vec<String> = vec![];
    let mut starting = 0usize;
    for (i, r) in rv.events.iter().enumerate() {
        let push = |c: &mut Cockpit, agent: &str, kind: Kind, line: String| {
            c.contributions.push(Contribution {
                wall_ns: r.wall_ns,
                agent: agent.into(),
                kind,
                line,
                event: i,
                deliverable: false,
            })
        };
        match &r.event {
            Event::RunConfig(cfg) => {
                c.cap = Some(cfg.proxy.spend_cap_pusd as Pusd);
                starting = cfg.swarm.as_ref().map_or(1, |s| s.agents.len());
                if let Some(s) = &cfg.spawn {
                    c.spawn_max = Some(s.max);
                    c.budgets = s.budget_pusd.map(|b| b as Pusd * starting as Pusd);
                }
            }
            Event::RunFiled { project, swarm } => {
                c.project = Some((project.clone(), swarm.clone()))
            }
            Event::RunEnd { .. } => c.ended_wall_ns = Some(r.wall_ns),
            Event::Cost(q) => c.spent += q.total().unwrap_or(0),
            Event::SearchRequest { query, .. } => {
                c.searches += 1;
                push(
                    &mut c,
                    &r.actor,
                    Kind::Looked,
                    format!("search {}", glimpse(query, 60)),
                );
            }
            Event::SearchResult { credits, .. } => c.credits += credits.unwrap_or(0.0),
            Event::ServiceCall {
                service,
                tool,
                held,
                ..
            } => {
                let args = glimpse(&String::from_utf8_lossy(&r.raw), 60);
                let (kind, line) = match (held, service == "you" && tool == "ask") {
                    (_, _) if service == "you" && tool == "access" => (
                        Kind::Talk,
                        format!(
                            "? wants access: {} (waiting for you)",
                            args.trim_start_matches("reason: ")
                        ),
                    ),
                    (_, true) => (
                        Kind::Talk,
                        format!(
                            "? asks you: {} (waiting for your answer)",
                            args.trim_start_matches("reason: ")
                        ),
                    ),
                    (true, _) => (
                        Kind::Problem,
                        format!("⏸ wants {service} {tool} {args} (waiting for approval)"),
                    ),
                    (false, _) => (Kind::Wrote, format!("{service} {tool} {args}")),
                };
                push(&mut c, &r.actor, kind, line);
            }
            Event::ActionDecision {
                action,
                approved,
                by,
                ..
            } => push(
                &mut c,
                by,
                if *approved {
                    Kind::Wrote
                } else {
                    Kind::Problem
                },
                format!(
                    "action {action} {} by {by}",
                    if *approved { "approved" } else { "rejected" }
                ),
            ),
            Event::MessageSent { to, reply_to, .. } => {
                let text = String::from_utf8_lossy(&r.raw);
                let line = match (reply_to, to.as_str()) {
                    (Some(_), _) => format!("replied to {to}: {}", glimpse(&text, 70)),
                    (None, "all") => format!("to everyone: {}", glimpse(&text, 70)),
                    (None, _) => format!("to {to}: {}", glimpse(&text, 70)),
                };
                push(&mut c, &r.actor, Kind::Talk, line);
            }
            Event::FetchRequest { url } if rv.actors.iter().any(|a| a.name == r.actor) => {
                c.fetches += 1;
                push(
                    &mut c,
                    &r.actor,
                    Kind::Looked,
                    format!("fetch {}", glimpse(url, 60)),
                );
            }
            Event::SurfaceOp {
                surface,
                op,
                key,
                ok,
                note,
                ..
            } if matches!(op.as_str(), "write" | "append" | "claim") => {
                let raw: serde_json::Value = serde_json::from_slice(&r.raw).unwrap_or_default();
                let value = raw["request"]["value"].as_str().unwrap_or_default();
                if *ok {
                    c.writes += 1;
                    let what = if value.is_empty() {
                        String::new()
                    } else {
                        format!(" \"{}\"", glimpse(value, 50))
                    };
                    push(
                        &mut c,
                        &r.actor,
                        Kind::Wrote,
                        format!("{surface}/{key} {op}{what}"),
                    );
                } else {
                    push(
                        &mut c,
                        &r.actor,
                        Kind::Problem,
                        format!("{surface}/{key} {op} failed: {note}"),
                    );
                }
            }
            Event::OutputFile {
                agent, path, bytes, ..
            } if *bytes > 0 => {
                c.writes += 1;
                push(
                    &mut c,
                    agent,
                    Kind::Wrote,
                    format!("wrote {path} · {bytes} B"),
                );
            }
            Event::AgentOutput { agent, .. } => {
                let text = String::from_utf8_lossy(&r.raw);
                push(
                    &mut c,
                    agent,
                    Kind::Wrote,
                    format!("answered \"{}\"", glimpse(&text, 60)),
                );
            }
            Event::AgentSpawn {
                parent,
                child,
                task,
                budget_pusd,
                refused,
                ..
            } => match refused {
                Some(why) => push(
                    &mut c,
                    parent,
                    Kind::Problem,
                    format!("spawn refused: {why}"),
                ),
                None => {
                    c.spawned += 1;
                    if let Some(b) = budget_pusd {
                        budget_of.insert(child.clone(), *b as Pusd);
                    }
                    let budget = budget_pusd.map_or(String::new(), |b| {
                        format!(" · {}", crate::pricing::usd_short(b as Pusd))
                    });
                    push(
                        &mut c,
                        parent,
                        Kind::Spawned,
                        format!("spawned {child}{budget} \"{}\"", glimpse(task, 50)),
                    );
                }
            },
            Event::AgentKill { by, agents } => {
                killed.extend(agents.iter().cloned());
                push(
                    &mut c,
                    by,
                    Kind::Problem,
                    format!("stopped {}", agents.join(", ")),
                );
            }
            _ => {}
        }
    }
    c.contributions.reverse();

    // Writes to outside services waiting for a person: held calls with no decision yet.
    let decided: std::collections::HashSet<i64> = rv
        .events
        .iter()
        .filter_map(|r| match &r.event {
            Event::ActionDecision { action, .. } => Some(*action),
            _ => None,
        })
        .collect();
    // Which held writes still wait for their agent's re-check (the latest of recheck /
    // confirmed wins).
    let mut recheck: std::collections::HashMap<i64, Option<String>> = Default::default();
    // The latest form of each updated item (`action.updated`, raw = the new recorded form).
    let mut updated: std::collections::HashMap<i64, String> = Default::default();
    for r in &rv.events {
        match &r.event {
            Event::ActionUpdated { action } => {
                updated.insert(*action, String::from_utf8_lossy(&r.raw).into_owned());
            }
            Event::ActionRecheck { action, why } => {
                recheck.insert(*action, Some(why.clone()));
            }
            Event::ActionConfirmed { action } => {
                recheck.insert(*action, None);
            }
            _ => {}
        }
    }
    for r in &rv.events {
        if let Event::ServiceCall {
            service,
            tool,
            held: true,
            ..
        } = &r.event
            && !decided.contains(&r.id)
        {
            let raw = updated
                .get(&r.id)
                .cloned()
                .unwrap_or_else(|| String::from_utf8_lossy(&r.raw).into_owned());
            let reason = raw
                .lines()
                .find_map(|l| l.strip_prefix("reason: "))
                .unwrap_or_default()
                .to_string();
            c.waiting.push(WaitingWrite {
                id: r.id,
                agent: r.actor.clone(),
                service: service.clone(),
                tool: tool.clone(),
                reason,
                args: raw,
                reviews: vec![],
                wall_ns: r.wall_ns,
                carried_from: None,
                thread: vec![],
                recheck: recheck.get(&r.id).cloned().flatten(),
            });
        }
        if let Event::ActionCarried {
            action,
            from_run,
            agent,
            service,
            tool,
        } = &r.event
            && !decided.contains(action)
            && !c.waiting.iter().any(|w| w.id == *action)
        {
            let raw = updated
                .get(action)
                .cloned()
                .unwrap_or_else(|| String::from_utf8_lossy(&r.raw).into_owned());
            let reason = raw
                .lines()
                .find_map(|l| l.strip_prefix("reason: "))
                .unwrap_or_default()
                .to_string();
            c.waiting.push(WaitingWrite {
                id: *action,
                agent: agent.clone(),
                service: service.clone(),
                tool: tool.clone(),
                reason,
                args: raw,
                reviews: vec![],
                wall_ns: r.wall_ns,
                carried_from: Some(from_run.clone()),
                thread: vec![],
                recheck: recheck.get(action).cloned().flatten(),
            });
        }
    }
    // The conversation on each waiting item: your questions about it (messages by you caused
    // by it) and the agents' replies to those (messages to you, reply_to one of them).
    for w in &mut c.waiting {
        let mut asked: Vec<i64> = vec![];
        for r in &rv.events {
            if let Event::MessageSent { to, reply_to, .. } = &r.event {
                let text = String::from_utf8_lossy(&r.raw).into_owned();
                if r.actor == "you" && r.caused_by == Some(w.id) {
                    asked.push(r.id);
                    w.thread.push(("you".into(), text));
                } else if to == "you"
                    && (reply_to.is_some_and(|m| asked.contains(&m)) || r.caused_by == Some(w.id))
                {
                    w.thread.push((r.actor.clone(), text));
                }
            }
        }
    }
    for r in &rv.events {
        if let Event::ActionReview { action, endorse } = &r.event
            && let Some(w) = c.waiting.iter_mut().find(|w| w.id == *action)
        {
            w.reviews.push(format!(
                "{} {}: {}",
                r.actor,
                if *endorse { "endorses" } else { "objects" },
                String::from_utf8_lossy(&r.raw)
            ));
        }
    }

    // The deliverable, and which writes went to it; then the log.
    let cfg = rv.events.iter().find_map(|r| match &r.event {
        Event::RunConfig(cfg) => Some(cfg),
        _ => None,
    });
    c.deliverable = cfg.and_then(|cfg| cfg.deliverable.clone());
    let surfaces: Vec<String> = cfg.map_or(vec![], |cfg| {
        cfg.surfaces
            .iter()
            .map(|s| s.split_once('@').map_or(s.as_str(), |(n, _)| n).to_string())
            .collect()
    });
    let d = c.deliverable.clone();
    for x in &mut c.contributions {
        x.deliverable = writes_deliverable(rv, x.event, d.as_deref(), &surfaces);
    }
    c.log = log_entries(
        rv,
        d.as_deref(),
        &surfaces,
        &killed,
        c.ended_wall_ns.is_none(),
    );

    // Agents as a tree: starting agents in order, each followed by its descendants.
    let agents: Vec<usize> = (0..rv.actors.len())
        .filter(|&i| rv.actors[i].kind == ActorKind::Agent)
        .collect();
    let starting_budget = c.budgets.map(|b| b / starting.max(1) as Pusd);
    let mut order: Vec<usize> = agents
        .iter()
        .copied()
        .filter(|&i| rv.actors[i].stats.parent.is_none())
        .collect();
    let mut tree: Vec<(usize, usize)> = vec![];
    fn add(rv: &RunView, agents: &[usize], at: usize, depth: usize, out: &mut Vec<(usize, usize)>) {
        out.push((at, depth));
        let name = &rv.actors[at].name;
        for &k in agents {
            if rv.actors[k].stats.parent.as_deref() == Some(name.as_str()) {
                add(rv, agents, k, depth + 1, out);
            }
        }
    }
    order.sort_by_key(|&i| rv.actors[i].name.clone());
    for i in order {
        add(rv, &agents, i, 0, &mut tree);
    }
    for (i, depth) in tree {
        let a = &rv.actors[i];
        let (state, running, failed) = state_of(rv, i, killed.contains(&a.name));
        c.agents.push(AgentRow {
            name: a.name.clone(),
            depth,
            state,
            running,
            failed,
            turns: a.stats.turns,
            spent: a.stats.cost,
            budget: budget_of.get(&a.name).copied().or(if depth == 0 {
                starting_budget
            } else {
                None
            }),
            actor: i,
        });
    }
    c
}

/// Does event `i` write to the deliverable `d`? A surface deliverable: a successful write,
/// append or claim on it. A file deliverable: an agent ending with that file, or opening it for
/// writing (strace sees `/work/<file>`).
fn writes_deliverable(rv: &RunView, i: usize, d: Option<&str>, surfaces: &[String]) -> bool {
    let Some(d) = d else { return false };
    let is_surface = surfaces.iter().any(|s| s == d);
    match &rv.events[i].event {
        Event::SurfaceOp {
            surface,
            op,
            ok: true,
            ..
        } => is_surface && surface == d && matches!(op.as_str(), "write" | "append" | "claim"),
        Event::OutputFile { path, .. } => !is_surface && path == d,
        Event::Openat { path, flags, .. } => {
            !is_surface
                && *path == format!("/work/{d}")
                && (flags.contains("O_WRONLY") || flags.contains("O_RDWR"))
        }
        _ => false,
    }
}

/// The log: everything notable, newest first, each in a group.
fn log_entries(
    rv: &RunView,
    d: Option<&str>,
    surfaces: &[String],
    killed: &[String],
    live: bool,
) -> Vec<Entry> {
    let mut out = vec![];
    for (i, r) in rv.events.iter().enumerate() {
        let owner = || rv.actors[rv.owner[i]].name.clone();
        let entry = match &r.event {
            Event::ContainerStart { agent, .. } => {
                Some((agent.clone(), Group::Agents, "started".to_string()))
            }
            Event::AgentSpawn {
                parent,
                child,
                task,
                budget_pusd,
                refused,
                ..
            } => Some(match refused {
                Some(why) => (
                    parent.clone(),
                    Group::Problems,
                    format!("spawn refused: {why}"),
                ),
                None => (
                    parent.clone(),
                    Group::Agents,
                    format!(
                        "spawned {child}{} \"{}\"",
                        budget_pusd.map_or(String::new(), |b| format!(
                            " · {}",
                            crate::pricing::usd_short(b as Pusd)
                        )),
                        glimpse(task, 50)
                    ),
                ),
            }),
            Event::AgentKill { by, agents } => Some((
                by.clone(),
                Group::Agents,
                format!("stopped {}", agents.join(", ")),
            )),
            Event::ContainerExit { agent, code, .. } => Some(if *code == 0 {
                (agent.clone(), Group::Agents, "ended".to_string())
            } else {
                (
                    agent.clone(),
                    Group::Problems,
                    format!("ended with exit {code}"),
                )
            }),
            Event::AgentOutput { agent, .. } => Some((
                agent.clone(),
                Group::Agents,
                format!(
                    "answered \"{}\"",
                    glimpse(&String::from_utf8_lossy(&r.raw), 60)
                ),
            )),
            Event::RunEnd { agents } => Some((
                "run".into(),
                Group::Agents,
                format!("run over · {agents} agents"),
            )),
            Event::SurfaceOp {
                surface,
                op,
                key,
                ok,
                note,
                ..
            } => {
                let raw: serde_json::Value = serde_json::from_slice(&r.raw).unwrap_or_default();
                let value = raw["request"]["value"].as_str().unwrap_or_default();
                let what = if value.is_empty() {
                    String::new()
                } else {
                    format!(" \"{}\"", glimpse(value, 50))
                };
                let writes = matches!(op.as_str(), "write" | "append" | "claim");
                Some(if writes && !ok {
                    (
                        r.actor.clone(),
                        Group::Problems,
                        format!("{op} {surface}/{key} failed: {note}"),
                    )
                } else if writes {
                    (
                        r.actor.clone(),
                        Group::Writes,
                        format!("{op} {surface}/{key}{what}"),
                    )
                } else {
                    // Reads and lists: who looked at whose work.
                    (
                        r.actor.clone(),
                        Group::Writes,
                        format!("{op} {surface}/{key} · {note}"),
                    )
                })
            }
            Event::OutputFile {
                agent, path, bytes, ..
            } if *bytes > 0 => Some((
                agent.clone(),
                Group::Writes,
                format!("ended with {path} · {bytes} B"),
            )),
            Event::Openat { path, .. } if writes_deliverable(rv, i, d, surfaces) => Some((
                r.actor.clone(),
                Group::Writes,
                format!("writing {}", path.trim_start_matches("/work/")),
            )),
            // Recorded by each agent when its brief changes (by the launcher, once, before
            // 2026-10-24).
            Event::KnowledgeGiven { docs, bytes, .. } => Some((
                if r.actor == "launcher" {
                    "run".into()
                } else {
                    r.actor.clone()
                },
                Group::Agents,
                format!(
                    "knowledge given: {} ({bytes} B)",
                    docs.iter()
                        .map(|d| format!("{}@{}", d.name, d.version))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
            Event::KnowledgeDecision {
                approved,
                by,
                version,
                ..
            } => Some((
                r.actor.clone(),
                Group::Writes,
                format!(
                    "knowledge change {} by {by}{}",
                    if *approved { "applied" } else { "rejected" },
                    version
                        .as_deref()
                        .map_or(String::new(), |v| format!(" (now v{v})"))
                ),
            )),
            // Agents talking: shown with the agents' own activity (group 1), so a question and
            // the change it causes sit next to each other.
            Event::MessageSent { to, reply_to, .. } => Some((
                r.actor.clone(),
                Group::Agents,
                format!(
                    "{} {}",
                    match (reply_to, to.as_str()) {
                        (Some(_), _) => format!("replied to {to}:"),
                        (None, "all") => "to everyone:".to_string(),
                        (None, _) => format!("to {to}:"),
                    },
                    glimpse(&String::from_utf8_lossy(&r.raw), 70)
                ),
            )),
            Event::AgentPeek { target } => Some((
                r.actor.clone(),
                Group::Agents,
                format!("looked at what {target} is doing"),
            )),
            Event::AgentWake { by, .. } => Some((
                r.actor.clone(),
                Group::Agents,
                format!("woken by {by}'s message"),
            )),
            Event::ServiceCall {
                service,
                tool,
                held,
                ..
            } => Some((
                r.actor.clone(),
                if *held {
                    Group::Problems
                } else {
                    Group::Writes
                },
                if service == "you" && tool == "ask" {
                    format!(
                        "? asks you: {}",
                        glimpse(&String::from_utf8_lossy(&r.raw), 60)
                            .trim_start_matches("reason: ")
                    )
                } else {
                    format!(
                        "{}{service} {tool} {}",
                        if *held {
                            "⏸ waiting for approval: "
                        } else {
                            ""
                        },
                        glimpse(&String::from_utf8_lossy(&r.raw), 60)
                    )
                },
            )),
            Event::ServiceResult {
                service, tool, ok, ..
            } => Some((
                "proxy".into(),
                if *ok { Group::Writes } else { Group::Problems },
                format!("{service} {tool}: {}", if *ok { "ok" } else { "failed" }),
            )),
            Event::ActionReview { action, endorse } => Some((
                r.actor.clone(),
                Group::Agents,
                format!(
                    "{} action {action}",
                    if *endorse { "endorses" } else { "objects to" }
                ),
            )),
            Event::ActionDecision {
                action,
                approved,
                by,
                ..
            } => Some((
                by.clone(),
                if *approved {
                    Group::Writes
                } else {
                    Group::Problems
                },
                format!(
                    "action {action} {} by {by}",
                    if *approved { "approved" } else { "rejected" }
                ),
            )),
            Event::KnowledgeProposal {
                doc,
                change,
                reason,
                ..
            } => Some((
                r.actor.clone(),
                Group::Writes,
                format!(
                    "proposed {change} to knowledge {doc}: {}",
                    glimpse(reason, 50)
                ),
            )),
            Event::SearchRequest { query, .. } => Some((
                r.actor.clone(),
                Group::Research,
                format!("search {}", glimpse(query, 60)),
            )),
            Event::FetchRequest { url } if rv.actors.iter().any(|a| a.name == r.actor) => Some((
                r.actor.clone(),
                Group::Research,
                format!("fetch {}", glimpse(url, 60)),
            )),
            Event::BudgetCheck {
                agent,
                allowed: false,
                limit_pusd,
                ..
            } => Some((
                agent.clone(),
                Group::Problems,
                format!(
                    "budget used up ({}): model call blocked",
                    crate::pricing::usd_short(*limit_pusd as Pusd)
                ),
            )),
            Event::HttpResponse { status } if *status >= 400 => {
                Some((owner(), Group::Problems, format!("HTTP {status}")))
            }
            Event::ToolResult {
                is_error: true,
                output,
                ..
            } => Some((
                r.actor.clone(),
                Group::Problems,
                format!("tool error: {}", glimpse(output, 70)),
            )),
            Event::AgentStderr { agent, line } => Some((
                agent.clone(),
                Group::Problems,
                format!("stderr: {}", glimpse(line, 70)),
            )),
            Event::SseChunk { event, .. }
                if event == "message_delta"
                    && String::from_utf8_lossy(&r.raw).contains("\"max_tokens\"") =>
            {
                Some((
                    owner(),
                    Group::Problems,
                    "reply cut off at the output limit".into(),
                ))
            }
            _ => None,
        };
        if let Some((agent, group, line)) = entry {
            out.push(Entry {
                wall_ns: r.wall_ns,
                agent,
                group,
                line,
                event: i,
                deliverable: writes_deliverable(rv, i, d, surfaces),
                talk: matches!(r.event, Event::MessageSent { .. } | Event::AgentPeek { .. }),
            });
        }
    }
    // Agents still running that haven't recorded anything for a while.
    if live {
        let now = crate::recorder::now_wall_ns();
        for a in rv.actors.iter().filter(|a| a.kind == ActorKind::Agent) {
            let Some(&last) = a.events.last() else {
                continue;
            };
            let quiet = now - rv.events[last].wall_ns;
            if matches!(a.stats.status, Status::Running)
                && !killed.contains(&a.name)
                && quiet > QUIET_NS
            {
                out.push(Entry {
                    wall_ns: now,
                    agent: a.name.clone(),
                    group: Group::Problems,
                    line: format!("quiet for {}s", quiet / 1_000_000_000),
                    event: last,
                    deliverable: false,
                    talk: false,
                });
            }
        }
    }
    out.sort_by_key(|e| std::cmp::Reverse(e.wall_ns));
    out
}

/// The deliverable as it stands, as Markdown: a surface's entries (including what carried over
/// from earlier runs of its swarm or project), or the file's latest content from each agent
/// that ended with it. None when the run declared no deliverable.
pub fn deliverable_text(rv: &RunView, log: &dyn crate::log::LogReader) -> Option<(String, String)> {
    let cfg = rv.events.iter().find_map(|r| match &r.event {
        Event::RunConfig(c) => Some(c.clone()),
        _ => None,
    })?;
    let d = cfg.deliverable.clone()?;
    let names: Vec<String> = cfg
        .surfaces
        .iter()
        .map(|s| s.split_once('@').map_or(s.as_str(), |(n, _)| n).to_string())
        .collect();
    let mut md = String::new();
    if names.contains(&d) {
        let (project, swarm) = rv
            .events
            .iter()
            .rev()
            .find_map(|r| match &r.event {
                Event::RunFiled { project, swarm } => Some((project.clone(), swarm.clone())),
                _ => None,
            })
            .unwrap_or_else(|| {
                (
                    crate::catalog::UNFILED_PROJECT.into(),
                    crate::catalog::UNFILED_SWARM.into(),
                )
            });
        let store = crate::surface::Store::new(&cfg.surfaces);
        let mine = format!("({})", rv.run_id);
        for (by, name, op, args) in
            crate::surface::prior_ops(log, &project, &swarm, &cfg.surfaces).ok()?
        {
            if !by.ends_with(&mine) {
                store.apply(&by, &name, &op, &args);
            }
        }
        for r in &rv.events {
            if let Event::SurfaceOp {
                surface,
                op,
                ok: true,
                ..
            } = &r.event
                && matches!(op.as_str(), "write" | "append" | "claim")
            {
                let raw: serde_json::Value = serde_json::from_slice(&r.raw).unwrap_or_default();
                store.apply(&r.actor, surface, op, &raw["request"]);
            }
        }
        for (surface, key, by, text) in store.contents() {
            if surface == d {
                md.push_str(&format!("## {key}\n_last by {by}_\n\n{text}\n\n"));
            }
        }
    } else {
        let mut latest: BTreeMap<String, String> = BTreeMap::new();
        for r in &rv.events {
            if let Event::OutputFile { agent, path, .. } = &r.event
                && *path == d
                && !r.raw.is_empty()
            {
                latest.insert(agent.clone(), String::from_utf8_lossy(&r.raw).into_owned());
            }
        }
        let several = latest.len() > 1;
        for (agent, text) in latest {
            if several {
                md.push_str(&format!("## from {agent}\n\n"));
            }
            md.push_str(&text);
            md.push_str("\n\n");
        }
    }
    if md.trim().is_empty() {
        md = "_Nothing written to it yet._".into();
    }
    Some((d, md))
}

/// What an agent is doing now, from its latest events: (label, still running, ended badly).
fn state_of(rv: &RunView, actor: usize, killed: bool) -> (String, bool, bool) {
    let a = &rv.actors[actor];
    // A stopped agent's process never reports its exit; the kill (or the container's exit,
    // which the launcher records) says it ended.
    if killed {
        return ("stopped".into(), false, true);
    }
    let container_exit = a.events.iter().find_map(|&i| match &rv.events[i].event {
        Event::ContainerExit { code, .. } => Some(*code as i32),
        _ => None,
    });
    let status = match (a.stats.status, container_exit) {
        (Status::Running, Some(code)) => Status::Exited(code),
        (s, _) => s,
    };
    match status {
        Status::Exited(0) => return ("done".into(), false, false),
        Status::Exited(code) => {
            let blocked = a.events.iter().any(|&i| {
                matches!(
                    rv.events[i].event,
                    Event::BudgetCheck { allowed: false, .. }
                )
            });
            let why = if blocked {
                "budget used up".into()
            } else {
                format!("failed (exit {code})")
            };
            return (why, false, true);
        }
        _ => {}
    }
    // Running: the latest thing it did that says what it's doing.
    for &i in a.events.iter().rev() {
        let r = &rv.events[i];
        let label = match &r.event {
            Event::HttpRequest { .. } if r.actor == a.name => "thinking".to_string(),
            Event::SseChunk { event, .. } if event == "message_delta" => "replied".into(),
            Event::ToolCall { name, input, .. } => {
                match (name.as_str(), input["action"].as_str()) {
                    ("file", Some("write")) => "writing".into(),
                    ("file", _) => "reading".into(),
                    ("search", _) => "searching".into(),
                    ("fetch", _) => "fetching".into(),
                    ("spawn", _) if input["wait"] == true => "waiting on a sub-agent".into(),
                    ("spawn", _) => "spawning".into(),
                    ("surface", _) => format!("surface {}", input["op"].as_str().unwrap_or("")),
                    (other, _) => other.to_string(),
                }
            }
            Event::ContainerRun { .. } | Event::ContainerStart { .. } => "starting".into(),
            _ => continue,
        };
        return (label, true, false);
    }
    ("starting".into(), true, false)
}

/// Names for ids, from what the run's services answered (`service.result` raw): every JSON
/// object with a string `id` and a `name` (or `real_name`, `title`, `key`, `email`) names
/// that id. A Slack channel (`is_channel`/`is_group`/`is_im` alongside) gets a `#`. Nothing
/// is looked up live: a name shown is one the run itself read (Robert, 2026-10-26: "channel:
/// C0AS6BCFYMP (name of the channel) so that I can see it").
pub fn names(rv: &RunView) -> std::collections::HashMap<String, String> {
    use serde_json::Value;
    fn walk(v: &Value, out: &mut std::collections::HashMap<String, String>) {
        match v {
            Value::Object(o) => {
                if let Some(id) = o.get("id").and_then(Value::as_str) {
                    let name = ["name", "real_name", "title", "key", "email"]
                        .iter()
                        .find_map(|k| o.get(*k).and_then(Value::as_str))
                        .map(String::from);
                    if let Some(n) = name {
                        let channel = ["is_channel", "is_group", "is_im", "is_mpim"]
                            .iter()
                            .any(|k| o.contains_key(*k));
                        out.entry(id.to_string()).or_insert(if channel {
                            format!("#{n}")
                        } else {
                            n
                        });
                    }
                }
                for x in o.values() {
                    walk(x, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = std::collections::HashMap::new();
    for r in &rv.events {
        if !matches!(r.event, Event::ServiceResult { .. }) {
            continue;
        }
        let Ok(outer) = serde_json::from_slice::<Value>(&r.raw) else {
            continue;
        };
        // The reply as recorded: a tool result whose text parts may hold `HTTP 200\n{json}`.
        let texts: Vec<&str> = outer["content"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect())
            .unwrap_or_default();
        if texts.is_empty() {
            walk(&outer, &mut out);
        }
        for t in texts {
            let body =
                t.split_once('\n').map_or(
                    t,
                    |(head, rest)| {
                        if head.starts_with("HTTP ") { rest } else { t }
                    },
                );
            if let Ok(v) = serde_json::from_str::<Value>(body.trim()) {
                walk(&v, &mut out);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{LogReader, NewRecord, SqliteLog};

    #[test]
    fn a_spawning_run_as_the_cockpit_sees_it() {
        let log = SqliteLog::in_memory().unwrap();
        let mut t = 0;
        let mut add = |actor: &str, event: Event, raw: &[u8]| {
            t += 1_000_000_000;
            log.append(NewRecord {
                ts_ns: t,
                wall_ns: t as i64,
                run_id: "r",
                actor,
                event,
                raw,
                caused_by: None,
            })
            .unwrap();
        };
        let exec = |pid| Event::Exec {
            pid,
            argv: vec!["ck-agent".into()],
            ppid: None,
        };
        let mut cfg = crate::seed::run_config("a01", "ck-r-a01");
        cfg.surfaces = vec!["findings@project".into()];
        cfg.deliverable = Some("findings".into());
        add("launcher", Event::RunConfig(Box::new(cfg)), b"");
        add("a01", exec(8), b"");
        add(
            "a01",
            Event::AgentSpawn {
                parent: "a01".into(),
                child: "a01.1".into(),
                task: "size the legal niche".into(),
                budget_pusd: Some(10_000_000_000),
                shared_workdir: false,
                refused: None,
                knowledge: None,
                tools: vec![],
            },
            b"size the legal niche",
        );
        add("a01.1", exec(9), b"");
        add(
            "a01.1",
            Event::SurfaceOp {
                surface: "findings".into(),
                op: "append".into(),
                key: "niches".into(),
                ok: true,
                note: String::new(),
                scope: "project".into(),
            },
            br#"{"request":{"key":"niches","value":"legal intake bots"},"reply":"appended"}"#,
        );
        add(
            "a01",
            Event::AgentSpawn {
                parent: "a01".into(),
                child: String::new(),
                task: "more".into(),
                budget_pusd: None,
                shared_workdir: false,
                refused: Some("this run allows 1 spawned agents, all used".into()),
                knowledge: None,
                tools: vec![],
            },
            b"more",
        );
        add(
            "you",
            Event::AgentKill {
                by: "you".into(),
                agents: vec!["a01.1".into()],
            },
            b"",
        );
        add("a01.1", Event::Exit { pid: 9, code: 137 }, b"");
        add(
            "launcher",
            Event::OutputFile {
                agent: "a01".into(),
                item: String::new(),
                path: "report.md".into(),
                bytes: 9,
            },
            b"# Report",
        );

        let rv = RunView::build("r", log.events("r").unwrap());
        let c = build(&rv);
        let tree: Vec<(String, usize)> =
            c.agents.iter().map(|a| (a.name.clone(), a.depth)).collect();
        assert_eq!(tree, [("a01".into(), 0), ("a01.1".into(), 1)]);
        assert!(c.agents[0].running, "a01 hasn't exited");
        assert_eq!(
            (c.agents[1].state.as_str(), c.agents[1].failed),
            ("stopped", true)
        );
        assert_eq!(c.agents[1].budget, Some(10_000_000_000));
        let feed: Vec<&str> = c.contributions.iter().map(|x| x.line.as_str()).collect();
        assert_eq!(feed[0], "wrote report.md · 9 B", "newest first");
        assert!(feed.contains(&"findings/niches append \"legal intake bots\""));
        assert!(
            feed.iter()
                .any(|l| l.starts_with("spawn refused: this run allows 1"))
        );
        assert!(feed.iter().any(|l| l.starts_with("spawned a01.1")));
        assert_eq!((c.spawned, c.writes), (1, 2));
        assert!(c.ended_wall_ns.is_none(), "no run.end yet: live");

        // The deliverable is the findings surface: the append to it is marked, the file isn't.
        assert_eq!(c.deliverable.as_deref(), Some("findings"));
        let marked: Vec<&str> = c
            .contributions
            .iter()
            .filter(|x| x.deliverable)
            .map(|x| x.line.as_str())
            .collect();
        assert_eq!(marked, ["findings/niches append \"legal intake bots\""]);
        // The log: each thing in its group, newest first.
        let groups: Vec<(Group, &str)> = c.log.iter().map(|e| (e.group, e.line.as_str())).collect();
        assert!(groups.contains(&(Group::Agents, "stopped a01.1")));
        assert!(
            groups
                .iter()
                .any(|(g, l)| *g == Group::Problems && l.starts_with("spawn refused"))
        );
        assert!(
            groups
                .iter()
                .any(|(g, l)| *g == Group::Writes && l.starts_with("append findings/niches"))
        );
        assert!(
            c.log
                .iter()
                .any(|e| e.deliverable && e.group == Group::Writes)
        );
        assert!(c.log.windows(2).all(|w| w[0].wall_ns >= w[1].wall_ns));
    }

    #[test]
    fn glimpses_are_one_short_line() {
        assert_eq!(super::glimpse("a\n  b   c", 10), "a b c");
        assert_eq!(super::glimpse("abcdefghijk", 5), "abcde…");
    }
}
