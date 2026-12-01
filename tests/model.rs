//! The Swarm numbers must come from events. These tests recompute them independently from the
//! raw events in each agent's trace and compare.

use commonkernel::event::Event;
use commonkernel::log::{LogReader, SqliteLog};
use commonkernel::model::{ActorKind, RunView, Status};
use commonkernel::{pricing, seed, wire};

fn swarm() -> RunView {
    let log = SqliteLog::in_memory().unwrap();
    seed::seed(&log).unwrap();
    RunView::build(
        seed::swarm::RUN_ID,
        log.events(seed::swarm::RUN_ID).unwrap(),
    )
}

#[test]
fn cost_equals_the_raw_usage_priced_at_send_time() {
    let rv = swarm();
    let mut checked = 0;
    for (a, actor) in rv
        .actors
        .iter()
        .enumerate()
        .filter(|(_, a)| a.kind == ActorKind::Agent)
    {
        // Walk the agent's turn traces with mechanics on, and price every message_delta
        // from its raw bytes, at its request's send time, independently of the model code.
        let mut expected: i128 = 0;
        for turn in &actor.turns {
            let request = &rv.events[actor.events[turn.request]];
            let model = wire::http_json(&request.raw).unwrap()["model"]
                .as_str()
                .unwrap()
                .to_string();
            let mut upstream = None;
            for item in rv.trace(a, Some(turn.slice.clone()), true) {
                let r = &rv.events[item.event];
                if let Event::HttpRequest { url, .. } = &r.event
                    && r.actor == "proxy"
                {
                    upstream = Some(url.clone());
                }
                if let Event::SseChunk { event, .. } = &r.event
                    && event == "message_delta"
                {
                    let frame = wire::sse_frame(&r.raw).unwrap();
                    let mut u = wire::Usage::default();
                    u.merge(wire::frame_usage(&frame).unwrap());
                    let q = pricing::quote(
                        upstream.as_deref().unwrap(),
                        &model,
                        request.wall_ns,
                        pricing::Tokens::from_anthropic(&u),
                    );
                    expected += q.total().unwrap();
                    // The proxy's recorded quote says the same thing.
                    assert_eq!(
                        turn.quote.as_ref(),
                        Some(&q),
                        "{} turn {}",
                        actor.name,
                        turn.n
                    );
                    assert!(turn.cost_recorded);
                }
            }
        }
        let got = actor.stats.cost.expect("seed model is priced");
        assert_eq!(got, expected, "{}: to the picodollar", actor.name);
        checked += 1;
    }
    assert_eq!(checked, 40);
}

#[test]
fn turns_equal_the_agents_own_requests() {
    let rv = swarm();
    for actor in rv.agents() {
        let requests = rv
            .events
            .iter()
            .filter(|r| r.actor == actor.name && matches!(r.event, Event::HttpRequest { .. }))
            .count();
        assert_eq!(actor.stats.turns, requests, "{}", actor.name);
    }
}

#[test]
fn statuses_and_attribution() {
    let rv = swarm();
    let status = |s: Status| rv.agents().filter(|a| a.stats.status == s).count();
    assert_eq!(rv.agents().count(), 40);
    assert_eq!(status(Status::Exited(1)), 3); // a05, a18, a31
    assert_eq!(status(Status::Running), 4); // a03, a14, a25, a36
    // Proxy work for an agent's request belongs to that agent; spend checks stay shared.
    let infra: Vec<&str> = rv
        .actors
        .iter()
        .filter(|a| a.kind == ActorKind::Infra)
        .map(|a| a.name.as_str())
        .collect();
    assert_eq!(infra, ["launcher", "proxy"]);
    let proxy = rv.actors.iter().find(|a| a.name == "proxy").unwrap();
    assert!(
        proxy
            .events
            .iter()
            .all(|&i| matches!(rv.events[i].event, Event::SpendCheck { .. }))
    );
    // Compactions are derived by comparing consecutive requests: the seed never rewrites
    // earlier messages, so every agent with two requests has 0, and none is a guess.
    for a in rv.agents() {
        let expected = (a.turns.len() >= 2).then_some(0);
        assert_eq!(a.stats.compactions, expected, "{}", a.name);
    }
    // No event records a parent yet (spawning is M4+), so that column stays absent.
    assert!(rv.agents().all(|a| a.stats.parent.is_none()));
}

