//! Reports: a structural primitive, not a structure (Robert, 2026-10-29). A report is a
//! program a package ships (like `prepare`, `check` and `evaluate`), run over facts the
//! kernel extracts from the log and the board for one project. The program decides what a
//! report is: its grouping, its words, what counts as open, whether there are clients or
//! days. The kernel decides only three things: which facts exist (`facts`), how the pages the
//! program writes are shown (the TUI and the command), and marks: keys on a surface that
//! only the person writes, declared by the program, bound to keys on the screen and written
//! as "you" (`mark`). The workday package's `day` report is the digest; other packages
//! will write other shapes over the same facts.
//!
//! Facts handed to the program (JSON lines, one object per line, in a folder):
//!   meta.json         {project, at: "YYYY-MM-DD", now_wall_ns, tz_offset_seconds}
//!   runs.jsonl        {run_id, swarm, started_wall_ns, ended_wall_ns?, alive}
//!   acts.jsonl        what the person did: {wall_ns, run_id, kind, action?, service?, tool?,
//!                     agent?, their_reason?, text, approved?, key?}
//!   landed.jsonl      writes that ran: {wall_ns, run_id, agent, service, tool, ok, action, reason}
//!   waiting.jsonl     {id, run_id, agent, service, tool, reason, recheck?, carried_by?, run_ended}
//!   questions.jsonl   {id, wall_ns, run_id, agent, question, options, context, keys,
//!                     answer?: {wall_ns, by, approved, text}}
//!   connections.json  {name: {tags: {…}, kind: "api"|"mcp"}}
//!   surfaces/<name>.jsonl   {key, by, text}, the project surface as it stands
//!
//! What the program writes to its output folder:
//!   index.json   {title, pages: [{name, title, file}], marks: [{name, key, prompt, page?,
//!                 surface, surface_key, mode: "replace"|"append", tell?: "coordinator"}]}
//!   <file>.md    one per page, Markdown

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::event::Event;
use crate::log::LogReader;
use crate::package::{Package, ReportSpec};

/// What a report program rendered.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Rendered {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pages: Vec<Page>,
    #[serde(default)]
    pub marks: Vec<Mark>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Page {
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub file: String,
    /// The page's Markdown, read from `file` (not in index.json).
    #[serde(default)]
    pub text: String,
}

/// A key on a surface that only the person writes, declared by the program.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Mark {
    pub name: String,
    /// The key on the screen (one character).
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub prompt: String,
    /// The page it belongs to (none: every page).
    #[serde(default)]
    pub page: Option<String>,
    pub surface: String,
    pub surface_key: String,
    /// `replace` (the mark is the latest text) or `append` (a list).
    #[serde(default = "replace")]
    pub mode: String,
    /// `coordinator`: the live run's coordinator is also messaged.
    #[serde(default)]
    pub tell: Option<String>,
}

fn replace() -> String {
    "replace".into()
}

impl Rendered {
    pub fn page(&self, name: &str) -> Option<&Page> {
        self.pages.iter().find(|p| p.name == name)
    }

    /// The marks that apply on a page.
    pub fn marks_on<'a>(&'a self, page: &str) -> impl Iterator<Item = &'a Mark> {
        self.marks
            .iter()
            .filter(move |m| m.page.as_deref().is_none_or(|p| p == page))
    }
}

