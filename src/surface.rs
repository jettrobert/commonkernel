//! Surfaces: shared state agents in one run can read and write, through the proxy
//! (`POST /surface/<name>/<op>`). Mechanism only: five generic operations, no idea of what a
//! notebook, a board or an inbox is. Designs build those from these.
//!
//! - `read(key)`: the entry, or "no entry".
//! - `write(key, value)`: replace the entry with text.
//! - `append(key, value)`: add to the entry's list (making one if needed).
//! - `list(prefix)`: every key starting with `prefix`, with who last changed it.
//! - `claim(key)`: take the key if nobody has; fails, naming the holder, if someone did. Atomic:
//!   two agents claiming at once can't both win.
//!
//! Every operation is recorded (`surface.op`, raw = request and reply), so any surface's state at
//! any moment can be rebuilt from the log, and that's how surfaces outlive a run. Each has a
//! scope, declared as `name`, `name@swarm` or `name@project`:
//! - `run` (default): starts empty, ends with the run;
//! - `swarm`: shared by every run of the same swarm;
//! - `project`: shared by every run of the same project.
//!
//! At the start of a run, a swarm- or project-scoped surface is rebuilt by replaying the earlier
//! runs' recorded operations on it (`prior_ops`); entries from earlier runs carry who made them
//! as `agent (run-id)`. The store itself lives in memory for the run.

use std::collections::BTreeMap;
use std::sync::Mutex;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::event::Event;
use crate::log::LogReader;

/// Who shares a surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Run,
    Swarm,
    Project,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Run => "run",
            Scope::Swarm => "swarm",
            Scope::Project => "project",
        }
    }
}

/// `notes` → (notes, run); `claims@swarm`, `findings@project`.
pub fn parse_spec(spec: &str) -> Result<(String, Scope)> {
    let (name, scope) = spec.split_once('@').unwrap_or((spec, "run"));
    if name.is_empty() {
        bail!("a surface needs a name: {spec:?}");
    }
    let scope = match scope {
        "run" => Scope::Run,
        "swarm" => Scope::Swarm,
        "project" => Scope::Project,
        other => bail!("surface scope must be run, swarm or project, not {other:?}"),
    };
    Ok((name.to_string(), scope))
}

#[derive(Debug, Clone, PartialEq)]
enum Item {
    Text(String),
    List(Vec<String>),
    Claim,
}

#[derive(Debug, Clone)]
struct Entry {
    item: Item,
    /// The agent that last changed it (or holds the claim).
    by: String,
}

/// The outcome of one operation: whether it did what was asked, a short note for the event,
/// and the text handed back to the agent.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub ok: bool,
    pub note: String,
    pub reply: String,
}

/// Every surface of a run, by name. Only the names declared for the run exist.
pub struct Store {
    surfaces: BTreeMap<String, Mutex<BTreeMap<String, Entry>>>,
    scopes: BTreeMap<String, Scope>,
}

pub const OPS: &[&str] = &["read", "write", "append", "list", "claim"];

impl Store {
    /// The run's surfaces from their specs (`name`, `name@swarm`, `name@project`). A spec
    /// that doesn't parse is taken as a run-scoped name, as written.
    pub fn new(specs: &[String]) -> Store {
        let parsed: Vec<(String, Scope)> = specs
            .iter()
            .map(|s| parse_spec(s).unwrap_or((s.clone(), Scope::Run)))
            .collect();
        Store {
            surfaces: parsed
                .iter()
                .map(|(n, _)| (n.clone(), Mutex::new(BTreeMap::new())))
                .collect(),
            scopes: parsed.into_iter().collect(),
        }
    }

    pub fn scope_of(&self, name: &str) -> Scope {
        self.scopes.get(name).copied().unwrap_or(Scope::Run)
    }

    /// Every entry now: (surface, key, who last changed it, its text).
    pub fn contents(&self) -> Vec<(String, String, String, String)> {
        let mut out = vec![];
        for (name, s) in &self.surfaces {
            for (key, e) in s.lock().unwrap().iter() {
                out.push((
                    name.clone(),
                    key.clone(),
                    e.by.clone(),
                    render(&e.item, &e.by),
                ));
            }
        }
        out
    }

    pub fn names(&self) -> Vec<String> {
        self.surfaces.keys().cloned().collect()
    }

