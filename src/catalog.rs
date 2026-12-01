//! Projects, swarms and runs: how runs are grouped, and the numbers that compare them.
//!
//! - A **project** is a goal that swarms are compared on ("Polymarket Swarm").
//! - A **swarm** is a recipe: a workload, how many agents, how the work reaches them (the
//!   coordination method), which tools and keys. Saved as a file and run by name, so the same
//!   swarm can be run again and its runs compared (`Recipe`).
//! - A **run** is one execution of a swarm, recorded in the log. Its `run.filed` event says
//!   which project and swarm it belongs to; runs without one are "Unfiled".
//!
//! The overview numbers are computed from a few kinds of event across all runs (never stored),
//! like every other number on screen.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::event::Event;
use crate::home;
use crate::log::{LogReader, RunSummary};

pub const UNFILED_PROJECT: &str = "Unfiled";
pub const UNFILED_SWARM: &str = "(no swarm)";

/// A saved swarm: what `commonkernel run "<name>"` runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    pub name: String,
    pub project: String,
    /// The `commonkernel run` options this swarm runs with, as you would type them (paths made
    /// absolute when saved, so it runs the same from any directory). Keys appear only as
    /// references (`op://…`, a variable name in an env file), never as values.
    pub run_args: Vec<String>,
}

impl Recipe {
    pub fn path(&self) -> PathBuf {
        home::projects_dir()
            .join(home::slug(&self.project))
            .join("swarms")
            .join(format!("{}.json", home::slug(&self.name)))
    }

    pub fn save(&self) -> Result<PathBuf> {
        let path = self.path();
        std::fs::create_dir_all(path.parent().expect("recipe path has a folder"))?;
        let mut text = serde_json::to_vec_pretty(self)?;
        text.push(b'\n');
        std::fs::write(&path, text)?;
        Ok(path)
    }

    /// Every saved swarm, in every project.
    pub fn all() -> Result<Vec<Recipe>> {
        let mut out = vec![];
        let Ok(projects) = std::fs::read_dir(home::projects_dir()) else {
            return Ok(out);
        };
        for p in projects.flatten() {
            let Ok(swarms) = std::fs::read_dir(p.path().join("swarms")) else {
                continue;
            };
            for f in swarms.flatten() {
                let path = f.path();
                if path.extension().is_some_and(|e| e == "json") {
                    let text = std::fs::read_to_string(&path)?;
                    out.push(
                        serde_json::from_str(&text)
                            .with_context(|| format!("reading {}", path.display()))?,
                    );
                }
            }
        }
        out.sort_by(|a: &Recipe, b| (&a.project, &a.name).cmp(&(&b.project, &b.name)));
        Ok(out)
    }

