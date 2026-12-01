//! The proxy: the one point every model call passes through.
//!
//! It also fetches web pages for whoever was granted it (`POST /fetch {"url"}`): a plain HTTPS
//! GET, recorded as `fetch.request` / `fetch.result` with the body exactly as received.
//!
//! It also serves the run's surfaces (`/surface/<name>/<op>`, see `surface`), recorded as
//! `surface.op` by the agent that made each operation.
//!
//! It also carries web searches, when a run allows them: a request to `/tavily/…` goes to the
//! search provider instead of the model, with the search key added the same way (so agents
//! never hold either key), and is recorded as `search.request` / `search.result`.
//!
//! An agent speaks plain HTTP to it (one listening port per agent, so every request is
//! attributed without guessing). The proxy resolves the upstream name, opens TCP, does the TLS
//! handshake, forwards the request and relays the streamed reply byte for byte, recording each
//! step and every server-sent-event frame. It also enforces the daily spend cap.
//!
//! Plain threads and blocking sockets on purpose: one connection is one straight-line
//! function, which reads top to bottom in the same order the network does things.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::credentials::Secret;
use crate::event::Event;
use crate::log::LogReader;
use crate::model::RunView;
use crate::pricing::{self, PUSD_PER_USD, Pusd, Tokens, usd_exact};
use crate::recorder::{REDACTED, Recorder, now_wall_ns};
use crate::wire::{self, Usage};

/// Where model requests are forwarded to.
#[derive(Clone, Debug)]
pub struct Upstream {
    /// HTTPS when true. Plain HTTP exists only so tests can use a local fake server.
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// Where the Anthropic-format API lives on that host (`/anthropic` on DeepSeek, nothing on
    /// Anthropic itself): the agent's `/anthropic/...` requests are forwarded under it.
    pub path: String,
}

impl Upstream {
    /// `https://api.deepseek.com/anthropic`, `https://api.anthropic.com` or
    /// `http://127.0.0.1:9000`.
    pub fn parse(url: &str) -> Result<Upstream> {
        let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            bail!("upstream must start with https:// or http://: {url}");
        };
        let (rest, path) = match rest.split_once('/') {
            Some((h, p)) => (h, format!("/{}", p.trim_end_matches('/'))),
            None => (rest, String::new()),
        };
        let path = if path == "/" { String::new() } else { path };
        let (host, port) = match rest.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().context("upstream port")?),
            None => (rest.to_string(), if tls { 443 } else { 80 }),
        };
        Ok(Upstream {
            tls,
            host,
            port,
            path,
        })
    }

    /// The agent's path (`/anthropic/v1/messages`) as the upstream wants it: the `/anthropic`
    /// prefix replaced by this upstream's own path.
    pub fn rewrite(&self, path: &str) -> String {
        match path.strip_prefix("/anthropic") {
            Some(rest) => format!("{}{rest}", self.path),
            None => path.to_string(),
        }
    }

    pub fn base(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let default = if self.tls { 443 } else { 80 };
        if self.port == default {
            format!("{scheme}://{}", self.host)
        } else {
            format!("{scheme}://{}:{}", self.host, self.port)
        }
    }
}

/// The daily spend cap, shared by every proxy listener in the process. Picodollars.
pub struct Spend {
    pub cap: Pusd,
    spent: Mutex<Pusd>,
}

impl Spend {
    pub fn new(cap: Pusd, already_spent: Pusd) -> Arc<Spend> {
        Arc::new(Spend {
            cap,
            spent: Mutex::new(already_spent),
        })
    }
    pub fn spent(&self) -> Pusd {
        *self.spent.lock().unwrap()
    }
    fn add(&self, p: Pusd) {
        *self.spent.lock().unwrap() += p;
    }
}

/// What a log says was spent on complete, priced turns since `since_wall_ns` (UTC midnight,
/// for a daily cap). Computed from recorded events, like every other cost.
pub fn spent_since(log: &dyn LogReader, since_wall_ns: i64) -> Result<Pusd> {
    let mut total: Pusd = 0;
    for run in log.runs()? {
        let rv = RunView::build(&run.run_id, log.events(&run.run_id)?);
        for a in rv.agents() {
            for t in &a.turns {
                if rv.events[a.events[t.request]].wall_ns >= since_wall_ns {
                    total += t.cost.unwrap_or(0);
                }
            }
        }
    }
    Ok(total)
}

/// Requests under this path go to the search provider (path rest forwarded as is).
pub const SEARCH_PREFIX: &str = "/tavily";

/// Where searches go, and the key the proxy adds to them (`Authorization: Bearer`).
#[derive(Clone)]
pub struct SearchRoute {
    pub upstream: Upstream,
    pub key: Secret,
    /// The event that resolved the key; each use is recorded against it.
    pub credential_event: Option<i64>,
    /// Answers shared across the run's agents, if the run asked for a shared cache.
    pub cache: Option<Arc<SearchCache>>,
}

/// Search answers shared by every agent of a run: a query any agent already made is answered
/// from here instead of the provider (0 credits), and recorded as coming from the first answer.
#[derive(Default)]
pub struct SearchCache {
    answers: Mutex<std::collections::HashMap<String, CachedAnswer>>,
}

/// One cached search: (status, body, the `search.result` event that fetched it), keyed by the
/// request as `cache_key` makes it.
type CachedAnswer = (u16, Vec<u8>, i64);

/// Two searches are the same if their JSON bodies match, ignoring key order and the
/// `include_usage` flag (which only changes what the provider reports, not what it finds).
fn cache_key(body: &[u8]) -> String {
    match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(serde_json::Value::Object(o)) => {
            let sorted: std::collections::BTreeMap<_, _> = o
                .into_iter()
                .filter(|(k, _)| k != "include_usage")
                .collect();
            serde_json::to_string(&sorted).unwrap_or_default()
        }
        _ => String::from_utf8_lossy(body).into_owned(),
    }
}

/// Requests under this path go to the run's surfaces.
pub const SURFACE_PREFIX: &str = "/surface";

/// A question for the person (`POST`, `{question, options}`): held like a write; the answer
/// comes back as a message from "you".
pub const ASK_PATH: &str = "/ask";

/// A request for access to something the agent can't reach (`POST`, `{system, why, would,
/// for}`): held like a question; approved with a connection's name, it is granted live.
pub const ACCESS_PATH: &str = "/access";

/// Another model provider (`--provider <prefix>=<upstream>=<key>`): model calls whose model
/// id starts with `prefix` go to `upstream` with this key instead of the run's default. So a
/// swarm can put its coordinator on one provider's model and its workers on another's.
#[derive(Clone)]
pub struct Provider {
    pub prefix: String,
    pub upstream: Upstream,
    pub key: Secret,
    pub credential_event: Option<i64>,
}

