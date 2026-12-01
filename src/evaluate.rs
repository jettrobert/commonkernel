//! `commonkernel evaluate`: run a workload's `evaluate` program against finished runs, as
//! often as it asks, and record what it reports. Nothing here knows what is being evaluated:
//! the program decides what a result is (a number, a verdict, text), when to look again
//! (`schedule`) and when it's finished (`done`).
//!
//! What the program sees, read-only, under /run:
//! - `run.json`: the run's id, start time and agents with the items each was given;
//! - `inputs/<path>`: every file the agents were given (`input.file` events);
//! - `outputs/<agent>/<path>`: every file each agent ended with (`output.file` events);
//! - `results.jsonl`: every result recorded for the run so far (its own and anyone else's);
//! - `surfaces/<name>.json`: each surface as the run left it, `{key: {by, text}}` (entries
//!   carried over from earlier runs of its swarm or project included).
//!
//! Results by `human` (`commonkernel review`) are recorded the same way.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::event::Event;
use crate::launcher::{DockerLauncher, Launcher};
use crate::log::{LogReader, Record, SqliteLog};
use crate::recorder::{Recorder, now_wall_ns};
use crate::workload::Workload;

/// When an evaluator hasn't said when to look again, look again after this long.
const DEFAULT_AGAIN: Duration = Duration::from_secs(3600);
/// When `--wait` gives up.
const GIVE_UP: Duration = Duration::from_secs(16 * 24 * 3600);
const EVALUATOR: &str = "evaluate";

/// One run that has an evaluator and isn't finished, and when it's next due (wall ns).
struct Pending {
    run_id: String,
    workload: Workload,
    due_ns: i64,
}

/// Runs to evaluate: the one named (run id), a swarm's runs (its name), or every run whose
/// workload has an evaluator. Only those whose evaluator hasn't said `done`.
fn find_pending(log: &SqliteLog, target: Option<&str>) -> Result<Vec<Pending>> {
    let marks = log.events_of_kinds(&[
        "run.config",
        "run.filed",
        "program.run",
        "eval.schedule",
        "eval.done",
    ])?;
    let mut workload_of: BTreeMap<String, String> = BTreeMap::new();
    let mut swarm_of: BTreeMap<String, String> = BTreeMap::new();
    let mut last_run: BTreeMap<String, i64> = BTreeMap::new();
    let mut next_at: BTreeMap<String, i64> = BTreeMap::new();
    let mut finished: Vec<String> = vec![];
    for r in &marks {
        match &r.event {
            Event::RunConfig(c) => {
                if let Some(sw) = &c.swarm {
                    workload_of.insert(r.run_id.clone(), sw.workload.clone());
                }
            }
            Event::RunFiled { swarm, .. } => {
                swarm_of.insert(r.run_id.clone(), swarm.clone());
            }
            Event::ProgramRun { role, .. } if role == EVALUATOR => {
                last_run.insert(r.run_id.clone(), r.wall_ns);
                next_at.remove(&r.run_id);
            }
            Event::EvalSchedule { at, .. } => {
                if let Some(t) = parse_utc(at) {
                    next_at.insert(r.run_id.clone(), t);
                }
            }
            Event::EvalDone { .. } => finished.push(r.run_id.clone()),
            _ => {}
        }
    }
    let mut workloads: BTreeMap<String, Option<Workload>> = BTreeMap::new();
    let mut out = vec![];
    for (run_id, name) in workload_of {
        if finished.contains(&run_id) {
            continue;
        }
        let wanted = match target {
            None => true,
            Some(t) => {
                t == run_id
                    || swarm_of
                        .get(&run_id)
                        .is_some_and(|s| crate::home::slug(s) == crate::home::slug(t))
            }
        };
        if !wanted {
            continue;
        }
        let w = workloads
            .entry(name.clone())
            .or_insert_with(|| Workload::load(&name).ok())
            .clone();
        let Some(w) = w.filter(|w| w.evaluate.is_some()) else {
            continue;
        };
        let due_ns = next_at.get(&run_id).copied().unwrap_or_else(|| {
            last_run
                .get(&run_id)
                .map_or(0, |t| t + DEFAULT_AGAIN.as_nanos() as i64)
        });
        out.push(Pending {
            run_id,
            workload: w,
            due_ns,
        });
    }
    if out.is_empty()
        && let Some(t) = target
    {
        bail!("no unfinished run or swarm {t:?} with an evaluator");
    }
    Ok(out)
}