pub fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// The report `name` (or the default) for a project: the packages the project's swarms
/// come from, else any installed package with one.
pub fn find(project: &str, name: Option<&str>) -> Result<(Package, String, ReportSpec)> {
    let packages = crate::package::installed()?;
    let mine: Vec<String> = crate::catalog::Recipe::all()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.project == project)
        .filter_map(|r| {
            r.run_args
                .iter()
                .position(|a| a == "--workload")
                .and_then(|i| r.run_args.get(i + 1))
                .and_then(|w| w.split('/').next())
                .map(String::from)
        })
        .collect();
    let candidates = packages
        .iter()
        .filter(|p| mine.is_empty() || mine.contains(&p.name))
        .flat_map(|p| p.reports.iter().map(move |(n, s)| (p, n, s)));
    let mut all: Vec<_> = candidates.collect();
    if all.is_empty() {
        all = packages
            .iter()
            .flat_map(|p| p.reports.iter().map(move |(n, s)| (p, n, s)))
            .collect();
    }
    let pick = match name {
        Some(n) => all.iter().find(|(_, name, _)| name.as_str() == n),
        None => all
            .iter()
            .find(|(_, _, s)| s.default)
            .or_else(|| all.first()),
    };
    match pick {
        Some((p, n, s)) => Ok(((*p).clone(), (*n).clone(), (*s).clone())),
        None => anyhow::bail!(
            "no report {} (installed: {})",
            name.map(|n| format!("named {n:?}")).unwrap_or_default(),
            all.iter()
                .map(|(p, n, _)| format!("{}/{n}", p.name))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn jsonl(path: &Path, rows: &[Value]) -> Result<()> {
    let mut out = String::new();
    for r in rows {
        out.push_str(&r.to_string());
        out.push('\n');
    }
    std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))
}

fn first_line_after(raw: &str, prefix: &str) -> String {
    raw.lines()
        .find_map(|l| l.strip_prefix(prefix))
        .unwrap_or_default()
        .to_string()
}

