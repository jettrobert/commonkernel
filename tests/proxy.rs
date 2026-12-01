//! The proxy against a fake upstream on localhost (plain HTTP, chunked SSE), so the whole
//! request → relay → record path runs without network or keys.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, mpsc};

use commonkernel::credentials::Secret;
use commonkernel::event::Event;
use commonkernel::log::{LogReader, SqliteLog};
use commonkernel::pricing::PUSD_PER_USD;
use commonkernel::proxy::{self, ProxyConfig, SearchRoute, Spend, Upstream};
use commonkernel::recorder::Recorder;

const KEY: &str = "sk-test-0123456789abcdef";
const BODY: &str = r#"{"model":"deepseek-v4-flash","max_tokens":64,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#;

/// A one-shot fake model server. Sends the request it received back through `seen`.
fn fake_upstream(seen: mpsc::Sender<Vec<u8>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 4096];
        while !String::from_utf8_lossy(&req).contains(BODY) {
            let n = s.read(&mut buf).unwrap();
            req.extend_from_slice(&buf[..n]);
        }
        seen.send(req).unwrap();
        let frames = [
            r#"event: message_start
data: {"type":"message_start","message":{"model":"deepseek-v4-flash","usage":{"input_tokens":36,"output_tokens":1}}}"#,
            r#"event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi!"}}"#,
            r#"event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":97}}"#,
            r#"event: message_stop
data: {"type":"message_stop"}"#,
        ];
        let stream: String = frames.iter().map(|f| format!("{f}\n\n")).collect();
        s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n").unwrap();
        // Chunk boundaries deliberately fall mid-frame.
        for piece in stream.as_bytes().chunks(37) {
            s.write_all(format!("{:x}\r\n", piece.len()).as_bytes())
                .unwrap();
            s.write_all(piece).unwrap();
            s.write_all(b"\r\n").unwrap();
        }
        s.write_all(b"0\r\n\r\n").unwrap();
    });
    port
}

fn start_proxy(rec: &Arc<Recorder>, upstream_port: u16, spend: Arc<Spend>) -> u16 {
    let cfg = ProxyConfig {
        providers: vec![],
        agent: "curl".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        upstream: Upstream::parse(&format!("http://127.0.0.1:{upstream_port}")).unwrap(),
        inject_key: Some(Secret::new(KEY)),
        credential_event: None,
        spend,
        search: None,
        surfaces: None,
        fetch: false,
        account: None,
        spawner: None,
        knowledge: None,
        messages: None,
        waker: None,
        gateway: None,
        services: vec![],
    };
    proxy::start(rec.clone(), cfg).unwrap().addr.port()
}

/// Send one request through the proxy and read the reply to EOF. The proxy closes the
/// connection only after recording everything, so the log is complete when this returns.
fn call(port: u16) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let req = format!(
        "POST /anthropic/v1/messages HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\ncontent-type: application/json\r\nanthropic-version: 2023-06-01\r\ncontent-length: {}\r\n\r\n{BODY}",
        BODY.len()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

fn kinds(rec: &Recorder) -> Vec<(String, String)> {
    rec.with_log(|l| l.events(&rec.run_id).unwrap())
        .iter()
        .map(|r| (r.actor.clone(), r.event.kind()))
        .collect()
}

#[test]
fn relays_records_every_frame_and_injects_the_key() {
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    rec.add_secret(&Secret::new(KEY));
    let (tx, rx) = mpsc::channel();
    let spend = Spend::new(5 * PUSD_PER_USD, 0);
    let port = start_proxy(&rec, fake_upstream(tx), spend.clone());

    let reply = call(port);
    assert!(reply.starts_with("HTTP/1.1 200 OK"));
    assert!(
        reply.contains("message_stop"),
        "the stream reached the agent"
    );

    // The agent never sent a key; the upstream received the injected one.
    let upstream_saw = String::from_utf8(rx.recv().unwrap()).unwrap();
    assert!(upstream_saw.contains(&format!("x-api-key: {KEY}")));

    let k = kinds(&rec);
    let expect = [
        ("proxy", "listen"),
        ("proxy", "accept"),
        ("curl", "http.request"),
        ("proxy", "spend.check"),
        ("proxy", "dns"),
        ("proxy", "connect"),
        ("proxy", "credential.use"),
        ("proxy", "http.request"),
        ("proxy", "http.response"),
        ("proxy", "sse.chunk"),
        ("proxy", "sse.chunk"),
        ("proxy", "sse.chunk"), // message_delta
        ("proxy", "cost"),
        ("proxy", "sse.chunk"),
    ];
    let got: Vec<(&str, &str)> = k.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    assert_eq!(got, expect);

    // One frame per event, whole, despite chunk boundaries falling mid-frame.
    let events = rec.with_log(|l| l.events("t").unwrap());
    let delta = events
        .iter()
        .find(|r| matches!(&r.event, Event::SseChunk { event, .. } if event == "message_delta"))
        .unwrap();
    assert!(String::from_utf8_lossy(&delta.raw).starts_with("event: message_delta\ndata: {"));

    // The key is nowhere in the log.
    for r in &events {
        assert!(
            !String::from_utf8_lossy(&r.raw).contains(KEY),
            "raw of {}",
            r.event.kind()
        );
        assert!(!r.event.to_columns().1.contains(KEY));
    }
    let up = events
        .iter()
        .find(|r| r.actor == "proxy" && matches!(r.event, Event::HttpRequest { .. }))
        .unwrap();
    assert!(String::from_utf8_lossy(&up.raw).contains("x-api-key: [redacted]"));

    // The reply was priced and the quote recorded. A fake local upstream matches no provider
    // in the price data, so the quote says so and adds nothing to the day's total.
    let cost = events.iter().find_map(|r| match &r.event {
        Event::Cost(q) => Some(q),
        _ => None,
    });
    let q = cost.expect("a cost event after the final usage");
    assert_eq!(q.total(), None);
    assert!(
        q.notes
            .iter()
            .any(|n| n.starts_with("no price data for http://127.0.0.1")),
        "{:?}",
        q.notes
    );
    assert_eq!(spend.spent(), 0);
}

#[test]
fn spend_cap_blocks_before_contacting_upstream() {
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    // Nothing listens on this upstream port; reaching it would fail the test.
    let port = start_proxy(&rec, 9, Spend::new(PUSD_PER_USD, PUSD_PER_USD));
    let reply = call(port);
    assert!(reply.starts_with("HTTP/1.1 429"), "{reply}");
    let k = kinds(&rec);
    let got: Vec<&str> = k.iter().map(|(_, b)| b.as_str()).collect();
    assert_eq!(
        got,
        [
            "listen",
            "accept",
            "http.request",
            "spend.check",
            "http.response"
        ]
    );
}

const SEARCH_KEY: &str = "tvly-test-0123456789abcdef";

/// A one-shot fake search provider: answers one search with two results.
fn fake_search(seen: mpsc::Sender<Vec<u8>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 4096];
        while !String::from_utf8_lossy(&req).ends_with('}') {
            let n = s.read(&mut buf).unwrap();
            req.extend_from_slice(&buf[..n]);
        }
        seen.send(req).unwrap();
        let body = r#"{"query":"raptors injuries","results":[{"title":"A","url":"https://a.example/1","content":"x"},{"title":"B","url":"https://b.example/2","content":"y"}],"usage":{"credits":1}}"#;
        s.write_all(
            format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len())
                .as_bytes(),
        )
        .unwrap();
    });
    port
}

