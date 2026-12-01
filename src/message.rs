//! Messages between agents (`--messages`): the "interruption email". An agent can see who else
//! is running (`roster`), look at what any of them is doing (`peek`, answered from the
//! recording), and send them a message (`send`). Mechanism only: who talks to whom, and about
//! what, is the swarm's design.
//!
//! Delivery works the way Claude Code and Codex steer a running agent: never mid-reply or
//! mid-tool. The recipient's loop asks for its inbox before each model call (`inbox`), so a
//! message lands after its current tool calls finish, at the end of its conversation, and is
//! recorded as `message.delivered`. An agent that was about to finish keeps going while
//! messages are waiting. A sender can wait for the reply (`wait`), up to `WAIT_MAX`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::event::Event;
use crate::pricing::{Pusd, usd_exact};
use crate::recorder::Recorder;

/// The longest a sender can block waiting for a reply.
pub const WAIT_MAX: Duration = Duration::from_secs(180);

/// Something that can start a finished agent again to read a message (the run's spawner).
pub trait Waker: Send + Sync {
    /// Start `agent` again from its last recorded conversation; an error says why not.
    fn wake(&self, agent: &str, by: &str, message: i64, caused_by: i64) -> Result<(), String>;
    /// What `agent` has spent and may spend, when it has a budget of its own.
    fn budget(&self, _agent: &str) -> Option<Budget> {
        None
    }
}

/// An agent's budget as another agent may see it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Budget {
    pub spent: Pusd,
    pub limit: Option<Pusd>,
}

impl Budget {
    /// It can't take another model step. On 2026-10-26 ck-agent.6 ran out at $2 and its
    /// coordinator, seeing only "finished", messaged it (waking it into another refusal)
    /// and waited for an answer that could never come.
    pub fn used_up(&self) -> bool {
        self.limit.is_some_and(|l| self.spent >= l)
    }

    pub fn describe(&self) -> String {
        match self.limit {
            None => format!("{} spent, no limit of its own", usd_exact(self.spent)),
            Some(l) if self.used_up() => format!(
                "BUDGET USED UP: {} of {} spent; it can't take another step or be woken. If its \
                 work matters, spawn a replacement with part of your budget and tell it what \
                 this one found (its notes, its messages)",
                usd_exact(self.spent),
                usd_exact(l)
            ),
            Some(l) => format!(
                "{} of {} budget spent, {} left",
                usd_exact(self.spent),
                usd_exact(l),
                usd_exact(l - self.spent)
            ),
        }
    }
}

/// A message waiting for its recipient.
#[derive(Clone, Debug)]
pub struct Pending {
    /// The `message.sent` event's id.
    pub id: i64,
    pub from: String,
    pub text: String,
    pub reply_to: Option<i64>,
}

/// A run's agents and the messages waiting for each.
#[derive(Default)]
pub struct Mailbox {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// `message.sent` events this process has posted (so a note recorded from another process,
    /// read back from the log, is posted once).
    posted: HashSet<i64>,
    /// Every agent of the run, in the order they started (spawned ones as they're spawned).
    roster: Vec<String>,
    ended: HashSet<String>,
    queues: HashMap<String, Vec<Pending>>,
}

impl Mailbox {
    pub fn new(names: &[String]) -> Mailbox {
        let m = Mailbox::default();
        for n in names {
            m.join(n);
        }
        m
    }

    pub fn join(&self, name: &str) {
        let mut s = self.state.lock().unwrap();
        if !s.roster.iter().any(|n| n == name) {
            s.roster.push(name.into());
        }
    }

    /// The agent has ended: messages to it are refused from now on.
    pub fn end(&self, name: &str) {
        self.state.lock().unwrap().ended.insert(name.into());
    }

    /// (name, still running) for every agent.
    pub fn roster(&self) -> Vec<(String, bool)> {
        let s = self.state.lock().unwrap();
        s.roster
            .iter()
            .map(|n| (n.clone(), !s.ended.contains(n)))
            .collect()
    }

    /// Who a message to `to` would reach: one running agent, or every other running agent for
    /// `all`. An error says why nobody would get it.
    pub fn recipients(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
        let s = self.state.lock().unwrap();
        if to == "all" {
            let all: Vec<String> = s
                .roster
                .iter()
                .filter(|n| *n != from && !s.ended.contains(*n))
                .cloned()
                .collect();
            return match all.is_empty() {
                true => Err("no other agent is running".into()),
                false => Ok(all),
            };
        }
        if to == from {
            return Err("that's you".into());
        }
        // The person: only recorded (no inbox); the cockpit shows it on the action it answers.
        if to == "you" {
            return Ok(vec!["you".into()]);
        }
        if !s.roster.iter().any(|n| n == to) {
            return Err(format!("no agent {to:?} (roster: {})", s.roster.join(", ")));
        }
        if s.ended.contains(to) {
            return Err(format!("{to} has finished and can't receive messages"));
        }
        Ok(vec![to.into()])
    }