/// Extract a project's facts into `dir` (see the module doc for the files).
pub fn facts(
    log: &dyn LogReader,
    project: &str,
    at: NaiveDate,
    surfaces: &[String],
    dir: &Path,
) -> Result<()> {
    std::fs::create_dir_all(dir.join("surfaces"))?;
    let now = crate::recorder::now_wall_ns();
    let tz = chrono::Local::now().offset().local_minus_utc();
    std::fs::write(
        dir.join("meta.json"),
        json!({"project": project, "at": at.format("%Y-%m-%d").to_string(), "now_wall_ns": now, "tz_offset_seconds": tz})
            .to_string(),
    )?;

    let events = log.events_of_kinds(&[
        "run.filed",
        "run.end",
        "container.run",
        "service.call",
        "action.decision",
        "message.sent",
        "service.grant",
        "agent.kill",
        "run.close",
        "surface.op",
        "service.result",
    ])?;
    // Runs filed under the project.
    let mut runs: BTreeMap<String, Value> = BTreeMap::new();
    for r in &events {
        match &r.event {
            Event::RunFiled { project: p, swarm } if p == project => {
                runs.insert(
                    r.run_id.clone(),
                    json!({"run_id": r.run_id, "swarm": swarm, "started_wall_ns": r.wall_ns}),
                );
            }
            _ => {}
        }
    }
    for r in &events {
        if let Event::RunEnd { .. } = &r.event
            && let Some(v) = runs.get_mut(&r.run_id)
        {
            v["ended_wall_ns"] = json!(r.wall_ns);
        }
    }
    for (id, v) in runs.iter_mut() {
        v["alive"] = json!(
            v.get("ended_wall_ns").is_none() && crate::service::run_process_alive(id) == Some(true)
        );
    }
    let mine = |run: &str| runs.contains_key(run);
    jsonl(
        &dir.join("runs.jsonl"),
        &runs.values().cloned().collect::<Vec<_>>(),
    )?;

    let calls: std::collections::HashMap<i64, &crate::log::Record> = events
        .iter()
        .filter(|r| matches!(r.event, Event::ServiceCall { .. }))
        .map(|r| (r.id, r))
        .collect();
    let call_of = |id: i64| -> Option<(String, String, String, String)> {
        calls.get(&id).map(|c| match &c.event {
            Event::ServiceCall { service, tool, .. } => (
                service.clone(),
                tool.clone(),
                c.actor.clone(),
                String::from_utf8_lossy(&c.raw).into_owned(),
            ),
            _ => unreachable!(),
        })
    };

    let mut acts: Vec<Value> = vec![];
    let mut landed: Vec<Value> = vec![];
    let mut questions: BTreeMap<i64, Value> = BTreeMap::new();
    for r in &events {
        if !mine(&r.run_id) {
            continue;
        }
        match &r.event {
            Event::ServiceCall {
                service,
                tool,
                held: true,
                ..
            } if service == "you" && tool == "ask" => {
                let raw = String::from_utf8_lossy(&r.raw);
                let (args, question) = crate::service::pending_from_raw("you", "ask", &raw);
                questions.insert(
                    r.id,
                    json!({
                        "id": r.id, "wall_ns": r.wall_ns, "run_id": r.run_id, "agent": r.actor,
                        "question": question, "options": args["options"],
                        "context": first_line_after(&raw, "context: "),
                        "keys": first_line_after(&raw, "keys: ").split(',').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect::<Vec<_>>(),
                    }),
                );
            }
            Event::ServiceResult {
                service,
                tool,
                ok,
                action: Some(action),
            } => {
                let (agent, reason) = call_of(*action)
                    .map(|(_, _, a, raw)| (a, first_line_after(&raw, "reason: ")))
                    .unwrap_or_default();
                landed.push(json!({
                    "wall_ns": r.wall_ns, "run_id": r.run_id, "agent": agent, "service": service,
                    "tool": tool, "ok": ok, "action": action, "reason": reason,
                }));
            }
            Event::ActionDecision {
                action,
                approved,
                by,
                reason,
            } if by == "you" => {
                let (service, tool, agent, raw) = call_of(*action).unwrap_or_default();
                let their_reason = first_line_after(&raw, "reason: ");
                let keys: Vec<String> = first_line_after(&raw, "keys: ")
                    .split(',')
                    .chain(first_line_after(&raw, "for: ").split(','))
                    .map(|k| k.trim().to_string())
                    .filter(|k| !k.is_empty())
                    .collect();
                if let Some(q) = questions.get_mut(action) {
                    q["answer"] = json!({"wall_ns": r.wall_ns, "by": by, "approved": approved, "text": reason});
                }
                let kind = match (service.as_str(), tool.as_str(), *approved) {
                    ("you", "ask", true) => "answered",
                    ("you", "ask", false) => "declined",
                    ("you", _, true) => "granted",
                    ("you", _, false) => "declined",
                    (_, _, true) => "approved",
                    (_, _, false) => "rejected",
                };
                acts.push(json!({
                    "wall_ns": r.wall_ns, "run_id": r.run_id, "kind": kind, "action": action,
                    "service": service, "tool": tool, "agent": agent, "their_reason": their_reason,
                    "text": reason, "approved": approved, "keys": keys,
                }));
            }
            Event::MessageSent { to, .. } if r.actor == "you" => {
                let text = String::from_utf8_lossy(&r.raw).into_owned();
                // Outcomes the kernel sends in the person's name start with "["; the person's
                // own words don't.
                if text.starts_with('[') {
                    continue;
                }
                let about = r.caused_by.filter(|a| calls.contains_key(a));
                let (service, tool, agent, _) = about.and_then(call_of).unwrap_or_default();
                acts.push(json!({
                    "wall_ns": r.wall_ns, "run_id": r.run_id,
                    "kind": if about.is_some() { "asked" } else { "note" },
                    "action": about, "to": to, "service": service, "tool": tool, "agent": agent,
                    "text": text,
                }));
            }
            Event::ServiceGrant { service, to } => acts.push(json!({
                "wall_ns": r.wall_ns, "run_id": r.run_id, "kind": "granted", "service": service,
                "to": to, "text": format!("{service} to {to}"),
            })),
            Event::AgentKill { by, agents } if by == "you" => acts.push(json!({
                "wall_ns": r.wall_ns, "run_id": r.run_id, "kind": "stopped", "agents": agents,
                "text": if agents.is_empty() { "the whole run".to_string() } else { agents.join(", ") },
            })),
            Event::RunClose { by, note } if by == "you" => acts.push(json!({
                "wall_ns": r.wall_ns, "run_id": r.run_id, "kind": "closed", "text": note,
            })),
            Event::SurfaceOp { surface, op, key, .. } if r.actor == "you" => {
                let raw: Value = serde_json::from_slice(&r.raw).unwrap_or_default();
                acts.push(json!({
                    "wall_ns": r.wall_ns, "run_id": r.run_id, "kind": "mark", "surface": surface,
                    "op": op, "key": key, "text": raw["request"]["value"].as_str().unwrap_or_default(),
                }));
            }
            _ => {}
        }
    }
    acts.sort_by_key(|a| a["wall_ns"].as_i64().unwrap_or(0));
    landed.sort_by_key(|a| a["wall_ns"].as_i64().unwrap_or(0));
    jsonl(&dir.join("acts.jsonl"), &acts)?;
    jsonl(&dir.join("landed.jsonl"), &landed)?;
    jsonl(
        &dir.join("questions.jsonl"),
        &questions.into_values().collect::<Vec<_>>(),
    )?;

    let waiting: Vec<Value> = crate::service::waiting(log, None)?
        .into_iter()
        .filter(|w| mine(w.holder()))
        .map(|w| {
            let (_, reason) = crate::service::pending_from_raw(&w.service, &w.tool, &w.args);
            json!({
                "id": w.id, "run_id": w.run_id, "agent": w.agent, "service": w.service, "tool": w.tool,
                "reason": reason, "recheck": w.recheck, "carried_by": w.carried_by,
                "run_ended": w.run_ended, "thread": w.thread,
            })
        })
        .collect();
    jsonl(&dir.join("waiting.jsonl"), &waiting)?;

    let registry = crate::service::registry().unwrap_or_default();
    let connections: serde_json::Map<String, Value> = registry
        .tools
        .iter()
        .map(|(n, r)| {
            let mut tags = serde_json::Map::new();
            if let Some(c) = &r.client {
                tags.insert("client".into(), json!(c));
            }
            (
                n.clone(),
                json!({"tags": tags, "kind": if r.api.is_some() { "api" } else { "mcp" }}),
            )
        })
        .collect();
    std::fs::write(
        dir.join("connections.json"),
        Value::Object(connections).to_string(),
    )?;

    for s in surfaces {
        let rows: Vec<Value> = crate::surface::project_state(log, project, s)?
            .into_iter()
            .map(|(key, by, text)| json!({"key": key, "by": by, "text": text}))
            .collect();
        jsonl(&dir.join("surfaces").join(format!("{s}.jsonl")), &rows)?;
    }
    Ok(())
}