/// `2026-10-26T23:00:00Z` (or with fractional seconds / `+00:00`) → wall ns.
fn parse_utc(s: &str) -> Option<i64> {
    let s = s.trim();
    let date = s.get(..10)?;
    let time = s.get(11..19)?;
    let mut d = date.split('-');
    let (y, m, day): (i32, u32, u32) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let mut t = time.split(':');
    let (h, mi, se): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    let days = crate::pricing::data::days_from_civil(y, m, day);
    Some(((days * 86_400) + h * 3600 + mi * 60 + se) * 1_000_000_000)
}

/// Evaluate the chosen runs once (all of them when named; otherwise those due), or with
/// `wait`, keep going as each comes due until every evaluator says it's done.
pub fn evaluate(db: &Path, target: Option<&str>, wait: bool) -> Result<()> {
    let started = std::time::Instant::now();
    let launcher = DockerLauncher::default();
    let mut first = true;
    loop {
        let log = SqliteLog::open_existing(db)?;
        let pending = find_pending(&log, target)?;
        drop(log);
        if pending.is_empty() {
            println!("nothing left to evaluate");
            return Ok(());
        }
        let now = now_wall_ns();
        for p in &pending {
            // Asked for by name the first time: run now, due or not.
            if p.due_ns <= now || (first && target.is_some()) {
                evaluate_run(db, &launcher, &p.run_id, &p.workload)?;
            }
        }
        first = false;
        if !wait {
            return Ok(());
        }
        if started.elapsed() > GIVE_UP {
            bail!("gave up after 16 days");
        }
        let log = SqliteLog::open_existing(db)?;
        let pending = find_pending(&log, target)?;
        let Some(next) = pending.iter().map(|p| p.due_ns).min() else {
            println!("every evaluator is done");
            return Ok(());
        };
        let wait_ns = (next - now_wall_ns()).max(60_000_000_000);
        eprintln!(
            "{} run{} still being evaluated; next at {} UTC",
            pending.len(),
            if pending.len() == 1 { "" } else { "s" },
            &crate::tui::utc(now_wall_ns() + wait_ns)[..16]
        );
        std::thread::sleep(Duration::from_nanos(wait_ns as u64));
    }
}

/// Give the evaluator the run's recorded inputs, outputs and results; record what it says.
fn evaluate_run(db: &Path, launcher: &DockerLauncher, run_id: &str, w: &Workload) -> Result<()> {
    let log = SqliteLog::open_existing(db)?;
    let events = log.events(run_id)?;
    let first = events.first().context("empty run")?;
    let start_wall_ns = first.wall_ns - first.ts_ns as i64;
    let dir = std::env::temp_dir().join(format!("commonkernel-{run_id}-evaluate"));
    let _ = std::fs::remove_dir_all(&dir);
    write_run_dir(&dir, run_id, start_wall_ns, &events)?;
    // Surfaces as the run left them (carried-over entries included): /run/surfaces/<name>.json.
    let mut by_surface: std::collections::BTreeMap<String, serde_json::Map<String, Value>> =
        Default::default();
    for (surface, key, by, text) in crate::surface::at_end(&log, run_id, &events)? {
        by_surface
            .entry(surface)
            .or_default()
            .insert(key, json!({"by": by, "text": text}));
    }
    std::fs::create_dir_all(dir.join("surfaces"))?;
    for (surface, entries) in by_surface {
        std::fs::write(
            dir.join("surfaces").join(format!("{surface}.json")),
            serde_json::to_vec_pretty(&entries)?,
        )?;
    }
    let rec = Arc::new(Recorder::resume(log, run_id, start_wall_ns));
    let prepared = launcher.prepare(&rec)?;
    let command = w
        .evaluate
        .clone()
        .expect("only runs with an evaluator are pending");
    let said = crate::program::run(
        &rec,
        launcher,
        &prepared,
        EVALUATOR,
        w,
        &[(dir.clone(), "/run", false)],
        &command,
    )?;
    let _ = std::fs::remove_dir_all(&dir);
    let mut results = 0;
    for m in said {
        let raw = m.to_string();
        if let Some(r) = m.get("result") {
            let e = Event::EvalResult {
                evaluator: EVALUATOR.into(),
                agent: r["agent"].as_str().map(String::from),
                item: r["item"].as_str().map(String::from),
                name: r["name"].as_str().unwrap_or("result").into(),
                value: r["value"].clone(),
                evidence: r["evidence"].as_str().unwrap_or_default().into(),
            };
            rec.record(EVALUATOR, e, raw.as_bytes(), None)?;
            results += 1;
        } else if let Some(s) = m.get("schedule") {
            let at = s["at"].as_str().unwrap_or_default().to_string();
            if parse_utc(&at).is_none() {
                eprintln!("{run_id}: evaluator asked for an unreadable time {at:?}");
                continue;
            }
            let e = Event::EvalSchedule {
                evaluator: EVALUATOR.into(),
                at,
                note: s["note"].as_str().unwrap_or_default().into(),
            };
            println!("  {}", e.summary());
            rec.record(EVALUATOR, e, raw.as_bytes(), None)?;
        } else if m.get("done").is_some() {
            let e = Event::EvalDone {
                evaluator: EVALUATOR.into(),
            };
            println!("  {}", e.summary());
            rec.record(EVALUATOR, e, raw.as_bytes(), None)?;
        }
    }
    println!("{run_id}: {results} results recorded");
    Ok(())
}