    pub fn post(&self, to: &[String], p: Pending) {
        let mut s = self.state.lock().unwrap();
        s.posted.insert(p.id);
        for t in to {
            s.queues.entry(t.clone()).or_default().push(p.clone());
        }
    }

    /// Notes you sent from another process (`commonkernel say`, the cockpit): `message.sent`
    /// by "you" in the log that this process hasn't posted yet. Posted to each recipient, and
    /// a finished recipient is woken. Returns the latest event id seen.
    pub fn apply_notes(&self, rec: &Recorder, waker: Option<&dyn Waker>, after: i64) -> i64 {
        let run = rec.run_id.clone();
        let notes = rec.with_log(|l| {
            l.recent_by(&run, "you", &["message.sent"], 200)
                .unwrap_or_default()
        });
        let mut latest = after;
        for r in notes.into_iter().rev() {
            if r.id <= after {
                continue;
            }
            latest = latest.max(r.id);
            if self.state.lock().unwrap().posted.contains(&r.id) {
                continue;
            }
            let Event::MessageSent { recipients, .. } = &r.event else {
                continue;
            };
            let text = match r.caused_by {
                // `say --about`: a question about one of the agent's actions, to answer.
                Some(about) => format!(
                    "[Question from you about your action {about} (message {}); answer with the \
                     message tool: op send, to you, reply_to {}. If the answer changes what you \
                     propose, update {about} in place (ask {{update: {about}, …}} for a question, \
                     service update {{action: {about}, …}} for a write) rather than asking again.]\n{}",
                    r.id,
                    r.id,
                    String::from_utf8_lossy(&r.raw)
                ),
                None => String::from_utf8_lossy(&r.raw).into_owned(),
            };
            self.post(
                recipients,
                Pending {
                    id: r.id,
                    from: "you".into(),
                    text,
                    reply_to: None,
                },
            );
            for who in recipients {
                if !self.is_running(who)
                    && self.revive(who)
                    && let Some(w) = waker
                    && let Err(why) = w.wake(who, "you", r.id, r.id)
                {
                    self.end(who);
                    eprintln!("{who} couldn't be woken for your note: {why}");
                }
            }
        }
        latest
    }

    /// Everything waiting for `who`, oldest first.
    pub fn take(&self, who: &str) -> Vec<Pending> {
        std::mem::take(
            self.state
                .lock()
                .unwrap()
                .queues
                .entry(who.into())
                .or_default(),
        )
    }

    /// The reply to message `id` waiting for `who`, if it has come (it's taken out of the queue).
    pub fn take_reply(&self, who: &str, id: i64) -> Option<Pending> {
        let mut s = self.state.lock().unwrap();
        let q = s.queues.entry(who.into()).or_default();
        let i = q.iter().position(|p| p.reply_to == Some(id))?;
        Some(q.remove(i))
    }

    /// Mark a finished agent as running again; false if it wasn't finished (or isn't known),
    /// so two messages arriving together wake it once.
    pub fn revive(&self, name: &str) -> bool {
        self.state.lock().unwrap().ended.remove(name)
    }

    pub fn is_running(&self, name: &str) -> bool {
        let s = self.state.lock().unwrap();
        s.roster.iter().any(|n| n == name) && !s.ended.contains(name)
    }
}

/// Record a note from you to `to` (an agent, or `all`) in a run, from another process; the run
/// posts it (`Mailbox::apply_notes`). Returns the `message.sent` event's id.
/// The run's coordinator: its first agent (the first `container.run`).
pub fn coordinator_of(db: &std::path::Path, run_id: &str) -> anyhow::Result<String> {
    use crate::log::LogReader;
    let log = crate::log::SqliteLog::open_existing(db)?;
    // Only the container starts, across runs: a live run's lean events run to hundreds of
    // thousands of rows, and this is called from the digest's note while the person waits.
    log.events_of_kinds(&["container.run"])?
        .into_iter()
        .filter(|r| r.run_id == run_id)
        .find_map(|r| match r.event {
            Event::ContainerRun { agent, .. } => Some(agent),
            _ => None,
        })
        .ok_or_else(|| anyhow::anyhow!("{run_id} has no agent yet"))
}