#[derive(Clone)]
pub struct ProxyConfig {
    /// The agent this listener serves; its requests are recorded under this name.
    pub agent: String,
    pub bind: SocketAddr,
    pub upstream: Upstream,
    /// Other providers, chosen by the model id's prefix (see `Provider`).
    pub providers: Vec<Provider>,
    /// Proxy-injected mode: the proxy adds this key; the agent never sees it.
    pub inject_key: Option<Secret>,
    /// The event that resolved that key; each injection is recorded as a use of it.
    pub credential_event: Option<i64>,
    pub spend: Arc<Spend>,
    /// Web search, if this run allows it.
    pub search: Option<SearchRoute>,
    /// The run's surfaces, if it declared any.
    pub surfaces: Option<Arc<crate::surface::Store>>,
    /// The fetch gateway is granted.
    pub fetch: bool,
    /// This agent's own budget, enforced before each model call (and charged after).
    pub account: Option<Arc<crate::spawn::Account>>,
    /// Spawning is granted: who starts the children.
    pub spawner: Option<Arc<dyn crate::spawn::Spawner>>,
    /// The run's project knowledge, if granted.
    pub knowledge: Option<Arc<KnowledgeAccess>>,
    /// Messages between the run's agents, if granted (`/message/…`).
    pub messages: Option<Arc<crate::message::Mailbox>>,
    /// Starts a finished agent again when it's sent a message (the run's spawner).
    pub waker: Option<Arc<dyn crate::message::Waker>>,
    /// Outside services granted to the run (`--tools`), with its approval setting.
    pub gateway: Option<Arc<crate::service::Gateway>>,
    /// The ones this agent holds (a child gets what its parent handed it).
    pub services: Vec<String>,
}

/// Requests under this path see the run's agents, peek at one, send messages, or (the agent's
/// own loop) collect the messages waiting for it.
pub const MESSAGE_PREFIX: &str = "/message";

/// Requests under this path reach the run's outside services (`/service/list|call|actions|review`).
pub const SERVICE_PREFIX: &str = "/service";

/// Requests under this path go to the run's knowledge base (Cortex).
pub const KNOWLEDGE_PREFIX: &str = "/knowledge";

/// A run's access to its project's knowledge base (`/knowledge/brief|list|read|search|propose`).
/// The proxy, not the agent, says which project and whether changes apply at once.
pub struct KnowledgeAccess {
    pub cortex: crate::cortex::Cortex,
    pub run_id: String,
    /// Agents may propose changes (recorded as `knowledge.proposal`).
    pub propose: bool,
    /// The last brief given to each agent (a hash), so `knowledge.given` is recorded only when
    /// it changes.
    pub given: Mutex<std::collections::HashMap<String, String>>,
}

/// Requests to this path ask to start another agent.
pub const SPAWN_PATH: &str = "/spawn";

/// Requests to this path go to the fetch gateway.
pub const FETCH_PATH: &str = "/fetch";

/// A running proxy listener.
pub struct ProxyHandle {
    pub addr: SocketAddr,
    /// Connections still being served.
    active: Arc<AtomicUsize>,
    /// Set by `stop`: the listener closes and its port is free again.
    stopping: Arc<std::sync::atomic::AtomicBool>,
}

impl ProxyHandle {
    /// Wait until no connection is in flight (or `timeout` passes). An agent can exit as soon
    /// as it has the last byte, while the proxy is still recording the last frames; call this
    /// before treating the run as finished. Returns false on timeout.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        while self.active.load(Ordering::SeqCst) > 0 {
            if start.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }

    /// Stop accepting and free the port (connections already in flight finish). Called when
    /// the run ends, so a program that stays open afterwards (the cockpit) doesn't hold it.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees the flag.
        let _ = TcpStream::connect(self.addr);
    }
}

/// Start listening. Connections are served on background threads until `stop`.
pub fn start(rec: Arc<Recorder>, cfg: ProxyConfig) -> Result<ProxyHandle> {
    let listener =
        TcpListener::bind(cfg.bind).with_context(|| format!("proxy bind {}", cfg.bind))?;
    let addr = listener.local_addr()?;
    rec.record(
        "proxy",
        Event::Listen {
            addr: addr.to_string(),
            for_actor: Some(cfg.agent.clone()),
        },
        format!("listening on {addr} for {}", cfg.agent).as_bytes(),
        None,
    )?;
    let active = Arc::new(AtomicUsize::new(0));
    let counter = active.clone();
    let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_seen = stopping.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            if stop_seen.load(Ordering::SeqCst) {
                break;
            }
            let (rec, cfg, counter) = (rec.clone(), cfg.clone(), counter.clone());
            // Counted before the thread starts, so `wait_idle` can't miss a new connection.
            counter.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                if let Err(e) = handle(&rec, &cfg, conn) {
                    eprintln!("proxy: {e:#}");
                }
                counter.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    Ok(ProxyHandle {
        addr,
        active,
        stopping,
    })
}

/// A parsed request or response head.
pub(crate) struct Head {
    /// Request line or status line.
    pub(crate) first: String,
    pub(crate) headers: Vec<(String, String)>,
}