#[test]
fn a_search_goes_to_the_search_provider_with_its_key_and_is_not_a_turn() {
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    rec.add_secret(&Secret::new(KEY));
    rec.add_secret(&Secret::new(SEARCH_KEY));
    let (tx, rx) = mpsc::channel();
    let cfg = ProxyConfig {
        providers: vec![],
        agent: "a01".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        // The model upstream must not be contacted at all.
        upstream: Upstream::parse("http://127.0.0.1:9").unwrap(),
        inject_key: Some(Secret::new(KEY)),
        credential_event: None,
        spend: Spend::new(5 * PUSD_PER_USD, 0),
        search: Some(SearchRoute {
            upstream: Upstream::parse(&format!("http://127.0.0.1:{}", fake_search(tx))).unwrap(),
            key: Secret::new(SEARCH_KEY),
            credential_event: None,
            cache: None,
        }),
        surfaces: None,
        fetch: false,
        account: None,
        spawner: None,
        knowledge: None,
        messages: None,
        waker: None,
        gateway: None,
        services: vec![],
    };
    let port = proxy::start(rec.clone(), cfg).unwrap().addr.port();

    let body = r#"{"query":"raptors injuries","max_results":2}"#;
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(
        format!("POST /tavily/search HTTP/1.1\r\nHost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len())
            .as_bytes(),
    )
    .unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(
        reply.contains("https://b.example/2"),
        "results reached the agent"
    );

    let upstream_saw = String::from_utf8(rx.recv().unwrap()).unwrap();
    assert!(
        upstream_saw.starts_with("POST /search HTTP/1.1"),
        "prefix stripped: {upstream_saw}"
    );
    assert!(upstream_saw.contains(&format!("Authorization: Bearer {SEARCH_KEY}")));
    assert!(
        !upstream_saw.contains(KEY),
        "the model key never goes to the search provider"
    );

    let k = kinds(&rec);
    assert!(k.contains(&("a01".into(), "search.request".into())));
    assert!(
        !k.contains(&("a01".into(), "http.request".into())),
        "not a model turn"
    );
    assert!(!k.iter().any(|(_, kind)| kind == "spend.check"));
    let events = rec.with_log(|l| l.events(&rec.run_id).unwrap());
    let result = events
        .iter()
        .find_map(|r| match &r.event {
            Event::SearchResult {
                status,
                results,
                credits,
                ..
            } => Some((*status, *results, *credits, r.raw.clone())),
            _ => None,
        })
        .expect("search.result recorded");
    assert_eq!((result.0, result.1, result.2), (200, 2, Some(1.0)));
    assert_eq!(result.3, b"https://a.example/1\nhttps://b.example/2\n");
    for r in &events {
        let text = format!("{:?}{}", r.event, String::from_utf8_lossy(&r.raw));
        assert!(
            !text.contains(SEARCH_KEY),
            "search key recorded in {}",
            r.event.kind()
        );
    }
    let rv = commonkernel::model::RunView::build("t", events);
    assert!(rv.agents().all(|a| a.turns.is_empty()));
}

/// POST a JSON body to `path` on a proxy and return the response body.
fn post(port: u16, path: &str, body: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(
        format!("POST {path} HTTP/1.1\r\nHost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len())
            .as_bytes(),
    )
    .unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    reply
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or(reply)
}

fn listener(
    rec: &Arc<Recorder>,
    agent: &str,
    search: Option<SearchRoute>,
    surfaces: Option<Arc<commonkernel::surface::Store>>,
) -> u16 {
    let cfg = ProxyConfig {
        providers: vec![],
        agent: agent.into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        upstream: Upstream::parse("http://127.0.0.1:9").unwrap(),
        inject_key: None,
        credential_event: None,
        spend: Spend::new(5 * PUSD_PER_USD, 0),
        search,
        surfaces,
        fetch: false,
        account: None,
        spawner: None,
        knowledge: None,
        messages: None,
        waker: None,
        gateway: None,
        services: vec![],
    };
    proxy::start(rec.clone(), cfg).unwrap().addr.port()
}

#[test]
fn two_agents_share_a_surface_and_each_operation_is_recorded_as_theirs() {
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    let store = Arc::new(commonkernel::surface::Store::new(&["notes".into()]));
    let a01 = listener(&rec, "a01", None, Some(store.clone()));
    let a02 = listener(&rec, "a02", None, Some(store));

    assert!(
        post(
            a01,
            "/surface/notes/write",
            r#"{"key":"fed","value":"hold likely"}"#
        )
        .contains(r#""ok":true"#)
    );
    assert!(post(a02, "/surface/notes/read", r#"{"key":"fed"}"#).contains("hold likely"));
    assert!(post(a01, "/surface/notes/claim", r#"{"key":"btc"}"#).contains(r#""ok":true"#));
    assert!(post(a02, "/surface/notes/claim", r#"{"key":"btc"}"#).contains("already taken by a01"));

    let ops: Vec<(String, String, bool)> = rec
        .with_log(|l| l.events("t").unwrap())
        .into_iter()
        .filter_map(|r| match r.event {
            Event::SurfaceOp { op, ok, .. } => Some((r.actor, op, ok)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ops,
        [
            ("a01".into(), "write".into(), true),
            ("a02".into(), "read".into(), true),
            ("a01".into(), "claim".into(), true),
            ("a02".into(), "claim".into(), false),
        ]
    );
    assert!(
        !kinds(&rec).iter().any(|(_, k)| k == "http.request"),
        "surface ops are not model turns"
    );
}

#[test]
fn a_repeated_search_is_answered_from_the_shared_cache() {
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    rec.add_secret(&Secret::new(SEARCH_KEY));
    let (tx, _rx) = mpsc::channel();
    // The fake provider answers exactly one connection: a second fetch would fail.
    let route = SearchRoute {
        upstream: Upstream::parse(&format!("http://127.0.0.1:{}", fake_search(tx))).unwrap(),
        key: Secret::new(SEARCH_KEY),
        credential_event: None,
        cache: Some(Arc::new(proxy::SearchCache::default())),
    };
    let a01 = listener(&rec, "a01", Some(route.clone()), None);
    let a02 = listener(&rec, "a02", Some(route), None);
    let first = post(
        a01,
        "/tavily/search",
        r#"{"query":"raptors injuries","max_results":2,"include_usage":true}"#,
    );
    // Same search, different key order and no include_usage: still the same question.
    let second = post(
        a02,
        "/tavily/search",
        r#"{"max_results":2,"query":"raptors injuries"}"#,
    );
    assert!(
        first.contains("https://b.example/2") && second == first,
        "{second}"
    );

    let results: Vec<(i64, String, Option<f64>, Option<i64>)> = rec
        .with_log(|l| l.events("t").unwrap())
        .into_iter()
        .filter_map(|r| match r.event {
            Event::SearchResult {
                credits,
                cached_from,
                ..
            } => Some((r.id, r.actor, credits, cached_from)),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].3, None);
    assert_eq!(results[1].2, Some(0.0), "a cache hit costs nothing");
    assert_eq!(
        results[1].3,
        Some(results[0].0),
        "and points at the answer it reused"
    );
}

/// A spawner that starts nothing: it answers as a child would, or refuses.
struct StandIn;

impl commonkernel::spawn::Spawner for StandIn {
    fn spawn(
        &self,
        _parent: &str,
        req: commonkernel::spawn::Request,
        _caused_by: Option<i64>,
    ) -> Result<commonkernel::spawn::Spawned, String> {
        if req.task == "refuse me" {
            return Err("this run allows 0 spawned agents, all used".into());
        }
        let done = req.wait.then(|| {
            let (tx, rx) = mpsc::channel();
            tx.send((0, format!("did: {}", req.task))).unwrap();
            rx
        });
        Ok(commonkernel::spawn::Spawned {
            child: "a01.1".into(),
            done,
        })
    }
}

#[test]
fn spawn_requests_reach_the_spawner_and_waiting_returns_the_answer() {
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    let cfg = |spawner: Option<Arc<dyn commonkernel::spawn::Spawner>>| ProxyConfig {
        providers: vec![],
        agent: "a01".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        upstream: Upstream::parse("http://127.0.0.1:9").unwrap(),
        inject_key: None,
        credential_event: None,
        spend: Spend::new(5 * PUSD_PER_USD, 0),
        search: None,
        surfaces: None,
        fetch: false,
        account: None,
        spawner,
        knowledge: None,
        messages: None,
        waker: None,
        gateway: None,
        services: vec![],
    };
    let granted = proxy::start(rec.clone(), cfg(Some(Arc::new(StandIn))))
        .unwrap()
        .addr
        .port();
    let started = post(granted, "/spawn", r#"{"task":"look around"}"#);
    assert!(
        started.contains(r#""child":"a01.1""#) && !started.contains("answer"),
        "{started}"
    );
    let waited = post(granted, "/spawn", r#"{"task":"look around","wait":true}"#);
    assert!(
        waited.contains(r#""answer":"did: look around""#) && waited.contains(r#""exit":0"#),
        "{waited}"
    );
    let refused = post(granted, "/spawn", r#"{"task":"refuse me"}"#);
    assert!(
        refused.contains(r#""ok":false"#) && refused.contains("all used"),
        "{refused}"
    );

    let not_granted = proxy::start(rec.clone(), cfg(None)).unwrap().addr.port();
    assert!(post(not_granted, "/spawn", r#"{"task":"x"}"#).contains("not granted"));
    assert!(
        !kinds(&rec).iter().any(|(_, k)| k == "http.request"),
        "spawns are not model turns"
    );
}

#[test]
fn a_stopped_listener_frees_its_port() {
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    let handle = proxy::start(
        rec,
        ProxyConfig {
            providers: vec![],
            agent: "a01".into(),
            bind: "127.0.0.1:0".parse().unwrap(),
            upstream: Upstream::parse("http://127.0.0.1:9").unwrap(),
            inject_key: None,
            credential_event: None,
            spend: Spend::new(5 * PUSD_PER_USD, 0),
            search: None,
            surfaces: None,
            fetch: false,
            account: None,
            spawner: None,
            knowledge: None,
            messages: None,
            waker: None,
            gateway: None,
            services: vec![],
        },
    )
    .unwrap();
    let addr = handle.addr;
    assert!(TcpListener::bind(addr).is_err(), "held while running");
    handle.stop();
    // The accept loop exits after the wake-up connection; give it a moment.
    let freed = (0..50).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        TcpListener::bind(addr).is_ok()
    });
    assert!(freed, "the port is free again after stop");
}

/// A fake Cortex: answers each MCP tool call by name and sends back the headers and body it
/// got. `kb_assemble_for_agent` answers `brief` (so a test can change it between calls).
fn fake_cortex(
    seen: mpsc::Sender<String>,
    brief: Arc<std::sync::Mutex<String>>,
    applies: bool,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            // The request is complete when its body (one JSON object) is.
            loop {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req);
                if n == 0
                    || text
                        .split_once("\r\n\r\n")
                        .is_some_and(|(_, b)| b.ends_with('}'))
                {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&req).to_string();
            let tool = text
                .split("\"name\":\"")
                .nth(1)
                .and_then(|r| r.split('"').next())
                .unwrap_or_default()
                .to_string();
            let content = match tool.as_str() {
                "kb_assemble_for_agent" => serde_json::json!([
                    {"type": "text", "text": brief.lock().unwrap().clone()},
                    {"type": "text", "text": r#"{"manifest":[{"slug":"rules","version":3,"doc_type":"policy"}]}"#}
                ]),
                "kb_propose_correction" if applies => serde_json::json!([{"type": "text",
                    "text": "✓ Applied (11111111-2222-3333-4444-555555555555): add"}]),
                "kb_propose_correction" => serde_json::json!([{"type": "text",
                    "text": "⏳ Pending (11111111-2222-3333-4444-555555555555): add — awaiting review"}]),
                _ => serde_json::json!([{"type": "text", "text": "[]"}]),
            };
            seen.send(text).unwrap();
            let body = serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"content":content}})
                .to_string();
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn knowledge_listener(rec: &Arc<Recorder>, cortex_url: &str, auto_apply: bool) -> u16 {
    let cfg = ProxyConfig {
        providers: vec![],
        agent: "a01".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        upstream: Upstream::parse("http://127.0.0.1:9").unwrap(),
        inject_key: None,
        credential_event: None,
        spend: Spend::new(5 * PUSD_PER_USD, 0),
        search: None,
        surfaces: None,
        fetch: false,
        account: None,
        spawner: None,
        knowledge: Some(Arc::new(proxy::KnowledgeAccess {
            cortex: commonkernel::cortex::Cortex {
                url: cortex_url.into(),
                project: "agent-niches".into(),
                auto_apply,
            },
            run_id: "t".into(),
            propose: true,
            given: Default::default(),
        })),
        messages: None,
        waker: None,
        gateway: None,
        services: vec![],
    };
    proxy::start(rec.clone(), cfg).unwrap().addr.port()
}

#[test]
fn knowledge_goes_to_the_runs_project_and_proposals_follow_the_swarms_setting() {
    let propose =
        r#"{"op":"propose","doc":"rules","change":"append","text":"Two.","reason":"seen twice"}"#;
    let brief = Arc::new(std::sync::Mutex::new("## Rules\n\nOne.".to_string()));

    // You approve: Cortex is told not to apply, the proposal is recorded with its id, no decision.
    let (tx, seen) = mpsc::channel();
    let url = fake_cortex(tx, brief.clone(), false);
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    let port = knowledge_listener(&rec, &url, false);
    assert!(post(port, "/knowledge/propose", propose).contains("Pending"));
    let sent = seen.recv().unwrap();
    assert!(sent.contains("x-cortex-project: agent-niches"), "{sent}");
    assert!(sent.contains("x-cortex-auto-apply: false"));
    assert!(
        sent.contains(r#""current_excerpt":"""#),
        "append = empty excerpt"
    );
    let events = rec.with_log(|l| l.events("t").unwrap());
    assert!(events.iter().any(|r| matches!(&r.event,
        Event::KnowledgeProposal { correction: Some(c), .. } if c.starts_with("11111111"))));
    assert!(!kinds(&rec).iter().any(|(_, k)| k == "knowledge.decision"));

    // The brief: recorded for the agent when it changes, not on every turn.
    let reply = post(port, "/knowledge/brief", "{}");
    assert!(reply.contains("One."));
    let asked = seen.recv().unwrap();
    assert!(asked.contains(r#""agent_id":"t/a01""#), "{asked}");
    assert!(
        asked.contains(r#""role":"a01""#),
        "documents added --for a01 apply"
    );
    post(port, "/knowledge/brief", "{}");
    *brief.lock().unwrap() = "## Rules\n\nOne.\n\nTwo.".into();
    post(port, "/knowledge/brief", "{}");
    let given: Vec<(String, Vec<String>)> = rec
        .with_log(|l| l.events("t").unwrap())
        .into_iter()
        .filter_map(|r| match r.event {
            Event::KnowledgeGiven { docs, .. } => Some((
                r.actor,
                docs.iter()
                    .map(|d| format!("{}@{}", d.name, d.version))
                    .collect(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(given.len(), 2, "given at first and after the change");
    assert_eq!(given[0], ("a01".to_string(), vec!["rules@3".to_string()]));

    // Auto: Cortex is told to apply; when it did, the decision is recorded as auto.
    let (tx, seen) = mpsc::channel();
    let url = fake_cortex(tx, brief, true);
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    let port = knowledge_listener(&rec, &url, true);
    assert!(post(port, "/knowledge/propose", propose).contains("Applied"));
    assert!(seen.recv().unwrap().contains("x-cortex-auto-apply: true"));
    let decided = rec
        .with_log(|l| l.events("t").unwrap())
        .into_iter()
        .find_map(|r| match r.event {
            Event::KnowledgeDecision { approved, by, .. } => Some((approved, by)),
            _ => None,
        });
    assert_eq!(decided, Some((true, "auto".into())));
}

fn message_listener(
    rec: &Arc<Recorder>,
    agent: &str,
    mb: &Arc<commonkernel::message::Mailbox>,
) -> u16 {
    let cfg = ProxyConfig {
        providers: vec![],
        agent: agent.into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        upstream: Upstream::parse("http://127.0.0.1:9").unwrap(),
        inject_key: None,
        credential_event: None,
        spend: Spend::new(5 * PUSD_PER_USD, 0),
        search: None,
        surfaces: None,
        fetch: false,
        account: None,
        spawner: None,
        knowledge: None,
        messages: Some(mb.clone()),
        waker: None,
        gateway: None,
        services: vec![],
    };
    proxy::start(rec.clone(), cfg).unwrap().addr.port()
}

#[test]
fn agents_message_each_other_and_peek() {
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&[
        "a01".into(),
        "a02".into(),
    ]));
    let a01 = message_listener(&rec, "a01", &mb);
    let a02 = message_listener(&rec, "a02", &mb);

    assert!(post(a01, "/message/roster", "{}").contains("a01 (you): running"));
    // a01 asks; nothing reaches a02 until its loop asks for its inbox.
    let sent = post(
        a01,
        "/message/send",
        r#"{"op":"send","to":"a02","text":"is CAM audit yours?"}"#,
    );
    assert!(sent.contains("sent to a02"), "{sent}");
    let inbox = post(a02, "/message/inbox", "{}");
    assert!(
        inbox.contains("Message from a01") && inbox.contains("is CAM audit yours?"),
        "{inbox}"
    );
    assert!(
        post(a02, "/message/inbox", "{}").contains(r#""messages":[]"#),
        "delivered once"
    );

    // a02 replies; a01, waiting, gets the reply back from its send.
    let id = rec
        .with_log(|l| l.events("t").unwrap())
        .into_iter()
        .find(|r| matches!(r.event, Event::MessageSent { .. }))
        .unwrap()
        .id;
    let waiter = std::thread::spawn(move || {
        post(
            a01,
            "/message/send",
            r#"{"op":"send","to":"a02","text":"please answer","wait":true}"#,
        )
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    // The second message's id is the latest message.sent; a02 answers it.
    let second = rec
        .with_log(|l| l.events("t").unwrap())
        .into_iter()
        .rfind(|r| matches!(r.event, Event::MessageSent { .. }))
        .unwrap()
        .id;
    assert_ne!(second, id);
    post(
        a02,
        "/message/send",
        &format!(r#"{{"op":"send","to":"a01","text":"yes, mine","reply_to":{second}}}"#),
    );
    let answered = waiter.join().unwrap();
    assert!(
        answered.contains("Reply from a02") && answered.contains("yes, mine"),
        "{answered}"
    );

    // Peek answers from the recording; a finished agent can't be messaged.
    assert!(post(a01, "/message/peek", r#"{"agent":"a02"}"#).contains("a02 (running)"));
    mb.end("a02");
    assert!(post(a01, "/message/send", r#"{"to":"a02","text":"x"}"#).contains("has finished"));

    let k = kinds(&rec);
    let count = |kind: &str| k.iter().filter(|(_, x)| x == kind).count();
    assert_eq!(count("message.sent"), 3);
    assert_eq!(
        count("message.delivered"),
        2,
        "the first to a02, the reply to a01"
    );
    assert_eq!(count("agent.peek"), 1);
}

/// Wakes recorded, not real containers: the proxy side of waking a finished agent.
struct FakeWaker {
    woken: std::sync::Mutex<Vec<String>>,
    refuse: bool,
    /// Agents whose budget is used up.
    broke: Vec<String>,
}

impl commonkernel::message::Waker for FakeWaker {
    fn wake(&self, agent: &str, _by: &str, _message: i64, _caused_by: i64) -> Result<(), String> {
        if self.refuse {
            return Err("it was stopped by you".into());
        }
        self.woken.lock().unwrap().push(agent.into());
        Ok(())
    }
    fn budget(&self, agent: &str) -> Option<commonkernel::message::Budget> {
        self.broke
            .iter()
            .any(|a| a == agent)
            .then_some(commonkernel::message::Budget {
                spent: 2 * PUSD_PER_USD,
                limit: Some(2 * PUSD_PER_USD),
            })
    }
}

#[test]
fn a_message_wakes_a_finished_agent() {
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&[
        "a01".into(),
        "a02".into(),
        "a03".into(),
    ]));
    let waker = Arc::new(FakeWaker {
        woken: Default::default(),
        refuse: false,
        broke: vec!["a03".into()],
    });
    let listener = |agent: &str, w: Option<Arc<dyn commonkernel::message::Waker>>| {
        let cfg = ProxyConfig {
            providers: vec![],
            agent: agent.into(),
            bind: "127.0.0.1:0".parse().unwrap(),
            upstream: Upstream::parse("http://127.0.0.1:9").unwrap(),
            inject_key: None,
            credential_event: None,
            spend: Spend::new(5 * PUSD_PER_USD, 0),
            search: None,
            surfaces: None,
            fetch: false,
            account: None,
            spawner: None,
            knowledge: None,
            messages: Some(mb.clone()),
            waker: w,
            gateway: None,
            services: vec![],
        };
        proxy::start(rec.clone(), cfg).unwrap().addr.port()
    };
    let a01 = listener("a01", Some(waker.clone()));
    mb.end("a02");
    let sent = post(
        a01,
        "/message/send",
        r#"{"to":"a02","text":"one more question"}"#,
    );
    assert!(sent.contains("it has been woken"), "{sent}");
    assert!(mb.is_running("a02"), "running again");
    // Already awake: a second message doesn't wake it twice; both wait in its inbox.
    post(a01, "/message/send", r#"{"to":"a02","text":"and another"}"#);
    assert_eq!(*waker.woken.lock().unwrap(), ["a02"]);
    let a02 = listener("a02", None);
    let inbox = post(a02, "/message/inbox", "{}");
    assert!(
        inbox.contains("one more question") && inbox.contains("and another"),
        "{inbox}"
    );
    // Broadcasts never wake anyone.
    mb.end("a03");
    post(a01, "/message/send", r#"{"to":"all","text":"news"}"#);
    assert_eq!(waker.woken.lock().unwrap().len(), 1);
    // A wake that can't happen is reported, and the agent stays finished.
    let refusing = Arc::new(FakeWaker {
        woken: Default::default(),
        refuse: true,
        broke: vec![],
    });
    let a01b = listener("a01", Some(refusing));
    let failed = post(a01b, "/message/send", r#"{"to":"a03","text":"hello?"}"#);
    assert!(
        failed.contains("couldn't be woken: it was stopped by you"),
        "{failed}"
    );
    assert!(!mb.is_running("a03"));
    // A finished agent with no budget left: the sender is told at once, nothing is woken, and
    // peek says so too (the 2026-10-26 impasse: a coordinator waiting on a dead child).
    let broke = post(
        a01,
        "/message/send",
        r#"{"to":"a03","text":"please write your findings"}"#,
    );
    assert!(
        broke.contains("can't be woken") && broke.contains("BUDGET USED UP"),
        "{broke}"
    );
    assert_eq!(waker.woken.lock().unwrap().len(), 1, "not woken");
    let peeked = post(a01, "/message/peek", r#"{"agent":"a03"}"#);
    assert!(
        peeked.contains("finished") && peeked.contains("BUDGET USED UP"),
        "{peeked}"
    );
}

/// A fake MCP server over plain HTTP: initialize, a two-tool catalog (one marked read-only),
/// and tools/call echoing its arguments. Sends every tools/call it ran through `seen`.
fn fake_mcp(seen: mpsc::Sender<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req);
                if n == 0
                    || text
                        .split_once("\r\n\r\n")
                        .is_some_and(|(_, b)| b.ends_with('}'))
                {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&req).to_string();
            let body: serde_json::Value = text
                .split_once("\r\n\r\n")
                .and_then(|(_, b)| serde_json::from_str(b).ok())
                .unwrap_or_default();
            let authorized = text.contains("authorization: Bearer tool-key-123");
            let reply = match body["method"].as_str().unwrap_or_default() {
                "initialize" => Some(
                    serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"fake"}}}),
                ),
                "notifications/initialized" => None,
                "tools/list" => Some(
                    serde_json::json!({"jsonrpc":"2.0","id":2,"result":{"tools":[
                        {"name":"get_contact","description":"Read a contact","inputSchema":{"type":"object","properties":{"id":{"type":"string"}}},"annotations":{"readOnlyHint":true}},
                        {"name":"update_deal","description":"Change a deal","inputSchema":{"type":"object","properties":{"id":{"type":"string"},"stage":{"type":"string"}}}}
                    ]}}),
                ),
                "tools/call" => {
                    seen.send(body["params"].to_string()).unwrap();
                    let echo = format!(
                        "ran {} with {}",
                        body["params"]["name"].as_str().unwrap_or("?"),
                        body["params"]["arguments"]
                    );
                    Some(
                        serde_json::json!({"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":echo}]}}),
                    )
                }
                _ => Some(
                    serde_json::json!({"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"no such method"}}),
                ),
            };
            let (status, body) = match (authorized, reply) {
                (false, _) => (401, "unauthorized".to_string()),
                (true, None) => (202, String::new()),
                (true, Some(r)) => (200, r.to_string()),
            };
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\nmcp-session-id: s1\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn service_listener(
    rec: &Arc<Recorder>,
    agent: &str,
    gw: &Arc<commonkernel::service::Gateway>,
    mb: Option<Arc<commonkernel::message::Mailbox>>,
) -> u16 {
    let cfg = ProxyConfig {
        providers: vec![],
        agent: agent.into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        upstream: Upstream::parse("http://127.0.0.1:9").unwrap(),
        inject_key: None,
        credential_event: None,
        spend: Spend::new(5 * PUSD_PER_USD, 0),
        search: None,
        surfaces: None,
        fetch: false,
        account: None,
        spawner: None,
        knowledge: None,
        messages: mb,
        waker: None,
        gateway: Some(gw.clone()),
        services: vec!["crm".into()],
    };
    proxy::start(rec.clone(), cfg).unwrap().addr.port()
}

fn gateway(
    url: &str,
    approval: commonkernel::service::Approval,
) -> Arc<commonkernel::service::Gateway> {
    use commonkernel::service::{Gateway, Registered, Service};
    let reg = Registered {
        url: format!("{url}/mcp"),
        api: None,
        auth: None,
        client: None,
        key: None,
        env_file: None,
        reads: vec![],
        writes: vec![],
        strict: false,
        headers: vec![],
    };
    let svc = Service::new("crm", &reg, Some(Secret::new("tool-key-123")), None).unwrap();
    Arc::new(Gateway::new(vec![Arc::new(svc)], approval))
}

#[test]
fn services_run_reads_at_once_and_hold_writes_for_you() {
    use commonkernel::service::{self, Approval};
    let (tx, seen) = mpsc::channel();
    let url = fake_mcp(tx);
    // A file-backed log: your decision comes from another process, through the log.
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    let gw = gateway(&url, Approval::You);
    let mb = Arc::new(commonkernel::message::Mailbox::new(&["a01".into()]));
    gw.connect(Some(mb.clone()), None);
    let a01 = service_listener(&rec, "a01", &gw, Some(mb.clone()));

    let listed = post(a01, "/service/list", "{}");
    assert!(
        listed.contains("get_contact [read]")
            && listed.contains("update_deal [write, needs approval]"),
        "{listed}"
    );
    // A read runs now, with the key added by the proxy (the fake server checks it).
    let read = post(
        a01,
        "/service/call",
        r#"{"service":"crm","tool":"get_contact","args":{"id":"c1"}}"#,
    );
    assert!(read.contains("ran get_contact"), "{read}");
    assert!(seen.recv().unwrap().contains("get_contact"));
    // A write is held: nothing reaches the server until you decide.
    let held = post(
        a01,
        "/service/call",
        r#"{"service":"crm","tool":"update_deal","args":{"id":"d1","stage":"won"},"reason":"deal closed today"}"#,
    );
    assert!(held.contains("held as action"), "{held}");
    assert!(seen.try_recv().is_err(), "the write did not run");
    let log = SqliteLog::open(&db).unwrap();
    let waiting = service::waiting(&log, None).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        (waiting[0].agent.as_str(), waiting[0].tool.as_str()),
        ("a01", "update_deal")
    );
    drop(log);
    // You approve from another process; the run's watcher applies it and the call runs.
    service::decide(&db, waiting[0].id, true, "looks right").unwrap();
    gw.apply_decisions(&rec, 0);
    assert!(seen.recv().unwrap().contains("update_deal"));
    let k = kinds(&rec);
    assert!(k.iter().any(|(_, x)| x == "service.result"));
    assert!(k.iter().any(|(_, x)| x == "action.decision"));
    // The outcome reached a01 as a message.
    let inbox = post(a01, "/message/inbox", "{}");
    assert!(
        inbox.contains("approved by you and ran") && inbox.contains("ran update_deal"),
        "{inbox}"
    );
    // Nothing waits any more.
    assert!(post(a01, "/service/actions", "{}").contains("no actions waiting"));
}

#[test]
fn the_swarm_can_approve_or_reject_writes_and_auto_runs_them() {
    use commonkernel::service::Approval;
    let (tx, seen) = mpsc::channel();
    let url = fake_mcp(tx);
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    let gw = gateway(&url, Approval::Swarm(1));
    let a01 = service_listener(&rec, "a01", &gw, None);
    let a02 = service_listener(&rec, "a02", &gw, None);
    let held = post(
        a01,
        "/service/call",
        r#"{"service":"crm","tool":"update_deal","args":{"id":"d1"},"reason":"r"}"#,
    );
    let id: i64 = held
        .split("action ")
        .nth(1)
        .unwrap()
        .split(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        post(
            a01,
            "/service/review",
            &format!(r#"{{"action":{id},"endorse":true,"reason":"mine"}}"#)
        )
        .contains("your own")
    );
    assert!(post(a02, "/service/actions", "{}").contains("update_deal"));
    let ok = post(
        a02,
        "/service/review",
        &format!(r#"{{"action":{id},"endorse":true,"reason":"deal is closed"}}"#),
    );
    assert!(ok.contains("approved by the swarm and run"), "{ok}");
    assert!(seen.recv().unwrap().contains("update_deal"));
    // An objection rejects.
    let held = post(
        a01,
        "/service/call",
        r#"{"service":"crm","tool":"update_deal","args":{"id":"d2"},"reason":"r"}"#,
    );
    let id: i64 = held
        .split("action ")
        .nth(1)
        .unwrap()
        .split(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let no = post(
        a02,
        "/service/review",
        &format!(r#"{{"action":{id},"endorse":false,"reason":"wrong deal"}}"#),
    );
    assert!(no.contains("rejected"), "{no}");
    assert!(seen.try_recv().is_err());
    // Auto: a write runs at once, recorded as auto-approved.
    let gw = gateway(&url, Approval::Auto);
    let a03 = service_listener(&rec, "a03", &gw, None);
    let ran = post(
        a03,
        "/service/call",
        r#"{"service":"crm","tool":"update_deal","args":{"id":"d3"},"reason":"r"}"#,
    );
    assert!(ran.contains("ran update_deal"), "{ran}");
    let auto = rec.with_log(|l| l.events("t").unwrap()).into_iter().any(|r| matches!(r.event,
        Event::ServiceCall { held: false, ref approved_by, .. } if approved_by.as_deref() == Some("auto")));
    assert!(auto);
    // The key never reaches the log.
    let everything = rec.with_log(|l| l.events("t").unwrap());
    assert!(
        !everything
            .iter()
            .any(|r| String::from_utf8_lossy(&r.raw).contains("tool-key-123")
                || r.event.summary().contains("tool-key-123"))
    );
}

/// A fake raw HTTP API: echoes method, path and body as JSON; checks the key.
fn fake_api(seen: mpsc::Sender<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req);
                if n == 0 {
                    break;
                }
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len: usize = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if body.len() >= len {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&req).to_string();
            let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
            let first = head.lines().next().unwrap_or_default().to_string();
            // The whole head goes back, so tests can check headers too.
            seen.send(head.to_string()).unwrap();
            let (status, reply) = if head.contains("authorization: Token api-key-9") {
                (
                    200,
                    serde_json::json!({"request": first, "body": body}).to_string(),
                )
            } else {
                (401, "{\"error\":\"unauthorized\"}".to_string())
            };
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// A raw request through the proxy's pass-through route, as curl would send it.
fn raw(port: u16, method: &str, path: &str, body: &str) -> (String, String) {
    raw_with(port, method, path, body, "")
}

fn raw_with(port: u16, method: &str, path: &str, body: &str, extra: &str) -> (String, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(
        format!("{method} {path} HTTP/1.1\r\nHost: x\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\n\r\n{body}", body.len())
            .as_bytes(),
    )
    .unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    let status = reply.split_whitespace().nth(1).unwrap_or("?").to_string();
    (
        status,
        reply
            .split_once("\r\n\r\n")
            .map(|(_, b)| b.to_string())
            .unwrap_or_default(),
    )
}

#[test]
fn raw_api_requests_pass_through_the_proxy_with_reads_run_and_writes_held() {
    use commonkernel::service::{self, Approval, Gateway, Registered, Service};
    let (tx, seen) = mpsc::channel();
    let base = fake_api(tx);
    let reg = Registered {
        url: String::new(),
        api: Some(format!("{base}/v3")),
        auth: Some("Token {key}".into()),
        client: Some("ExampleOrg".into()),
        key: None,
        env_file: None,
        reads: vec![],
        writes: vec!["/objects/exports".into()],
        strict: false,
        headers: vec!["Notion-Version: 2022-06-28".into()],
    };
    let svc = Service::new("crm", &reg, Some(Secret::new("api-key-9")), None).unwrap();
    assert!(svc.api);
    assert!(!svc.is_write_request("GET", "/objects/contacts?limit=5", b""));
    assert!(svc.is_write_request("PATCH", "/objects/contacts/1", b"{}"));
    assert!(
        !svc.is_write_request(
            "POST",
            "/graphql",
            br#"{"query":"query { issues { id } }"}"#
        ),
        "a GraphQL query reads"
    );
    assert!(svc.is_write_request(
        "POST",
        "/graphql",
        br#"{"query":"mutation { issueCreate }"}"#
    ));
    assert!(
        svc.is_write_request("GET", "/objects/exports/1", b""),
        "the registration's writes list wins"
    );

    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    let gw = Arc::new(Gateway::new(vec![Arc::new(svc)], Approval::You));
    let a01 = service_listener(&rec, "a01", &gw, None);

    // A GET passes straight through under the API's base, with the key added; the reply comes
    // back with the upstream's status and body.
    let (status, body) = raw(a01, "GET", "/api/crm/objects/contacts?limit=5", "");
    assert_eq!(status, "200", "{body}");
    assert!(body.contains("GET /v3/objects/contacts?limit=5"), "{body}");
    let got = seen.recv().unwrap();
    assert!(got.starts_with("GET /v3/objects/contacts"));
    // Every request carries a User-Agent (GitHub refuses those without) and the
    // registration's fixed headers.
    assert!(got.contains("user-agent: commonkernel\r\n"), "{got}");
    assert!(got.contains("Notion-Version: 2022-06-28\r\n"), "{got}");
    // A write without a reason is refused; with one it's held: 202 and the action number, and
    // nothing reached the API.
    let (status, body) = raw(
        a01,
        "PATCH",
        "/api/crm/objects/contacts/1",
        r#"{"stage":"won"}"#,
    );
    assert_eq!(status, "400", "{body}");
    let (status, body) = raw_with(
        a01,
        "PATCH",
        "/api/crm/objects/contacts/1",
        r#"{"stage":"won"}"#,
        "x-reason: deal closed today\r\n",
    );
    assert_eq!(status, "202", "{body}");
    assert!(body.contains("held as action"), "{body}");
    assert!(seen.try_recv().is_err());
    let log = SqliteLog::open(&db).unwrap();
    let waiting = service::waiting(&log, None).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].tool, "PATCH /objects/contacts/1");
    assert!(
        waiting[0].args.contains("\"stage\":\"won\"")
            && waiting[0].args.contains("reason: deal closed today")
    );
    drop(log);
    service::decide(&db, waiting[0].id, true, "ok").unwrap();
    gw.apply_decisions(&rec, 0);
    assert!(
        seen.recv()
            .unwrap()
            .starts_with("PATCH /v3/objects/contacts/1")
    );
    let ran = rec
        .with_log(|l| l.events("t").unwrap())
        .into_iter()
        .any(|r| {
            matches!(
                r.event,
                Event::ServiceResult {
                    ok: true,
                    action: Some(_),
                    ..
                }
            )
        });
    assert!(ran);
    // A service the agent doesn't hold is refused.
    let (status, body) = raw(a01, "GET", "/api/chat/channels", "");
    assert_eq!(status, "400");
    assert!(body.contains("don't hold"), "{body}");
    // The key never reaches the log.
    let everything = rec.with_log(|l| l.events("t").unwrap());
    assert!(
        !everything
            .iter()
            .any(|r| String::from_utf8_lossy(&r.raw).contains("api-key-9"))
    );
}

#[test]
fn a_question_is_held_like_a_write_and_the_answer_reaches_the_agent() {
    use commonkernel::service::{self, Approval, Gateway};
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    // No services at all: the gateway still holds questions.
    let gw = Arc::new(Gateway::new(vec![], Approval::You));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&["a01".into()]));
    gw.connect(Some(mb.clone()), None);
    let a01 = service_listener(&rec, "a01", &gw, Some(mb.clone()));

    let refused = post(a01, "/ask", r#"{"options":["a"]}"#);
    assert!(refused.contains("needs a question"), "{refused}");
    let asked = post(
        a01,
        "/ask",
        r#"{"question":"Pause the Acme sequence?","options":["yes, pause it","no, keep going"],"context":"This is a test question with enough words of context to pass the brief requirement that every question carries for the person who reads it cold."}"#,
    );
    assert!(asked.contains("waiting for the person"), "{asked}");
    let log = SqliteLog::open(&db).unwrap();
    let waiting = service::waiting(&log, None).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        (waiting[0].service.as_str(), waiting[0].tool.as_str()),
        ("you", "ask")
    );
    assert!(
        waiting[0].args.contains("reason: Pause the Acme sequence?")
            && waiting[0].args.contains("1. yes, pause it")
            && waiting[0].args.contains("2. no, keep going"),
        "{}",
        waiting[0].args
    );
    drop(log);
    // Answered from another process (the cockpit, `commonkernel answer`): approved with the
    // answer as the note; the run's watcher delivers it as a message from you.
    service::decide(&db, waiting[0].id, true, "yes, pause it").unwrap();
    gw.apply_decisions(&rec, 0);
    let inbox = post(a01, "/message/inbox", "{}");
    assert!(
        inbox.contains("was answered by you: yes, pause it"),
        "{inbox}"
    );
    assert!(post(a01, "/service/actions", "{}").contains("no actions waiting"));
}

/// A second fake model server that answers any request and reports the key it was given.
fn fake_provider(seen: mpsc::Sender<String>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 4096];
        while !String::from_utf8_lossy(&req).contains("\"messages\"") {
            let n = s.read(&mut buf).unwrap();
            req.extend_from_slice(&buf[..n]);
        }
        seen.send(String::from_utf8_lossy(&req).into_owned())
            .unwrap();
        let body = r#"{"type":"message","model":"claude-sonnet-5-5","content":[{"type":"text","text":"Hi"}],"usage":{"input_tokens":10,"output_tokens":2}}"#;
        s.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .unwrap();
    });
    port
}

#[test]
fn a_model_with_a_providers_prefix_goes_to_that_provider_with_its_key() {
    let (tx, seen_default) = mpsc::channel();
    let default_port = fake_upstream(tx);
    let (tx2, seen_claude) = mpsc::channel();
    let claude_port = fake_provider(tx2);
    let rec = Arc::new(Recorder::new(SqliteLog::in_memory().unwrap(), "t"));
    let cfg = ProxyConfig {
        providers: vec![commonkernel::proxy::Provider {
            prefix: "claude".into(),
            upstream: Upstream::parse(&format!("http://127.0.0.1:{claude_port}")).unwrap(),
            key: Secret::new("sk-ant-other-provider"),
            credential_event: None,
        }],
        agent: "curl".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        upstream: Upstream::parse(&format!("http://127.0.0.1:{default_port}")).unwrap(),
        inject_key: Some(Secret::new(KEY)),
        credential_event: None,
        spend: Spend::new(5 * PUSD_PER_USD, 0),
        search: None,
        surfaces: None,
        fetch: false,
        account: None,
        spawner: None,
        knowledge: None,
        messages: None,
        waker: None,
        gateway: None,
        services: vec![],
    };
    let port = proxy::start(rec.clone(), cfg).unwrap().addr.port();
    // A claude-* model: the other provider sees it, with that provider's key.
    let body = r#"{"model":"claude-sonnet-5-5","max_tokens":8,"messages":[{"role":"user","content":"hi"}]}"#;
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(
        format!(
            "POST /anthropic/v1/messages HTTP/1.1\r\nHost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.contains("\"Hi\""), "{out}");
    let req = seen_claude.recv().unwrap();
    assert!(req.contains("x-api-key: sk-ant-other-provider"), "{req}");
    assert!(
        !req.contains(KEY),
        "the default key never goes to the other provider"
    );
    assert!(
        seen_default.try_recv().is_err(),
        "the default upstream saw nothing"
    );
    // The default model still goes to the default upstream with the default key.
    call(port);
    let req = String::from_utf8_lossy(&seen_default.recv().unwrap()).into_owned();
    assert!(req.contains(&format!("x-api-key: {KEY}")), "{req}");
    // Neither key is in the log.
    let dump = rec.with_log(|l| {
        l.events("t")
            .unwrap()
            .iter()
            .map(|r| {
                format!(
                    "{} {}",
                    r.event.to_columns().1,
                    String::from_utf8_lossy(&r.raw)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    assert!(!dump.contains("sk-ant-other-provider") && !dump.contains(KEY));
    assert!(
        dump.contains(&format!("http://127.0.0.1:{claude_port}/v1/messages")),
        "the provider's URL is recorded"
    );
}

/// What an earlier run of the swarm left waiting is taken over by the next: held under the
/// original id, owned by the new coordinator, decided from the log like anything else.
#[test]
fn a_new_run_takes_over_what_an_earlier_run_left_waiting() {
    use commonkernel::service::{self, Approval, Gateway, Waiting};
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    // The earlier run: a question and a raw-API write, held, never decided, run ended.
    let old = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "day-1"));
    let gw_old = Arc::new(Gateway::new(vec![], Approval::You));
    let a_old = service_listener(&old, "a01", &gw_old, None);
    post(
        a_old,
        "/ask",
        r#"{"question":"Pause the sequence?","options":["yes","no"],"context":"This is a test question with enough words of context to pass the brief requirement that every question carries for the person who reads it cold."}"#,
    );
    old.record(
        "a01",
        commonkernel::event::Event::ServiceCall {
            service: "crm".into(),
            tool: "PATCH /contacts/1".into(),
            held: true,
            approved_by: None,
        },
        b"PATCH /contacts/1\nreason: deal closed\n{\"stage\":\"won\"}",
        None,
    )
    .unwrap();
    old.record(
        "launcher",
        commonkernel::event::Event::RunEnd { agents: 1 },
        b"",
        None,
    )
    .unwrap();
    let left = service::waiting(&SqliteLog::open(&db).unwrap(), None).unwrap();
    assert_eq!(left.len(), 2);
    assert!(left.iter().all(|w| w.run_ended && w.carried_by.is_none()));

    // The next run adopts them for its coordinator.
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "day-2"));
    let gw = Arc::new(Gateway::new(vec![], Approval::You));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&["ck-agent".into()]));
    gw.set_coordinator("ck-agent");
    gw.connect(Some(mb.clone()), None);
    let prior: Vec<Waiting> = left;
    assert_eq!(gw.adopt(&rec, &prior, "ck-agent"), 2);
    assert_eq!(gw.adopt(&rec, &prior, "ck-agent"), 0, "once");
    let coord = service_listener(&rec, "ck-agent", &gw, Some(mb.clone()));
    let listed = post(coord, "/service/actions", "{}");
    assert!(
        listed.contains("left waiting by day-1; yours now")
            && listed.contains("Pause the sequence?"),
        "{listed}"
    );
    // The log now says day-2 holds them; a decision lands there and day-2 applies it.
    let now = service::waiting(&SqliteLog::open(&db).unwrap(), None).unwrap();
    assert!(
        now.iter()
            .all(|w| w.carried_by.as_deref() == Some("day-2") && !w.run_ended)
    );
    // The carried question is still the person's; the carried write was composed on another
    // day and waits for the coordinator's re-check first.
    assert!(
        now.iter()
            .find(|w| w.tool == "ask")
            .unwrap()
            .recheck
            .is_none()
    );
    let carried_write = now.iter().find(|w| w.tool != "ask").unwrap();
    assert!(
        carried_write
            .recheck
            .as_deref()
            .is_some_and(|r| r.starts_with("carried over from day-1")),
        "{:?}",
        carried_write.recheck
    );
    assert!(
        listed.contains("RE-CHECK (carried over from day-1"),
        "{listed}"
    );
    let q = now.iter().find(|w| w.tool == "ask").unwrap().id;
    service::decide(&db, q, true, "yes").unwrap();
    let decided_in = SqliteLog::open(&db)
        .unwrap()
        .events("day-2")
        .unwrap()
        .into_iter()
        .any(|r| matches!(r.event, commonkernel::event::Event::ActionDecision { action, .. } if action == q));
    assert!(decided_in, "recorded in the run holding it");
    gw.apply_decisions(&rec, 0);
    let inbox = post(coord, "/message/inbox", "{}");
    assert!(
        inbox.contains(&format!("question {q} was answered by you: yes")),
        "{inbox}"
    );
    // The adopted write's arguments were read back from the record.
    let w = gw
        .pending()
        .into_iter()
        .find(|(_, p)| p.tool == "PATCH /contacts/1")
        .unwrap()
        .1;
    assert_eq!(w.args["method"], "PATCH");
    assert_eq!(w.args["body"], "{\"stage\":\"won\"}");
    assert_eq!(w.reason, "deal closed");
    assert_eq!(w.carried_from.as_deref(), Some("day-1"));
}

#[test]
fn a_question_can_be_re_asked_more_clearly_and_the_old_one_is_withdrawn() {
    use commonkernel::service::{self, Approval, Gateway};
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    let gw = Arc::new(Gateway::new(vec![], Approval::You));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&[
        "a01".into(),
        "a02".into(),
    ]));
    gw.connect(Some(mb.clone()), None);
    let a01 = service_listener(&rec, "a01", &gw, Some(mb.clone()));
    let a02 = service_listener(&rec, "a02", &gw, Some(mb.clone()));
    post(
        a01,
        "/ask",
        r#"{"question":"STE-35 scope?","options":["a","b"],"context":"This is a test question with enough words of context to pass the brief requirement that every question carries for the person who reads it cold."}"#,
    );
    let old = service::waiting(&SqliteLog::open(&db).unwrap(), None).unwrap()[0].id;
    // Another agent can't withdraw it.
    let other = post(
        a02,
        "/ask",
        &format!(
            r#"{{"question":"Something else","replaces":{old},"context":"This is a test question with enough words of context to pass the brief requirement that every question carries for the person who reads it cold."}}"#
        ),
    );
    assert!(other.contains("isn't yours to withdraw"), "{other}");
    // The asker re-asks it clearly: the old one is withdrawn, only the new ones wait.
    let again = post(
        a01,
        "/ask",
        &format!(
            r#"{{"question":"Example Publishing is moving from Notion to Helpdesk; what goes to Casey?","options":["requirements only","a full plan"],"context":"This is a test question with enough words of context to pass the brief requirement that every question carries for the person who reads it cold.","replaces":{old}}}"#
        ),
    );
    assert!(
        again.contains(&format!("Question {old} is withdrawn")),
        "{again}"
    );
    let now = service::waiting(&SqliteLog::open(&db).unwrap(), None).unwrap();
    assert_eq!(now.len(), 2, "{now:?}");
    assert!(now.iter().all(|w| w.id != old));
    let withdrawn = rec.with_log(|l| {
        l.events("t").unwrap().into_iter().any(|r| {
            matches!(&r.event, commonkernel::event::Event::ActionDecision { action, approved: false, by, reason }
                if *action == old && by == "a01" && reason.starts_with("re-asked as question"))
        })
    });
    assert!(withdrawn);
}

/// A write to a client's data carries the agent's case (evidence, scope, checks, risks,
/// rollback, open): recorded with the call, listed with it, and read back when adopted.
#[test]
fn a_held_write_carries_its_case() {
    use commonkernel::service::{self, Approval, Gateway, Registered, Service};
    let (tx, _seen) = mpsc::channel();
    let url = fake_api(tx);
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    let reg = Registered {
        url: String::new(),
        api: Some(url.clone()),
        auth: None,
        client: Some("Northstar".into()),
        key: None,
        env_file: None,
        reads: vec![],
        writes: vec![],
        strict: false,
        headers: vec![],
    };
    let svc = Service::new("crm", &reg, None, None).unwrap();
    let gw = Arc::new(Gateway::new(vec![Arc::new(svc)], Approval::You));
    let a01 = service_listener(&rec, "a01", &gw, None);
    // Through the service tool.
    let held = post(
        a01,
        "/service/http",
        r#"{"service":"crm","method":"DELETE","path":"/contacts/batch","body":"{\"ids\":[1,2,3]}","reason":"blank contacts on non-ICP companies","case":{"evidence":["305 contacts with no name and no email, listed 26 Oct"],"scope":"the 3 of a 20-record sample first; the rest in a second action","checks":["read back all 20: none has a name, email or deal"],"risks":"a contact that exists only for its company link","rollback":"HubSpot keeps deleted contacts 90 days","open":"whether 12 of them are referenced by the Northstar portal"}}"#,
    );
    assert!(held.contains("held as action"), "{held}");
    let w = &service::waiting(&SqliteLog::open(&db).unwrap(), None).unwrap()[0];
    assert!(w.args.contains("case: {"), "{}", w.args);
    assert!(w.args.contains("read back all 20"));
    let p = gw.pending().into_iter().next().unwrap().1;
    assert_eq!(p.case["rollback"], "HubSpot keeps deleted contacts 90 days");
    // Adopted elsewhere, the case comes back from the record; the body stays clean.
    let (args, reason) = service::pending_from_raw("crm", "DELETE /contacts/batch", &w.args);
    assert_eq!(reason, "blank contacts on non-ICP companies");
    assert_eq!(args["body"], "{\"ids\":[1,2,3]}");
    assert_eq!(
        service::case_from_raw(&w.args)["scope"]
            .as_str()
            .map(|s| s.starts_with("the 3")),
        Some(true)
    );
    // As curl sends it: X-Case.
    let (status, _) = raw_with(
        a01,
        "POST",
        "/api/crm/contacts/merge",
        "{}",
        "X-Reason: duplicates\r\nX-Case: {\"scope\":\"2 records\",\"checks\":[\"compared both\"]}\r\n",
    );
    assert_eq!(status, "202");
    let all = service::waiting(&SqliteLog::open(&db).unwrap(), None).unwrap();
    assert!(
        all.iter().any(|w| w.tool == "POST /contacts/merge"
            && w.args.contains("\"checks\":[\"compared both\"]"))
    );
    // Listed to agents with a note when no case was made.
    post(
        a01,
        "/service/http",
        r#"{"service":"crm","method":"PATCH","path":"/deals/9","body":"{}","reason":"won"}"#,
    );
    let listed = post(a01, "/service/actions", "{}");
    assert!(listed.contains("no case made"), "{listed}");
}

/// An agent asks for access to something it doesn't hold; the person grants it by naming a
/// registered connection; the run resolves it and the agent holds it from then on. The
/// person can also grant directly, to everyone or to one agent and its sub-agents.
#[test]
fn a_write_staged_while_asking_waits_for_the_agents_re_check() {
    use commonkernel::event::Event;
    use commonkernel::service::{self, Approval, Gateway, Registered, Service};
    let (tx, seen) = mpsc::channel();
    let url = fake_mcp(tx);
    let reg = Registered {
        url: format!("{url}/mcp"),
        api: None,
        auth: None,
        client: None,
        key: None,
        env_file: None,
        reads: vec![],
        writes: vec![],
        strict: false,
        headers: vec![],
    };
    let svc = Service::new("crm", &reg, Some(Secret::new("tool-key-123")), None).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    let gw = Arc::new(Gateway::new(vec![Arc::new(svc)], Approval::You));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&["a01".into()]));
    gw.set_coordinator("a01");
    gw.connect(Some(mb.clone()), None);
    let a01 = service_listener(&rec, "a01", &gw, Some(mb.clone()));

    // a01 asks the person something, then stages a write while the question is open: the
    // write is held back behind the question, not put to the person.
    let asked = post(
        a01,
        "/ask",
        r#"{"question":"Is the deal won?","options":["yes","no"],"context":"This is a test question with enough words of context to pass the brief requirement that every question carries for the person who reads it cold."}"#,
    );
    assert!(asked.contains("is waiting for the person"), "{asked}");
    let held = post(
        a01,
        "/service/call",
        r#"{"service":"crm","tool":"update_deal","args":{"id":"d1","stage":"won"},"reason":"the deal is won"}"#,
    );
    assert!(
        held.contains("Held back") && held.contains("confirm"),
        "{held}"
    );
    let log = SqliteLog::open(&db).unwrap();
    let waiting = service::waiting(&log, None).unwrap();
    let question = waiting.iter().find(|w| w.tool == "ask").unwrap().id;
    let write = waiting.iter().find(|w| w.tool == "update_deal").unwrap();
    assert_eq!(
        write.recheck.as_deref(),
        Some(format!("behind your open request {question}").as_str())
    );
    assert!(
        post(a01, "/service/actions", "{}").contains("RE-CHECK (behind your open request"),
        "the agent sees why"
    );
    // The person can't approve it in bulk: approve-all skips it (the CLI and the cockpit
    // filter on `recheck`); a reject still works. Here: the answer arrives and names it.
    service::decide(&db, question, true, "yes").unwrap();
    drop(log);
    gw.apply_decisions(&rec, 0);
    let inbox = post(a01, "/message/inbox", "{}");
    assert!(
        inbox.contains("answered by you: yes")
            && inbox.contains(&format!("Held back behind it: action {}", write.id)),
        "{inbox}"
    );
    // Confirmed: now the person's; approved, it runs.
    let no = post(a01, "/service/confirm", r#"{"action": 1}"#);
    assert!(no.contains("no action 1 waiting"), "{no}");
    let ok = post(
        a01,
        "/service/confirm",
        &format!(r#"{{"action": {}}}"#, write.id),
    );
    assert!(ok.contains("now waits for the person"), "{ok}");
    let log = SqliteLog::open(&db).unwrap();
    let w = service::waiting(&log, None).unwrap();
    assert_eq!(w.len(), 1);
    assert!(w[0].recheck.is_none());
    drop(log);
    service::decide(&db, write.id, true, "go").unwrap();
    gw.apply_decisions(&rec, 0);
    assert!(seen.recv().unwrap().contains("update_deal"));

    // A write the agent no longer stands by is withdrawn by the agent itself, with a reason,
    // recorded as its own decision; nothing waits for the person.
    let held = post(
        a01,
        "/service/call",
        r#"{"service":"crm","tool":"update_deal","args":{"id":"d2","stage":"lost"},"reason":"wrong deal"}"#,
    );
    assert!(
        held.contains("held as action") && !held.contains("Held back"),
        "{held}"
    );
    let log = SqliteLog::open(&db).unwrap();
    let id = service::waiting(&log, None).unwrap()[0].id;
    drop(log);
    let refused = post(a01, "/service/withdraw", &format!(r#"{{"action": {id}}}"#));
    assert!(refused.contains("needs a reason"), "{refused}");
    let gone = post(
        a01,
        "/service/withdraw",
        &format!(r#"{{"action": {id}, "reason": "d2 is the other client's deal"}}"#),
    );
    assert!(gone.contains("withdrawn"), "{gone}");
    let log = SqliteLog::open(&db).unwrap();
    assert!(service::waiting(&log, None).unwrap().is_empty());
    let decided = rec.with_log(|l| {
        l.events("t").unwrap().into_iter().any(|r| {
            matches!(&r.event, Event::ActionDecision { action, approved: false, by, .. }
                if *action == id && by == "a01")
        })
    });
    assert!(
        decided,
        "the withdrawal is the agent's own recorded decision"
    );
    assert!(post(a01, "/message/inbox", "{}").contains("You withdrew action"));
    assert!(seen.try_recv().is_err(), "nothing ran");
}

#[test]
fn a_question_or_write_is_updated_in_place_after_the_person_asks_about_it() {
    use commonkernel::event::Event;
    use commonkernel::service::{self, Approval, Gateway, Registered, Service};
    let (tx, seen) = mpsc::channel();
    let url = fake_mcp(tx);
    let reg = Registered {
        url: format!("{url}/mcp"),
        api: None,
        auth: None,
        client: None,
        key: None,
        env_file: None,
        reads: vec![],
        writes: vec![],
        strict: false,
        headers: vec![],
    };
    let svc = Service::new("crm", &reg, Some(Secret::new("tool-key-123")), None).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    let gw = Arc::new(Gateway::new(vec![Arc::new(svc)], Approval::You));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&["a01".into()]));
    gw.set_coordinator("a01");
    gw.connect(Some(mb.clone()), None);
    let a01 = service_listener(&rec, "a01", &gw, Some(mb.clone()));

    // A question with two options; the person asks about a third; the agent updates the
    // options in place: same number, the page shows the new ones.
    post(
        a01,
        "/ask",
        r#"{"question":"Pause the sequence?","options":["yes","no"],"context":"This is a test question with enough words of context to pass the brief requirement that every question carries for the person who reads it cold."}"#,
    );
    let log = SqliteLog::open(&db).unwrap();
    let q = service::waiting(&log, None).unwrap()[0].id;
    drop(log);
    let not_mine = post(a01, "/ask", r#"{"update": 1, "options": ["x"]}"#);
    assert!(not_mine.contains("no question 1 waiting"), "{not_mine}");
    let updated = post(
        a01,
        "/ask",
        &format!(r#"{{"update": {q}, "options": ["yes", "no", "pause for a week only"]}}"#),
    );
    assert!(updated.contains("updated in place"), "{updated}");
    let log = SqliteLog::open(&db).unwrap();
    let w = service::waiting(&log, None).unwrap();
    assert_eq!(w.len(), 1, "same item, not a new one");
    assert_eq!(w[0].id, q);
    assert!(
        w[0].args.contains("3. pause for a week only")
            && w[0].args.contains("context: This is a test question"),
        "args: {}\nupdate reply: {updated}\nevents: {:?}",
        w[0].args,
        rec.with_log(|l| l
            .events("t")
            .unwrap()
            .into_iter()
            .map(|r| format!(
                "{} {} {}",
                r.id,
                r.event.kind(),
                String::from_utf8_lossy(&r.raw)
                    .lines()
                    .next()
                    .unwrap_or_default()
            ))
            .collect::<Vec<_>>())
    );
    let kinds = rec.with_log(|l| {
        l.events("t")
            .unwrap()
            .into_iter()
            .filter(|r| matches!(r.event, Event::ActionUpdated { action } if action == q))
            .count()
    });
    assert_eq!(kinds, 1);
    drop(log);
    service::decide(&db, q, true, "pause for a week only").unwrap();
    gw.apply_decisions(&rec, 0);
    assert!(post(a01, "/message/inbox", "{}").contains("answered by you: pause for a week only"));

    // A held write, updated with new args and a reason; approved, the new version runs.
    post(
        a01,
        "/service/call",
        r#"{"service":"crm","tool":"update_deal","args":{"id":"d1","stage":"won"},"reason":"closed"}"#,
    );
    let log = SqliteLog::open(&db).unwrap();
    let id = service::waiting(&log, None).unwrap()[0].id;
    drop(log);
    let up = post(
        a01,
        "/service/update",
        &format!(
            r#"{{"action": {id}, "args": {{"id":"d1","stage":"won","amount":1200}}, "reason": "closed; amount from the call", "case": {{"evidence": "call notes 27 Oct"}}}}"#
        ),
    );
    assert!(up.contains("updated in place"), "{up}");
    let log = SqliteLog::open(&db).unwrap();
    let w = service::waiting(&log, None).unwrap();
    assert_eq!(w.len(), 1);
    assert!(
        w[0].args.contains("\"amount\":1200")
            && w[0].args.contains("reason: closed; amount from the call")
            && w[0]
                .args
                .contains("case: {\"evidence\":\"call notes 27 Oct\"}"),
        "{}",
        w[0].args
    );
    drop(log);
    service::decide(&db, id, true, "ok").unwrap();
    gw.apply_decisions(&rec, 0);
    let sent = seen.recv().unwrap();
    assert!(sent.contains("1200"), "the updated version ran: {sent}");
}

#[test]
fn access_requests_are_granted_live() {
    use commonkernel::service::{self, Approval, Gateway, Registered, Registry};
    let (tx, _seen) = mpsc::channel();
    let url = fake_mcp(tx);
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    let gw = Arc::new(Gateway::new(vec![], Approval::You));
    // The key is a variable in an env file, resolved by the run when granting.
    let env_file = tmp.path().join(".env");
    std::fs::write(&env_file, "CRM_KEY=tool-key-123\n").unwrap();
    let mut registry = Registry::default();
    registry.tools.insert(
        "crm2".into(),
        Registered {
            url: format!("{url}/mcp"),
            api: None,
            auth: None,
            client: None,
            key: Some("CRM_KEY".into()),
            env_file: Some(env_file.clone()),
            reads: vec![],
            writes: vec![],
            strict: false,
            headers: vec![],
        },
    );
    gw.set_registry(registry);
    let mb = Arc::new(commonkernel::message::Mailbox::new(&[
        "a01".into(),
        "a01.1".into(),
        "a02".into(),
    ]));
    gw.set_coordinator("a01");
    gw.connect(Some(mb.clone()), None);
    // a01 starts with nothing.
    let listener = |agent: &str| {
        let cfg = ProxyConfig {
            providers: vec![],
            agent: agent.into(),
            bind: "127.0.0.1:0".parse().unwrap(),
            upstream: Upstream::parse("http://127.0.0.1:9").unwrap(),
            inject_key: None,
            credential_event: None,
            spend: Spend::new(5 * PUSD_PER_USD, 0),
            search: None,
            surfaces: None,
            fetch: false,
            account: None,
            spawner: None,
            knowledge: None,
            messages: Some(mb.clone()),
            waker: None,
            gateway: Some(gw.clone()),
            services: vec![],
        };
        proxy::start(rec.clone(), cfg).unwrap().addr.port()
    };
    let a01 = listener("a01");
    assert!(!post(a01, "/service/list", "{}").contains("crm2"));
    let asked = post(
        a01,
        "/access",
        r#"{"system":"the CRM","why":"to comment on the won deal","would":"one update_deal","for":"work/x/y/z"}"#,
    );
    assert!(asked.contains("is waiting for the person"), "{asked}");
    let w = &service::waiting(&SqliteLog::open(&db).unwrap(), None).unwrap()[0];
    assert_eq!((w.service.as_str(), w.tool.as_str()), ("you", "access"));
    assert!(
        w.args
            .contains("reason: the CRM: to comment on the won deal")
            && w.args.contains("for: work/x/y/z")
    );
    // Approved with the connection's name: granted to everyone, the agent told.
    service::decide(&db, w.id, true, "crm2").unwrap();
    gw.apply_decisions(&rec, 0);
    let listed = post(a01, "/service/list", "{}");
    assert!(
        listed.contains("crm2") && listed.contains("get_contact"),
        "{listed}"
    );
    let inbox = post(a01, "/message/inbox", "{}");
    assert!(inbox.contains("you now hold crm2"), "{inbox}");
    // The log says so: the grant's target, the key's resolution, never the key.
    let (granted, resolved, leaked) = rec.with_log(|l| {
        let events = l.events("t").unwrap();
        (
            events.iter().any(|r| {
                matches!(&r.event, commonkernel::event::Event::ServiceGranted { service, to, ok: true, .. }
                    if service == "crm2" && to == "all")
            }),
            events.iter().any(|r| {
                matches!(&r.event, commonkernel::event::Event::Credential { reference, .. } if reference.ends_with("CRM_KEY"))
            }),
            events.iter().any(|r| {
                String::from_utf8_lossy(&r.raw).contains("tool-key-123")
                    || r.event.to_columns().1.contains("tool-key-123")
            }),
        )
    });
    assert!(granted, "granted");
    assert!(!leaked, "the key leaked into the log");
    assert!(resolved, "the key's resolution is recorded");
    // A direct grant to one agent reaches it and its sub-agents, not its siblings.
    let mut registry = Registry::default();
    registry.tools.insert(
        "crm3".into(),
        Registered {
            url: format!("{url}/mcp"),
            api: None,
            auth: None,
            client: None,
            key: Some("CRM_KEY".into()),
            env_file: Some(env_file.clone()),
            reads: vec![],
            writes: vec![],
            strict: false,
            headers: vec![],
        },
    );
    gw.set_registry(registry);
    gw.grant(&rec, "crm3", "a01", "you").unwrap();
    assert_eq!(gw.allowed("a01.1", &[]), vec!["crm2", "crm3"]);
    assert_eq!(gw.allowed("a02", &[]), vec!["crm2"]);
    // A name nobody registered: refused, recorded as not granted.
    assert!(gw.grant(&rec, "nope", "all", "you").is_err());
    // From another process: `commonkernel tools grant` records a request the watcher applies.
    assert!(
        service::grant_request(&db, "t", "nope", "all").is_err(),
        "unregistered"
    );
}

/// A decision made after a run's process was gone is carried out by the next run: an
/// approved write runs there, an answer reaches its coordinator.
#[test]
fn decisions_made_after_a_run_died_are_finished_by_the_next_run() {
    use commonkernel::service::{self, Approval, Gateway, Registered, Service};
    let (tx, seen) = mpsc::channel();
    let url = fake_mcp(tx);
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    // Day 1: a write held, then the process is gone; the person approves anyway.
    let old = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "day-1"));
    let reg = Registered {
        url: format!("{url}/mcp"),
        api: None,
        auth: None,
        client: None,
        key: None,
        env_file: None,
        reads: vec![],
        writes: vec![],
        strict: false,
        headers: vec![],
    };
    let svc = Service::new("crm", &reg, Some(Secret::new("tool-key-123")), None).unwrap();
    let gw_old = Arc::new(Gateway::new(vec![Arc::new(svc)], Approval::You));
    let a_old = service_listener(&old, "a01", &gw_old, None);
    post(
        a_old,
        "/ask",
        r#"{"question":"Go ahead?","options":["yes","no"],"context":"This is a test question with enough words of context to pass the brief requirement that every question carries for the person who reads it cold."}"#,
    );
    let held = post(
        a_old,
        "/service/call",
        r#"{"service":"crm","tool":"update_deal","args":{"id":"d1","stage":"won"},"reason":"closed"}"#,
    );
    assert!(held.contains("held as action"), "{held}");
    let waiting = service::waiting(&SqliteLog::open(&db).unwrap(), None).unwrap();
    let (q, w) = (
        waiting.iter().find(|w| w.tool == "ask").unwrap().id,
        waiting.iter().find(|w| w.tool == "update_deal").unwrap().id,
    );
    service::decide(&db, q, true, "yes").unwrap();
    service::decide(&db, w, true, "").unwrap();
    // Nobody applied them (the gateway of day 1 never polled): both are unfinished.
    let left = service::unfinished(&SqliteLog::open(&db).unwrap()).unwrap();
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(seen.try_recv().is_err(), "nothing ran");
    // Day 2 finishes them: the write runs, the coordinator hears the answer.
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "day-2"));
    let svc = Service::new("crm", &reg, Some(Secret::new("tool-key-123")), None).unwrap();
    let gw = Arc::new(Gateway::new(vec![Arc::new(svc)], Approval::You));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&["ck-agent".into()]));
    gw.set_coordinator("ck-agent");
    gw.connect(Some(mb.clone()), None);
    let coord = service_listener(&rec, "ck-agent", &gw, Some(mb.clone()));
    assert_eq!(gw.finish(&rec, &left, "ck-agent"), 2);
    assert!(
        seen.recv().unwrap().contains("update_deal"),
        "the approved write ran"
    );
    let inbox = post(coord, "/message/inbox", "{}");
    assert!(
        inbox.contains(&format!("question {q} was answered by you: yes"))
            && inbox.contains("approved by you and ran"),
        "{inbox}"
    );
    assert!(
        service::unfinished(&SqliteLog::open(&db).unwrap())
            .unwrap()
            .is_empty()
    );
    assert!(
        service::waiting(&SqliteLog::open(&db).unwrap(), None)
            .unwrap()
            .is_empty()
    );
}

/// Many writes staged as one action: one decision; approved, they run in order, each result
/// recorded against the batch; a failure stops the rest.
#[test]
fn a_batch_is_one_action_that_runs_its_calls_in_order() {
    use commonkernel::service::{self, Approval, Gateway, Registered, Service};
    let (tx, seen) = mpsc::channel();
    let url = fake_api(tx);
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    let reg = Registered {
        url: String::new(),
        api: Some(url.clone()),
        auth: Some("Token {key}".into()),
        client: None,
        key: None,
        env_file: None,
        reads: vec![],
        writes: vec![],
        strict: false,
        headers: vec![],
    };
    let svc = Service::new("crm", &reg, Some(Secret::new("api-key-9")), None).unwrap();
    let gw = Arc::new(Gateway::new(vec![Arc::new(svc)], Approval::You));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&["a01".into()]));
    gw.connect(Some(mb.clone()), None);
    let a01 = service_listener(&rec, "a01", &gw, Some(mb.clone()));
    let held = post(
        a01,
        "/service/batch",
        r#"{"service":"crm","reason":"archive the rest after the sample","case":{"scope":"3 batches of 2"},"calls":[
            {"method":"POST","path":"/contacts/batch/archive","body":"{\"ids\":[1,2]}"},
            {"method":"POST","path":"contacts/batch/archive","body":"{\"ids\":[3,4]}"},
            {"method":"POST","path":"/contacts/batch/archive","body":"{\"ids\":[5,6]}"}]}"#,
    );
    assert!(
        held.contains("batch 3 × POST /contacts/batch/archive held as action"),
        "{held}"
    );
    assert!(seen.try_recv().is_err(), "nothing ran yet");
    let waiting = service::waiting(&SqliteLog::open(&db).unwrap(), None).unwrap();
    assert_eq!(waiting.len(), 1, "one item, not three");
    let w = &waiting[0];
    assert!(w.tool.starts_with("batch 3 ×"));
    assert_eq!(service::calls_from_raw(&w.args).len(), 3);
    assert_eq!(
        service::calls_from_raw(&w.args)[1]["path"],
        "/contacts/batch/archive",
        "slash added"
    );
    // One approval runs all three, in order.
    service::decide(&db, w.id, true, "").unwrap();
    gw.apply_decisions(&rec, 0);
    for _ in 0..3 {
        let line = seen
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the fake API saw the call");
        assert!(line.starts_with("POST /contacts/batch/archive"), "{line}");
    }
    // Each call's result is recorded against the batch, in order, then the batch's summary.
    let results: Vec<(String, String)> = rec.with_log(|l| {
        l.events("t")
            .unwrap()
            .into_iter()
            .filter_map(|r| match &r.event {
                commonkernel::event::Event::ServiceResult {
                    tool,
                    action: Some(a),
                    ..
                } if *a == w.id => {
                    Some((tool.clone(), String::from_utf8_lossy(&r.raw).into_owned()))
                }
                _ => None,
            })
            .collect()
    });
    assert_eq!(
        results.len(),
        4,
        "three calls and the batch's own summary: {results:?}"
    );
    assert!(
        results[0].0.ends_with("[1/3]") && results[0].1.contains("[1,2]"),
        "{results:?}"
    );
    assert!(
        results[1].0.ends_with("[2/3]") && results[1].1.contains("[3,4]"),
        "{results:?}"
    );
    assert!(
        results[2].0.ends_with("[3/3]") && results[2].1.contains("[5,6]"),
        "{results:?}"
    );
    let inbox = post(a01, "/message/inbox", "{}");
    assert!(inbox.contains("3/3 calls ran"), "{inbox}");
    assert!(
        service::waiting(&SqliteLog::open(&db).unwrap(), None)
            .unwrap()
            .is_empty()
    );
}

/// Several decisions applied in one poll wake the agent once, with every outcome waiting
/// in its inbox (54 approvals once meant 54 wakes).
#[test]
fn decisions_from_one_poll_wake_an_agent_once() {
    use commonkernel::service::{self, Approval, Gateway};
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("log.sqlite");
    let rec = Arc::new(Recorder::new(SqliteLog::open(&db).unwrap(), "t"));
    let gw = Arc::new(Gateway::new(vec![], Approval::You));
    let mb = Arc::new(commonkernel::message::Mailbox::new(&["a01".into()]));
    let waker = Arc::new(FakeWaker {
        woken: Default::default(),
        refuse: false,
        broke: vec![],
    });
    gw.connect(Some(mb.clone()), Some(waker.clone()));
    let a01 = service_listener(&rec, "a01", &gw, Some(mb.clone()));
    for q in ["One?", "Two?", "Three?"] {
        post(
            a01,
            "/ask",
            &format!(
                r#"{{"question":"{q}","options":["y","n"],"context":"This is a test question with enough words of context to pass the brief requirement that every question carries for the person who reads it cold."}}"#
            ),
        );
    }
    mb.end("a01");
    let log = SqliteLog::open(&db).unwrap();
    for w in service::waiting(&log, None).unwrap() {
        service::decide(&db, w.id, true, "y").unwrap();
    }
    drop(log);
    gw.apply_decisions(&rec, 0);
    assert_eq!(
        waker.woken.lock().unwrap().len(),
        1,
        "one wake for three outcomes"
    );
    let inbox = post(a01, "/message/inbox", "{}");
    assert_eq!(
        inbox.matches("was answered by you: y").count(),
        3,
        "{inbox}"
    );
}