pub fn say(db: &std::path::Path, run_id: &str, to: &str, text: &str) -> anyhow::Result<i64> {
    say_about(db, run_id, to, text, None)
}

/// A note about one of the agent's actions (`about`: the held call's id): delivered as a
/// question the agent is asked to answer (message tool, to `you`, reply_to the note), and
/// shown with the action in the cockpit and `commonkernel actions`. Robert, 2026-10-27:
/// "I'd love some way to ask a question to the ticket item".
pub fn say_about(
    db: &std::path::Path,
    run_id: &str,
    to: &str,
    text: &str,
    about: Option<i64>,
) -> anyhow::Result<i64> {
    use crate::log::{LogReader, NewRecord, SqliteLog};
    use anyhow::Context;
    let log = SqliteLog::open_existing(db)?;
    let events = log.events(run_id)?;
    let first = events.first().with_context(|| format!("no run {run_id}"))?;
    anyhow::ensure!(
        !events
            .iter()
            .any(|r| matches!(r.event, Event::RunEnd { .. })),
        "{run_id} has ended; nobody is there to read a note"
    );
    anyhow::ensure!(
        crate::service::run_process_alive(run_id) != Some(false),
        "{run_id}'s process is gone (its window closed?); nobody is there to read a note. \
         Start the next run: it takes over what this one left waiting"
    );
    // Every agent the run started or spawned, for `all`.
    let mut agents: Vec<String> = vec![];
    for r in &events {
        match &r.event {
            Event::ContainerRun { agent, .. } if !agents.contains(agent) => {
                agents.push(agent.clone())
            }
            _ => {}
        }
    }
    let recipients = match to {
        "all" => agents,
        one => {
            anyhow::ensure!(
                agents.iter().any(|a| a == one),
                "no agent {one} in {run_id} (agents: {})",
                agents.join(", ")
            );
            vec![one.to_string()]
        }
    };
    let now = crate::recorder::now_wall_ns();
    log.append(NewRecord {
        ts_ns: (now - (first.wall_ns - first.ts_ns as i64)).max(0) as u64,
        wall_ns: now,
        run_id,
        actor: "you",
        event: Event::MessageSent {
            to: to.into(),
            recipients,
            reply_to: None,
        },
        raw: text.as_bytes(),
        caused_by: about,
    })
}

/// How a delivered message reads in the recipient's conversation.
pub fn as_delivered(p: &Pending) -> String {
    match p.reply_to {
        Some(to) => format!(
            "[Reply from {} to your message {to} (message {})]\n{}",
            p.from, p.id, p.text
        ),
        // Word from the kernel (an action's outcome) isn't something to reply to.
        None if p.from == "you" => p.text.clone(),
        None => format!(
            "[Message from {} (message {}). Reply with the message tool: op send, to {}, \
             reply_to {}.]\n{}",
            p.from, p.id, p.from, p.id, p.text
        ),
    }
}

/// One message operation for `agent`: `roster`, `peek` (`agent`), `send` (`to`, `text`,
/// `reply_to`, `wait`), `inbox` (the agent's loop, before each model call).
pub fn op(
    rec: &Recorder,
    agent: &str,
    mb: &Mailbox,
    waker: Option<&dyn Waker>,
    op: &str,
    args: &Value,
    caused_by: i64,
) -> Value {
    match op {
        "roster" => {
            let lines: Vec<String> = mb
                .roster()
                .into_iter()
                .map(|(n, running)| {
                    let you = if n == agent { " (you)" } else { "" };
                    format!("{n}{you}: {}", if running { "running" } else { "finished" })
                })
                .collect();
            json!({"ok": true, "reply": lines.join("\n")})
        }
        "peek" => {
            let target = args["agent"].as_str().unwrap_or_default();
            if !mb.roster().iter().any(|(n, _)| n == target) {
                return json!({"ok": false, "error": format!("no agent {target:?}; op roster lists them")});
            }
            let text = peek(rec, target, mb.is_running(target), waker);
            let e = Event::AgentPeek {
                target: target.into(),
            };
            let _ = rec.record(agent, e, text.as_bytes(), Some(caused_by));
            json!({"ok": true, "reply": text})
        }
        "send" => send(rec, agent, mb, waker, args, caused_by),
        "inbox" => {
            let waiting = mb.take(agent);
            for p in &waiting {
                let e = Event::MessageDelivered {
                    message: p.id,
                    from: p.from.clone(),
                };
                let _ = rec.record(agent, e, p.text.as_bytes(), Some(caused_by));
            }
            let texts: Vec<String> = waiting.iter().map(as_delivered).collect();
            json!({"ok": true, "messages": texts})
        }
        other => {
            json!({"ok": false, "error": format!("unknown message op {other:?} (roster, peek, send)")})
        }
    }
}