impl Head {
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub(crate) fn parse_head(bytes: &[u8]) -> Result<Head> {
    let text = std::str::from_utf8(bytes).context("HTTP head is not UTF-8")?;
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or_default().to_string();
    let headers = lines
        .filter(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Ok(Head { first, headers })
}

/// Read until the blank line ending an HTTP head. Returns (head bytes incl. the blank line,
/// any bytes already read past it).
pub(crate) fn read_head(r: &mut impl Read) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(i + 4);
            return Ok((buf, rest));
        }
        if buf.len() > 256 * 1024 {
            bail!("HTTP head larger than 256 KiB");
        }
        let n = read_some(r, &mut chunk)?;
        if n == 0 {
            bail!("connection closed before the HTTP head ended");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// `read`, treating a TLS peer that closes without `close_notify` as a normal end of stream
/// (many servers do this after `Connection: close`).
pub(crate) fn read_some(r: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
    match r.read(buf) {
        Ok(n) => Ok(n),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(0),
        Err(e) => Err(e.into()),
    }
}

/// Header lines with any key-bearing value replaced, for recording.
fn redact_head(head: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(head);
    text.split_inclusive("\r\n")
        .map(|line| match line.split_once(':') {
            Some((k, _)) if is_key_header(k.trim()) => format!("{}: {REDACTED}\r\n", k.trim()),
            _ => line.to_string(),
        })
        .collect::<String>()
        .into_bytes()
}

fn is_key_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("x-api-key") || name.eq_ignore_ascii_case("authorization")
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

fn handle(rec: &Recorder, cfg: &ProxyConfig, mut client: TcpStream) -> Result<()> {
    // 0. The connection, then the request as received. Both are timestamped on arrival.
    let accepted = now_wall_ns();
    let peer = client.peer_addr().map_or("?".into(), |a| a.to_string());
    let (head_bytes, mut body) = read_head(&mut client)?;
    let received = now_wall_ns();
    // Link the connection to the agent's `connect` syscall. Its strace line can arrive a few
    // milliseconds after the request, so this waits briefly; the pair is also how the
    // container's clock is compared with this one (see `model::align_clocks`).
    let carried_by = rec.claim_connect(
        &cfg.agent,
        cfg.bind.port(),
        accepted,
        Duration::from_millis(100),
    );
    let accept_id = rec.record_at(
        accepted,
        "proxy",
        Event::Accept { peer: peer.clone() },
        format!("accept on {} from {peer}", cfg.bind).as_bytes(),
        carried_by,
    )?;

    let head = parse_head(&head_bytes)?;
    if head.get("transfer-encoding").is_some() {
        respond(&mut client, 411, "chunked request bodies are not supported")?;
        bail!("chunked request body from {}", cfg.agent);
    }
    let len: usize = head
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut chunk = [0u8; 16 * 1024];
    while body.len() < len {
        let n = read_some(&mut client, &mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let mut parts = head.first.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let host = head.get("host").unwrap_or("proxy").to_string();
    let mut raw_in = redact_head(&head_bytes);
    raw_in.extend_from_slice(&body);
    // 1. A surface operation is answered here, recorded as one event, and never forwarded.
    if let Some(rest) = path
        .strip_prefix(SURFACE_PREFIX)
        .and_then(|r| r.strip_prefix('/'))
    {
        let (name, op) = rest.split_once('/').unwrap_or((rest, ""));
        let args: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let outcome = match &cfg.surfaces {
            Some(store) => store.apply(&cfg.agent, name, op, &args),
            None => crate::surface::Outcome {
                ok: false,
                note: "this run has no surfaces".into(),
                reply: "this run has no surfaces".into(),
            },
        };
        let raw = serde_json::json!({"request": args, "reply": outcome.reply});
        rec.record_at(
            received,
            &cfg.agent,
            Event::SurfaceOp {
                surface: name.into(),
                op: op.into(),
                key: args["key"]
                    .as_str()
                    .or(args["prefix"].as_str())
                    .unwrap_or_default()
                    .into(),
                ok: outcome.ok,
                note: outcome.note,
                scope: cfg
                    .surfaces
                    .as_ref()
                    .map_or("run", |st| st.scope_of(name).as_str())
                    .into(),
            },
            serde_json::to_string_pretty(&raw)?.as_bytes(),
            Some(accept_id),
        )?;
        let reply = serde_json::json!({"ok": outcome.ok, "reply": outcome.reply}).to_string();
        client.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{reply}",
                reply.len()
            )
            .as_bytes(),
        )?;
        return Ok(());
    }

    // 1b. Messages between agents: answered here, never forwarded.
    if let Some(op) = path
        .strip_prefix(MESSAGE_PREFIX)
        .and_then(|r| r.strip_prefix('/'))
    {
        let args: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let reply = match &cfg.messages {
            None => {
                serde_json::json!({"ok": false, "error": "messages are not granted in this run"})
            }
            Some(mb) => crate::message::op(
                rec,
                &cfg.agent,
                mb,
                cfg.waker.as_deref(),
                op,
                &args,
                accept_id,
            ),
        }
        .to_string();
        client.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{reply}",
                reply.len()
            )
            .as_bytes(),
        )?;
        return Ok(());
    }