/// Lay out what the evaluator sees (see the module docs).
fn write_run_dir(dir: &Path, run_id: &str, start_wall_ns: i64, events: &[Record]) -> Result<()> {
    let write = |rel: &str, content: &[u8]| -> Result<()> {
        let to = dir.join(rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&to, content)?;
        Ok(())
    };
    let mut agents = json!({});
    let mut results = String::new();
    for r in events {
        match &r.event {
            Event::RunConfig(c) => {
                if let Some(sw) = &c.swarm {
                    for a in &sw.agents {
                        agents[&a.name] = json!({"items": a.items});
                    }
                }
            }
            Event::InputFile { path, .. } => write(&format!("inputs/{path}"), &r.raw)?,
            Event::OutputFile { agent, path, .. } if !r.raw.is_empty() => {
                write(&format!("outputs/{agent}/{path}"), &r.raw)?
            }
            Event::EvalResult { .. } => {
                let (_, payload) = r.event.to_columns();
                results.push_str(&payload);
                results.push('\n');
            }
            _ => {}
        }
    }
    let run = json!({
        "run_id": run_id,
        "started": crate::tui::utc(start_wall_ns),
        "agents": agents,
    });
    write("run.json", serde_json::to_vec_pretty(&run)?.as_slice())?;
    write("results.jsonl", results.as_bytes())?;
    std::fs::create_dir_all(dir.join("outputs"))?;
    std::fs::create_dir_all(dir.join("inputs"))?;
    Ok(())
}

/// `commonkernel review`: record a result given by a person, like any evaluator's.
pub fn review(
    db: &Path,
    run_id: &str,
    name: &str,
    value: Value,
    agent: Option<&str>,
    item: Option<&str>,
    note: &str,
) -> Result<()> {
    let log = SqliteLog::open_existing(db)?;
    let events = log.events(run_id)?;
    let first = events
        .first()
        .with_context(|| format!("no run {run_id} in {}", db.display()))?;
    let start_wall_ns = first.wall_ns - first.ts_ns as i64;
    let rec = Recorder::resume(log, run_id, start_wall_ns);
    let e = Event::EvalResult {
        evaluator: "human".into(),
        agent: agent.map(String::from),
        item: item.map(String::from),
        name: name.into(),
        value,
        evidence: note.into(),
    };
    println!("{run_id}: {}", e.summary());
    let raw = e.summary();
    rec.record("human", e, raw.as_bytes(), None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_parse_as_utc() {
        let t = parse_utc("2026-10-26T23:00:00Z").unwrap();
        assert_eq!(&crate::tui::utc(t)[..19], "2026-10-26T23:00:00");
        assert_eq!(parse_utc("2026-10-26T23:00:00.5+00:00"), Some(t));
        assert_eq!(parse_utc("tomorrow"), None);
    }
}
