//! The kill switch: stop an agent and its sub-agents, or a whole run, by stopping their
//! containers, and record who did it (`agent.kill`). And the gentler `close`: the person says
//! the run is over; the coordinator is told to finish and end. Both work from the cockpit
//! inside `run` and from a separate `commonkernel` looking at the same log.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

use crate::event::Event;
use crate::log::{LogReader, NewRecord, SqliteLog};

/// The running containers of a run, by agent name (`ck-<run>-<agent>`).
fn running(run_id: &str) -> Result<Vec<String>> {
    let prefix = format!("ck-{run_id}-");
    let out = Command::new("docker")
        .args(["ps", "--format", "{{.Names}}", "--filter"])
        .arg(format!("name={prefix}"))
        .output()
        .context("running docker ps")?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|n| n.strip_prefix(&prefix).map(String::from))
        .collect())
}

/// Stop `agent` and every agent spawned under it (`agent.*`), or with `None` every agent of
/// the run. Returns the agents stopped.
pub fn kill(db: &Path, run_id: &str, agent: Option<&str>, by: &str) -> Result<Vec<String>> {
    let targets: Vec<String> = running(run_id)?
        .into_iter()
        .filter(|a| match agent {
            None => true,
            Some(root) => a == root || a.starts_with(&format!("{root}.")),
        })
        .collect();
    // Nothing running, but the whole run asked to stop: a run kept open by writes waiting for
    // approval reads this and ends (rejecting them). One agent with nothing running: no-op.
    if targets.is_empty() && agent.is_some() {
        return Ok(vec![]);
    }
    let names: Vec<String> = targets.iter().map(|a| format!("ck-{run_id}-{a}")).collect();
    if !targets.is_empty() {
        Command::new("docker")
            .arg("kill")
            .args(&names)
            .output()
            .context("running docker kill")?;
    }
    let log = SqliteLog::open_existing(db)?;
    let Some(first) = log.events(run_id)?.into_iter().next() else {
        // Nothing recorded yet: the run is still resolving its keys (1Password prompts take
        // a while). Its process is known from the pid file; stop that.
        let pid_file = crate::home::dir()
            .join("runs")
            .join(format!("{run_id}.pid"));
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .with_context(|| format!("no run {run_id}"))?;
        anyhow::ensure!(
            agent.is_none(),
            "{run_id} has no agents yet; stop the whole run"
        );
        // SAFETY: a plain signal to a process this user started.
        let ok = unsafe { libc::kill(pid, libc::SIGTERM) } == 0;
        anyhow::ensure!(ok, "{run_id}'s process (pid {pid}) is already gone");
        let _ = std::fs::remove_file(&pid_file);
        return Ok(vec![format!(
            "the run's process (pid {pid}), before it recorded anything"
        )]);
    };
    let now = crate::recorder::now_wall_ns();
    let start = first.wall_ns - first.ts_ns as i64;
    let e = Event::AgentKill {
        by: by.into(),
        agents: targets.clone(),
    };
    let raw = match names.is_empty() {
        true => "nothing running; the run is told to stop waiting".to_string(),
        false => format!("docker kill {}", names.join(" ")),
    };
    log.append(NewRecord {
        ts_ns: (now - start).max(0) as u64,
        wall_ns: now,
        run_id,
        actor: by,
        event: e,
        raw: raw.as_bytes(),
        caused_by: None,
    })?;
    // The whole run: its process goes too (it may be busy with something other than agents,
    // e.g. draining a trace after the agents exited, 2026-10-27), unless it's this process.
    let mut stopped = targets;
    if agent.is_none() {
        let pid_file = crate::home::dir()
            .join("runs")
            .join(format!("{run_id}.pid"));
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .filter(|&pid| pid != std::process::id() as i32)
        {
            // SAFETY: a plain signal to a process this user started.
            if unsafe { libc::kill(pid, libc::SIGTERM) } == 0 {
                stopped.push(format!("the run's process (pid {pid})"));
                let _ = std::fs::remove_file(&pid_file);
            }
        }
    }
    Ok(stopped)
}

/// The person closes the run (Robert, 2026-10-26: "the day ends when I say"): recorded as
/// `run.close`, and the run's first agent (the coordinator) gets a note saying so, which
/// wakes it if it had finished. What "finishing" means is the design's (the swarm's rules);
/// the kernel only carries the signal. Nothing is stopped.
pub fn close(db: &Path, run_id: &str, note: &str) -> Result<String> {
    let log = SqliteLog::open_existing(db)?;
    let events = log.events(run_id)?;
    let first = events.first().with_context(|| format!("no run {run_id}"))?;
    anyhow::ensure!(
        !events
            .iter()
            .any(|r| matches!(r.event, Event::RunEnd { .. })),
        "{run_id} has already ended"
    );
    let coordinator = events
        .iter()
        .find_map(|r| match &r.event {
            Event::ContainerRun { agent, .. } => Some(agent.clone()),
            _ => None,
        })
        .with_context(|| format!("{run_id} started no agent"))?;
    let now = crate::recorder::now_wall_ns();
    log.append(NewRecord {
        ts_ns: (now - (first.wall_ns - first.ts_ns as i64)).max(0) as u64,
        wall_ns: now,
        run_id,
        actor: "you",
        event: Event::RunClose {
            by: "you".into(),
            note: note.into(),
        },
        raw: note.as_bytes(),
        caused_by: None,
    })?;
    drop(log);
    let text = format!(
        "[You closed the run. Nothing new starts. Finish what is in hand and what your rules call \
         for at the end of a run, then end.{}]",
        if note.is_empty() {
            String::new()
        } else {
            format!(" Note: {note}")
        }
    );
    crate::message::say(db, run_id, &coordinator, &text)?;
    Ok(coordinator)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::LogReader;

    #[test]
    fn closing_a_run_records_it_and_tells_the_coordinator() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("log.sqlite");
        let log = SqliteLog::open(&db).unwrap();
        log.append(NewRecord {
            ts_ns: 0,
            wall_ns: 1_000,
            run_id: "r",
            actor: "launcher",
            event: Event::ContainerRun {
                agent: "a01".into(),
                backend: "test".into(),
                container: "ck-r-a01".into(),
                argv: vec!["ck-agent".into()],
            },
            raw: b"",
            caused_by: None,
        })
        .unwrap();
        drop(log);
        assert_eq!(close(&db, "r", "see you tomorrow").unwrap(), "a01");
        let events = SqliteLog::open(&db).unwrap().events("r").unwrap();
        assert!(events.iter().any(|r| {
            r.actor == "you"
                && matches!(&r.event, Event::RunClose { note, .. } if note == "see you tomorrow")
        }));
        let note = events
            .iter()
            .find(|r| matches!(&r.event, Event::MessageSent { to, .. } if to == "a01"))
            .expect("a note to the coordinator");
        let text = String::from_utf8_lossy(&note.raw);
        assert!(
            text.contains("You closed the run") && text.contains("see you tomorrow"),
            "{text}"
        );
        assert!(close(&db, "nope", "").is_err());
    }
}