    // 1b2. A raw request to an outside API, as curl would send it (`/api/<service>/<path>`):
    // forwarded with the key if it's a read; held for approval if it's a write (202 + the
    // action number). The upstream's status and body come back as they are.
    if let Some(rest) = path.strip_prefix("/api/").filter(|r| !r.is_empty()) {
        let (service, sub) = rest.split_once('/').unwrap_or((rest, ""));
        let args = serde_json::json!({
            "service": service, "method": method, "path": format!("/{sub}"),
            "body": String::from_utf8_lossy(&body),
            "content_type": head.get("content-type").unwrap_or("application/json"),
            "reason": head.get("x-reason").unwrap_or(""),
            // The case for a write (`X-Case`: a JSON object, see `service::case_line`).
            "case": head
                .get("x-case")
                .and_then(|c| serde_json::from_str::<serde_json::Value>(c).ok())
                .unwrap_or(serde_json::Value::Null),
        });
        let reply = match &cfg.gateway {
            None => {
                serde_json::json!({"ok": false, "error": "no outside services are granted in this run"})
            }
            Some(gw) => {
                crate::service::op(rec, &cfg.agent, gw, &cfg.services, "http", &args, accept_id)
            }
        };
        let (status, text) = if reply["held"] == true {
            (202, reply["reply"].as_str().unwrap_or_default().to_string())
        } else if reply["ok"] == true || reply["status"].is_number() {
            // The reply text is "HTTP <status>\n<body>": hand the body back under that status.
            let text = reply["reply"]
                .as_str()
                .or(reply["error"].as_str())
                .unwrap_or_default();
            let status = reply["status"].as_u64().unwrap_or(200) as u16;
            (
                status,
                text.split_once('\n')
                    .map_or(String::new(), |(_, b)| b.to_string()),
            )
        } else {
            (400, reply["error"].as_str().unwrap_or("failed").to_string())
        };
        client.write_all(
            format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{text}",
                text.len()
            )
            .as_bytes(),
        )?;
        return Ok(());
    }

    // 1c. Outside services: the catalog, a call (held if it's a write), the writes waiting, a
    // review. Answered here; the proxy makes the real call with the key.
    if let Some(op) = path
        .strip_prefix(SERVICE_PREFIX)
        .and_then(|r| r.strip_prefix('/'))
    {
        let args: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let reply = match &cfg.gateway {
            None => serde_json::json!({"ok": false, "error": "no outside services are granted in this run"}),
            Some(gw) => {
                crate::service::op(rec, &cfg.agent, gw, &cfg.services, op, &args, accept_id)
            }
        }
        .to_string();
        client.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{reply}",
                reply.len()
            )
            .as_bytes(),
        )?;
        return Ok(());
    }

    // 2. Knowledge: list or read the project's documents, or propose a change.
    if let Some(op) = path
        .strip_prefix(KNOWLEDGE_PREFIX)
        .and_then(|r| r.strip_prefix('/'))
    {
        let args: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let reply = match &cfg.knowledge {
            None => {
                serde_json::json!({"ok": false, "error": "knowledge is not granted in this run"})
            }
            Some(k) => knowledge_op(rec, &cfg.agent, k, op, &args, accept_id),
        };
        let reply = reply.to_string();
        client.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{reply}",
                reply.len()
            )
            .as_bytes(),
        )?;
        return Ok(());
    }

    // 2a. A question for the person: held by the gateway like a write; answered from the
    // cockpit or `commonkernel answer`, and delivered as a message from "you".
    if path == ASK_PATH {
        let args: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let reply = match &cfg.gateway {
            None => serde_json::json!({"ok": false, "error": "questions to a person are not granted in this run"}),
            Some(gw) => gw.ask(rec, &cfg.agent, &args, accept_id),
        }
        .to_string();
        client.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{reply}",
                reply.len()
            )
            .as_bytes(),
        )?;
        return Ok(());
    }

    // 2a'. An access request: held like a question (see `Gateway::access`).
    if path == ACCESS_PATH {
        let args: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let reply = match &cfg.gateway {
            None => serde_json::json!({"ok": false, "error": "access requests are not granted in this run"}),
            Some(gw) => gw.access(rec, &cfg.agent, &args, accept_id),
        }
        .to_string();
        client.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{reply}",
                reply.len()
            )
            .as_bytes(),
        )?;
        return Ok(());
    }

    // 2b. A spawn: the kernel starts a child agent (recorded by the spawner).
    if path == SPAWN_PATH {
        let args: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let reply = match &cfg.spawner {
            None => {
                serde_json::json!({"ok": false, "error": "spawning is not granted in this run"})
            }
            Some(spawner) => {
                let req = crate::spawn::Request {
                    task: args["task"].as_str().unwrap_or_default().into(),
                    budget: args["budget_usd"]
                        .as_f64()
                        .map(|usd| (usd * PUSD_PER_USD as f64).round() as Pusd),
                    share_workdir: args["share_workdir"].as_bool().unwrap_or(false),
                    wait: args["wait"].as_bool().unwrap_or(false),
                    knowledge: Some(args["knowledge"].clone()).filter(|v| !v.is_null()),
                    model: args["model"].as_str().map(String::from),
                    tools: args["tools"].as_array().map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    }),
                };
                match spawner.spawn(&cfg.agent, req, Some(accept_id)) {
                    Err(why) => serde_json::json!({"ok": false, "error": why}),
                    Ok(s) => match s.done {
                        // Waiting: the connection stays open until the child ends.
                        Some(done) => match done.recv() {
                            Ok((code, answer)) => serde_json::json!({
                                "ok": true, "child": s.child, "exit": code, "answer": answer
                            }),
                            Err(_) => {
                                serde_json::json!({"ok": false, "child": s.child, "error": "the child ended without an answer"})
                            }
                        },
                        None => serde_json::json!({"ok": true, "child": s.child}),
                    },
                }
            }
        };
        let reply = reply.to_string();
        client.write_all(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{reply}",
                reply.len()
            )
            .as_bytes(),
        )?;
        return Ok(());
    }

    // 3. A fetch: one HTTPS GET for the caller, recorded whole.
    if path == FETCH_PATH {
        let url = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["url"].as_str().map(String::from))
            .unwrap_or_default();
        let req_id = rec.record_at(
            received,
            &cfg.agent,
            Event::FetchRequest { url: url.clone() },
            url.as_bytes(),
            Some(accept_id),
        )?;
        if !cfg.fetch {
            let raw = respond(&mut client, 404, "fetch is not granted to this caller")?;
            rec.record(
                "proxy",
                Event::HttpResponse { status: 404 },
                &raw,
                Some(req_id),
            )?;
            return Ok(());
        }
        let (status, got) = match crate::fetch::get(&url) {
            Ok(r) => r,
            Err(e) => {
                let raw = respond(&mut client, 502, &format!("fetch: {e:#}"))?;
                rec.record(
                    "proxy",
                    Event::HttpResponse { status: 502 },
                    &raw,
                    Some(req_id),
                )?;
                return Ok(());
            }
        };
        rec.record(
            "proxy",
            Event::FetchResult {
                status,
                bytes: got.len() as u64,
            },
            &got,
            Some(req_id),
        )?;
        client.write_all(
            format!(
                "HTTP/1.1 {status} OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                got.len()
            )
            .as_bytes(),
        )?;
        client.write_all(&got)?;
        return Ok(());
    }

    // 4. A search, or a model call? Searches are their own kind of event, so they never
    // count as model turns.
    let search_path = path
        .strip_prefix(SEARCH_PREFIX)
        .filter(|rest| rest.starts_with('/'))
        .map(String::from);
    let agent_event = match &search_path {
        Some(_) => Event::SearchRequest {
            query: wire::http_json(&raw_in)
                .and_then(|b| b["query"].as_str().map(String::from))
                .unwrap_or_default(),
            url: format!("http://{host}{path}"),
            bytes: body.len() as u64,
        },
        None => Event::HttpRequest {
            method: method.clone(),
            url: format!("http://{host}{path}"),
            bytes: body.len() as u64,
        },
    };
    let req_id = rec.record_at(received, &cfg.agent, agent_event, &raw_in, Some(accept_id))?;
    let search = match (&search_path, &cfg.search) {
        (Some(_), Some(route)) => Some(route),
        (Some(_), None) => {
            let raw = respond(&mut client, 404, "web search is not enabled for this run")?;
            rec.record(
                "proxy",
                Event::HttpResponse { status: 404 },
                &raw,
                Some(req_id),
            )?;
            return Ok(());
        }
        (None, _) => None,
    };
    if let Some(route) = search {
        return forward_search(
            rec,
            cfg,
            route,
            client,
            &head,
            &body,
            &method,
            search_path.as_deref().unwrap_or("/"),
            req_id,
        );
    }

    // 2. The spend cap, checked before any money is spent.
    let spent = cfg.spend.spent();
    let cap = cfg.spend.cap;
    let allowed = spent < cap;
    rec.record(
        "proxy",
        Event::SpendCheck {
            // Display only (older readers); the decision uses the exact amounts.
            spent_usd: spent as f64 / PUSD_PER_USD as f64,
            cap_usd: cap as f64 / PUSD_PER_USD as f64,
            allowed,
            spent_pusd: Some(spent as i64),
            cap_pusd: Some(cap as i64),
        },
        format!(
            "spent {} of {} today → {}",
            usd_exact(spent),
            usd_exact(cap),
            if allowed { "allowed" } else { "blocked" }
        )
        .as_bytes(),
        Some(req_id),
    )?;
    // The agent's own budget, when it has one.
    if let Some(account) = cfg.account.as_ref().filter(|a| a.limit.is_some())
        && let Some(left) = account.left()
    {
        let ok = left > 0;
        rec.record(
            "proxy",
            Event::BudgetCheck {
                agent: cfg.agent.clone(),
                spent_pusd: account.spent() as i64,
                given_pusd: account.given() as i64,
                limit_pusd: account.limit.unwrap_or(0) as i64,
                allowed: ok,
            },
            format!("{} left of {}'s budget", usd_exact(left.max(0)), cfg.agent).as_bytes(),
            Some(req_id),
        )?;
        if !ok {
            let raw = respond(
                &mut client,
                429,
                &format!("{}'s budget is used up", cfg.agent),
            )?;
            rec.record(
                "proxy",
                Event::HttpResponse { status: 429 },
                &raw,
                Some(req_id),
            )?;
            return Ok(());
        }
    }
    if !allowed {
        let msg = format!(
            "commonkernel spend cap reached: {} of {} today",
            usd_exact(spent),
            usd_exact(cap)
        );
        let raw = respond(&mut client, 429, &msg)?;
        rec.record(
            "proxy",
            Event::HttpResponse { status: 429 },
            &raw,
            Some(req_id),
        )?;
        return Ok(());
    }

    // 3. Upstream: the provider this model belongs to (a `--provider` whose prefix matches the
    // model id, else the run's default), then DNS, TCP, TLS and the forwarded request.
    let model_name = wire::http_json(&body).and_then(|b| b["model"].as_str().map(String::from));
    let provider = model_name
        .as_deref()
        .and_then(|m| cfg.providers.iter().find(|p| m.starts_with(&p.prefix)));
    let up = provider.map_or(&cfg.upstream, |p| &p.upstream);
    let inject_key = provider.map_or(cfg.inject_key.as_ref(), |p| Some(&p.key));
    let credential_event = provider.map_or(cfg.credential_event, |p| p.credential_event);
    let mut upstream: Box<dyn Stream> = match connect_upstream(rec, up, req_id) {
        Ok(s) => s,
        Err((e, last)) => {
            let raw = respond(&mut client, 502, &format!("upstream: {e:#}"))?;
            rec.record(
                "proxy",
                Event::HttpResponse { status: 502 },
                &raw,
                Some(last),
            )?;
            return Err(e);
        }
    };
    let path = up.rewrite(&path);
    let mut out = format!("{method} {path} HTTP/1.1\r\nHost: {}\r\n", up.host);
    for (k, v) in &head.headers {
        let skip = [
            "host",
            "connection",
            "content-length",
            "accept-encoding",
            "keep-alive",
        ];
        if skip.iter().any(|s| k.eq_ignore_ascii_case(s))
            || (inject_key.is_some() && is_key_header(k))
        {
            continue;
        }
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    // Agent-held mode: the agent sent its own key. Recorded as a use too (value redacted).
    if inject_key.is_none() && head.headers.iter().any(|(k, _)| is_key_header(k)) {
        rec.record(
            "proxy",
            Event::CredentialUse {
                for_actor: cfg.agent.clone(),
                header: "x-api-key (sent by the agent)".into(),
            },
            format!(
                "the agent's request to {} carried its own key ({REDACTED})",
                up.base()
            )
            .as_bytes(),
            credential_event,
        )?;
    }
    // The recorded copy is built from the same lines, with the key replaced.
    let mut recorded = out.clone();
    if let Some(key) = inject_key {
        out.push_str(&format!("x-api-key: {}\r\n", key.expose()));
        recorded.push_str(&format!("x-api-key: {REDACTED}\r\n"));
        rec.record(
            "proxy",
            Event::CredentialUse {
                for_actor: cfg.agent.clone(),
                header: "x-api-key".into(),
            },
            format!(
                "x-api-key: {REDACTED} added to the request to {}",
                up.base()
            )
            .as_bytes(),
            credential_event,
        )?;
    }
    // Identity encoding so the stream can be read frame by frame; close so the end is clear.
    let tail = format!(
        "content-length: {}\r\naccept-encoding: identity\r\nconnection: close\r\n\r\n",
        body.len()
    );
    out.push_str(&tail);
    recorded.push_str(&tail);
    let mut recorded = redact_head(recorded.as_bytes());
    recorded.extend_from_slice(&body);
    let up_id = rec.record(
        "proxy",
        Event::HttpRequest {
            method,
            url: format!("{}{path}", up.base()),
            bytes: body.len() as u64,
        },
        &recorded,
        Some(req_id),
    )?;
    upstream.write_all(out.as_bytes())?;
    upstream.write_all(&body)?;
    upstream.flush()?;

    // 4. The response: relay every byte to the agent as it arrives, and record it.
    let (resp_head, mut pending) = read_head(&mut upstream)?;
    let resp = parse_head(&resp_head)?;
    let status: u16 = resp
        .first
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    client.write_all(&resp_head)?;
    let is_sse = resp
        .get("content-type")
        .is_some_and(|c| c.contains("text/event-stream"));
    let chunked = resp
        .get("transfer-encoding")
        .is_some_and(|t| t.eq_ignore_ascii_case("chunked"));
    // A streamed reply is recorded as headers now, then one event per frame. Anything else is
    // recorded whole (headers + body) once it has all arrived.
    let resp_id = if is_sse {
        Some(rec.record(
            "proxy",
            Event::HttpResponse { status },
            &resp_head,
            Some(up_id),
        )?)
    } else {
        None
    };
    let mut dechunk = Dechunk::default();
    let mut frames = SseSplitter::default();
    let mut whole_body = Vec::new();
    let mut usage: Option<Usage> = None;
    let mut model = wire::http_json(&body).and_then(|b| b["model"].as_str().map(String::from));
    loop {
        if !pending.is_empty() {
            client.write_all(&pending)?;
            client.flush()?;
            let decoded = if chunked {
                dechunk.feed(&pending)
            } else {
                pending.clone()
            };
            if let Some(resp_id) = resp_id {
                for frame in frames.feed(&decoded) {
                    let parsed = wire::sse_frame(&frame);
                    let name = parsed
                        .as_ref()
                        .and_then(|f| f.event.clone())
                        .unwrap_or_default();
                    let frame_id = rec.record(
                        "proxy",
                        Event::SseChunk {
                            event: name.clone(),
                            bytes: frame.len() as u64,
                        },
                        &frame,
                        Some(resp_id),
                    )?;
                    // Keep the daily total current: price each reply once its final usage arrives.
                    if let Some(f) = &parsed {
                        // Priced as requested; the reply's own model name only fills a gap.
                        if model.is_none()
                            && let Some(m) =
                                f.data.pointer("/message/model").and_then(|m| m.as_str())
                        {
                            model = Some(m.to_string());
                        }
                        if let Some(u) = wire::frame_usage(f) {
                            usage.get_or_insert_with(Usage::default).merge(u);
                        }
                        if name == "message_delta" {
                            rec.note_reply(&cfg.agent, frame_id);
                            // Price the reply now that its final usage is in, at the request's
                            // send time, and record exactly how.
                            if let (Some(u), Some(m)) = (usage, model.as_deref()) {
                                let quote = pricing::quote(
                                    &up.base(),
                                    m,
                                    received,
                                    Tokens::from_anthropic(&u),
                                );
                                cfg.spend.add(quote.total().unwrap_or(0));
                                if let Some(a) = &cfg.account {
                                    a.charge(quote.total().unwrap_or(0));
                                }
                                let raw = serde_json::to_vec_pretty(&quote)?;
                                rec.record(
                                    "proxy",
                                    Event::Cost(Box::new(quote)),
                                    &raw,
                                    Some(frame_id),
                                )?;
                            }
                        }
                    }
                }
            } else {
                whole_body.extend_from_slice(&decoded);
            }
        }
        if chunked && dechunk.done {
            break;
        }
        let mut buf = [0u8; 16 * 1024];
        let n = read_some(&mut upstream, &mut buf)?;
        if n == 0 {
            break;
        }
        pending = buf[..n].to_vec();
    }
    if resp_id.is_none() {
        let mut raw = resp_head.clone();
        raw.extend_from_slice(&whole_body);
        rec.record("proxy", Event::HttpResponse { status }, &raw, Some(up_id))?;
    }
    Ok(())
}

