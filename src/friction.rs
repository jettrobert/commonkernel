//! The friction report: where an uncoordinated swarm lost time or money that coordination
//! might have saved, computed only from the recording. Every finding lists the events that
//! show it. It names friction; it doesn't propose a fix (that is M4's job, from this evidence).

use std::collections::{BTreeMap, BTreeSet};

use crate::event::Event;
use crate::model::{ActorKind, RunView};
use crate::pricing::{Pusd, usd_exact};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// What was spent and what came of it.
    Spend,
    /// The same file written by more than one agent.
    Duplicate,
    /// The same tool call made by more than one agent.
    SameCall,
    /// Errors, failed tests, failed exits.
    Failure,
    /// A long gap between an agent's turns.
    Stall,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Spend => "spend",
            Kind::Duplicate => "duplicate",
            Kind::SameCall => "same call",
            Kind::Failure => "failure",
            Kind::Stall => "stall",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub kind: Kind,
    pub title: String,
    pub detail: String,
    /// Money this finding accounts for, when it has a price (e.g. duplicated turns).
    pub cost: Option<Pusd>,
    /// Indices in `RunView::events` that show it, in time order.
    pub events: Vec<usize>,
}

/// A gap between an agent's consecutive requests this long counts as a stall.
const STALL_NS: u64 = 30_000_000_000;

/// The agent's turn whose slice contains event `i`, and its cost.
fn turn_cost(rv: &RunView, agent: usize, i: usize) -> (Option<usize>, Pusd) {
    let a = &rv.actors[agent];
    match a
        .events
        .binary_search(&i)
        .ok()
        .and_then(|pos| a.turns.iter().position(|t| t.slice.contains(&pos)))
    {
        Some(t) => (Some(t), a.turns[t].cost.unwrap_or(0)),
        None => (None, 0),
    }
}

/// `path`'s share of turn `t`'s cost: the cost split evenly between the files the turn wrote,
/// in exact picodollars (any remainder goes to the first file in path order, so shares sum to
/// the turn's cost).
fn share(
    turn_files: &BTreeMap<(usize, usize), BTreeSet<String>>,
    rv: &RunView,
    a: usize,
    t: usize,
    path: &str,
) -> Pusd {
    let cost = rv.actors[a].turns[t].cost.unwrap_or(0);
    let files = &turn_files[&(a, t)];
    let n = files.len() as Pusd;
    let each = cost / n;
    if files.iter().next().map(String::as_str) == Some(path) {
        each + cost % n
    } else {
        each
    }
}