    /// Do `op` on surface `name` for `agent`. `args` is the request body: `{"key", "value"}`
    /// (`list` takes `{"prefix"}`).
    pub fn apply(&self, agent: &str, name: &str, op: &str, args: &Value) -> Outcome {
        let fail = |note: String| Outcome {
            ok: false,
            reply: note.clone(),
            note,
        };
        let Some(surface) = self.surfaces.get(name) else {
            return fail(format!(
                "no surface named {name:?} (this run has: {})",
                self.names().join(", ")
            ));
        };
        let key = args["key"].as_str().unwrap_or_default().to_string();
        let value = args["value"].as_str().map(String::from);
        if op != "list" && key.is_empty() {
            return fail(format!("{op} needs a key"));
        }
        let mut s = surface.lock().unwrap();
        match op {
            "read" => match s.get(&key) {
                Some(e) => Outcome {
                    ok: true,
                    note: format!("read {key} (last changed by {})", e.by),
                    reply: render(&e.item, &e.by),
                },
                None => Outcome {
                    ok: true,
                    note: format!("read {key}: no entry"),
                    reply: format!("no entry at {key:?}"),
                },
            },
            "write" => {
                let Some(v) = value else {
                    return fail("write needs a value".into());
                };
                let bytes = v.len();
                s.insert(
                    key.clone(),
                    Entry {
                        item: Item::Text(v),
                        by: agent.into(),
                    },
                );
                Outcome {
                    ok: true,
                    note: format!("wrote {key} ({bytes} B)"),
                    reply: format!("wrote {bytes} bytes to {key}"),
                }
            }
            "append" => {
                let Some(v) = value else {
                    return fail("append needs a value".into());
                };
                let e = s.entry(key.clone()).or_insert_with(|| Entry {
                    item: Item::List(vec![]),
                    by: agent.into(),
                });
                // Appending to a text entry turns it into a list starting with that text.
                if let Item::Text(t) = &e.item {
                    e.item = Item::List(vec![t.clone()]);
                }
                if e.item == Item::Claim {
                    return fail(format!("{key} is a claim; append to another key"));
                }
                let Item::List(list) = &mut e.item else {
                    unreachable!("made a list above")
                };
                list.push(v);
                let n = list.len();
                e.by = agent.into();
                Outcome {
                    ok: true,
                    note: format!("appended to {key} (now {n} entries)"),
                    reply: format!("appended; {key} has {n} entries"),
                }
            }
            "list" => {
                let prefix = args["prefix"].as_str().unwrap_or_default();
                let keys: Vec<String> = s
                    .iter()
                    .filter(|(k, _)| k.starts_with(prefix))
                    .map(|(k, e)| {
                        let what = match &e.item {
                            Item::Text(t) => format!("text, {} B", t.len()),
                            Item::List(l) => format!("list, {} entries", l.len()),
                            Item::Claim => "claimed".into(),
                        };
                        format!("{k} ({what}, by {})", e.by)
                    })
                    .collect();
                Outcome {
                    ok: true,
                    note: format!("listed {:?}: {} keys", prefix, keys.len()),
                    reply: if keys.is_empty() {
                        format!("no keys starting with {prefix:?}")
                    } else {
                        keys.join("\n")
                    },
                }
            }
            "claim" => match s.get(&key) {
                Some(e) => fail(format!("{key} is already taken by {}", e.by)),
                None => {
                    s.insert(
                        key.clone(),
                        Entry {
                            item: Item::Claim,
                            by: agent.into(),
                        },
                    );
                    Outcome {
                        ok: true,
                        note: format!("claimed {key}"),
                        reply: format!("you hold {key}"),
                    }
                }
            },
            other => fail(format!(
                "unknown operation {other:?} (one of {})",
                OPS.join(", ")
            )),
        }
    }
}

/// The state-changing operations recorded on swarm- or project-scoped surfaces of earlier runs
/// in the same swarm or project, in the order they happened: (who, surface, op, request), ready
/// to replay into a new run's store. `who` is `agent (run-id)`.
pub fn prior_ops(
    log: &dyn LogReader,
    project: &str,
    swarm: &str,
    specs: &[String],
) -> Result<Vec<(String, String, String, Value)>> {
    let wanted: Vec<(String, Scope)> = specs
        .iter()
        .filter_map(|s| parse_spec(s).ok())
        .filter(|(_, scope)| *scope != Scope::Run)
        .collect();
    if wanted.is_empty() {
        return Ok(vec![]);
    }
    let events = log.events_of_kinds(&["run.filed", "surface.op"])?;
    let mut filed: BTreeMap<String, (String, String)> = BTreeMap::new();
    for r in &events {
        if let Event::RunFiled { project, swarm } = &r.event {
            filed.insert(r.run_id.clone(), (project.clone(), swarm.clone()));
        }
    }
    let mut out = vec![];
    for r in &events {
        let Event::SurfaceOp {
            surface,
            op,
            ok,
            scope,
            ..
        } = &r.event
        else {
            continue;
        };
        if !ok || !matches!(op.as_str(), "write" | "append" | "claim") {
            continue;
        }
        let Some((_, want)) = wanted
            .iter()
            .find(|(n, s)| n == surface && s.as_str() == scope)
        else {
            continue;
        };
        let Some((p, sw)) = filed.get(&r.run_id) else {
            continue;
        };
        let same = match want {
            Scope::Project => p == project,
            Scope::Swarm => p == project && sw == swarm,
            Scope::Run => false,
        };
        if !same {
            continue;
        }
        let raw: Value = serde_json::from_slice(&r.raw).unwrap_or_default();
        out.push((
            format!("{} ({})", r.actor, r.run_id),
            surface.clone(),
            op.clone(),
            raw["request"].clone(),
        ));
    }
    Ok(out)
}

