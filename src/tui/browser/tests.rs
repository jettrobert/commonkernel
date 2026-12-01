use super::*;
use crate::{
    event::Event,
    log::{LogReader, NewRecord, SqliteLog},
    seed,
};
use ratatui::crossterm::event::KeyCode;

fn app() -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.sqlite");
    let log = SqliteLog::open(&path).unwrap();
    seed::seed(&log).unwrap();
    (
        dir,
        App::new(path.display().to_string(), Box::new(log)).unwrap(),
    )
}
fn command(app: &mut App, mut value: Value) -> anyhow::Result<()> {
    let v = app.browser_view();
    value["scope"] = v["scope"].clone();
    value["guard"] = v["guard"].clone();
    app.browser_command(value)
}
fn press(app: &mut App, key: &str) {
    command(app, json!({"op":"key","key":key})).unwrap();
}
fn open(app: &mut App, pane: &str, id: &str) {
    command(app, json!({"op":"select","pane":pane,"row":id,"open":true})).unwrap();
}

#[test]
fn browser_drilldown_opens_the_same_turn_and_exact_bytes_as_terminal_navigation() {
    let (_dir, mut app) = app();
    assert_eq!(
        app.browser_view()["table"]["rows"][0]["cells"][0]["text"],
        "Unfiled"
    );
    open(&mut app, "main", "Unfiled");
    open(&mut app, "main", "(no swarm)");
    open(&mut app, "main", "synthetic-1");
    assert_eq!(app.browser_view()["kind"], "cockpit");
    open(&mut app, "agents", "curl");
    assert_eq!(app.browser_view()["table"]["total"], 2);
    open(&mut app, "main", "1");
    press(&mut app, "m");
    let v = app.browser_view();
    let row = v["table"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["cells"][1]["text"]
                .as_str()
                .unwrap()
                .contains("http.request POST https://api.deepseek.com")
        })
        .unwrap();
    open(&mut app, "main", row["id"].as_str().unwrap());
    let v = app.browser_view();
    assert_eq!(v["kind"], "detail");
    assert_eq!(v["rawTotal"], 279);
    let bytes = app.browser_raw().unwrap();
    assert!(bytes.starts_with(b":method: POST\n:path:"));
    assert!(
        String::from_utf8(bytes)
            .unwrap()
            .contains("x-api-key: [redacted]")
    );
    press(&mut app, "x");
    assert_eq!(app.browser_view()["hex"], true);
    press(&mut app, "Escape");
    assert_eq!(app.browser_view()["table"]["selected"], row["id"]);
}

#[test]
fn cockpit_cost_and_agent_rows_are_derived_from_the_existing_run_model() {
    let (_dir, mut app) = app();
    app.open_cockpit("synthetic-swarm");
    let rv = crate::model::RunView::build(
        "synthetic-swarm",
        app.log.events_lean("synthetic-swarm").unwrap(),
    );
    let model = crate::cockpit::build(&rv);
    let v = app.browser_view();
    assert_eq!(
        v["totals"]["spent"],
        super::super::format::usd(Some(model.spent))
    );
    assert_eq!(v["agents"]["total"], 40);
    assert_eq!(v["totals"]["running"], 4);
    open(&mut app, "agents", "a03");
    let v = app.browser_view();
    assert_eq!(
        v["table"]["rows"][1]["cells"][9]["text"],
        rv.actors[2].turns[0].tools.join(", ")
    );
}

#[test]
fn failed_model_calls_remain_failures_instead_of_being_labelled_streaming() {
    let (_dir, mut app) = app();
    let rv = crate::model::RunView::build(
        "synthetic-swarm",
        app.log.events("synthetic-swarm").unwrap(),
    );
    let (actor, turn) = rv
        .actors
        .iter()
        .find_map(|a| {
            a.turns
                .iter()
                .find(|t| t.status.is_some_and(|code| code >= 400))
                .map(|t| (a, t))
        })
        .unwrap();
    app.open_cockpit("synthetic-swarm");
    open(&mut app, "agents", &actor.name);
    let view = app.browser_view();
    let turn_id = turn.n.to_string();
    let row = view["table"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == turn_id)
        .unwrap();
    assert_eq!(
        row["cells"][2]["text"],
        format!("http {}", turn.status.unwrap())
    );
    assert_eq!(row["cells"][2]["tone"], "red");
}