/// A search: forward to the search provider with its key added, record the response whole,
/// then what it found. Not priced in dollars and not under the spend cap: the provider counts
/// credits, which are recorded as it reports them.
#[allow(clippy::too_many_arguments)]
fn forward_search(
    rec: &Recorder,
    cfg: &ProxyConfig,
    route: &SearchRoute,
    mut client: TcpStream,
    head: &Head,
    body: &[u8],
    method: &str,
    path: &str,
    req_id: i64,
) -> Result<()> {
    // Asked before by some agent of this run? Answer from the shared cache.
    let key = cache_key(body);
    let hit = route
        .cache
        .as_ref()
        .and_then(|c| c.answers.lock().unwrap().get(&key).cloned());
    if let Some((status, resp_body, first)) = hit {
        client.write_all(
            format!(
                "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n",
                resp_body.len()
            )
            .as_bytes(),
        )?;
        client.write_all(&resp_body)?;
        client.flush()?;
        let (results, urls) = result_urls(&resp_body);
        rec.record(
            "proxy",
            Event::SearchResult {
                status,
                results,
                credits: Some(0.0),
                cached_from: Some(first),
            },
            urls.as_bytes(),
            Some(req_id),
        )?;
        return Ok(());
    }

    let up = &route.upstream;
    let mut upstream: Box<dyn Stream> = match connect_upstream(rec, up, req_id) {
        Ok(s) => s,
        Err((e, last)) => {
            let raw = respond(&mut client, 502, &format!("search upstream: {e:#}"))?;
            rec.record(
                "proxy",
                Event::HttpResponse { status: 502 },
                &raw,
                Some(last),
            )?;
            return Err(e);
        }
    };
    let content_type = head.get("content-type").unwrap_or("application/json");
    let lines = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\ncontent-type: {content_type}\r\n\
         content-length: {}\r\naccept-encoding: identity\r\nconnection: close\r\n",
        up.host,
        body.len()
    );
    rec.record(
        "proxy",
        Event::CredentialUse {
            for_actor: cfg.agent.clone(),
            header: "authorization (search)".into(),
        },
        format!(
            "Authorization: Bearer {REDACTED} added to the request to {}",
            up.base()
        )
        .as_bytes(),
        route.credential_event,
    )?;
    let mut recorded = format!("{lines}Authorization: Bearer {REDACTED}\r\n\r\n").into_bytes();
    recorded.extend_from_slice(body);
    let up_id = rec.record(
        "proxy",
        Event::HttpRequest {
            method: method.into(),
            url: format!("{}{path}", up.base()),
            bytes: body.len() as u64,
        },
        &recorded,
        Some(req_id),
    )?;
    let out = format!(
        "{lines}Authorization: Bearer {}\r\n\r\n",
        route.key.expose()
    );
    upstream.write_all(out.as_bytes())?;
    upstream.write_all(body)?;
    upstream.flush()?;

    // The whole response, then relayed to the agent in one piece (de-chunked, so the agent
    // reads a plain body).
    let (resp_head, mut resp_body) = read_head(&mut upstream)?;
    let resp = parse_head(&resp_head)?;
    let status: u16 = resp
        .first
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = read_some(&mut upstream, &mut buf)?;
        if n == 0 {
            break;
        }
        resp_body.extend_from_slice(&buf[..n]);
    }
    if resp
        .get("transfer-encoding")
        .is_some_and(|t| t.eq_ignore_ascii_case("chunked"))
    {
        resp_body = Dechunk::default().feed(&resp_body);
    }
    let mut raw = resp_head.clone();
    raw.extend_from_slice(&resp_body);
    let resp_id = rec.record("proxy", Event::HttpResponse { status }, &raw, Some(up_id))?;
    let reason = resp.first.splitn(3, ' ').nth(2).unwrap_or("");
    client.write_all(
        format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n",
            resp_body.len()
        )
        .as_bytes(),
    )?;
    client.write_all(&resp_body)?;
    client.flush()?;

    // What it found: the result count, credits used, and the URLs (raw), one per line.
    let parsed: serde_json::Value = serde_json::from_slice(&resp_body).unwrap_or_default();
    let (results, urls) = result_urls(&resp_body);
    let result_id = rec.record(
        "proxy",
        Event::SearchResult {
            status,
            results,
            credits: parsed.pointer("/usage/credits").and_then(|c| c.as_f64()),
            cached_from: None,
        },
        urls.as_bytes(),
        Some(resp_id),
    )?;
    if let Some(cache) = route.cache.as_ref().filter(|_| status == 200) {
        cache
            .answers
            .lock()
            .unwrap()
            .insert(key, (status, resp_body, result_id));
    }
    Ok(())
}

