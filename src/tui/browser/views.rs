use super::{cell, colored, lines, paged, row, table};
use crate::model::{ActorKind, Status};
use crate::tui::{App, Right, View, config, draw, format::*, lanes, trace, write};
use serde_json::{Value, json};

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|s| s.to_string()).unwrap_or_else(|| "—".into())
}
fn controls(items: &[(&str, &str)]) -> Value {
    json!(
        items
            .iter()
            .map(|(label, key)| json!({"label":label,"key":key}))
            .collect::<Vec<_>>()
    )
}
fn numeric(v: Option<f64>, sum: bool) -> String {
    v.map(|n| {
        if sum {
            format!("{n:+.2}")
        } else {
            format!("{n:.3}")
        }
    })
    .unwrap_or_else(|| "—".into())
}
fn counts(s: &crate::model::Stats) -> Vec<Value> {
    vec![
        colored(
            draw::status_text(s.status),
            match s.status {
                Status::Running => "green",
                Status::Exited(0) | Status::Infra => "muted",
                _ => "red",
            },
        ),
        colored(usd(s.cost), "amber"),
        cell(s.turns),
        cell(k(s.tokens_in)),
        cell(k(s.tokens_out)),
        cell(
            s.cache_pct
                .map(|p| format!("{p:.0}%"))
                .unwrap_or_else(|| "—".into()),
        ),
        cell(opt(s.tool_calls)),
        colored(s.errors, if s.errors > 0 { "red" } else { "muted" }),
        cell(opt(s.compactions)),
        cell(s.alive_ns.map(secs).unwrap_or_else(|| "—".into())),
        cell(s.parent.as_deref().unwrap_or("—")),
    ]
}
// Each argument is one field in the event-row projection.
#[allow(clippy::too_many_arguments)]
fn entry(
    id: i64,
    time: i64,
    start: i64,
    agent: &str,
    text: &str,
    deliverable: bool,
    talk: bool,
    problem: bool,
) -> Value {
    row(
        id,
        vec![
            colored(crate::tui::cockpit::elapsed(time - start), "muted"),
            colored(agent, "purple"),
            colored(
                format!(
                    "{}{}",
                    if talk {
                        "✉ "
                    } else if deliverable {
                        "★ "
                    } else {
                        ""
                    },
                    text
                ),
                if talk {
                    "teal"
                } else if deliverable {
                    "amber"
                } else if problem {
                    "red"
                } else {
                    "ink"
                },
            ),
        ],
    )
}
mod catalog_view;
mod review_view;
mod run_view;
mod trace_view;

pub(super) fn view(app: &App) -> Value {
    match app.stack.last().expect("view exists") {
        View::Projects { .. } | View::Swarms { .. } | View::Runs { .. } => {
            catalog_view::render(app)
        }
        View::Cockpit { .. } | View::Actors { .. } | View::Agent { .. } => run_view::render(app),
        View::Trace { .. } | View::Detail { .. } | View::Text { .. } => trace_view::render(app),
        _ => review_view::render(app),
    }
}

fn waiting(w: &crate::cockpit::WaitingWrite) -> Value {
    json!({"id":w.id.to_string(),"agent":w.agent,"service":w.service,"tool":w.tool,"reason":w.reason,"context":w.context(),"reviews":w.reviews,"thread":w.thread,"question":w.is_question(),"access":w.is_access(),"batch":w.is_batch(),"calls":w.calls_count(),"recheck":w.recheck,"carriedFrom":w.carried_from,"case":crate::service::case_from_raw(&w.args),"options":w.options(),"arguments":lines(&write::lines(&w.tool,&w.args,&std::collections::HashMap::new()))})
}

// Several events can occupy one horizontal pixel. Keep a real event identity and
// its count per bucket, retaining the selected event even when it shares a bucket.
fn recorded_lanes(
    rv: &crate::model::RunView,
    items: &[crate::model::TraceItem],
    selected: Option<usize>,
) -> Vec<Value> {
    let start = items
        .iter()
        .map(|t| rv.events[t.event].ts_ns)
        .min()
        .unwrap_or(0);
    let end = items
        .iter()
        .map(|t| rv.events[t.event].ts_ns)
        .max()
        .unwrap_or(start);
    let span = (end - start).max(1);
    lanes::lanes(rv,items).into_iter().map(|lane| {
        let label=match &lane.key {
            lanes::LaneKey::Actor(n)=>n.clone(),
            lanes::LaneKey::Container(n)=>format!("{n} container"),
            lanes::LaneKey::Process(_,p)=>format!("pid {p}"),
        };
        let mut buckets=std::collections::BTreeMap::<usize,(usize,usize)>::new();
        for (i,item) in items.iter().enumerate().filter(|(_,t)|lanes::lane_key(rv,t.event)==lane.key) {
            let bucket=(((rv.events[item.event].ts_ns-start) as u128*1200)/span as u128) as usize;
            let entry=buckets.entry(bucket).or_insert((i,0));entry.1+=1;
            if selected==Some(i) {entry.0=i;}
        }
        let points:Vec<_>=buckets.values().map(|&(i,count)| {
            let t=&items[i];let event=&rv.events[t.event];
            json!({"row":format!("{}:{}",event.id,t.block.map(|n|n.to_string()).unwrap_or_default()),"time":event.ts_ns.to_string(),"selected":selected==Some(i),"count":count})
        }).collect();
        json!({"label":label,"points":points,"start":start.to_string(),"end":end.to_string()})
    }).collect()
}