    /// The saved swarm with this name (case and punctuation don't matter).
    pub fn find(name: &str) -> Result<Recipe> {
        let all = Recipe::all()?;
        let found: Vec<&Recipe> = all
            .iter()
            .filter(|r| home::slug(&r.name) == home::slug(name))
            .collect();
        match found.as_slice() {
            [r] => Ok((*r).clone()),
            [] => bail!(
                "no saved swarm named {name:?}{}",
                if all.is_empty() {
                    String::new()
                } else {
                    format!(
                        " (saved: {})",
                        all.iter()
                            .map(|r| r.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            ),
            _ => bail!("{name:?} is the name of swarms in several projects; rename one"),
        }
    }
}

/// Projects created on their own (`commonkernel project add`), before any swarm or run: each
/// is a folder `~/.commonkernel/projects/<slug>/` with `project.json` holding its name.
pub fn declared_projects() -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(home::projects_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|p| std::fs::read_to_string(p.path().join("project.json")).ok())
        .filter_map(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter_map(|v| v["name"].as_str().map(String::from))
        .collect();
    out.sort();
    out
}

/// Create a project (its folder and name). Returns the folder; an existing project is kept.
pub fn add_project(name: &str) -> Result<PathBuf> {
    let dir = home::projects_dir().join(home::slug(name));
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("project.json");
    if !file.exists() {
        std::fs::write(&file, format!("{}\n", serde_json::json!({ "name": name })))?;
    }
    Ok(dir)
}

/// A numeric result shown as a table column: its name, heading, and how runs combine it.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub label: String,
    /// `mean` or `sum`, across a run's agents and items.
    pub aggregate: String,
}

/// One run, summarized for the overview tables.
#[derive(Debug, Clone)]
pub struct RunFacts {
    pub summary: RunSummary,
    /// How the run is shown: its local start date (`MM-DD-YYYY`), and ` | V<n>` for the
    /// n-th run of the same swarm that day (Robert, 2026-10-27). The run id stays the
    /// identity everywhere else (actions, close, kill).
    pub label: String,
    pub project: String,
    pub swarm: String,
    /// The coordination method as recorded (`all`, `partition`, …), for swarm runs.
    pub method: Option<String>,
    pub workload: Option<String>,
    /// From the run's recorded config; None for runs recorded without one.
    pub agents: Option<usize>,
    /// Model spend from the recorded cost events (None when the run has none, e.g. runs
    /// recorded before prices were recorded).
    pub spend_pusd: Option<i128>,
    pub search_credits: f64,
    /// (items done, items) from the workload's check.
    pub done: Option<(u32, u32)>,
    /// Agents that exited non-zero or had none of their items pass.
    pub failed: BTreeSet<String>,
    /// Numeric results, combined per run as their workload declares (latest value per name,
    /// agent and item).
    pub metrics: BTreeMap<String, f64>,
    /// How many results were recorded, of any kind (numbers, verdicts, text).
    pub results: usize,
    /// It recorded its end (`run.end`).
    pub ended: bool,
}

impl RunFacts {
    /// Still going: no recorded end, and something recorded in the last 10 minutes (runs from
    /// before `run.end` existed never record one).
    pub fn live(&self) -> bool {
        let last = self.summary.started_wall_ns + self.summary.span_ns as i64;
        !self.ended && crate::recorder::now_wall_ns() - last < 600_000_000_000
    }
}

pub struct SwarmFacts {
    pub name: String,
    pub recipe: Option<Recipe>,
    /// Newest first.
    pub runs: Vec<RunFacts>,
}

pub struct ProjectFacts {
    pub name: String,
    pub swarms: Vec<SwarmFacts>,
    /// The numeric results its workloads ask to show as columns, in their declared order.
    pub columns: Vec<Column>,
}

impl ProjectFacts {
    pub fn runs(&self) -> impl Iterator<Item = &RunFacts> {
        self.swarms.iter().flat_map(|s| &s.runs)
    }
}

impl SwarmFacts {
    /// Average spend per run, over the runs that recorded one.
    pub fn spend_per_run(&self) -> Option<i128> {
        let spent: Vec<i128> = self.runs.iter().filter_map(|r| r.spend_pusd).collect();
        (!spent.is_empty()).then(|| spent.iter().sum::<i128>() / spent.len() as i128)
    }
    pub fn credits_per_run(&self) -> Option<f64> {
        (!self.runs.is_empty()).then(|| {
            self.runs.iter().map(|r| r.search_credits).sum::<f64>() / self.runs.len() as f64
        })
    }
    /// A result's per-run value, averaged over the runs that have it.
    pub fn metric(&self, name: &str) -> Option<f64> {
        let v: Vec<f64> = self
            .runs
            .iter()
            .filter_map(|r| r.metrics.get(name).copied())
            .collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    }
}

/// Every project, its swarms (saved or only seen in runs) and their runs, newest first.
pub fn overview(
    log: &dyn LogReader,
    recipes: &[Recipe],
    declared: &[String],
) -> Result<Vec<ProjectFacts>> {
    let mut facts: BTreeMap<String, RunFacts> = log
        .runs()?
        .into_iter()
        .map(|summary| {
            (
                summary.run_id.clone(),
                RunFacts {
                    label: String::new(),
                    summary,
                    project: UNFILED_PROJECT.into(),
                    swarm: UNFILED_SWARM.into(),
                    method: None,
                    workload: None,
                    agents: None,
                    spend_pusd: None,
                    search_credits: 0.0,
                    done: None,
                    failed: BTreeSet::new(),
                    metrics: BTreeMap::new(),
                    results: 0,
                    ended: false,
                },
            )
        })
        .collect();
    let kinds = [
        "run.filed",
        "run.config",
        "cost",
        "search.result",
        "check.summary",
        "check.item",
        "container.exit",
        "eval.result",
        "run.end",
    ];
    // Latest numeric value per (run, name, agent, item).
    let mut values: BTreeMap<(String, String, Option<String>, Option<String>), f64> =
        BTreeMap::new();
    // Per run, per agent: (items checked, items passed).
    let mut checked: BTreeMap<(String, String), (u32, u32)> = BTreeMap::new();
    for r in log.events_of_kinds(&kinds)? {
        let Some(f) = facts.get_mut(&r.run_id) else {
            continue;
        };
        match &r.event {
            Event::RunFiled { project, swarm } => {
                f.project = project.clone();
                f.swarm = swarm.clone();
            }
            Event::RunEnd { .. } => f.ended = true,
            Event::RunConfig(c) => match &c.swarm {
                Some(sw) => {
                    f.method = Some(sw.split.clone());
                    f.workload = Some(sw.workload.clone());
                    f.agents = Some(sw.agents.len());
                }
                None => f.agents = Some(1),
            },
            Event::Cost(q) => {
                *f.spend_pusd.get_or_insert(0) += q.total().unwrap_or(0);
            }
            Event::SearchResult { credits, .. } => f.search_credits += credits.unwrap_or(0.0),
            Event::CheckSummary { items, done, .. } => f.done = Some((*done, *items)),
            Event::CheckItem {
                agent,
                tests_passed,
                tests_total,
                ..
            } => {
                let e = checked
                    .entry((r.run_id.clone(), agent.clone()))
                    .or_default();
                e.0 += 1;
                if *tests_total > 0 && tests_passed == tests_total {
                    e.1 += 1;
                }
            }
            Event::ContainerExit { agent, code, .. } if *code != 0 => {
                f.failed.insert(agent.clone());
            }
            Event::EvalResult {
                agent,
                item,
                name,
                value,
                ..
            } => {
                f.results += 1;
                if let Some(v) = value.as_f64() {
                    values.insert(
                        (r.run_id.clone(), name.clone(), agent.clone(), item.clone()),
                        v,
                    );
                }
            }
            _ => {}
        }
    }
    for ((run, agent), (items, passed)) in checked {
        if items > 0
            && passed == 0
            && let Some(f) = facts.get_mut(&run)
        {
            f.failed.insert(agent);
        }
    }

    // Combine each run's numeric results as its workload declares (default: mean).
    let mut specs: BTreeMap<String, Vec<(String, crate::workload::ResultSpec)>> = BTreeMap::new();
    let mut spec_of = |workload: &Option<String>| -> Vec<(String, crate::workload::ResultSpec)> {
        let Some(w) = workload else { return vec![] };
        specs
            .entry(w.clone())
            .or_insert_with(|| {
                crate::workload::Workload::load(w)
                    .map(|w| w.results)
                    .unwrap_or_default()
            })
            .clone()
    };
    let mut grouped: BTreeMap<(String, String), Vec<f64>> = BTreeMap::new();
    for ((run, name, _, _), v) in values {
        grouped.entry((run, name)).or_default().push(v);
    }
    let mut columns_of: BTreeMap<String, Vec<Column>> = BTreeMap::new();
    for f in facts.values_mut() {
        let spec = spec_of(&f.workload);
        for (name, s) in spec.iter().filter(|(_, s)| s.column) {
            let cols = columns_of.entry(f.project.clone()).or_default();
            if !cols.iter().any(|c| c.name == *name) {
                cols.push(Column {
                    name: name.clone(),
                    label: s.label.clone().unwrap_or_else(|| name.clone()),
                    aggregate: s.aggregate.clone(),
                });
            }
        }
        for ((run, name), vals) in grouped.range((f.summary.run_id.clone(), String::new())..) {
            if *run != f.summary.run_id {
                break;
            }
            let sum = spec.iter().any(|(n, s)| n == name && s.aggregate == "sum");
            let total: f64 = vals.iter().sum();
            f.metrics.insert(
                name.clone(),
                if sum {
                    total
                } else {
                    total / vals.len() as f64
                },
            );
        }
    }

    // project → swarm → runs; saved swarms appear even before their first run, and created
    // projects before their first swarm.
    let mut tree: BTreeMap<String, BTreeMap<String, SwarmFacts>> = BTreeMap::new();
    for p in declared {
        tree.entry(p.clone()).or_default();
    }
    for r in recipes {
        tree.entry(r.project.clone()).or_default().insert(
            r.name.clone(),
            SwarmFacts {
                name: r.name.clone(),
                recipe: Some(r.clone()),
                runs: vec![],
            },
        );
    }
    for f in facts.into_values() {
        tree.entry(f.project.clone())
            .or_default()
            .entry(f.swarm.clone())
            .or_insert_with(|| SwarmFacts {
                name: f.swarm.clone(),
                recipe: None,
                runs: vec![],
            })
            .runs
            .push(f);
    }
    let mut projects: Vec<ProjectFacts> = tree
        .into_iter()
        .map(|(name, swarms)| {
            let mut swarms: Vec<SwarmFacts> = swarms.into_values().collect();
            for s in &mut swarms {
                s.runs
                    .sort_by_key(|r| std::cmp::Reverse(r.summary.started_wall_ns));
                label_runs(&mut s.runs);
            }
            ProjectFacts {
                columns: columns_of.remove(&name).unwrap_or_default(),
                name,
                swarms,
            }
        })
        .collect();
    // Most recently active first; Unfiled last.
    let latest = |p: &ProjectFacts| {
        p.runs()
            .map(|r| r.summary.started_wall_ns)
            .max()
            .unwrap_or(0)
    };
    projects.sort_by_key(|p| (p.name == UNFILED_PROJECT, std::cmp::Reverse(latest(p))));
    Ok(projects)
}

/// The local start date of a run, `MM-DD-YYYY`.
pub fn run_date(started_wall_ns: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_nanos(started_wall_ns)
        .format("%m-%d-%Y")
        .to_string()
}

/// Label a swarm's runs (newest first): the date, and ` | V<n>` from the second run of a day
/// on, counted in start order.
fn label_runs(runs: &mut [RunFacts]) {
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    for r in runs.iter_mut().rev() {
        let date = run_date(r.summary.started_wall_ns);
        let n = seen.entry(date.clone()).or_insert(0);
        *n += 1;
        r.label = if *n == 1 {
            date
        } else {
            format!("{date} | V{n}")
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{NewRecord, SqliteLog};

    fn add(log: &SqliteLog, run: &str, wall: i64, event: Event, caused_by: Option<i64>) -> i64 {
        log.append(NewRecord {
            ts_ns: 0,
            wall_ns: wall,
            run_id: run,
            actor: "launcher",
            event,
            raw: b"",
            caused_by,
        })
        .unwrap()
    }

    #[test]
    fn imported_runs_keep_their_links_and_are_grouped_by_filing() {
        let src = SqliteLog::in_memory().unwrap();
        let first = add(
            &src,
            "r1",
            1,
            Event::ImageReady {
                image: "i".into(),
                built: false,
            },
            None,
        );
        add(
            &src,
            "r1",
            2,
            Event::Accept { peer: "p".into() },
            Some(first),
        );
        add(
            &src,
            "r2",
            3,
            Event::ImageReady {
                image: "i".into(),
                built: false,
            },
            None,
        );

        let home = SqliteLog::in_memory().unwrap();
        // Something already in the home log, so new ids differ from the source's.
        add(
            &home,
            "r0",
            0,
            Event::ImageReady {
                image: "i".into(),
                built: true,
            },
            None,
        );
        assert_eq!(home.import_run(&src, "r1").unwrap(), 2);
        assert_eq!(
            home.import_run(&src, "r1").unwrap(),
            0,
            "a second import is a no-op"
        );
        home.import_run(&src, "r2").unwrap();
        let r1 = home.events("r1").unwrap();
        assert_eq!(
            r1[1].caused_by,
            Some(r1[0].id),
            "caused_by follows the copy"
        );

        add(
            &home,
            "r1",
            9,
            Event::RunFiled {
                project: "Polymarket Swarm".into(),
                swarm: "All Test".into(),
            },
            None,
        );
        let recipes = [Recipe {
            name: "Partition Test".into(),
            project: "Polymarket Swarm".into(),
            run_args: vec![],
        }];
        let projects = overview(&home, &recipes, &["Empty".to_string()]).unwrap();
        assert!(
            projects
                .iter()
                .any(|p| p.name == "Empty" && p.swarms.is_empty())
        );
        let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["Polymarket Swarm", "Empty", UNFILED_PROJECT],
            "by latest run (a project without runs after those with), Unfiled last"
        );
        let swarms: Vec<(&str, usize)> = projects[0]
            .swarms
            .iter()
            .map(|s| (s.name.as_str(), s.runs.len()))
            .collect();
        assert_eq!(
            swarms,
            [("All Test", 1), ("Partition Test", 0)],
            "saved swarms show before their first run"
        );
        assert_eq!(projects[2].runs().count(), 2, "r0 and r2 are unfiled");
    }
}