/// Frames shaped like run-20261023-105633 (DeepSeek, Anthropic format): an empty thinking
/// start, pings in between, words split across deltas, then the answer block.
#[test]
fn blocks_reassemble_thinking_then_answer() {
    use commonkernel::log::NewRecord;
    let log = SqliteLog::in_memory().unwrap();
    let at = |ms: u64, actor: &str, event: Event, raw: &str, cause: Option<i64>| {
        log.append(NewRecord {
            ts_ns: ms * 1_000_000,
            wall_ns: 0,
            run_id: "r",
            actor,
            event,
            raw: raw.as_bytes(),
            caused_by: cause,
        })
        .unwrap()
    };
    let exec = at(
        0,
        "curl",
        Event::Exec {
            pid: 8,
            argv: vec!["curl".into()],
            ppid: Some(1),
        },
        "",
        None,
    );
    let req = at(
        1,
        "curl",
        Event::HttpRequest {
            method: "POST".into(),
            url: "http://h/v1/messages".into(),
            bytes: 2,
        },
        "POST /\r\n\r\n{}",
        Some(exec),
    );
    let up = at(
        2,
        "proxy",
        Event::HttpRequest {
            method: "POST".into(),
            url: "https://api.deepseek.com/anthropic/v1/messages".into(),
            bytes: 2,
        },
        "",
        Some(req),
    );
    let resp = at(
        3,
        "proxy",
        Event::HttpResponse { status: 200 },
        "",
        Some(up),
    );
    let frames = [
        r#"{"type":"message_start","message":{"model":"deepseek-v4-flash","usage":{"input_tokens":36,"output_tokens":0}}}"#,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
        r#"{"type":"ping"}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"We"}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":" need six words."}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hi there,"}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":" hope you are well."}}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":108}}"#,
    ];
    for (n, data) in frames.iter().enumerate() {
        let name = serde_json::from_str::<serde_json::Value>(data).unwrap()["type"]
            .as_str()
            .unwrap()
            .to_string();
        let raw = format!("event: {name}\ndata: {data}\n\n");
        at(
            4 + n as u64,
            "proxy",
            Event::SseChunk {
                event: name,
                bytes: raw.len() as u64,
            },
            &raw,
            Some(resp),
        );
    }
    let rv = RunView::build("r", log.events("r").unwrap());
    let a = rv.actors.iter().position(|a| a.name == "curl").unwrap();
    let turn = &rv.actors[a].turns[0];
    assert_eq!(turn.provider.as_deref(), Some("api.deepseek.com"));
    let blocks = rv.blocks(a, turn);
    let got: Vec<(&str, &str, usize)> = blocks
        .iter()
        .map(|b| (b.kind.as_str(), b.text.as_str(), b.frames.len()))
        .collect();
    assert_eq!(
        got,
        [
            ("thinking", "We need six words.", 3),
            ("text", "Hi there, hope you are well.", 3)
        ]
    );
}

#[test]
fn context_diff_between_consecutive_requests() {
    let rv = swarm();
    let a = rv.actors.iter().position(|a| a.name == "a01").unwrap();
    // Turn 2 carries turn 1's single message over and adds the reply and the tool result.
    let d = rv.context_diff(a, 1).unwrap();
    assert_eq!(
        (d.prev_turn, d.kept, d.dropped, d.added.len()),
        (1, 1, 0, 2)
    );
    assert!(d.cur_bytes > d.prev_bytes);
    assert!(d.changed_keys.is_empty(), "{:?}", d.changed_keys);
    assert!(
        rv.context_diff(a, 0).is_none(),
        "nothing before the first turn"
    );
}

#[test]
fn a_woken_agent_is_running_until_it_exits_again() {
    use commonkernel::log::NewRecord;
    let log = SqliteLog::in_memory().unwrap();
    let add = |ts: u64, event: Event| {
        log.append(NewRecord {
            ts_ns: ts,
            wall_ns: ts as i64,
            run_id: "w",
            actor: "a02",
            event,
            raw: b"",
            caused_by: None,
        })
        .unwrap();
    };
    let status = |log: &SqliteLog| {
        let rv = RunView::build("w", log.events("w").unwrap());
        rv.actors
            .iter()
            .find(|a| a.name == "a02")
            .unwrap()
            .stats
            .status
    };
    add(
        1,
        Event::Exec {
            pid: 8,
            argv: vec!["ck-agent".into()],
            ppid: None,
        },
    );
    add(2, Event::Exit { pid: 8, code: 0 });
    assert_eq!(status(&log), Status::Exited(0));
    add(
        3,
        Event::AgentWake {
            by: "a01".into(),
            message: 1,
        },
    );
    assert_eq!(status(&log), Status::Running, "woken");
    add(
        4,
        Event::Exec {
            pid: 8,
            argv: vec!["ck-agent".into()],
            ppid: None,
        },
    );
    add(5, Event::Exit { pid: 8, code: 0 });
    assert_eq!(status(&log), Status::Exited(0), "finished again");
}