/// (number of results, their URLs one per line) from a search response body.
fn result_urls(body: &[u8]) -> (u32, String) {
    let parsed: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let results = parsed["results"].as_array().cloned().unwrap_or_default();
    let urls = results
        .iter()
        .filter_map(|r| r["url"].as_str())
        .map(|u| format!("{u}\n"))
        .collect();
    (results.len() as u32, urls)
}

/// One knowledge operation for `agent`:
/// - `brief`: what Cortex assembles for this agent (its system prompt's knowledge), recorded as
///   `knowledge.given` when it differs from what the agent was last given;
/// - `list`, `read` (`doc`), `search` (`query`): the project's documents;
/// - `propose` (`doc`, `change`: append | edit, `text`, `excerpt` for edit, `reason`): a change,
///   applied at once or held for review as the swarm says (recorded as `knowledge.proposal`,
///   plus `knowledge.decision` by `auto` when it was applied).
fn knowledge_op(
    rec: &Recorder,
    agent: &str,
    k: &KnowledgeAccess,
    op: &str,
    args: &serde_json::Value,
    caused_by: i64,
) -> serde_json::Value {
    use serde_json::json;
    let call = |tool: &str, a: serde_json::Value| match k.cortex.call(tool, a) {
        Ok(r) if !r.is_error => Ok(r),
        Ok(r) => Err(r.text),
        Err(e) => Err(format!("{e:#}")),
    };
    let s = |v: &str| args[v].as_str().unwrap_or_default().to_string();
    match op {
        "brief" => {
            let id = crate::knowledge::agent_id(&k.run_id, agent);
            // `role` is the agent's plain name, so documents added `--for a01` apply to a01 in
            // every run; `agent_id` (run and name) is for briefs written during one run.
            let r = match call(
                "kb_assemble_for_agent",
                json!({"agent_id": id, "role": agent}),
            ) {
                Ok(r) => r,
                Err(e) => return json!({"ok": false, "error": e}),
            };
            let docs = crate::cortex::manifest(&r);
            let text = if docs.is_empty() {
                String::new()
            } else {
                format!(
                    "# What you know\n\nYour knowledge base gives you these documents.\n\n{}",
                    r.parts
                        .first()
                        .map(String::as_str)
                        .unwrap_or_default()
                        .trim_end()
                )
            };
            let hash = crate::knowledge::hash(&text);
            let changed = k.given.lock().unwrap().insert(agent.into(), hash.clone()) != Some(hash);
            if changed {
                let e = Event::KnowledgeGiven {
                    project: k.cortex.project.clone(),
                    docs: docs
                        .into_iter()
                        .map(|(name, version, kind)| crate::event::KnowledgeRef {
                            name,
                            kind,
                            version: version.to_string(),
                            bytes: 0,
                        })
                        .collect(),
                    bytes: text.len() as u64,
                };
                let _ = rec.record(agent, e, text.as_bytes(), Some(caused_by));
            }
            json!({"ok": true, "reply": text})
        }
        "list" => match call("kb_list", json!({})) {
            Ok(r) => {
                let docs: Vec<serde_json::Value> =
                    serde_json::from_str(&r.text).unwrap_or_default();
                let lines: Vec<String> = docs
                    .iter()
                    .map(|d| {
                        format!(
                            "{} · {} · v{}",
                            d["slug"].as_str().unwrap_or_default(),
                            d["title"].as_str().unwrap_or_default(),
                            d["version"]
                        )
                    })
                    .collect();
                json!({"ok": true, "reply": if lines.is_empty() { "no documents yet".into() } else { lines.join("\n") }})
            }
            Err(e) => json!({"ok": false, "error": e}),
        },
        "read" => match call("kb_read", json!({"slug": s("doc")})) {
            Ok(r) => {
                let d: serde_json::Value = serde_json::from_str(&r.text).unwrap_or_default();
                json!({"ok": true, "reply": format!("{} ({}, v{})\n\n{}",
                    d["slug"].as_str().unwrap_or_default(), d["doc_type"].as_str().unwrap_or("knowledge"),
                    d["version"], d["content"].as_str().unwrap_or(&r.text))})
            }
            Err(e) => json!({"ok": false, "error": e}),
        },
        "search" => match call("kb_search", json!({"query": s("query")})) {
            Ok(r) => json!({"ok": true, "reply": r.text}),
            Err(e) => json!({"ok": false, "error": e}),
        },
        "propose" if !k.propose => {
            json!({"ok": false, "error": "proposing changes is not granted in this run"})
        }
        "propose" => {
            let (doc, text, reason) = (s("doc"), s("text"), s("reason"));
            let change = args["change"].as_str().unwrap_or("append");
            let excerpt = if change == "edit" {
                s("excerpt")
            } else {
                String::new()
            };
            if doc.is_empty()
                || text.trim().is_empty()
                || !matches!(change, "append" | "edit")
                || (change == "edit" && excerpt.is_empty())
            {
                return json!({"ok": false, "error":
                    "propose needs doc, change (append, or edit with the excerpt it replaces) and text"});
            }
            let r = match call(
                "kb_propose_correction",
                json!({
                    "document_slug": doc,
                    "current_excerpt": excerpt,
                    "proposed_change": text,
                    "correction_type": if change == "append" { "knowledge_gap" } else { "content" },
                    "description": if reason.is_empty() { change.to_string() } else { reason.clone() },
                }),
            ) {
                Ok(r) => r,
                Err(e) => return json!({"ok": false, "error": e}),
            };
            // Cortex answers "✓ Applied (<id>): …" or "⏳ Pending (<id>): … — why".
            let correction = r
                .text
                .split_once('(')
                .and_then(|(_, rest)| rest.split_once(')'))
                .map(|(id, _)| id.to_string());
            let applied = r.text.starts_with('✓');
            let e = Event::KnowledgeProposal {
                project: k.cortex.project.clone(),
                doc: doc.clone(),
                change: change.into(),
                reason,
                correction,
            };
            let id = match rec.record(agent, e, text.as_bytes(), Some(caused_by)) {
                Ok(id) => id,
                Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
            };
            if applied {
                let d = Event::KnowledgeDecision {
                    proposal: id,
                    approved: true,
                    by: "auto".into(),
                    reason: "applied at once (--knowledge-approve auto)".into(),
                    version: None,
                };
                let _ = rec.record("proxy", d, &r.response, Some(id));
            }
            json!({"ok": true, "reply": format!("proposal {id}: {}", r.text)})
        }
        other => json!({"ok": false, "error": format!(
            "unknown knowledge op {other:?} (list, read, search, propose)")}),
    }
}