fn hold(app: &App, actor: &str, offset: u64) -> i64 {
    let db = SqliteLog::open(std::path::Path::new(&app.source)).unwrap();
    let last = db
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .map(|r| (r.ts_ns, r.wall_ns))
        .max()
        .unwrap();
    db.append(NewRecord {
        ts_ns: last.0 + offset,
        wall_ns: last.1 + offset as i64,
        run_id: "synthetic-swarm",
        actor,
        event: Event::ServiceCall {
            service: "crm".into(),
            tool: "PATCH /contacts/1".into(),
            held: true,
            approved_by: None,
        },
        raw: b"PATCH /contacts/1\nreason: verified sample\n{\"stage\":\"won\"}",
        caused_by: None,
    })
    .unwrap()
}
#[test]
fn stale_approval_is_refused_and_rejection_is_recorded_as_you() {
    let (_dir, mut app) = app();
    let first = hold(&app, "a01", 1);
    let second = hold(&app, "a02", 2);
    app.open_cockpit("synthetic-swarm");
    command(&mut app, json!({"op":"pane","name":"Waiting"})).unwrap();
    let before = app.browser_view();
    command(
        &mut app,
        json!({"op":"select","pane":"feed","row":second.to_string()}),
    )
    .unwrap();
    let result = app.browser_command(
        json!({"op":"key","key":"y","scope":before["scope"],"guard":first.to_string()}),
    );
    assert!(result.is_err());
    press(&mut app, "n");
    command(&mut app, json!({"op":"text","text":"Wrong record"})).unwrap();
    press(&mut app, "Enter");
    let events = SqliteLog::open(std::path::Path::new(&app.source))
        .unwrap()
        .events("synthetic-swarm")
        .unwrap();
    let decisions: Vec<_> = events
        .iter()
        .filter_map(|r| {
            if let Event::ActionDecision {
                action,
                approved,
                by,
                reason,
            } = &r.event
            {
                Some((*action, *approved, by.as_str(), reason.as_str()))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(decisions, vec![(second, false, "you", "Wrong record")]);
}

#[test]
fn browser_state_and_terminal_stack_restore_the_same_selection() {
    let (_dir, mut app) = app();
    app.handle(KeyCode::Enter);
    app.handle(KeyCode::Enter);
    app.handle(KeyCode::Enter);
    press(&mut app, "a");
    command(
        &mut app,
        json!({"op":"select","pane":"main","row":"a18","open":true}),
    )
    .unwrap();
    press(&mut app, "Enter");
    press(&mut app, "Escape");
    press(&mut app, "Escape");
    assert_eq!(app.browser_view()["table"]["selected"], "a18");
    let old = app.browser_view();
    press(&mut app, "Escape");
    assert!(
        app.browser_command(
            json!({"op":"key","key":"Enter","scope":old["scope"],"guard":old["guard"]})
        )
        .is_err()
    );
}

#[test]
fn large_tables_build_only_the_visible_page_and_keep_global_row_indices() {
    let calls = std::cell::Cell::new(0);
    let view = super::paged("main", &["Event"], 2_000_000, Some(25_019), &[], |i| {
        calls.set(calls.get() + 1);
        super::row(i, vec![super::cell(i)])
    });
    assert_eq!(view["start"], 25_000);
    assert_eq!(view["rows"].as_array().unwrap().len(), 200);
    assert_eq!(view["rows"][19]["index"], 25_019);
    assert!(calls.get() <= 201);
}

#[test]
fn lane_selection_reaches_an_event_outside_the_current_table_page() {
    let (_dir, mut app) = app();
    let log = SqliteLog::open(std::path::Path::new(&app.source)).unwrap();
    let last = log
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .map(|r| (r.ts_ns, r.wall_ns))
        .max()
        .unwrap();
    let mut end = 0;
    for n in 1..=450 {
        end = log
            .append(NewRecord {
                ts_ns: last.0 + n,
                wall_ns: last.1 + n as i64,
                run_id: "synthetic-swarm",
                actor: "a01",
                event: Event::ToolCall {
                    id: format!("extra-{n}"),
                    name: "file".into(),
                    input: json!({"path":"notes.md"}),
                },
                raw: b"{}",
                caused_by: None,
            })
            .unwrap();
    }
    app.open_cockpit("synthetic-swarm");
    open(&mut app, "agents", "a01");
    open(&mut app, "main", "all");
    let target = format!("{end}:");
    assert!(app.browser_view()["table"]["total"].as_u64().unwrap() > 400);
    command(
        &mut app,
        json!({"op":"select","pane":"main","row":target,"open":false}),
    )
    .unwrap();
    assert_eq!(app.browser_view()["table"]["selected"], target);
}