/// Run a package's report program over the project's facts and read what it rendered. The
/// program runs here, not in a container: it reads only the facts folder, which the person
/// installed the package to read, and a report has to come back in the time of a keypress.
pub fn render(
    log: &dyn LogReader,
    package: &Package,
    name: &str,
    spec: &ReportSpec,
    project: &str,
    at: NaiveDate,
) -> Result<Rendered> {
    let work = crate::home::dir().join("reports").join(format!(
        "{}-{}-{}",
        crate::home::slug(project),
        name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&work);
    let facts_dir = work.join("facts");
    let out_dir = work.join("out");
    std::fs::create_dir_all(&out_dir)?;
    facts(log, project, at, &spec.surfaces, &facts_dir)?;
    let program = package.dir.join(&spec.program);
    anyhow::ensure!(
        program.exists(),
        "report {name}: program {} not found in package {}",
        spec.program,
        package.name
    );
    let helpers = crate::home::program_helpers()?;
    let out = std::process::Command::new("python3")
        .arg("-I")
        .arg(&program)
        .arg(&facts_dir)
        .arg(&out_dir)
        .env("PYTHONPATH", &helpers)
        .env("CK_REPORT_AT", at.format("%Y-%m-%d").to_string())
        .env("CK_REPORT_PROJECT", project)
        .output()
        .with_context(|| format!("running {}", program.display()))?;
    if !out.status.success() {
        anyhow::bail!(
            "report {name} failed ({}):\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .rev()
                .take(8)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    let index = std::fs::read_to_string(out_dir.join("index.json"))
        .with_context(|| format!("report {name} wrote no index.json"))?;
    let mut rendered: Rendered =
        serde_json::from_str(&index).with_context(|| format!("report {name}: index.json"))?;
    for p in &mut rendered.pages {
        let file = if p.file.is_empty() {
            format!("{}.md", p.name)
        } else {
            p.file.clone()
        };
        p.text = std::fs::read_to_string(out_dir.join(&file))
            .with_context(|| format!("report {name}: page {}", file))?;
        if p.title.is_empty() {
            p.title = p.name.clone();
        }
    }
    if rendered.title.is_empty() {
        rendered.title = if spec.title.is_empty() {
            name.to_string()
        } else {
            spec.title.clone()
        };
    }
    let _ = std::fs::remove_dir_all(&work);
    Ok(rendered)
}

/// The person's mark: written to the surface as "you" (`surface::write_as_you`); with
/// `tell: coordinator`, the live run's coordinator is messaged too. Returns what happened.
pub fn mark(db: &Path, project: &str, m: &Mark, text: &str) -> Result<String> {
    anyhow::ensure!(!text.trim().is_empty(), "say it in a few words");
    crate::surface::write_as_you(
        db,
        project,
        &m.surface,
        &m.surface_key,
        text.trim(),
        m.mode == "append",
    )?;
    if m.tell.as_deref() != Some("coordinator") {
        return Ok(format!("{} recorded as you", m.name));
    }
    let log = crate::log::SqliteLog::open_existing(db)?;
    let filed = log.events_of_kinds(&["run.filed", "run.end"])?;
    let ended: std::collections::HashSet<&str> = filed
        .iter()
        .filter(|r| matches!(r.event, Event::RunEnd { .. }))
        .map(|r| r.run_id.as_str())
        .collect();
    let live = filed
        .iter()
        .rev()
        .filter(|r| matches!(&r.event, Event::RunFiled { project: p, .. } if p == project))
        .map(|r| r.run_id.clone())
        .find(|id| {
            !ended.contains(id.as_str()) && crate::service::run_process_alive(id) == Some(true)
        });
    drop(log);
    let Some(run_id) = live else {
        return Ok(format!(
            "{} recorded as you; no run of {project} is up, so the next run's coordinator reads it at start",
            m.name
        ));
    };
    let to = crate::message::coordinator_of(db, &run_id)?;
    crate::message::say(
        db,
        &run_id,
        &to,
        &format!(
            "[Operator, {} ({}): {}]",
            m.name,
            m.surface_key,
            text.trim()
        ),
    )?;
    Ok(format!(
        "{} recorded as you; {to} in {run_id} is told now",
        m.name
    ))
}

/// Where a report's working folder lives (tests look there).
pub fn work_dir() -> PathBuf {
    crate::home::dir().join("reports")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{NewRecord, SqliteLog};

    #[test]
    fn facts_cover_runs_acts_landed_questions_waiting_and_surfaces() {
        let log = SqliteLog::in_memory().unwrap();
        let mut n = 0;
        let mut rec = |run: &str, actor: &str, event: Event, raw: &str, caused_by| {
            n += 1;
            log.append(NewRecord {
                ts_ns: n,
                wall_ns: 1_700_000_000_000_000_000 + n as i64 * 1_000_000_000,
                run_id: run,
                actor,
                event,
                raw: raw.as_bytes(),
                caused_by,
            })
            .unwrap()
        };
        rec(
            "d1",
            "launcher",
            Event::RunFiled {
                project: "P".into(),
                swarm: "S".into(),
            },
            "",
            None,
        );
        rec(
            "other",
            "launcher",
            Event::RunFiled {
                project: "Q".into(),
                swarm: "S".into(),
            },
            "",
            None,
        );
        let call = rec(
            "d1",
            "a01",
            Event::ServiceCall {
                service: "crm".into(),
                tool: "update".into(),
                held: true,
                approved_by: None,
            },
            "{}\nreason: close the deal",
            None,
        );
        rec(
            "d1",
            "you",
            Event::ActionDecision {
                action: call,
                approved: true,
                by: "you".into(),
                reason: "".into(),
            },
            "",
            Some(call),
        );
        rec(
            "d1",
            "proxy",
            Event::ServiceResult {
                service: "crm".into(),
                tool: "update".into(),
                action: Some(call),
                ok: true,
            },
            "{}",
            Some(call),
        );
        let q = rec(
            "d1",
            "a01",
            Event::ServiceCall {
                service: "you".into(),
                tool: "ask".into(),
                held: true,
                approved_by: None,
            },
            "reason: Go?\n1. yes\n2. no\n\ncontext: because\nkeys: work/acme/x",
            None,
        );
        rec(
            "d1",
            "you",
            Event::ActionDecision {
                action: q,
                approved: true,
                by: "you".into(),
                reason: "yes".into(),
            },
            "yes",
            Some(q),
        );
        // Still waiting: a write in the other project's run (left out) and one here.
        rec(
            "d1",
            "a01",
            Event::ServiceCall {
                service: "crm".into(),
                tool: "delete".into(),
                held: true,
                approved_by: None,
            },
            "{}\nreason: later",
            None,
        );
        rec(
            "other",
            "a01",
            Event::ServiceCall {
                service: "crm".into(),
                tool: "delete".into(),
                held: true,
                approved_by: None,
            },
            "{}\nreason: not ours",
            None,
        );
        rec(
            "d1",
            "a01",
            Event::SurfaceOp {
                surface: "board".into(),
                op: "write".into(),
                key: "work/acme/x".into(),
                ok: true,
                note: String::new(),
                scope: "project".into(),
            },
            r#"{"request":{"key":"work/acme/x","value":"status: open"}}"#,
            None,
        );
        let tmp = tempfile::tempdir().unwrap();
        facts(
            &log,
            "P",
            NaiveDate::from_ymd_opt(2026, 10, 29).unwrap(),
            &["board".into()],
            tmp.path(),
        )
        .unwrap();
        let read = |f: &str| -> Vec<Value> {
            std::fs::read_to_string(tmp.path().join(f))
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        };
        let runs = read("runs.jsonl");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["run_id"], "d1");
        let acts = read("acts.jsonl");
        assert_eq!(acts.len(), 2);
        assert_eq!(acts[0]["kind"], "approved");
        assert_eq!(acts[0]["their_reason"], "close the deal");
        assert_eq!(acts[1]["kind"], "answered");
        assert_eq!(acts[1]["keys"][0], "work/acme/x");
        let landed = read("landed.jsonl");
        assert_eq!(landed.len(), 1);
        assert_eq!(landed[0]["reason"], "close the deal");
        let questions = read("questions.jsonl");
        assert_eq!(questions[0]["answer"]["text"], "yes");
        assert_eq!(questions[0]["context"], "because");
        let waiting = read("waiting.jsonl");
        assert_eq!(waiting.len(), 1, "only this project's");
        assert_eq!(waiting[0]["reason"], "later");
        let board = read("surfaces/board.jsonl");
        assert_eq!(board[0]["key"], "work/acme/x");
        let meta: Value =
            serde_json::from_str(&std::fs::read_to_string(tmp.path().join("meta.json")).unwrap())
                .unwrap();
        assert_eq!(meta["at"], "2026-10-29");
    }
}