/// DNS → TCP → (TLS), each recorded. On failure, returns the error and the id of the last
/// recorded step, so the 502 can point at where it broke.
fn connect_upstream(
    rec: &Recorder,
    up: &Upstream,
    req_id: i64,
) -> std::result::Result<Box<dyn Stream>, (anyhow::Error, i64)> {
    let fail = |e: anyhow::Error, at: i64| (e, at);
    let addrs: Vec<SocketAddr> = (up.host.as_str(), up.port)
        .to_socket_addrs()
        .map_err(|e| fail(anyhow::anyhow!("dns {}: {e}", up.host), req_id))?
        .collect();
    let answers: Vec<String> = addrs.iter().map(|a| a.ip().to_string()).collect();
    let dns = rec
        .record(
            "proxy",
            Event::Dns {
                name: up.host.clone(),
                addrs: answers.clone(),
            },
            answers
                .iter()
                .map(|a| format!("{} A {a}", up.host))
                .collect::<Vec<_>>()
                .join("\n")
                .as_bytes(),
            Some(req_id),
        )
        .map_err(|e| fail(e, req_id))?;
    let addr = *addrs
        .first()
        .ok_or_else(|| fail(anyhow::anyhow!("dns {}: no addresses", up.host), dns))?;
    let tcp =
        TcpStream::connect(addr).map_err(|e| fail(anyhow::anyhow!("connect {addr}: {e}"), dns))?;
    let tcp_id = rec
        .record(
            "proxy",
            Event::Connect {
                addr: addr.ip().to_string(),
                port: addr.port(),
            },
            format!(
                "connect {addr} ok, local {}",
                tcp.local_addr().map_or("?".into(), |a| a.to_string())
            )
            .as_bytes(),
            Some(dns),
        )
        .map_err(|e| fail(e, dns))?;
    if !up.tls {
        return Ok(Box::new(tcp));
    }
    let tls = tls_handshake(&up.host, tcp).map_err(|e| fail(e, tcp_id))?;
    let conn = &tls.conn;
    let version = match conn.protocol_version() {
        Some(rustls::ProtocolVersion::TLSv1_3) => "TLS 1.3".to_string(),
        Some(rustls::ProtocolVersion::TLSv1_2) => "TLS 1.2".to_string(),
        other => format!("{other:?}"),
    };
    let cipher = conn
        .negotiated_cipher_suite()
        .map_or("?".into(), |c| format!("{:?}", c.suite()));
    let certs: Vec<&[u8]> = conn
        .peer_certificates()
        .map(|c| c.iter().map(|c| c.as_ref()).collect())
        .unwrap_or_default();
    let (cert_cn, issuer) = cert_names(certs.first().copied().unwrap_or_default());
    let chain = certs
        .iter()
        .map(|der| {
            let (subject, issuer) = cert_full_names(der);
            crate::event::CertName { subject, issuer }
        })
        .collect();
    // raw = every certificate exactly as the server sent it (DER), leaf first, back to back.
    let leaf: Vec<u8> = certs.concat();
    rec.record(
        "proxy",
        Event::Tls {
            version,
            cipher,
            cert_cn,
            issuer,
            chain,
        },
        &leaf,
        Some(tcp_id),
    )
    .map_err(|e| fail(e, tcp_id))?;
    Ok(Box::new(tls))
}