pub fn report(rv: &RunView) -> Vec<Finding> {
    let agents: Vec<usize> = (0..rv.actors.len())
        .filter(|&a| rv.actors[a].kind == ActorKind::Agent)
        .collect();
    let mut out = vec![];

    // Which agent's final copy of each item passed, and which file each item is.
    let mut passed: BTreeMap<(String, String), bool> = BTreeMap::new(); // (agent, item) → done
    let mut item_of_path: BTreeMap<String, String> = BTreeMap::new();
    let mut check_events: BTreeMap<String, Vec<usize>> = BTreeMap::new(); // item → check events
    let mut summary = None;
    for (i, r) in rv.events.iter().enumerate() {
        match &r.event {
            Event::CheckItem {
                agent,
                item,
                tests_passed,
                tests_total,
            } => {
                passed.insert(
                    (agent.clone(), item.clone()),
                    *tests_total > 0 && tests_passed == tests_total,
                );
                check_events.entry(item.clone()).or_default().push(i);
            }
            Event::OutputFile { path, item, .. } if !item.is_empty() => {
                item_of_path.insert(path.clone(), item.clone());
            }
            Event::CheckSummary {
                items,
                done,
                missing,
                ..
            } => summary = Some((i, *items, *done, missing.clone())),
            _ => {}
        }
    }

    // Duplicates: files under /work written (opened for writing, as strace saw it) by more than
    // one agent. The first agent whose version passed did the useful work; the others' turns
    // that wrote the file are duplicated spend.
    let mut writes: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new(); // path → (agent, event)
    for &a in &agents {
        for &i in &rv.actors[a].events {
            let r = &rv.events[i];
            if r.actor != rv.actors[a].name {
                continue;
            }
            if let Event::Openat {
                path, flags, fd, ..
            } = &r.event
                && *fd >= 0
                && (flags.contains("O_WRONLY") || flags.contains("O_RDWR"))
                && let Some(rel) = path.strip_prefix("/work/")
            {
                writes.entry(rel.to_string()).or_default().push((a, i));
            }
        }
    }
    // Every (agent, turn) → the distinct files it wrote, to split the turn's cost between them.
    let mut turn_files: BTreeMap<(usize, usize), BTreeSet<String>> = BTreeMap::new();
    for (path, ws) in &writes {
        for &(a, i) in ws {
            if let (Some(t), _) = turn_cost(rv, a, i) {
                turn_files.entry((a, t)).or_default().insert(path.clone());
            }
        }
    }
    let mut duplicated_total: Pusd = 0;
    let mut duplicates = vec![];
    for (path, ws) in &writes {
        let by_agent: BTreeSet<usize> = ws.iter().map(|&(a, _)| a).collect();
        if by_agent.len() < 2 {
            continue;
        }
        let item = item_of_path.get(path);
        let name = |a: usize| rv.actors[a].name.clone();
        // Agents in the order they first wrote the file.
        let mut order: Vec<usize> = by_agent.iter().copied().collect();
        order.sort_by_key(|&a| {
            ws.iter()
                .filter(|w| w.0 == a)
                .map(|w| rv.events[w.1].ts_ns)
                .min()
        });
        let useful = order.iter().copied().find(|&a| {
            item.is_some_and(|it| passed.get(&(name(a), it.clone())).copied().unwrap_or(false))
        });
        // A turn that wrote several files is split evenly between them, so no turn is
        // counted twice across files.
        let mut cost: Pusd = 0;
        let mut counted_turns = BTreeSet::new();
        for &(a, i) in ws {
            if Some(a) == useful {
                continue;
            }
            if let (Some(t), _) = turn_cost(rv, a, i)
                && counted_turns.insert((a, t))
            {
                cost += share(&turn_files, rv, a, t, path);
            }
        }
        duplicated_total += cost;
        let mut events: Vec<usize> = ws.iter().map(|&(_, i)| i).collect();
        if let Some(it) = item {
            events.extend(check_events.get(it).into_iter().flatten());
        }
        events.sort();
        let who: Vec<String> = order.iter().map(|&a| name(a)).collect();
        duplicates.push(Finding {
            kind: Kind::Duplicate,
            title: format!(
                "{path} written by {} agents ({})",
                by_agent.len(),
                who.join(", ")
            ),
            detail: match useful {
                Some(u) => format!(
                    "{} did it first with a passing version; the other writes cost {}",
                    name(u),
                    usd_exact(cost)
                ),
                None => format!(
                    "no agent's version passed; {} on the extra attempts",
                    usd_exact(cost)
                ),
            },
            cost: Some(cost),
            events,
        });
    }
    duplicates.sort_by_key(|f| std::cmp::Reverse(f.cost));

    // The same tool call (tool + input) made by more than one agent.
    let mut calls: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    for &a in &agents {
        for &i in &rv.actors[a].events {
            if let Event::ToolCall { name, input, .. } = &rv.events[i].event {
                calls
                    .entry(format!("{name} {input}"))
                    .or_default()
                    .push((a, i));
            }
        }
    }
    let mut same_calls = vec![];
    for (call, cs) in &calls {
        let who: BTreeSet<&str> = cs
            .iter()
            .map(|&(a, _)| rv.actors[a].name.as_str())
            .collect();
        if who.len() < 2 {
            continue;
        }
        let short: String = call.chars().take(90).collect();
        same_calls.push(Finding {
            kind: Kind::SameCall,
            title: format!("{} agents made the same call: {short}", who.len()),
            detail: who.into_iter().collect::<Vec<_>>().join(", "),
            cost: None,
            events: cs.iter().map(|&(_, i)| i).collect(),
        });
    }

    // Failures: bad responses, tool errors, failed exits, items an agent was given that failed.
    let mut failures = vec![];
    for &a in &agents {
        let name = &rv.actors[a].name;
        let bad: Vec<usize> = rv.actors[a]
            .events
            .iter()
            .copied()
            .filter(|&i| match &rv.events[i].event {
                Event::HttpResponse { status } => *status != 200,
                Event::ToolResult { is_error, .. } => *is_error,
                Event::Exit { code, .. } => *code != 0 && rv.events[i].actor == *name,
                _ => false,
            })
            .collect();
        if !bad.is_empty() {
            // Say what failed: `exit 1`, `http 429`, `tool error`.
            let what: Vec<String> = bad
                .iter()
                .map(|&i| match &rv.events[i].event {
                    Event::HttpResponse { status } => format!("http {status}"),
                    Event::Exit { code, .. } => format!("exit {code}"),
                    _ => "tool error".into(),
                })
                .collect();
            failures.push(Finding {
                kind: Kind::Failure,
                title: format!("{name}: {}", what.join(", ")),
                detail: "failed responses, tool calls or exits".into(),
                cost: None,
                events: bad,
            });
        }
        let failed_items: Vec<(String, usize)> = rv
            .events
            .iter()
            .enumerate()
            .filter_map(|(i, r)| match &r.event {
                Event::CheckItem {
                    agent,
                    item,
                    tests_passed,
                    tests_total,
                } if agent == name && tests_passed != tests_total => {
                    Some((format!("{item} {tests_passed}/{tests_total}"), i))
                }
                _ => None,
            })
            .collect();
        if !failed_items.is_empty() {
            // An agent none of whose items passed produced nothing for its whole spend.
            let any_passed = passed.iter().any(|((ag, _), ok)| ag == name && *ok);
            failures.push(Finding {
                kind: Kind::Failure,
                title: format!("{name}: {} items failed their tests", failed_items.len()),
                detail: failed_items
                    .iter()
                    .map(|(t, _)| t.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                cost: (!any_passed).then(|| rv.actors[a].stats.cost.unwrap_or(0)),
                events: failed_items.into_iter().map(|(_, i)| i).collect(),
            });
        }
    }

    // Stalls: long gaps between an agent's requests.
    let mut stalls = vec![];
    for &a in &agents {
        let act = &rv.actors[a];
        for pair in act.turns.windows(2) {
            let t0 = rv.events[act.events[pair[0].request]].ts_ns;
            let t1 = rv.events[act.events[pair[1].request]].ts_ns;
            if t1.saturating_sub(t0) >= STALL_NS {
                stalls.push(Finding {
                    kind: Kind::Stall,
                    title: format!(
                        "{}: {:.0} s between turn #{} and #{}",
                        act.name,
                        (t1 - t0) as f64 / 1e9,
                        pair[0].n,
                        pair[1].n
                    ),
                    detail: "nothing recorded from this agent's model calls in between".into(),
                    cost: None,
                    events: vec![act.events[pair[0].request], act.events[pair[1].request]],
                });
            }
        }
    }

    // What was spent and what came of it.
    let total: Pusd = agents
        .iter()
        .map(|&a| rv.actors[a].stats.cost.unwrap_or(0))
        .sum();
    let outcome = match &summary {
        Some((_, items, done, missing)) => {
            let per = if *done > 0 {
                usd_exact(total / *done as Pusd)
            } else {
                "—".into()
            };
            format!(
                "{done}/{items} items done ({per} per done item){}",
                if missing.is_empty() {
                    String::new()
                } else {
                    format!(" · not done: {}", missing.join(", "))
                }
            )
        }
        None => "no workload check recorded".into(),
    };
    let share = if total > 0 {
        duplicated_total * 100 / total
    } else {
        0
    };
    out.push(Finding {
        kind: Kind::Spend,
        title: format!("spent {} · {outcome}", usd_exact(total)),
        detail: format!(
            "{} ({share}%) went on turns that rewrote a file another agent had already done",
            usd_exact(duplicated_total)
        ),
        cost: Some(total),
        events: summary.map(|(i, ..)| vec![i]).unwrap_or_default(),
    });
    out.extend(duplicates);
    out.extend(same_calls);
    out.extend(failures);
    out.extend(stalls);
    out
}