/// Every surface of a run as it ended: earlier runs' state carried over (swarm and project
/// scopes), then the run's own operations replayed in order. (surface, key, by, text).
pub fn at_end(
    log: &dyn LogReader,
    run_id: &str,
    events: &[crate::log::Record],
) -> Result<Vec<(String, String, String, String)>> {
    // The declared surfaces, or (a run without a config, or one that recorded operations on
    // surfaces it didn't declare) the ones its operations name, with their recorded scope.
    let mut specs = events
        .iter()
        .find_map(|r| match &r.event {
            Event::RunConfig(c) => Some(c.surfaces.clone()),
            _ => None,
        })
        .unwrap_or_default();
    for r in events {
        if let Event::SurfaceOp { surface, scope, .. } = &r.event {
            let spec = match scope.as_str() {
                "run" => surface.clone(),
                other => format!("{surface}@{other}"),
            };
            if !specs
                .iter()
                .any(|s| s.split('@').next() == Some(surface.as_str()))
            {
                specs.push(spec);
            }
        }
    }
    if specs.is_empty() {
        return Ok(vec![]);
    }
    let (project, swarm) = events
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
    let store = Store::new(&specs);
    let mine = format!("({run_id})");
    for (by, name, op, args) in prior_ops(log, &project, &swarm, &specs)? {
        if !by.ends_with(&mine) {
            store.apply(&by, &name, &op, &args);
        }
    }
    for r in events {
        if let Event::SurfaceOp {
            surface,
            op,
            ok: true,
            ..
        } = &r.event
            && matches!(op.as_str(), "write" | "append" | "claim")
        {
            let raw: Value = serde_json::from_slice(&r.raw).unwrap_or_default();
            store.apply(&r.actor, surface, op, &raw["request"]);
        }
    }
    Ok(store.contents())
}

fn render(item: &Item, by: &str) -> String {
    match item {
        Item::Text(t) => t.clone(),
        Item::List(l) => l
            .iter()
            .enumerate()
            .map(|(i, v)| format!("[{}] {v}", i + 1))
            .collect::<Vec<_>>()
            .join("\n"),
        Item::Claim => format!("claimed by {by}"),
    }
}

/// The request body an agent sends, for tests and the reference agent.
pub fn args(key: &str, value: Option<&str>) -> Value {
    match value {
        Some(v) => json!({"key": key, "value": v}),
        None => json!({"key": key}),
    }
}

/// A project surface as it stands now: every recorded write, append and claim on it, from
/// every run filed under the project, replayed in order. (key, by, text) per entry.
pub fn project_state(
    log: &dyn LogReader,
    project: &str,
    surface: &str,
) -> Result<Vec<(String, String, String)>> {
    let spec = format!("{surface}@project");
    let store = Store::new(std::slice::from_ref(&spec));
    for (by, n, op, args) in prior_ops(log, project, "", std::slice::from_ref(&spec))? {
        store.apply(&by, &n, &op, &args);
    }
    Ok(store
        .contents()
        .into_iter()
        .map(|(_, key, by, text)| (key, by, text))
        .collect())
}