fn send(
    rec: &Recorder,
    agent: &str,
    mb: &Mailbox,
    waker: Option<&dyn Waker>,
    args: &Value,
    caused_by: i64,
) -> Value {
    let to = args["to"].as_str().unwrap_or_default();
    let text = args["text"].as_str().unwrap_or_default();
    if to.is_empty() || text.trim().is_empty() {
        return json!({"ok": false, "error": "send needs to (an agent's name, or all) and text"});
    }
    // A message to one agent that has finished wakes it, when the run can (broadcasts reach
    // only running agents).
    let asleep = to != "all"
        && to != agent
        && waker.is_some()
        && mb.roster().iter().any(|(n, running)| n == to && !running);
    // A finished agent with no budget left can't be woken: say so now, instead of waking it
    // into a refusal and leaving the sender waiting.
    if asleep
        && let Some(b) = waker.and_then(|w| w.budget(to))
        && b.used_up()
    {
        return json!({"ok": false, "error": format!("{to} has finished and can't be woken: {}", b.describe())});
    }
    let recipients = match asleep {
        true => vec![to.to_string()],
        false => match mb.recipients(agent, to) {
            Ok(r) => r,
            Err(why) => return json!({"ok": false, "error": why}),
        },
    };
    let reply_to = args["reply_to"].as_i64();
    let e = Event::MessageSent {
        to: to.into(),
        recipients: recipients.clone(),
        reply_to,
    };
    let id = match rec.record(agent, e, text.as_bytes(), Some(caused_by)) {
        Ok(id) => id,
        Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
    };
    mb.post(
        &recipients,
        Pending {
            id,
            from: agent.into(),
            text: text.into(),
            reply_to,
        },
    );
    let mut sent = format!(
        "message {id} sent to {}; it reaches them after their current tool calls finish",
        recipients.join(", ")
    );
    if asleep && mb.revive(to) {
        match waker
            .expect("asleep needs a waker")
            .wake(to, agent, id, caused_by)
        {
            Ok(()) => {
                sent = format!(
                    "message {id} sent to {to}, which had finished: it has been woken to read it"
                )
            }
            Err(why) => {
                mb.end(to);
                return json!({"ok": false, "error": format!("{to} has finished and couldn't be woken: {why}")});
            }
        }
    }
    if args["wait"].as_bool() != Some(true) || recipients.len() != 1 {
        return json!({"ok": true, "reply": sent});
    }
    // Wait for the reply, while the recipient is still running.
    let start = Instant::now();
    while start.elapsed() < WAIT_MAX {
        if let Some(p) = mb.take_reply(agent, id) {
            let e = Event::MessageDelivered {
                message: p.id,
                from: p.from.clone(),
            };
            let _ = rec.record(agent, e, p.text.as_bytes(), Some(caused_by));
            return json!({"ok": true, "reply": format!("{sent}\n\n{}", as_delivered(&p))});
        }
        if !mb.is_running(&recipients[0]) {
            return json!({"ok": true, "reply": format!("{sent}\n{} finished without replying", recipients[0])});
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    json!({"ok": true, "reply": format!(
        "{sent}\nno reply within {} s; if one comes, it arrives like any message",
        WAIT_MAX.as_secs()
    )})
}

/// A note from the kernel itself (actor `launcher`) to one agent: recorded as a message, put
/// in its inbox, and the agent woken if it has finished. Used when the kernel knows something
/// the agent can't: a child ended, nothing has happened for a long while, the run was closed.
pub fn note_from_kernel(
    rec: &Recorder,
    mb: &Mailbox,
    waker: Option<&dyn Waker>,
    to: &str,
    text: &str,
    caused_by: Option<i64>,
) -> Option<i64> {
    let e = Event::MessageSent {
        to: to.into(),
        recipients: vec![to.into()],
        reply_to: None,
    };
    let id = rec.record("launcher", e, text.as_bytes(), caused_by).ok()?;
    mb.post(
        std::slice::from_ref(&to.to_string()),
        Pending {
            id,
            from: "launcher".into(),
            text: text.into(),
            reply_to: None,
        },
    );
    if !mb.is_running(to)
        && mb.revive(to)
        && let Some(w) = waker
        && let Err(why) = w.wake(to, "launcher", id, caused_by.unwrap_or(id))
    {
        mb.end(to);
        eprintln!("{to} couldn't be woken for the kernel's note: {why}");
    }
    Some(id)
}

/// What `target` is doing, from the recording: its task, its latest actions, and what it has
/// written to surfaces.
fn peek(rec: &Recorder, target: &str, running: bool, waker: Option<&dyn Waker>) -> String {
    let run = rec.run_id.clone();
    let (argv, calls, writes) = rec.with_log(|l| {
        (
            l.container_argv(&run, target).ok().flatten(),
            l.recent_by(&run, target, &["tool.call"], 12)
                .unwrap_or_default(),
            l.recent_by(&run, target, &["surface.op"], 40)
                .unwrap_or_default(),
        )
    });
    let mut out = format!(
        "{target} ({})\n",
        if running { "running" } else { "finished" }
    );
    if let Some(b) = waker.and_then(|w| w.budget(target)) {
        out.push_str(&format!("Budget: {}\n", b.describe()));
    }
    if let Some(task) = argv.as_ref().and_then(|a| a.last()) {
        out.push_str(&format!("Task: {}\n", clip(task, 400)));
    }
    out.push_str("\nLatest actions (newest last):\n");
    if calls.is_empty() {
        out.push_str("- none yet\n");
    }
    for r in calls.iter().rev() {
        if let Event::ToolCall { name, input, .. } = &r.event {
            out.push_str(&format!("- {}\n", describe(name, input)));
        }
    }
    let mut written: Vec<String> = vec![];
    for r in writes.iter().rev() {
        if let Event::SurfaceOp {
            surface,
            op,
            key,
            ok: true,
            ..
        } = &r.event
            && matches!(op.as_str(), "write" | "append")
        {
            let raw: Value = serde_json::from_slice(&r.raw).unwrap_or_default();
            let value = raw["request"]["value"].as_str().unwrap_or_default();
            let first = value
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or_default();
            let line = format!("- {surface}/{key}: {}", clip(first, 120));
            written.retain(|w| !w.starts_with(&format!("- {surface}/{key}:")));
            written.push(line);
        }
    }
    out.push_str("\nWritten to surfaces:\n");
    if written.is_empty() {
        out.push_str("- nothing yet\n");
    }
    for w in written {
        out.push_str(&w);
        out.push('\n');
    }
    out
}

/// One tool call in a few words.
fn describe(name: &str, input: &Value) -> String {
    let s = |k: &str| input[k].as_str().unwrap_or_default().to_string();
    match name {
        "search" => format!("search: {}", clip(&s("query"), 120)),
        "fetch" => format!("fetch: {}", s("url")),
        "file" => format!("file {}: {}", s("action"), s("path")),
        "surface" => format!("surface {} {} {}", s("surface"), s("op"), s("key")),
        "knowledge" => format!("knowledge {} {}", s("op"), s("doc")),
        "spawn" => format!("spawn: {}", clip(&s("task"), 100)),
        "message" => match s("op").as_str() {
            "send" => format!("message to {}: {}", s("to"), clip(&s("text"), 100)),
            op => format!("message {op} {}", s("agent")),
        },
        other => other.to_string(),
    }
}

fn clip(s: &str, n: usize) -> String {
    let s = s.replace('\n', " ");
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipients_are_running_agents_only() {
        let m = Mailbox::new(&["a01".into(), "a02".into(), "a03".into()]);
        assert_eq!(m.recipients("a01", "all").unwrap(), ["a02", "a03"]);
        m.end("a03");
        assert_eq!(m.recipients("a01", "all").unwrap(), ["a02"]);
        assert!(m.recipients("a01", "a03").unwrap_err().contains("finished"));
        assert!(m.recipients("a01", "a09").unwrap_err().contains("roster"));
        assert!(m.recipients("a01", "a01").is_err());
    }

    #[test]
    fn replies_can_be_taken_out_of_turn() {
        let m = Mailbox::new(&["a01".into(), "a02".into()]);
        let p = |id, reply_to| Pending {
            id,
            from: "a02".into(),
            text: "t".into(),
            reply_to,
        };
        m.post(&["a01".into()], p(5, None));
        m.post(&["a01".into()], p(6, Some(1)));
        assert_eq!(m.take_reply("a01", 1).map(|p| p.id), Some(6));
        assert_eq!(m.take("a01").iter().map(|p| p.id).collect::<Vec<_>>(), [5]);
        assert!(m.take("a01").is_empty());
    }
}