pub(crate) fn tls_handshake(
    host: &str,
    mut tcp: TcpStream,
) -> Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.to_string())?;
    let mut conn = rustls::ClientConnection::new(Arc::new(config), name)?;
    // Drive the handshake to completion now, so the recorded TLS event reflects a finished
    // handshake rather than one that completes lazily on first write.
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp).context("TLS handshake")?;
    }
    Ok(rustls::StreamOwned::new(conn, tcp))
}

/// (full subject, full issuer) of a DER certificate.
fn cert_full_names(der: &[u8]) -> (String, String) {
    match x509_parser::parse_x509_certificate(der) {
        Ok((_, cert)) => (cert.subject().to_string(), cert.issuer().to_string()),
        Err(_) => ("?".into(), "?".into()),
    }
}

/// (subject common name, issuer) of a DER certificate.
fn cert_names(der: &[u8]) -> (String, String) {
    match x509_parser::parse_x509_certificate(der) {
        Ok((_, cert)) => {
            let cn = cert
                .subject()
                .iter_common_name()
                .next()
                .and_then(|cn| cn.as_str().ok())
                .unwrap_or("?")
                .to_string();
            (cn, cert.issuer().to_string())
        }
        Err(_) => ("?".into(), "?".into()),
    }
}

/// Write a small JSON error response to the agent, in the Messages API's error shape.
/// Returns the bytes written, for recording.
fn respond(client: &mut TcpStream, status: u16, message: &str) -> Result<Vec<u8>> {
    let body = serde_json::json!({"type": "error", "error": {"type": "commonkernel_proxy", "message": message}}).to_string();
    let reason = match status {
        404 => "Not Found",
        411 => "Length Required",
        429 => "Too Many Requests",
        _ => "Bad Gateway",
    };
    let raw = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes();
    client.write_all(&raw)?;
    Ok(raw)
}

/// Decodes HTTP/1.1 chunked transfer encoding incrementally (bytes arrive in arbitrary pieces).
#[derive(Default)]
pub(crate) struct Dechunk {
    buf: Vec<u8>,
    /// Bytes of the current chunk still to come; None while reading a size line.
    remaining: Option<usize>,
    /// True after the final zero-size chunk and its trailer.
    pub(crate) done: bool,
    in_trailer: bool,
}

impl Dechunk {
    pub(crate) fn feed(&mut self, input: &[u8]) -> Vec<u8> {
        self.buf.extend_from_slice(input);
        let mut out = Vec::new();
        loop {
            if self.done {
                break;
            }
            if self.in_trailer {
                // Trailer lines end with an empty line.
                let Some(i) = find(&self.buf, b"\r\n") else {
                    break;
                };
                let empty = i == 0;
                self.buf.drain(..i + 2);
                if empty {
                    self.done = true;
                }
                continue;
            }
            match self.remaining {
                None => {
                    let Some(i) = find(&self.buf, b"\r\n") else {
                        break;
                    };
                    let line = String::from_utf8_lossy(&self.buf[..i]).to_string();
                    self.buf.drain(..i + 2);
                    let size =
                        usize::from_str_radix(line.split(';').next().unwrap_or("0").trim(), 16)
                            .unwrap_or(0);
                    if size == 0 {
                        self.in_trailer = true;
                    } else {
                        self.remaining = Some(size);
                    }
                }
                Some(0) => {
                    // The CRLF after a chunk's data.
                    if self.buf.len() < 2 {
                        break;
                    }
                    self.buf.drain(..2);
                    self.remaining = None;
                }
                Some(n) => {
                    if self.buf.is_empty() {
                        break;
                    }
                    let take = n.min(self.buf.len());
                    out.extend(self.buf.drain(..take));
                    self.remaining = Some(n - take);
                }
            }
        }
        out
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Splits a byte stream into complete SSE frames (each ends with a blank line).
#[derive(Default)]
struct SseSplitter {
    buf: Vec<u8>,
}

impl SseSplitter {
    fn feed(&mut self, input: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(input);
        let mut frames = vec![];
        loop {
            let end = [&b"\r\n\r\n"[..], &b"\n\n"[..]]
                .iter()
                .filter_map(|sep| find(&self.buf, sep).map(|i| i + sep.len()))
                .min();
            let Some(end) = end else { break };
            frames.push(self.buf.drain(..end).collect());
        }
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dechunk_across_arbitrary_splits() {
        let wire = b"5\r\nhello\r\n7;ext=1\r\n, world\r\n0\r\n\r\n";
        for split in 1..wire.len() {
            let mut d = Dechunk::default();
            let mut out = d.feed(&wire[..split]);
            out.extend(d.feed(&wire[split..]));
            assert_eq!(out, b"hello, world", "split at {split}");
            assert!(d.done);
        }
    }

    #[test]
    fn sse_frames_split_on_blank_lines() {
        let mut s = SseSplitter::default();
        assert!(s.feed(b"event: a\ndata: {}\n").is_empty());
        let frames = s.feed(b"\nevent: b\ndata: {}\n\nevent: c");
        assert_eq!(
            frames,
            vec![
                b"event: a\ndata: {}\n\n".to_vec(),
                b"event: b\ndata: {}\n\n".to_vec()
            ]
        );
    }

    #[test]
    fn key_headers_are_redacted() {
        let head =
            b"POST / HTTP/1.1\r\nx-api-key: sk-123\r\nAuthorization: Bearer x\r\nA: b\r\n\r\n";
        let r = String::from_utf8(redact_head(head)).unwrap();
        assert_eq!(
            r,
            "POST / HTTP/1.1\r\nx-api-key: [redacted]\r\nAuthorization: [redacted]\r\nA: b\r\n\r\n"
        );
    }

    #[test]
    fn upstream_urls() {
        let u = Upstream::parse("https://api.deepseek.com/anthropic").unwrap();
        assert!(u.tls && u.host == "api.deepseek.com" && u.port == 443);
        assert_eq!(
            u.rewrite("/anthropic/v1/messages"),
            "/anthropic/v1/messages"
        );
        let a = Upstream::parse("https://api.anthropic.com").unwrap();
        assert_eq!(a.rewrite("/anthropic/v1/messages"), "/v1/messages");
        assert_eq!(Upstream::parse("http://127.0.0.1:9000/").unwrap().path, "");
        assert_eq!(
            Upstream::parse("http://127.0.0.1:9000/").unwrap().port,
            9000
        );
    }
}