/// Write (or append) to a project surface as you, outside any agent run: recorded in a small
/// run of its own filed under the project (swarm "Your notes"), so the next run of any swarm
/// that uses the surface at project scope sees it. Returns that run's id.
pub fn write_as_you(
    db: &std::path::Path,
    project: &str,
    surface: &str,
    key: &str,
    text: &str,
    append: bool,
) -> Result<String> {
    use crate::recorder::Recorder;
    let run_id = crate::run::new_run_id();
    let rec = Recorder::new(crate::log::SqliteLog::open(db)?, &run_id);
    let filed = Event::RunFiled {
        project: project.into(),
        swarm: "Your notes".into(),
    };
    rec.record("you", filed, b"", None)?;
    let op = if append { "append" } else { "write" };
    let raw = serde_json::json!({"request": {"key": key, "value": text}, "reply": format!("{op} by you")});
    rec.record(
        "you",
        Event::SurfaceOp {
            surface: surface.into(),
            op: op.into(),
            key: key.into(),
            ok: true,
            note: String::new(),
            scope: Scope::Project.as_str().into(),
        },
        serde_json::to_string_pretty(&raw)?.as_bytes(),
        None,
    )?;
    rec.record("you", Event::RunEnd { agents: 0 }, b"", None)?;
    Ok(run_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_five_operations() {
        let s = Store::new(&["notes".into()]);
        assert!(
            s.apply("a01", "notes", "write", &args("fed", Some("hold likely")))
                .ok
        );
        assert_eq!(
            s.apply("a02", "notes", "read", &args("fed", None)).reply,
            "hold likely"
        );
        s.apply("a02", "notes", "append", &args("log", Some("searched fed")));
        s.apply("a03", "notes", "append", &args("log", Some("searched btc")));
        assert_eq!(
            s.apply("a01", "notes", "read", &args("log", None)).reply,
            "[1] searched fed\n[2] searched btc"
        );
        let listed = s
            .apply("a01", "notes", "list", &json!({"prefix": ""}))
            .reply;
        assert!(
            listed.contains("fed (text, 11 B, by a01)")
                && listed.contains("log (list, 2 entries, by a03)")
        );
    }

    #[test]
    fn a_claim_has_one_winner() {
        let s = Store::new(&["board".into()]);
        assert!(s.apply("a01", "board", "claim", &args("market-7", None)).ok);
        let second = s.apply("a02", "board", "claim", &args("market-7", None));
        assert!(!second.ok);
        assert_eq!(second.reply, "market-7 is already taken by a01");
    }

    #[test]
    fn claims_are_atomic_across_threads() {
        let s = std::sync::Arc::new(Store::new(&["board".into()]));
        let winners: usize = (0..16)
            .map(|i| {
                let s = s.clone();
                std::thread::spawn(move || {
                    s.apply(&format!("a{i:02}"), "board", "claim", &args("x", None))
                        .ok
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| usize::from(h.join().unwrap()))
            .sum();
        assert_eq!(winners, 1);
    }

    #[test]
    fn scopes_parse() {
        assert_eq!(parse_spec("notes").unwrap(), ("notes".into(), Scope::Run));
        assert_eq!(
            parse_spec("claims@swarm").unwrap(),
            ("claims".into(), Scope::Swarm)
        );
        assert_eq!(
            parse_spec("findings@project").unwrap(),
            ("findings".into(), Scope::Project)
        );
        assert!(parse_spec("x@galaxy").is_err());
    }

    #[test]
    fn project_surfaces_carry_over_from_earlier_runs_of_the_project_only() {
        use crate::log::{NewRecord, SqliteLog};
        let log = SqliteLog::in_memory().unwrap();
        let add = |run: &str, actor: &str, event: Event, raw: &[u8]| {
            log.append(NewRecord {
                ts_ns: 0,
                wall_ns: 0,
                run_id: run,
                actor,
                event,
                raw,
                caused_by: None,
            })
            .unwrap();
        };
        let op = |surface: &str, op: &str, scope: &str| Event::SurfaceOp {
            surface: surface.into(),
            op: op.into(),
            key: "k".into(),
            ok: true,
            note: String::new(),
            scope: scope.into(),
        };
        let filed = |p: &str| Event::RunFiled {
            project: p.into(),
            swarm: "s".into(),
        };
        add("r1", "launcher", filed("Research"), b"");
        add(
            "r1",
            "a01",
            op("findings", "append", "project"),
            br#"{"request":{"key":"niches","value":"code review bots"}}"#,
        );
        add(
            "r1",
            "a01",
            op("findings", "read", "project"),
            br#"{"request":{"key":"niches"}}"#,
        );
        add(
            "r1",
            "a02",
            op("scratch", "write", "run"),
            br#"{"request":{"key":"x","value":"gone"}}"#,
        );
        add("r2", "launcher", filed("Other"), b"");
        add(
            "r2",
            "a01",
            op("findings", "append", "project"),
            br#"{"request":{"key":"niches","value":"elsewhere"}}"#,
        );

        let specs = vec!["findings@project".to_string(), "scratch".to_string()];
        let prior = prior_ops(&log, "Research", "s", &specs).unwrap();
        assert_eq!(
            prior.len(),
            1,
            "only the project's state-changing ops on project surfaces"
        );
        let store = Store::new(&specs);
        for (by, name, op, args) in &prior {
            store.apply(by, name, op, args);
        }
        let read = store.apply("a01", "findings", "read", &args("niches", None));
        assert_eq!(read.reply, "[1] code review bots");
        assert!(store.contents()[0].2.contains("a01 (r1)"));
    }

    #[test]
    fn only_declared_surfaces_exist() {
        let s = Store::new(&["notes".into()]);
        let r = s.apply("a01", "board", "read", &args("x", None));
        assert!(!r.ok && r.reply.contains("this run has: notes"));
    }
}
