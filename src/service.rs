//! Outside services (piece 4, gateways): the tools a run's agents may call on real systems
//! (a CRM, chat, an issue tracker, an automation server, …), each an MCP server reached only
//! through the kernel's proxy. Mechanism only: which services a swarm gets, and who approves
//! what, are the swarm's settings.
//!
//! - **Registered per machine** in `~/.commonkernel/tools.json` (`commonkernel tools add`): the
//!   server's URL and where its key is (a reference, never a value), plus which of its tools are
//!   known to be reads or writes when the server doesn't say. Roles (`@crm`) map to names, so a
//!   package can ask for "a CRM" and each machine binds its own.
//! - **Granted per run** with `--tools <names or @roles>`. Keys are resolved at start like the
//!   search key (recorded as resolved, scrubbed from every event); agents never hold them.
//! - **Every call recorded**: `service.list` (the catalog), `service.call` (by the agent, raw =
//!   the arguments), `service.result` (raw = the server's reply).
//! - **Writes wait for approval** (`--approve`): `you` (default) holds every write for a person
//!   (`commonkernel actions`), `swarm:<n>` runs a write once n other agents endorse it (one
//!   objection rejects it), `auto` runs writes at once. Reads always run. A tool is a read when
//!   the server marks it read-only (MCP's `readOnlyHint`) or the registration lists it under
//!   `reads`; anything else is a write. Recorded: `action.review`, `action.decision`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::credentials::Secret;
use crate::event::Event;
use crate::proxy::{Dechunk, Upstream, parse_head, read_head, read_some, tls_handshake};
use crate::recorder::Recorder;

// ── The registry (this machine's services) ────────────────────────────────────────────────

/// One service as registered on this machine. `key` is a reference (`op://…`, a variable
/// name) or a `@role` from `keys.json`; never a value. `url` may be a reference too
/// (`op://vault/item/url`), read at run start, so a 1Password item can hold both.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Registered {
    /// An MCP server's URL (tools by name), or empty for a raw API.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// A raw HTTP API's base (`https://api.hubapi.com`): agents send requests through the proxy
    /// (`/api/<name>/<path>`), GETs run at once, other methods wait for approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    /// How the key is sent: the `authorization` header's value (`Bearer {key}` by default;
    /// Linear's API keys want just `{key}`), or a whole header when it has a name in front
    /// (`clay-api-key: {key}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
    /// The client this connection belongs to (`[Example] Jira`), or none for a general tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_file: Option<PathBuf>,
    /// Tools known to be reads (run at once), when the server doesn't mark them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    /// Tools to treat as writes even if the server marks them read-only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<String>,
    /// Everything not in `reads` is a write, whatever the method (Slack accepts GET for
    /// `chat.postMessage`, so the method says nothing there).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
    /// Headers sent with every request, `Name: value` (Notion wants `Notion-Version`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub tools: BTreeMap<String, Registered>,
    /// `@role` → a registered name, so packages can name what they need by role.
    #[serde(default)]
    pub roles: BTreeMap<String, String>,
}

fn registry_path() -> PathBuf {
    crate::home::dir().join("tools.json")
}

pub fn registry() -> Result<Registry> {
    match std::fs::read_to_string(registry_path()) {
        Ok(text) => Ok(serde_json::from_str(&text).context("parsing ~/.commonkernel/tools.json")?),
        Err(_) => Ok(Registry::default()),
    }
}

pub fn save(r: &Registry) -> Result<()> {
    std::fs::create_dir_all(crate::home::dir())?;
    std::fs::write(registry_path(), serde_json::to_vec_pretty(r)?)?;
    Ok(())
}

/// `all` → every registered name; otherwise the names as given, separated by commas.
pub fn expand(r: &Registry, spec: &str) -> Vec<String> {
    match spec.trim() {
        "all" => r.tools.keys().cloned().collect(),
        s => s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
    }
}

/// A name or `@role` → (name, registration).
pub fn lookup(r: &Registry, name_or_role: &str) -> Result<(String, Registered)> {
    let name = match name_or_role.strip_prefix('@') {
        Some(role) => r.roles.get(role).cloned().with_context(|| {
            format!(
                "no service bound to @{role} on this machine: commonkernel tools bind {role} <name>"
            )
        })?,
        None => name_or_role.to_string(),
    };
    let reg = r.tools.get(&name).cloned().with_context(|| {
        format!(
            "no service {name:?} on this machine (registered: {})",
            if r.tools.is_empty() {
                "none".to_string()
            } else {
                r.tools.keys().cloned().collect::<Vec<_>>().join(", ")
            }
        )
    })?;
    Ok((name, reg))
}

// ── A service a run talks to ──────────────────────────────────────────────────────────────

/// One tool a server offers, from its catalog.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input_schema: Value,
    /// The server's own word (MCP `readOnlyHint`), when it gives one.
    pub read_only: Option<bool>,
}

/// A service with its key resolved, as the run's agents use it.
pub struct Service {
    pub name: String,
    /// The MCP server (or, for a raw API, its base host) and path.
    pub upstream: Upstream,
    pub path: String,
    /// A raw API: requests are forwarded under its base path; no tool catalog.
    pub api: bool,
    /// Only the registered reads are reads (see `Registered::strict`).
    pub strict: bool,
    /// How the key is sent: the `authorization` header's value, or a whole `name: value`
    /// header; `{key}` stands for the key.
    pub auth: String,
    pub key: Option<Secret>,
    /// The event that resolved the key; each use is recorded against it.
    pub credential_event: Option<i64>,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    /// Fixed headers from the registration (`Name: value`).
    pub headers: Vec<String>,
    /// The catalog, fetched once per run.
    catalog: Mutex<Option<Vec<ToolInfo>>>,
}

impl Service {
    pub fn new(
        name: &str,
        reg: &Registered,
        key: Option<Secret>,
        credential_event: Option<i64>,
    ) -> Result<Service> {
        Service::at(name, &reg.url, reg, key, credential_event)
    }

    /// The same, with the URL already read (when the registration holds a reference to it).
    pub fn at(
        name: &str,
        url: &str,
        reg: &Registered,
        key: Option<Secret>,
        credential_event: Option<i64>,
    ) -> Result<Service> {
        let api = url.is_empty();
        let (base, path) = split_url(if api {
            reg.api.as_deref().unwrap_or_default()
        } else {
            url
        })?;
        Ok(Service {
            name: name.into(),
            upstream: Upstream::parse(&base)?,
            path: if api {
                path.trim_end_matches('/').to_string()
            } else {
                path
            },
            api,
            strict: reg.strict,
            auth: reg.auth.clone().unwrap_or_else(|| "Bearer {key}".into()),
            key,
            credential_event,
            reads: reg.reads.clone(),
            writes: reg.writes.clone(),
            headers: reg.headers.clone(),
            catalog: Mutex::new(None),
        })
    }

    /// The server's tools (fetched on first use).
    pub fn tools(&self) -> Result<Vec<ToolInfo>> {
        if self.api {
            return Ok(vec![]);
        }
        if let Some(c) = self.catalog.lock().unwrap().as_ref() {
            return Ok(c.clone());
        }
        let v = self.rpc("tools/list", json!({}))?;
        let tools: Vec<ToolInfo> = v["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| ToolInfo {
                name: t["name"].as_str().unwrap_or_default().into(),
                description: t["description"].as_str().unwrap_or_default().into(),
                input_schema: t["inputSchema"].clone(),
                read_only: t["annotations"]["readOnlyHint"].as_bool(),
            })
            .collect();
        *self.catalog.lock().unwrap() = Some(tools.clone());
        Ok(tools)
    }

    /// Is this a write (needs approval)? The registration's word wins; then the server's;
    /// unknown means write.
    pub fn is_write(&self, tool: &str) -> bool {
        if self.writes.iter().any(|t| t == tool) {
            return true;
        }
        if self.reads.iter().any(|t| t == tool) {
            return false;
        }
        let known = self
            .catalog
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|c| c.iter().find(|t| t.name == tool).and_then(|t| t.read_only));
        known != Some(true)
    }

    /// Is this raw request a write? Anything but GET/HEAD/OPTIONS, with one exception: a
    /// GraphQL document (a JSON body whose `query` is a string) that is only queries. The
    /// registration's lists apply to paths too (prefixes, or patterns with `*`).
    pub fn is_write_request(&self, method: &str, path: &str, body: &[u8]) -> bool {
        let path_only = path.split('?').next().unwrap_or(path);
        if self.writes.iter().any(|w| path_matches(w, path_only)) {
            return true;
        }
        if self.reads.iter().any(|r| path_matches(r, path_only)) {
            return false;
        }
        if self.strict {
            return true;
        }
        match method.to_ascii_uppercase().as_str() {
            "GET" | "HEAD" | "OPTIONS" => false,
            "POST" => {
                // Only a body carrying a `query` string is GraphQL. On 2026-10-26 a plain JSON
                // body (`{"properties": …}`) passed as "a query starting with `{`" and three
                // HubSpot tasks were created unheld; any other POST is a write.
                let text = String::from_utf8_lossy(body);
                let Some(query) = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v["query"].as_str().map(String::from))
                else {
                    return true;
                };
                // SQL sent as `query` (Supabase's management API runs SQL on any project
                // through `POST /projects/<ref>/database/query`): a SELECT reads, anything
                // else writes (2026-10-27: "can it not read all of them?").
                let lower = query.trim_start().to_ascii_lowercase();
                if lower.starts_with("select")
                    || lower.starts_with("with ")
                    || lower.starts_with("explain")
                {
                    let mutates = lower
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .any(|w| {
                            matches!(
                                w,
                                "insert"
                                    | "update"
                                    | "delete"
                                    | "drop"
                                    | "alter"
                                    | "create"
                                    | "truncate"
                                    | "grant"
                                    | "revoke"
                                    | "copy"
                                    | "call"
                                    | "do"
                            )
                        });
                    return mutates;
                }
                // A document that is only queries reads; one with a mutation anywhere (a
                // multi-operation document picks one by name) writes.
                let q = query.trim_start();
                let has_mutation = q
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|w| w == "mutation" || w == "subscription");
                let reads = (q.starts_with("query") || q.starts_with('{')) && !has_mutation;
                !reads
            }
            _ => true,
        }
    }

    /// One raw request to the API, with the key added. Ok((status, body)).
    pub fn request(
        &self,
        method: &str,
        path: &str,
        content_type: &str,
        body: &[u8],
    ) -> std::result::Result<(u16, Vec<u8>), String> {
        let full = format!(
            "{}{}",
            self.path,
            if path.starts_with('/') {
                path.to_string()
            } else {
                format!("/{path}")
            }
        );
        self.http(
            method,
            &full,
            content_type,
            "application/json, */*",
            None,
            body,
        )
        .map(|(s, b, _)| (s, b))
        .map_err(|e| format!("{e:#}"))
    }

    /// Call one tool. Ok(result value) or the server's error text.
    pub fn call(&self, tool: &str, args: &Value) -> std::result::Result<Value, String> {
        self.rpc("tools/call", json!({"name": tool, "arguments": args}))
            .map_err(|e| format!("{e:#}"))
    }

    /// One MCP request: initialize, then the request, in one short session (stateless servers
    /// ignore the session; stateful ones get the id back).
    fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "commonkernel", "version": env!("CARGO_PKG_VERSION")}
        }});
        let (status, _, session) = self.post(&init, None)?;
        if status >= 400 {
            bail!("{}: initialize answered HTTP {status}", self.name);
        }
        let _ = self.post(
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            session.as_deref(),
        );
        let body = json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params});
        let (status, reply, _) = self.post(&body, session.as_deref())?;
        if status >= 400 {
            bail!(
                "{}: {method} answered HTTP {status}: {}",
                self.name,
                String::from_utf8_lossy(&reply)
                    .chars()
                    .take(300)
                    .collect::<String>()
            );
        }
        let v = parse_reply(&reply).with_context(|| format!("{}: {method} reply", self.name))?;
        if !v["error"].is_null() {
            bail!(
                "{}: {}",
                self.name,
                v["error"]["message"].as_str().unwrap_or("error")
            );
        }
        Ok(v["result"].clone())
    }

    /// POST one JSON-RPC message. Returns (status, body, the session id the server gave).
    fn post(&self, body: &Value, session: Option<&str>) -> Result<(u16, Vec<u8>, Option<String>)> {
        let body = body.to_string();
        let path = self.path.clone();
        self.http(
            "POST",
            &path,
            "application/json",
            "application/json, text/event-stream",
            session,
            body.as_bytes(),
        )
    }

    /// One HTTP request to the service, the key in `authorization`. Returns (status, body,
    /// the MCP session id the server gave, if any).
    fn http(
        &self,
        method: &str,
        path: &str,
        content_type: &str,
        accept: &str,
        session: Option<&str>,
        body: &[u8],
    ) -> Result<(u16, Vec<u8>, Option<String>)> {
        let up = &self.upstream;
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\ncontent-type: {content_type}\r\n\
             accept: {accept}\r\ncontent-length: {}\r\n\
             accept-encoding: identity\r\nconnection: close\r\n",
            up.host,
            body.len()
        );
        if let Some(s) = session {
            head.push_str(&format!("mcp-session-id: {s}\r\n"));
        }
        // GitHub refuses any request without a User-Agent (403 on every call, 2026-10-27).
        head.push_str("user-agent: commonkernel\r\n");
        for h in &self.headers {
            head.push_str(&format!("{h}\r\n"));
        }
        if let Some(k) = &self.key {
            head.push_str(&format!("{}\r\n", auth_header(&self.auth, k.expose())));
        }
        head.push_str("\r\n");
        let tcp = TcpStream::connect((up.host.as_str(), up.port))
            .with_context(|| format!("{}: connect {}:{}", self.name, up.host, up.port))?;
        tcp.set_read_timeout(Some(Duration::from_secs(120)))?;
        let mut stream: Box<dyn ReadWrite> = if up.tls {
            Box::new(tls_handshake(&up.host, tcp)?)
        } else {
            Box::new(tcp)
        };
        stream.write_all(head.as_bytes())?;
        stream.write_all(body)?;
        stream.flush()?;
        let (head_bytes, mut rest) = read_head(&mut stream)?;
        let head = parse_head(&head_bytes)?;
        let mut buf = [0u8; 16 * 1024];
        loop {
            let n = read_some(&mut stream, &mut buf)?;
            if n == 0 {
                break;
            }
            rest.extend_from_slice(&buf[..n]);
        }
        if head
            .get("transfer-encoding")
            .is_some_and(|t| t.eq_ignore_ascii_case("chunked"))
        {
            rest = Dechunk::default().feed(&rest);
        }
        let status = head
            .first
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        Ok((status, rest, head.get("mcp-session-id").map(String::from)))
    }
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

/// The header that carries the key: `auth` is a value for `authorization` (`Bearer {key}`),
/// or a whole header when a name precedes a colon (`clay-api-key: {key}`); a token with a
/// colon but a space before it (`Bearer a:b`) is still a value.
fn auth_header(auth: &str, key: &str) -> String {
    let filled = auth.replace("{key}", key);
    match auth.split_once(':') {
        Some((name, _))
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
        {
            let (name, value) = filled.split_once(':').expect("checked above");
            format!("{}: {}", name.trim(), value.trim())
        }
        _ => format!("authorization: {filled}"),
    }
}

/// A `reads`/`writes` entry against a path: a prefix, or a pattern where `*` stands for any
/// text (`/crm/v3/objects/*/search` covers every object type's search).
fn path_matches(entry: &str, path: &str) -> bool {
    let mut parts = entry.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = path.strip_prefix(first) else {
        return false;
    };
    for part in parts {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

/// `https://host/path` → (`https://host`, `/path`).
fn split_url(url: &str) -> Result<(String, String)> {
    let (scheme, rest) = url
        .split_once("://")
        .with_context(|| format!("a service URL starts with http:// or https://: {url}"))?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    Ok((format!("{scheme}://{host}"), format!("/{path}")))
}

/// A JSON reply, or the last `data:` line of an SSE reply.
fn parse_reply(bytes: &[u8]) -> Result<Value> {
    if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
        return Ok(v);
    }
    let text = String::from_utf8_lossy(bytes);
    let last = text
        .lines()
        .rev()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(str::trim)
        .find(|d| d.starts_with('{'))
        .context("neither JSON nor an SSE data line")?;
    Ok(serde_json::from_str(last)?)
}

/// The text of a tool result, for the model: its text parts joined (or the JSON as is).
pub fn result_text(result: &Value) -> String {
    let texts: Vec<&str> = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str())
        .collect();
    if texts.is_empty() {
        result.to_string()
    } else {
        texts.join("\n")
    }
}

// ── Approval ──────────────────────────────────────────────────────────────────────────────

/// Who lets a write through (`--approve`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// A person, through `commonkernel actions approve`.
    You,
    /// This many other agents endorsing it (one objection rejects it).
    Swarm(u32),
    /// Nobody: writes run at once.
    Auto,
}

impl Approval {
    pub fn parse(s: &str) -> Result<Approval> {
        match s {
            "you" => Ok(Approval::You),
            "auto" => Ok(Approval::Auto),
            _ => match s.strip_prefix("swarm:").and_then(|n| n.parse::<u32>().ok()) {
                Some(n) if n > 0 => Ok(Approval::Swarm(n)),
                _ => bail!("--approve is you, auto or swarm:<n> (n ≥ 1), not {s:?}"),
            },
        }
    }
    pub fn as_string(&self) -> String {
        match self {
            Approval::You => "you".into(),
            Approval::Auto => "auto".into(),
            Approval::Swarm(n) => format!("swarm:{n}"),
        }
    }
}

/// A write waiting for a decision. The id is the `service.call` event's.
#[derive(Debug, Clone)]
pub struct PendingAction {
    pub agent: String,
    pub service: String,
    pub tool: String,
    pub args: Value,
    /// Why, in the agent's words (shown to whoever approves).
    pub reason: String,
    /// (agent, endorsed, reason)
    pub reviews: Vec<(String, bool, String)>,
    /// Taken over from an earlier run (its id), see `Gateway::adopt`.
    pub carried_from: Option<String>,
    /// The case for the write (see `case_line`): what was read, what it touches, what was
    /// tested, what could go wrong, how to undo it, what's still open. Null when none given.
    pub case: Value,
    /// A batch (`op batch`): the calls it runs in order when approved, each `{method, path,
    /// body}` (a raw API) or `{tool, args}` (MCP). Empty for a single call. One decision
    /// covers them all; the run stops at the first failure (Robert, 2026-10-27: "a new kind
    /// of ticket with this symbol ▤ and an approve all option").
    pub calls: Vec<Value>,
    /// Not the person's to decide yet: why its agent must re-check it first (see
    /// `Event::ActionRecheck`); cleared by `op confirm`. None: waiting for the person.
    pub recheck: Option<String>,
}

/// The tool name a batch is recorded under: `batch 54 × POST /crm/v3/objects/contacts/batch/archive`.
pub fn batch_tool(calls: &[Value]) -> String {
    let first = calls.first().map(call_label).unwrap_or_default();
    let same = calls.iter().all(|c| call_label(c) == first);
    match same {
        true => format!("batch {} × {first}", calls.len()),
        false => format!("batch {} calls", calls.len()),
    }
}

/// `METHOD /path` or the MCP tool's name.
pub fn call_label(call: &Value) -> String {
    match call["tool"].as_str() {
        Some(t) => t.to_string(),
        None => format!(
            "{} {}",
            call["method"].as_str().unwrap_or("POST"),
            call["path"]
                .as_str()
                .unwrap_or("/")
                .split('?')
                .next()
                .unwrap_or("/")
        ),
    }
}

/// The calls of a batch as recorded (`calls:` line), if any.
pub fn calls_from_raw(raw: &str) -> Vec<Value> {
    raw.lines()
        .find_map(|l| l.strip_prefix("calls: "))
        .and_then(|j| serde_json::from_str::<Vec<Value>>(j).ok())
        .unwrap_or_default()
}

/// The case an agent makes for a write, as a recorded line (`case: {json}`): a JSON object
/// whose fields are strings or lists of strings: `evidence` (what was read: records, counts,
/// ids), `scope` (exactly what this touches: how many, which, a sample), `checks` (what was
/// tested: a sample read back, a dry run, the search for a counter-example), `risks` (what
/// could go wrong, what's excluded), `rollback` (how to undo), `open` (what's still unknown).
/// Robert, 2026-10-26: "analyze → propose → challenge → communicate, where I am given all
/// of the resources I need to make an informed decision". Empty when the agent gave none.
pub fn case_line(args: &Value) -> String {
    match args.get("case") {
        Some(c) if c.is_object() && !c.as_object().is_some_and(|o| o.is_empty()) => {
            format!("\ncase: {c}")
        }
        _ => String::new(),
    }
}

/// The case recorded in a held call's raw (`case:` line), if any.
pub fn case_from_raw(raw: &str) -> Value {
    raw.lines()
        .find_map(|l| l.strip_prefix("case: "))
        .and_then(|j| serde_json::from_str(j).ok())
        .unwrap_or(Value::Null)
}

/// A question's recorded form: `reason:` the question, numbered options, then a blank line,
/// `context:` and `keys:` (what the cockpit reads back, `pending_from_raw`).
fn ask_raw(question: &str, options: &[String], context: &str, keys: &[String]) -> String {
    let mut raw = format!("reason: {question}");
    for (i, o) in options.iter().enumerate() {
        raw.push_str(&format!("\n{}. {o}", i + 1));
    }
    if !context.is_empty() || !keys.is_empty() {
        raw.push('\n');
    }
    if !context.is_empty() {
        raw.push_str(&format!("\ncontext: {context}"));
    }
    if !keys.is_empty() {
        raw.push_str(&format!("\nkeys: {}", keys.join(", ")));
    }
    raw
}

/// A held call's arguments and reason, read back from how it was recorded (`service.call`
/// raw): a raw-API call is `METHOD /path`, an optional `reason:` line, then the body; an MCP
/// call is its JSON arguments then an optional `reason:` line; a question is `reason:` then
/// its numbered options (`Gateway::ask`).
pub fn pending_from_raw(service: &str, tool: &str, raw: &str) -> (Value, String) {
    let reason = raw
        .lines()
        .find_map(|l| l.strip_prefix("reason: "))
        .unwrap_or_default()
        .to_string();
    let _ = &reason;
    if tool.starts_with("batch ") {
        return (json!({"calls": calls_from_raw(raw)}), reason);
    }
    if service == "you" && tool == "access" {
        let first = raw.lines().next().unwrap_or_default();
        let (system, why) = first
            .strip_prefix("reason: ")
            .unwrap_or(first)
            .split_once(": ")
            .unwrap_or((first, ""));
        return (json!({"system": system, "why": why}), reason);
    }
    if service == "you" && tool == "ask" {
        let options: Vec<String> = raw
            .lines()
            .skip(1)
            .take_while(|l| !l.trim().is_empty())
            .enumerate()
            .filter_map(|(i, l)| l.strip_prefix(&format!("{}. ", i + 1)).map(String::from))
            .collect();
        return (json!({"question": reason, "options": options}), reason);
    }
    let is_api = tool
        .split_once(' ')
        .is_some_and(|(m, p)| m.chars().all(|c| c.is_ascii_uppercase()) && p.starts_with('/'));
    if is_api {
        let (method, path) = tool.split_once(' ').expect("checked above");
        let body: String = raw
            .lines()
            .skip(1)
            .filter(|l| !l.starts_with("reason: ") && !l.starts_with("case: "))
            .collect::<Vec<_>>()
            .join("\n");
        return (
            json!({"method": method, "path": path, "body": body, "content_type": "application/json"}),
            reason,
        );
    }
    let args = raw
        .lines()
        .next()
        .and_then(|l| serde_json::from_str::<Value>(l).ok())
        .unwrap_or(json!({}));
    (args, reason)
}

/// The run's gateway: its services, its approval setting, and the writes waiting.
pub struct Gateway {
    /// The run's services; a hot grant (`grant`) adds to them while the run is going.
    services: Mutex<Vec<Arc<Service>>>,
    pub approval: Approval,
    /// Grants made while running: (to: `all` or an agent, service). An agent holds its
    /// starting services plus these for `all`, itself, or an ancestor (`allowed`).
    extra: Mutex<Vec<(String, String)>>,
    /// Where keys of granted services are resolved (`--env-file`); tests swap the registry.
    env_file: Mutex<PathBuf>,
    registry_override: Mutex<Option<Registry>>,
    /// While decisions from one poll are applied, wakes are collected here (agent → the last
    /// message and its cause) and done once each afterwards: 54 approvals in a row woke
    /// the same agent 54 times, a model turn each (2026-10-27).
    deferred_wakes: Mutex<Option<std::collections::HashMap<String, (i64, i64)>>>,
    pending: Mutex<BTreeMap<i64, PendingAction>>,
    /// How the outcome reaches the agent that asked (with a wake if it has finished); set once
    /// the run's mailbox and spawner exist (`connect`).
    messages: std::sync::OnceLock<Arc<crate::message::Mailbox>>,
    waker: std::sync::OnceLock<Arc<dyn crate::message::Waker>>,
    /// The agent that runs the day (the run's first starting agent): told of every decision
    /// on its spawns' writes, so it can steer them.
    coordinator: std::sync::OnceLock<String>,
}

impl Gateway {
    pub fn new(services: Vec<Arc<Service>>, approval: Approval) -> Gateway {
        Gateway {
            services: Mutex::new(services),
            approval,
            extra: Mutex::new(vec![]),
            env_file: Mutex::new(PathBuf::from(".env")),
            registry_override: Mutex::new(None),
            deferred_wakes: Mutex::new(None),
            pending: Mutex::new(BTreeMap::new()),
            messages: std::sync::OnceLock::new(),
            waker: std::sync::OnceLock::new(),
            coordinator: std::sync::OnceLock::new(),
        }
    }

    pub fn set_coordinator(&self, name: &str) {
        let _ = self.coordinator.set(name.into());
    }

    /// Give the gateway the run's mailbox (to tell agents outcomes) and spawner (to wake them).
    pub fn connect(
        &self,
        messages: Option<Arc<crate::message::Mailbox>>,
        waker: Option<Arc<dyn crate::message::Waker>>,
    ) {
        if let Some(m) = messages {
            let _ = self.messages.set(m);
        }
        if let Some(w) = waker {
            let _ = self.waker.set(w);
        }
    }

    pub fn service(&self, name: &str) -> Option<Arc<Service>> {
        self.services
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.name == name)
            .cloned()
    }

    pub fn names(&self) -> Vec<String> {
        self.services
            .lock()
            .unwrap()
            .iter()
            .map(|s| s.name.clone())
            .collect()
    }

    /// The services `agent` may use: those it started with, plus what was granted while
    /// running to everyone, to it, or to an agent it was spawned under.
    pub fn allowed(&self, agent: &str, base: &[String]) -> Vec<String> {
        let mut out: Vec<String> = base.to_vec();
        for (to, service) in self.extra.lock().unwrap().iter() {
            let mine = to == "all" || to == agent || agent.starts_with(&format!("{to}."));
            if mine && !out.contains(service) {
                out.push(service.clone());
            }
        }
        out
    }

    pub fn set_env_file(&self, p: &Path) {
        *self.env_file.lock().unwrap() = p.to_path_buf();
    }

    /// Tests: look connections up here instead of `~/.commonkernel/tools.json`.
    pub fn set_registry(&self, r: Registry) {
        *self.registry_override.lock().unwrap() = Some(r);
    }

    /// Grant a registered connection while the run is going (Robert, 2026-10-26: "there
    /// should be a very specific type of request that is 'Grant Access to XYZ'"): the key is
    /// resolved here (the run's process, where 1Password is signed in), the service added,
    /// `to` (`all` or an agent and its sub-agents) told by message. Recorded either way as
    /// `service.granted`; the agents' tool descriptions still list their starting services,
    /// but `service list` shows the new one.
    pub fn grant(&self, rec: &Recorder, name: &str, to: &str, by: &str) -> Result<()> {
        let done = |ok: bool, note: &str| {
            let e = Event::ServiceGranted {
                service: name.into(),
                to: to.into(),
                by: by.into(),
                ok,
            };
            let _ = rec.record("launcher", e, note.as_bytes(), None);
        };
        let made = (|| -> Result<Arc<Service>> {
            if let Some(s) = self.service(name) {
                return Ok(s);
            }
            let registry = match self.registry_override.lock().unwrap().clone() {
                Some(r) => r,
                None => registry()?,
            };
            let (name, reg) = lookup(&registry, name)?;
            let env_file = self.env_file.lock().unwrap().clone();
            let key = match &reg.key {
                Some(reference) => {
                    let env_file = reg.env_file.clone().unwrap_or(env_file.clone());
                    let (r, e) = crate::credentials::through_role(reference, &env_file)?;
                    let (k, steps) = crate::credentials::resolve(&r, &e)
                        .with_context(|| format!("resolving the key of service {name}"))?;
                    rec.add_secret(&k);
                    for step in &steps {
                        let _ = rec.record(
                            "launcher",
                            Event::Credential {
                                source: step.source.into(),
                                reference: step.reference.clone(),
                                for_actor: to.into(),
                                mode: "proxy-injected".into(),
                            },
                            format!(
                                "resolved {} via {} for service {name}, granted while running (value not recorded)",
                                step.reference, step.source
                            )
                            .as_bytes(),
                            None,
                        );
                    }
                    Some(k)
                }
                None => None,
            };
            let url = match crate::credentials::is_op(&reg.url) {
                true => crate::credentials::resolve(&reg.url, &env_file)?
                    .0
                    .expose()
                    .trim()
                    .to_string(),
                false => reg.url.clone(),
            };
            let s = Arc::new(Service::at(&name, &url, &reg, key, None)?);
            self.services.lock().unwrap().push(s.clone());
            Ok(s)
        })();
        match made {
            Err(e) => {
                done(false, &format!("{e:#}"));
                Err(e)
            }
            Ok(s) => {
                self.extra
                    .lock()
                    .unwrap()
                    .push((to.to_string(), s.name.clone()));
                done(true, &format!("{} now holds {}", to, s.name));
                let note = format!(
                    "[You now hold the service {} (granted by {by}): `service list` shows its tools; \
                     reads run, writes are held and need a case.]",
                    s.name
                );
                let mut told: Vec<String> = vec![];
                if to != "all" {
                    told.push(to.to_string());
                }
                if let Some(c) = self.coordinator.get()
                    && !told.contains(c)
                {
                    told.push(c.clone());
                }
                for a in told {
                    self.tell(rec, &a, 0, &note);
                }
                Ok(())
            }
        }
    }

    /// Carry out decisions an earlier run's process never did (`unfinished`): the call is
    /// taken over like a waiting one, then decided as the person already decided it, so an
    /// approved write runs here and an answer reaches this run's coordinator. Returns how
    /// many were finished.
    pub fn finish(
        &self,
        rec: &Recorder,
        items: &[(Waiting, bool, String)],
        coordinator: &str,
    ) -> usize {
        let mut n = 0;
        for (w, approved, reason) in items {
            // An approved write needs its service here; without it, it waits for a run that has it.
            if *approved && w.service != "you" && self.service(&w.service).is_none() {
                eprintln!(
                    "{} {} (approved in {}) can't run here: {} isn't granted",
                    w.id, w.tool, w.run_id, w.service
                );
                continue;
            }
            if self.adopt(rec, std::slice::from_ref(w), coordinator) == 0 {
                continue;
            }
            self.decide(rec, w.id, *approved, "you", reason, true);
            n += 1;
        }
        n
    }

    /// Apply grants the person recorded from another process (`commonkernel tools grant`),
    /// seen in the log since `after`. Returns the latest id seen.
    pub fn apply_grants(&self, rec: &Recorder, after: i64) -> i64 {
        let run = rec.run_id.clone();
        let asked = rec.with_log(|l| {
            l.recent_by(&run, "you", &["service.grant"], 50)
                .unwrap_or_default()
        });
        let mut latest = after;
        for r in asked.into_iter().rev() {
            if r.id <= after {
                continue;
            }
            latest = latest.max(r.id);
            if let Event::ServiceGrant { service, to } = &r.event
                && let Err(e) = self.grant(rec, service, to, "you")
            {
                eprintln!("grant {service} to {to}: {e:#}");
            }
        }
        latest
    }

    /// An agent asks the person for access to something it can't reach (a system, a tool):
    /// held like a question (service `you`, tool `access`). Approving it with a registered
    /// connection's name as the note grants that connection to everyone (`grant`).
    pub fn access(&self, rec: &Recorder, agent: &str, args: &Value, caused_by: i64) -> Value {
        let system = args["system"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        let why = args["why"].as_str().unwrap_or_default().trim().to_string();
        if system.is_empty() || why.is_empty() {
            return json!({"ok": false, "error": "access needs system (what you need) and why (for which deliverable)"});
        }
        let would = args["would"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        let for_key = args["for"].as_str().unwrap_or_default().trim().to_string();
        let mut raw = format!("reason: {system}: {why}");
        if !would.is_empty() {
            raw.push_str(&format!("\nwould: {would}"));
        }
        if !for_key.is_empty() {
            raw.push_str(&format!("\nfor: {for_key}"));
        }
        let e = Event::ServiceCall {
            service: "you".into(),
            tool: "access".into(),
            held: true,
            approved_by: None,
        };
        let id = match rec.record(agent, e, raw.as_bytes(), Some(caused_by)) {
            Ok(id) => id,
            Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
        };
        self.pending.lock().unwrap().insert(
            id,
            PendingAction {
                agent: agent.into(),
                service: "you".into(),
                tool: "access".into(),
                args: json!({"system": system, "why": why, "would": would, "for": for_key}),
                reason: format!("{system}: {why}"),
                reviews: vec![],
                carried_from: None,
                case: Value::Null,
                calls: vec![],
                recheck: None,
            },
        );
        json!({
            "ok": true,
            "request": id,
            "note": format!(
                "access request {id} is waiting for the person. If granted, you get a message and \
                 `service list` shows the new connection; carry on with what doesn't need it."
            )
        })
    }

    /// A question for the person, from an agent: held like a write (service `you`, tool
    /// `ask`), so the approvals pane, `commonkernel actions` and the decision watcher all
    /// handle it; approving with a note answers it, rejecting declines it.
    pub fn ask(&self, rec: &Recorder, agent: &str, args: &Value, caused_by: i64) -> Value {
        let question = args["question"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        if question.is_empty() && args["update"].as_i64().is_none() {
            return json!({"ok": false, "error": "ask needs a question"});
        }
        // A question without its brief is refused, like a write without its reason: the
        // person reads it cold. Robert, 2026-10-27, after explaining four tickets to the chat
        // that the coordinator had asked him about: "why I can explain this to you and not to
        // ck". The brief says what this is, why it's on his plate, what was found, and what
        // each option leads to.
        let context_given = args["context"]
            .as_str()
            .is_some_and(|c| c.split_whitespace().count() >= 20);
        if !context_given && args["update"].as_i64().is_none() {
            return json!({"ok": false, "error": "ask needs context (at least 20 words): what this is, why it's on the person's plate, what you read and found, what each option leads to. The person reads the question cold; write it for someone who hasn't seen the ticket."});
        }
        let options: Vec<String> = args["options"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        // The recorded shape the cockpit reads back: the question, numbered options, then a
        // blank line, the context (what the agent read, what each option leads to) and the
        // board keys the person should read next to it.
        let context = args["context"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        let keys: Vec<String> = args["keys"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        // `update`: change a waiting question of this agent's in place (new options, context,
        // wording) after the person asked about it; the id, thread and decision stay one.
        if let Some(old) = args["update"].as_i64() {
            let mut pending = self.pending.lock().unwrap();
            let Some(p) = pending.get_mut(&old) else {
                return json!({"ok": false, "error": format!("no question {old} waiting")});
            };
            if p.tool != "ask" || p.agent != agent {
                return json!({"ok": false, "error": format!("question {old} isn't yours to update")});
            }
            let question = match args["question"].as_str() {
                Some(q) if !q.trim().is_empty() => q.trim().to_string(),
                _ => p.reason.clone(),
            };
            let options = match args.get("options") {
                Some(_) => options,
                None => p.args["options"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
            };
            let context = match args.get("context") {
                Some(_) => context,
                None => p.args["context"].as_str().unwrap_or_default().to_string(),
            };
            let keys = match args.get("keys") {
                Some(_) => keys,
                None => p.args["keys"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
            };
            let raw = ask_raw(&question, &options, &context, &keys);
            if let Err(e) = rec.record(
                agent,
                Event::ActionUpdated { action: old },
                raw.as_bytes(),
                Some(caused_by),
            ) {
                return json!({"ok": false, "error": format!("{e:#}")});
            }
            p.args =
                json!({"question": question, "options": options, "context": context, "keys": keys});
            p.reason = question;
            return json!({"ok": true, "question": old, "updated": true, "note": format!(
                "question {old} updated in place; the person sees the new version on the same page"
            )});
        }
        let raw = ask_raw(&question, &options, &context, &keys);
        let e = Event::ServiceCall {
            service: "you".into(),
            tool: "ask".into(),
            held: true,
            approved_by: None,
        };
        let id = match rec.record(agent, e, raw.as_bytes(), Some(caused_by)) {
            Ok(id) => id,
            Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
        };
        self.pending.lock().unwrap().insert(
            id,
            PendingAction {
                agent: agent.into(),
                service: "you".into(),
                tool: "ask".into(),
                args: json!({"question": question, "options": options, "context": context, "keys": keys}),
                reason: question,
                reviews: vec![],
                carried_from: None,
                case: Value::Null,
                calls: vec![],
                recheck: None,
            },
        );
        // `replaces`: an earlier question of this agent's (or one it took over) is withdrawn
        // in favour of this one, so a re-asked question doesn't leave the old one waiting.
        let mut note = String::new();
        if let Some(old) = args["replaces"].as_i64() {
            let mine = self
                .pending
                .lock()
                .unwrap()
                .get(&old)
                .is_some_and(|p| p.tool == "ask" && p.agent == agent);
            if mine {
                self.decide(
                    rec,
                    old,
                    false,
                    agent,
                    &format!("re-asked as question {id}"),
                    false,
                );
                note = format!(" Question {old} is withdrawn.");
            } else {
                note = format!(
                    " (question {old} isn't yours to withdraw, or isn't waiting; left as is)"
                );
            }
        }
        json!({
            "ok": true,
            "question": id,
            "replaced": note.trim(),
            "note": format!(
                "question {id} is waiting for the person. The answer arrives as a message from \
                 \"you\"; carry on with other work, or finish and you'll be woken with it."
            )
        })
    }

    /// Take over what earlier runs of this swarm left waiting (questions, writes): recorded as
    /// `action.carried`, held here under the original ids, owned by this run's coordinator,
    /// so a decision made today reaches today's run (Robert, 2026-10-26: "the ONLY
    /// outstanding tasks are ones that are totally un-resolvable by the agents", across days).
    pub fn adopt(&self, rec: &Recorder, prior: &[Waiting], coordinator: &str) -> usize {
        let mut n = 0;
        for w in prior {
            if self.pending.lock().unwrap().contains_key(&w.id) {
                continue;
            }
            let (args, reason) = pending_from_raw(&w.service, &w.tool, &w.args);
            let e = Event::ActionCarried {
                action: w.id,
                from_run: w.run_id.clone(),
                agent: w.agent.clone(),
                service: w.service.clone(),
                tool: w.tool.clone(),
            };
            if rec.record("launcher", e, w.args.as_bytes(), None).is_err() {
                continue;
            }
            // A carried question is still the person's; a carried write was composed on
            // another day and goes to the coordinator for a re-check first.
            let recheck = (w.service != "you").then(|| {
                let why = format!(
                    "carried over from {}; re-check it against today before it goes to the person",
                    w.run_id
                );
                let _ = rec.record(
                    "launcher",
                    Event::ActionRecheck {
                        action: w.id,
                        why: why.clone(),
                    },
                    why.as_bytes(),
                    Some(w.id),
                );
                why
            });
            self.pending.lock().unwrap().insert(
                w.id,
                PendingAction {
                    agent: coordinator.into(),
                    service: w.service.clone(),
                    tool: w.tool.clone(),
                    args,
                    reason,
                    reviews: vec![],
                    carried_from: Some(w.run_id.clone()),
                    case: case_from_raw(&w.args),
                    calls: calls_from_raw(&w.args),
                    recheck,
                },
            );
            n += 1;
        }
        n
    }

    /// Hold a staged write. While its agent has a question or access request open, the write
    /// isn't the person's to decide: asking and writing are two answers to the same
    /// question, so the write waits behind the request, and when that is answered the agent
    /// re-checks it (`op confirm`) or withdraws it (`op withdraw`). Returns what to tell the
    /// agent in the reply.
    fn hold(&self, rec: &Recorder, id: i64, mut p: PendingAction) -> String {
        let open: Vec<i64> = self
            .pending
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, q)| q.service == "you" && q.agent == p.agent)
            .map(|(i, _)| *i)
            .collect();
        let note = match open.first() {
            Some(req) => {
                let why = format!("behind your open request {req}");
                let _ = rec.record(
                    "launcher",
                    Event::ActionRecheck {
                        action: id,
                        why: why.clone(),
                    },
                    why.as_bytes(),
                    Some(id),
                );
                p.recheck = Some(why);
                format!(
                    " Held back: your request {req} is still open, and a write can't assume its \
                     answer. When it's answered, confirm {id} (op confirm) if it still stands, or \
                     withdraw it (op withdraw); the person doesn't see it until then."
                )
            }
            None => String::new(),
        };
        self.pending.lock().unwrap().insert(id, p);
        note
    }

    /// Held-back writes of `agent` waiting behind request `req`.
    fn held_behind(&self, agent: &str, req: i64) -> Vec<i64> {
        let why = format!("behind your open request {req}");
        self.pending
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.agent == agent && p.recheck.as_deref() == Some(why.as_str()))
            .map(|(i, _)| *i)
            .collect()
    }

    pub fn pending(&self) -> Vec<(i64, PendingAction)> {
        self.pending
            .lock()
            .unwrap()
            .iter()
            .map(|(id, p)| (*id, p.clone()))
            .collect()
    }

    /// Run a decided action: the call, its result, and word to the agent that asked.
    fn settle(
        &self,
        rec: &Recorder,
        id: i64,
        p: &PendingAction,
        approved: bool,
        by: &str,
        reason: &str,
    ) {
        let outcome = if p.service == "you" && p.tool == "access" {
            // Access: the note names the registered connection to grant (to everyone).
            let name = reason.split_whitespace().next().unwrap_or_default();
            match (approved, name.is_empty()) {
                (true, true) => format!(
                    "[Your access request {id} was approved by {by} without naming a connection; \
                     nothing was granted. The person grants one with `commonkernel tools grant`.]"
                ),
                (true, false) => match self.grant(rec, name, "all", by) {
                    Ok(()) => format!(
                        "[Your access request {id} was approved by {by}: you now hold {name} \
                         (`service list` shows its tools).]"
                    ),
                    Err(e) => format!(
                        "[Your access request {id} was approved by {by} with {name:?}, but it couldn't \
                         be granted: {e:#}. Ask again, or the person registers it first.]"
                    ),
                },
                (false, _) => format!(
                    "[Your access request {id} was declined by {by}{}]",
                    if reason.is_empty() {
                        String::new()
                    } else {
                        format!(": {reason}")
                    }
                ),
            }
        } else if p.service == "you" && p.tool == "ask" {
            // A question: the note is the answer; a rejection declines it.
            match (approved, reason.is_empty()) {
                (true, false) => format!("[Your question {id} was answered by {by}: {reason}]"),
                (true, true) => {
                    format!("[Your question {id} was acknowledged by {by} without an answer]")
                }
                (false, _) => format!(
                    "[Your question {id} was declined by {by}{}]",
                    if reason.is_empty() {
                        String::new()
                    } else {
                        format!(": {reason}")
                    }
                ),
            }
        } else if approved {
            match self.service(&p.service) {
                Some(s) => {
                    let r = match p.calls.is_empty() {
                        true => run_action(&s, p),
                        false => run_batch(rec, &s, p, id),
                    };
                    record_result(rec, &s, &p.tool, Some(id), &r, id);
                    match r {
                        Ok(v) => format!(
                            "[Your action {id} ({} {}) was approved by {by} and ran. Result:]\n{}",
                            p.service,
                            p.tool,
                            result_text(&v)
                        ),
                        Err(e) => format!(
                            "[Your action {id} ({} {}) was approved by {by} but failed: {e}]",
                            p.service, p.tool
                        ),
                    }
                }
                None => format!("[Your action {id} was approved, but its service is gone]"),
            }
        } else if by == p.agent {
            format!(
                "[You withdrew action {id} ({} {}): {reason}]",
                p.service, p.tool
            )
        } else {
            format!(
                "[Your action {id} ({} {}) was rejected by {by}{}]",
                p.service,
                p.tool,
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(": {reason}")
                }
            )
        };
        // Writes the agent staged while this request was open go back to it now: the answer
        // may change them, so each is confirmed or withdrawn before the person sees it.
        let mut outcome = outcome;
        if p.service == "you" {
            let back = self.held_behind(&p.agent, id);
            if !back.is_empty() {
                outcome.push_str(&format!(
                    "\n[Held back behind it: action{} {}. Re-check each against this answer: \
                     `service confirm {{action}}` if it still stands, `service withdraw {{action, \
                     reason}}` if not. The person doesn't see them until you confirm.]",
                    if back.len() == 1 { "" } else { "s" },
                    back.iter()
                        .map(|i| i.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        self.tell(rec, &p.agent, id, &outcome);
        // The coordinator hears of its spawns' decisions too (one line), to steer the rest.
        if let Some(c) = self.coordinator.get()
            && *c != p.agent
        {
            let line = format!(
                "[Action {id} by {} ({} {}) was {} by {by}{}]",
                p.agent,
                p.service,
                p.tool,
                if approved { "approved" } else { "rejected" },
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(": {reason}")
                }
            );
            self.tell(rec, c, id, &line);
        }
    }

    /// Put a note in the agent's conversation (and wake it if it has finished). Without
    /// messages in the run, the agent learns the outcome by asking (`op actions`).
    fn tell(&self, rec: &Recorder, agent: &str, caused_by: i64, text: &str) {
        let Some(mb) = self.messages.get() else {
            return;
        };
        let e = Event::MessageSent {
            to: agent.into(),
            recipients: vec![agent.into()],
            reply_to: None,
        };
        let Ok(id) = rec.record("you", e, text.as_bytes(), Some(caused_by)) else {
            return;
        };
        mb.post(
            std::slice::from_ref(&agent.to_string()),
            crate::message::Pending {
                id,
                from: "you".into(),
                text: text.into(),
                reply_to: None,
            },
        );
        if let Some(deferred) = self.deferred_wakes.lock().unwrap().as_mut() {
            deferred.insert(agent.to_string(), (id, caused_by));
            return;
        }
        self.wake_if_finished(agent, id, caused_by);
    }

    /// Wake `agent` to read what was posted, if it has finished.
    fn wake_if_finished(&self, agent: &str, message: i64, caused_by: i64) {
        let Some(mb) = self.messages.get() else {
            return;
        };
        if !mb.is_running(agent)
            && mb.revive(agent)
            && let Some(w) = self.waker.get()
            && let Err(why) = w.wake(agent, "you", message, caused_by)
        {
            mb.end(agent);
            eprintln!("{agent} couldn't be woken for action {caused_by}: {why}");
        }
    }

    /// Decide a pending action here (auto, the swarm, or a person's decision read from the
    /// log). Records `action.decision` unless `recorded` says the log already has it.
    pub fn decide(
        &self,
        rec: &Recorder,
        id: i64,
        approved: bool,
        by: &str,
        reason: &str,
        recorded: bool,
    ) {
        let Some(p) = self.pending.lock().unwrap().remove(&id) else {
            return;
        };
        if !recorded {
            let e = Event::ActionDecision {
                action: id,
                approved,
                by: by.into(),
                reason: reason.into(),
            };
            let _ = rec.record(by, e, reason.as_bytes(), Some(id));
        }
        self.settle(rec, id, &p, approved, by, reason);
    }

    /// Apply decisions a person recorded from another process (`commonkernel actions`), seen
    /// in the log since `after`. Returns the latest event id seen.
    pub fn apply_decisions(&self, rec: &Recorder, after: i64) -> i64 {
        let run = rec.run_id.clone();
        let decisions = rec.with_log(|l| {
            l.recent_by(&run, "you", &["action.decision"], 200)
                .unwrap_or_default()
        });
        let mut latest = after;
        // Deliver every outcome first, then wake each agent once.
        *self.deferred_wakes.lock().unwrap() = Some(Default::default());
        for r in decisions.into_iter().rev() {
            if r.id <= after {
                continue;
            }
            latest = latest.max(r.id);
            if let Event::ActionDecision {
                action,
                approved,
                by,
                reason,
            } = &r.event
            {
                self.decide(rec, *action, *approved, by, reason, true);
            }
        }
        let to_wake = self
            .deferred_wakes
            .lock()
            .unwrap()
            .take()
            .unwrap_or_default();
        for (agent, (message, caused_by)) in to_wake {
            self.wake_if_finished(&agent, message, caused_by);
        }
        latest
    }
}

/// Run a pending action: a tool call on an MCP server, or a raw request on an API (its
/// result shaped like a tool result).
fn run_action(s: &Service, p: &PendingAction) -> std::result::Result<Value, String> {
    if !s.api {
        return s.call(&p.tool, &p.args);
    }
    let body = p.args["body"]
        .as_str()
        .unwrap_or_default()
        .as_bytes()
        .to_vec();
    let (status, reply) = s.request(
        p.args["method"].as_str().unwrap_or("GET"),
        p.args["path"].as_str().unwrap_or("/"),
        p.args["content_type"]
            .as_str()
            .unwrap_or("application/json"),
        &body,
    )?;
    Ok(rest_result(status, &reply))
}

/// Run one call of a batch: a raw request, or an MCP tool call.
fn run_one(s: &Service, call: &Value) -> std::result::Result<Value, String> {
    if let Some(tool) = call["tool"].as_str() {
        return s.call(tool, &call["args"]);
    }
    let body = call["body"]
        .as_str()
        .unwrap_or_default()
        .as_bytes()
        .to_vec();
    let (status, reply) = s.request(
        call["method"].as_str().unwrap_or("POST"),
        call["path"].as_str().unwrap_or("/"),
        call["content_type"].as_str().unwrap_or("application/json"),
        &body,
    )?;
    Ok(rest_result(status, &reply))
}

/// Run an approved batch in order, recording each call's result against the batch (`action`
/// = the batch's id, `tool` = `<batch tool> [i/n]`), stopping at the first failure. The
/// summary is the batch's own result.
fn run_batch(
    rec: &Recorder,
    s: &Service,
    p: &PendingAction,
    id: i64,
) -> std::result::Result<Value, String> {
    let n = p.calls.len();
    let mut done = 0;
    for (i, call) in p.calls.iter().enumerate() {
        let r = run_one(s, call);
        let label = format!("{} [{}/{n}]", call_label(call), i + 1);
        record_result(rec, s, &label, Some(id), &r, id);
        match r {
            Ok(v) if v["isError"] != true => done += 1,
            Ok(v) => {
                return Err(format!(
                    "stopped at call {}/{n} ({}): {}; {done} ran before it",
                    i + 1,
                    call_label(call),
                    result_text(&v)
                ));
            }
            Err(e) => {
                return Err(format!(
                    "stopped at call {}/{n} ({}): {e}; {done} ran before it",
                    i + 1,
                    call_label(call)
                ));
            }
        }
    }
    Ok(
        json!({"isError": false, "content": [{"type": "text", "text": format!("{done}/{n} calls ran")}]}),
    )
}

/// A raw reply as a tool result: the status, and the body as text (cut at 40,000 characters).
pub fn rest_result(status: u16, body: &[u8]) -> Value {
    let text: String = String::from_utf8_lossy(body).chars().take(40_000).collect();
    json!({
        "status": status,
        "isError": status >= 400,
        "content": [{"type": "text", "text": format!("HTTP {status}\n{text}")}]
    })
}

fn record_result(
    rec: &Recorder,
    s: &Service,
    tool: &str,
    action: Option<i64>,
    r: &std::result::Result<Value, String>,
    caused_by: i64,
) {
    let (ok, raw) = match r {
        Ok(v) => (v["isError"] != true, v.to_string()),
        Err(e) => (false, e.clone()),
    };
    let e = Event::ServiceResult {
        service: s.name.clone(),
        tool: tool.into(),
        action,
        ok,
    };
    let _ = rec.record("proxy", e, raw.as_bytes(), Some(caused_by));
}

/// One service operation for `agent`: `list` (services and their tools), `call` (`service`,
/// `tool`, `args`), `actions` (writes waiting in this run), `review` (`action`, `endorse`,
/// `reason`).
/// `allowed`: the services this agent holds (the orchestrator hands a child a subset of the
/// run's).
pub fn op(
    rec: &Recorder,
    agent: &str,
    gw: &Gateway,
    allowed: &[String],
    op: &str,
    args: &Value,
    caused_by: i64,
) -> Value {
    let s = |k: &str| args[k].as_str().unwrap_or_default().to_string();
    let allowed = gw.allowed(agent, allowed);
    let all: Vec<Arc<Service>> = gw.services.lock().unwrap().clone();
    let mine: Vec<&Arc<Service>> = all.iter().filter(|s| allowed.contains(&s.name)).collect();
    match op {
        "list" => {
            let mut out = String::new();
            if mine.is_empty() {
                out.push_str("you hold no services (your parent gave you none)\n");
            }
            for svc in mine {
                if svc.api {
                    out.push_str(&format!(
                        "## {} (raw API at {}{}): op http with method, path (under that base), \
                         body. GET runs at once; other methods wait for approval. From a shell: \
                         curl $CK_PROXY/api/{}/<path>\n",
                        svc.name,
                        svc.upstream.base(),
                        svc.path,
                        svc.name
                    ));
                    continue;
                }
                match svc.tools() {
                    Ok(tools) => {
                        let e = Event::ServiceList {
                            service: svc.name.clone(),
                            tools: tools.len() as u32,
                        };
                        let _ = rec.record(
                            agent,
                            e,
                            serde_json::to_string(&tools).unwrap_or_default().as_bytes(),
                            Some(caused_by),
                        );
                        out.push_str(&format!("## {} ({} tools)\n", svc.name, tools.len()));
                        for t in &tools {
                            let kind = if svc.is_write(&t.name) {
                                "write, needs approval"
                            } else {
                                "read"
                            };
                            out.push_str(&format!(
                                "- {} [{kind}]: {}\n  input: {}\n",
                                t.name,
                                clip(&t.description, 200),
                                t.input_schema
                            ));
                        }
                    }
                    Err(e) => out.push_str(&format!(
                        "## {}: couldn't list its tools: {e:#}\n",
                        svc.name
                    )),
                }
            }
            json!({"ok": true, "reply": out})
        }
        "call" => {
            let (service, tool) = (s("service"), s("tool"));
            let Some(svc) = mine.iter().find(|s| s.name == service).copied() else {
                return json!({"ok": false, "error": format!(
                    "you don't hold service {service:?} (yours: {})",
                    allowed.join(", ")
                )});
            };
            if tool.is_empty() {
                return json!({"ok": false, "error": "call needs tool (and args)"});
            }
            let _ = svc.tools(); // so is_write can use the server's hints
            let call_args = args.get("args").cloned().unwrap_or(json!({}));
            let reason = s("reason");
            let write = svc.is_write(&tool);
            let held = write && gw.approval != Approval::Auto;
            if write && reason.trim().is_empty() {
                return json!({"ok": false, "error": "a write needs a reason: what it changes, why today, what you read"});
            }
            let e = Event::ServiceCall {
                service: service.clone(),
                tool: tool.clone(),
                held,
                approved_by: (write && !held).then(|| "auto".to_string()),
            };
            let raw = match reason.is_empty() {
                true => call_args.to_string(),
                false => format!("{}\nreason: {reason}{}", call_args, case_line(args)),
            };
            let id = match rec.record(agent, e, raw.as_bytes(), Some(caused_by)) {
                Ok(id) => id,
                Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
            };
            if held {
                let held_back = gw.hold(
                    rec,
                    id,
                    PendingAction {
                        agent: agent.into(),
                        service: service.clone(),
                        tool: tool.clone(),
                        args: call_args,
                        reason,
                        reviews: vec![],
                        carried_from: None,
                        case: args.get("case").cloned().unwrap_or(Value::Null),
                        calls: vec![],
                        recheck: None,
                    },
                );
                let who = match gw.approval {
                    Approval::You => "a person".to_string(),
                    Approval::Swarm(n) => format!(
                        "{n} other agent{} (op review)",
                        if n == 1 { "" } else { "s" }
                    ),
                    Approval::Auto => unreachable!(),
                };
                return json!({"ok": true, "reply": format!(
                    "held as action {id}: {service} {tool} is a write and waits for approval by {who}. \
                     Carry on with other work; the outcome reaches you as a message.{held_back}"
                )});
            }
            let r = svc.call(&tool, &call_args);
            record_result(rec, svc, &tool, None, &r, id);
            match r {
                Ok(v) => {
                    json!({"ok": v["isError"] != true, "reply": result_text(&v), "error": result_text(&v)})
                }
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        // A batch: many writes to one service staged as a single action (one reason, one
        // case, one decision). Each call is `{method, path, body}` or `{tool, args}`.
        "batch" => {
            let service = s("service");
            let Some(svc) = mine.iter().find(|s| s.name == service).copied() else {
                return json!({"ok": false, "error": format!(
                    "you don't hold service {service:?} (yours: {})",
                    allowed.join(", ")
                )});
            };
            let calls: Vec<Value> = args["calls"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|mut c| {
                    // Paths get their leading slash, like `http`.
                    if let Some(p) = c["path"].as_str()
                        && !p.starts_with('/')
                    {
                        c["path"] = json!(format!("/{p}"));
                    }
                    c
                })
                .collect();
            if calls.is_empty() || calls.len() > 1000 {
                return json!({"ok": false, "error": "batch needs calls (1 to 1000), each {method, path, body} or {tool, args}"});
            }
            let reason = s("reason");
            if reason.trim().is_empty() {
                return json!({"ok": false, "error": "a batch needs a reason: what it changes, why today, what you read"});
            }
            let tool = batch_tool(&calls);
            let e = Event::ServiceCall {
                service: service.clone(),
                tool: tool.clone(),
                held: true,
                approved_by: None,
            };
            let raw = format!(
                "{tool}\nreason: {reason}{}\ncalls: {}",
                case_line(args),
                Value::Array(calls.clone())
            );
            let id = match rec.record(agent, e, raw.as_bytes(), Some(caused_by)) {
                Ok(id) => id,
                Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
            };
            let held_back = gw.hold(
                rec,
                id,
                PendingAction {
                    agent: agent.into(),
                    service: service.clone(),
                    tool: tool.clone(),
                    args: json!({"calls": calls.clone()}),
                    reason,
                    reviews: vec![],
                    carried_from: None,
                    case: args.get("case").cloned().unwrap_or(Value::Null),
                    calls,
                    recheck: None,
                },
            );
            let _ = svc;
            json!({"ok": true, "held": true, "action": id, "reply": format!(
                "{tool} held as action {id}, one decision for all of it; carry on, the outcome arrives as a message.{held_back}"
            )})
        }
        "http" => {
            let service = s("service");
            let Some(svc) = mine.iter().find(|s| s.name == service).copied() else {
                return json!({"ok": false, "error": format!(
                    "you don't hold service {service:?} (yours: {})",
                    allowed.join(", ")
                )});
            };
            if !svc.api {
                return json!({"ok": false, "error": format!("{service} is an MCP server: use op call with a tool name")});
            }
            let method = args["method"]
                .as_str()
                .unwrap_or("GET")
                .to_ascii_uppercase();
            // A path without its leading slash (`conversations.replies?…`) is the same
            // request; without this it matched no `--reads` entry and a read was held
            // (2026-10-27).
            let path = match s("path") {
                p if p.starts_with('/') => p,
                p => format!("/{p}"),
            };
            let body = s("body");
            let content_type = args["content_type"]
                .as_str()
                .unwrap_or("application/json")
                .to_string();
            if path.is_empty() {
                return json!({"ok": false, "error": "http needs path (and method, body)"});
            }
            let reason = args["reason"]
                .as_str()
                .map(str::trim)
                .unwrap_or_default()
                .to_string();
            let write = svc.is_write_request(&method, &path, body.as_bytes());
            let held = write && gw.approval != Approval::Auto;
            if write && reason.is_empty() {
                return json!({"ok": false, "error": "a write needs a reason (X-Reason header from curl, or reason in the http op): what it changes, why today, what you read"});
            }
            let tool = format!("{method} {}", path.split('?').next().unwrap_or(&path));
            let call_args =
                json!({"method": method, "path": path, "body": body, "content_type": content_type});
            let e = Event::ServiceCall {
                service: service.clone(),
                tool: tool.clone(),
                held,
                approved_by: (write && !held).then(|| "auto".to_string()),
            };
            let raw = match reason.is_empty() {
                true => format!("{method} {path}\n{body}"),
                false => format!(
                    "{method} {path}\nreason: {reason}{}\n{body}",
                    case_line(args)
                ),
            };
            let id = match rec.record(agent, e, raw.as_bytes(), Some(caused_by)) {
                Ok(id) => id,
                Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
            };
            if held {
                let held_back = gw.hold(
                    rec,
                    id,
                    PendingAction {
                        agent: agent.into(),
                        service: service.clone(),
                        tool: tool.clone(),
                        args: call_args,
                        reason,
                        reviews: vec![],
                        carried_from: None,
                        case: args.get("case").cloned().unwrap_or(Value::Null),
                        calls: vec![],
                        recheck: None,
                    },
                );
                return json!({"ok": true, "held": true, "action": id, "reply": format!(
                    "held as action {id}: {tool} on {service} is a write and waits for approval. \
                     Carry on with other work; the outcome reaches you as a message.{held_back}"
                )});
            }
            let r = svc
                .request(&method, &path, &content_type, body.as_bytes())
                .map(|(st, b)| rest_result(st, &b));
            record_result(rec, svc, &tool, None, &r, id);
            match r {
                Ok(v) => {
                    json!({"ok": v["isError"] != true, "status": v["status"], "reply": result_text(&v), "error": result_text(&v)})
                }
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "actions" => {
            let pending = gw.pending();
            if pending.is_empty() {
                return json!({"ok": true, "reply": "no actions waiting"});
            }
            let lines: Vec<String> = pending
                .iter()
                .map(|(id, p)| {
                    // A carried question asked before questions carried context: the person
                    // can't act on it as it is; the agent that holds it now is told exactly
                    // what to do (the recording of 2026-10-26 shows a coordinator finishing
                    // with seven of these in the person's pane).
                    let bare = p.carried_from.is_some()
                        && p.tool == "ask"
                        && p.args["context"].as_str().unwrap_or_default().is_empty();
                    format!(
                        "action {id} by {}{}: {} {} {}\n  reason: {}\n  reviews: {}{}",
                        p.agent,
                        match &p.carried_from {
                            Some(r) => format!(" (left waiting by {r}; yours now)"),
                            None => String::new(),
                        },
                        p.service,
                        p.tool,
                        clip(&p.args.to_string(), 300),
                        p.reason,
                        if p.reviews.is_empty() {
                            "none yet".to_string()
                        } else {
                            p.reviews
                                .iter()
                                .map(|(a, ok, why)| {
                                    format!(
                                        "{a} {}: {why}",
                                        if *ok { "endorses" } else { "objects" }
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("; ")
                        },
                        if bare {
                            format!(
                                "\n  NO CONTEXT: the person can't act on this as it stands. Re-ask it \
                                 with ask {{question, options, context, keys, replaces: {id}}}; that \
                                 withdraws this one."
                            )
                        } else if let Some(why) = &p.recheck {
                            format!(
                                "\n  RE-CHECK ({why}): not shown to the person until you confirm it \
                                 (op confirm, action {id}) or withdraw it (op withdraw, action {id}, \
                                 reason)."
                            )
                        } else if p.service != "you" && p.case.is_null() {
                            "\n  no case made (evidence, scope, checks, risks, rollback, open)".into()
                        } else {
                            String::new()
                        }
                    )
                })
                .collect();
            json!({"ok": true, "reply": lines.join("\n")})
        }
        "review" => {
            let Some(id) = args["action"].as_i64() else {
                return json!({"ok": false, "error": "review needs action (its number), endorse (true/false) and reason"});
            };
            let endorse = args["endorse"].as_bool().unwrap_or(false);
            let reason = s("reason");
            let (proposer, endorsements) = {
                let mut pending = gw.pending.lock().unwrap();
                let Some(p) = pending.get_mut(&id) else {
                    return json!({"ok": false, "error": format!("no action {id} waiting")});
                };
                if p.agent == agent {
                    return json!({"ok": false, "error": "you can't review your own action"});
                }
                p.reviews.retain(|(a, _, _)| a != agent);
                p.reviews.push((agent.into(), endorse, reason.clone()));
                (
                    p.agent.clone(),
                    p.reviews.iter().filter(|(_, ok, _)| *ok).count() as u32,
                )
            };
            let e = Event::ActionReview {
                action: id,
                endorse,
            };
            let _ = rec.record(agent, e, reason.as_bytes(), Some(caused_by));
            let _ = proposer;
            match gw.approval {
                Approval::Swarm(_) if !endorse => {
                    gw.decide(
                        rec,
                        id,
                        false,
                        "swarm",
                        &format!("{agent} objected: {reason}"),
                        false,
                    );
                    json!({"ok": true, "reply": format!("action {id} rejected on your objection")})
                }
                Approval::Swarm(n) if endorsements >= n => {
                    gw.decide(rec, id, true, "swarm", &format!("{n} endorsements"), false);
                    json!({"ok": true, "reply": format!("action {id} approved by the swarm and run")})
                }
                Approval::Swarm(n) => json!({"ok": true, "reply": format!(
                    "recorded; action {id} has {endorsements} of {n} endorsements"
                )}),
                _ => json!({"ok": true, "reply": format!(
                    "recorded; action {id} still waits for a person, who sees your review"
                )}),
            }
        }
        "update" => {
            // The agent changes a waiting write of its own in place (new body or args, reason,
            // case), usually after the person asked about it; id, thread and decision stay one.
            let Some(id) = args["action"].as_i64() else {
                return json!({"ok": false, "error": "update needs action (its number) and what changes: body (a raw API) or args (MCP), reason, case"});
            };
            let mut pending = gw.pending.lock().unwrap();
            let Some(p) = pending.get_mut(&id) else {
                return json!({"ok": false, "error": format!("no action {id} waiting")});
            };
            if p.agent != agent || p.service == "you" {
                return json!({"ok": false, "error": format!("action {id} isn't a write of yours")});
            }
            if !p.calls.is_empty() {
                return json!({"ok": false, "error": "a batch can't be updated in place: withdraw it and stage it again"});
            }
            let reason = match args["reason"].as_str().map(str::trim) {
                Some(r) if !r.is_empty() => r.to_string(),
                _ => p.reason.clone(),
            };
            let case = args.get("case").cloned().unwrap_or_else(|| p.case.clone());
            let case_args = json!({"case": case});
            let raw = if let Some(method) = p.args["method"].as_str().map(String::from) {
                let path = p.args["path"].as_str().unwrap_or("/").to_string();
                let body = match args["body"].as_str() {
                    Some(b) => b.to_string(),
                    None => p.args["body"].as_str().unwrap_or_default().to_string(),
                };
                p.args["body"] = json!(body);
                format!(
                    "{method} {path}\nreason: {reason}{}\n{body}",
                    case_line(&case_args)
                )
            } else {
                if let Some(a) = args.get("args") {
                    p.args = a.clone();
                }
                format!("{}\nreason: {reason}{}", p.args, case_line(&case_args))
            };
            p.reason = reason;
            p.case = case;
            drop(pending);
            match rec.record(
                agent,
                Event::ActionUpdated { action: id },
                raw.as_bytes(),
                Some(caused_by),
            ) {
                Ok(_) => json!({"ok": true, "reply": format!(
                    "action {id} updated in place; the person sees the new version on the same page"
                )}),
                Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
            }
        }
        "withdraw" => {
            // The agent retracts its own held write, with a reason (recorded as its decision).
            let Some(id) = args["action"].as_i64() else {
                return json!({"ok": false, "error": "withdraw needs action (its number) and reason"});
            };
            let reason = s("reason");
            if reason.trim().is_empty() {
                return json!({"ok": false, "error": "withdraw needs a reason: why the write no longer stands"});
            }
            let mine = gw
                .pending
                .lock()
                .unwrap()
                .get(&id)
                .map(|p| p.agent == agent);
            match mine {
                None => json!({"ok": false, "error": format!("no action {id} waiting")}),
                Some(false) => {
                    json!({"ok": false, "error": format!("action {id} isn't yours to withdraw")})
                }
                Some(true) => {
                    gw.decide(rec, id, false, agent, &reason, false);
                    json!({"ok": true, "reply": format!("action {id} withdrawn; it won't run")})
                }
            }
        }
        "confirm" => {
            // The agent re-checked a held-back write and stands by it: now the person's.
            let Some(id) = args["action"].as_i64() else {
                return json!({"ok": false, "error": "confirm needs action (its number)"});
            };
            let state = {
                let mut pending = gw.pending.lock().unwrap();
                match pending.get_mut(&id) {
                    None => Err(format!("no action {id} waiting")),
                    Some(p) if p.agent != agent => {
                        Err(format!("action {id} isn't yours to confirm"))
                    }
                    Some(p) if p.recheck.is_none() => {
                        Err(format!("action {id} already waits for the person"))
                    }
                    Some(p) => {
                        p.recheck = None;
                        Ok(())
                    }
                }
            };
            match state {
                Err(e) => json!({"ok": false, "error": e}),
                Ok(()) => {
                    let _ = rec.record(
                        agent,
                        Event::ActionConfirmed { action: id },
                        b"",
                        Some(caused_by),
                    );
                    json!({"ok": true, "reply": format!(
                        "action {id} confirmed; it now waits for the person"
                    )})
                }
            }
        }
        other => {
            json!({"ok": false, "error": format!("unknown service op {other:?} (list, call, http, batch, actions, review, update, confirm, withdraw)")})
        }
    }
}

fn clip(s: &str, n: usize) -> String {
    let s = s.replace('\n', " ");
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s,
    }
}

// ── A person's side (another process) ──────────────────────────────────────────────────────

/// A write still waiting, from the log: (run, action id, agent, service, tool, args, reviews).
#[derive(Debug, Clone)]
pub struct Waiting {
    pub run_id: String,
    pub id: i64,
    pub agent: String,
    pub service: String,
    pub tool: String,
    pub args: String,
    pub reviews: Vec<String>,
    /// Your questions about it and the agent's replies, "you: …" / "<agent>: …".
    pub thread: Vec<String>,
    pub run_ended: bool,
    /// The latest run that took it over (`action.carried`), if any: decisions are recorded
    /// there, so that run's watcher and cockpit see them.
    pub carried_by: Option<String>,
    /// Not the person's yet: why its agent must re-check it first (`action.recheck` with no
    /// `action.confirmed` after it). `commonkernel actions` lists these apart.
    pub recheck: Option<String>,
}

impl Waiting {
    /// Where a decision on it is recorded: the run holding it now.
    pub fn holder(&self) -> &str {
        self.carried_by.as_deref().unwrap_or(&self.run_id)
    }
}

/// Whether the process running `run_id` is still alive: its pid file (`runs/<id>.pid`,
/// written by `run::run`) names a live process. None for runs that wrote none (older runs,
/// a remote log). A run whose window was closed (2026-10-26, ~19:30) left no `run.end`, so
/// the log alone can't tell; this can.
pub fn run_process_alive(run_id: &str) -> Option<bool> {
    let pid: i32 = std::fs::read_to_string(
        crate::home::dir()
            .join("runs")
            .join(format!("{run_id}.pid")),
    )
    .ok()?
    .trim()
    .parse()
    .ok()?;
    // SAFETY: signal 0 checks for existence only; nothing is sent.
    Some(unsafe { libc::kill(pid, 0) } == 0)
}

/// Decisions a person made (`action.decision` by `you`) that no process carried out: an
/// approved write with no `service.result`, an answer or decline never delivered (no
/// `message.sent` by `you` caused by it). This happens when the run's process is gone
/// before the decision (a closed window). The next run of the swarm finishes them
/// (`Gateway::finish`). (the call as `Waiting`, approved, the note).
pub fn unfinished(log: &dyn crate::log::LogReader) -> Result<Vec<(Waiting, bool, String)>> {
    let events = log.events_of_kinds(&[
        "service.call",
        "action.decision",
        "service.result",
        "message.sent",
        "action.carried",
        "action.updated",
        "run.end",
    ])?;
    let updated: std::collections::HashMap<i64, String> = events
        .iter()
        .filter_map(|r| match &r.event {
            Event::ActionUpdated { action } => {
                Some((*action, String::from_utf8_lossy(&r.raw).into_owned()))
            }
            _ => None,
        })
        .collect();
    let settled: std::collections::HashSet<i64> = events
        .iter()
        .filter_map(|r| match &r.event {
            Event::ServiceResult {
                action: Some(a), ..
            } => Some(*a),
            Event::MessageSent { .. } if r.actor == "you" => r.caused_by,
            _ => None,
        })
        .collect();
    let mut carried_by: std::collections::HashMap<i64, String> = Default::default();
    for r in &events {
        if let Event::ActionCarried { action, .. } = &r.event {
            carried_by.insert(*action, r.run_id.clone());
        }
    }
    let mut out = vec![];
    for d in &events {
        let Event::ActionDecision {
            action,
            approved,
            by,
            reason,
        } = &d.event
        else {
            continue;
        };
        if by != "you" || settled.contains(action) {
            continue;
        }
        let Some(call) = events.iter().find(|r| r.id == *action) else {
            continue;
        };
        let Event::ServiceCall { service, tool, .. } = &call.event else {
            continue;
        };
        out.push((
            Waiting {
                run_id: call.run_id.clone(),
                id: call.id,
                agent: call.actor.clone(),
                service: service.clone(),
                tool: tool.clone(),
                args: updated
                    .get(action)
                    .cloned()
                    .unwrap_or_else(|| String::from_utf8_lossy(&call.raw).into_owned()),
                reviews: vec![],
                thread: vec![],
                run_ended: true,
                carried_by: carried_by.get(action).cloned(),
                recheck: None,
            },
            *approved,
            reason.clone(),
        ));
    }
    Ok(out)
}

/// Every held write in the log with no decision yet (optionally one run's, counting the runs
/// that took it over).
pub fn waiting(log: &dyn crate::log::LogReader, run: Option<&str>) -> Result<Vec<Waiting>> {
    let events = log.events_of_kinds(&[
        "service.call",
        "action.review",
        "action.carried",
        "action.recheck",
        "action.confirmed",
        "action.updated",
        "action.decision",
        "message.sent",
        "run.end",
    ])?;
    // The latest run that carried each action, whether its agent still has to re-check it
    // (the latest of recheck / confirmed wins), and its latest form if it was updated.
    let mut carried_by: std::collections::HashMap<i64, String> = Default::default();
    let mut recheck: std::collections::HashMap<i64, Option<String>> = Default::default();
    let mut updated: std::collections::HashMap<i64, String> = Default::default();
    for r in &events {
        match &r.event {
            Event::ActionCarried { action, .. } => {
                carried_by.insert(*action, r.run_id.clone());
            }
            Event::ActionUpdated { action } => {
                updated.insert(*action, String::from_utf8_lossy(&r.raw).into_owned());
            }
            Event::ActionRecheck { action, why } => {
                recheck.insert(*action, Some(why.clone()));
            }
            Event::ActionConfirmed { action } => {
                recheck.insert(*action, None);
            }
            _ => {}
        }
    }
    let decided: std::collections::HashSet<i64> = events
        .iter()
        .filter_map(|r| match &r.event {
            Event::ActionDecision { action, .. } => Some(*action),
            _ => None,
        })
        .collect();
    let ended: std::collections::HashSet<&str> = events
        .iter()
        .filter(|r| matches!(r.event, Event::RunEnd { .. }))
        .map(|r| r.run_id.as_str())
        .collect();
    let mut out: Vec<Waiting> = events
        .iter()
        .filter_map(|r| match &r.event {
            Event::ServiceCall {
                service,
                tool,
                held: true,
                ..
            } if !decided.contains(&r.id)
                && run.is_none_or(|w| {
                    w == r.run_id || carried_by.get(&r.id).is_some_and(|c| c == w)
                }) =>
            {
                let holder = carried_by.get(&r.id).cloned();
                Some(Waiting {
                    run_id: r.run_id.clone(),
                    id: r.id,
                    agent: r.actor.clone(),
                    service: service.clone(),
                    tool: tool.clone(),
                    args: updated
                        .get(&r.id)
                        .cloned()
                        .unwrap_or_else(|| String::from_utf8_lossy(&r.raw).into_owned()),
                    reviews: vec![],
                    thread: vec![],
                    run_ended: {
                        let h = holder.as_deref().unwrap_or(&r.run_id);
                        ended.contains(h) || run_process_alive(h) == Some(false)
                    },
                    carried_by: holder,
                    recheck: recheck.get(&r.id).cloned().flatten(),
                })
            }
            _ => None,
        })
        .collect();
    for w in &mut out {
        let mut asked: Vec<i64> = vec![];
        for r in &events {
            if let Event::MessageSent { to, reply_to, .. } = &r.event {
                let text = String::from_utf8_lossy(&r.raw).into_owned();
                if r.actor == "you" && r.caused_by == Some(w.id) {
                    asked.push(r.id);
                    w.thread.push(format!("you: {text}"));
                } else if to == "you"
                    && (reply_to.is_some_and(|m| asked.contains(&m)) || r.caused_by == Some(w.id))
                {
                    w.thread.push(format!("{}: {text}", r.actor));
                }
            }
        }
    }
    for r in &events {
        if let Event::ActionReview { action, endorse } = &r.event
            && let Some(w) = out.iter_mut().find(|w| w.id == *action)
        {
            w.reviews.push(format!(
                "{} {}: {}",
                r.actor,
                if *endorse { "endorses" } else { "objects" },
                String::from_utf8_lossy(&r.raw)
            ));
        }
    }
    Ok(out)
}

/// Record a person's decision on a held write. The run's process picks it up and runs (or
/// drops) the call; if the run has ended, nothing will.
pub fn decide(db: &Path, id: i64, approved: bool, reason: &str) -> Result<Waiting> {
    use crate::log::{LogReader, NewRecord, SqliteLog};
    let log = SqliteLog::open_existing(db)?;
    let w = waiting(&log, None)?
        .into_iter()
        .find(|w| w.id == id)
        .with_context(|| format!("no action {id} waiting (commonkernel actions)"))?;
    // Recorded in the run holding it now (the one that took it over, if any).
    let holder = w.holder().to_string();
    let first = log
        .events(&holder)?
        .into_iter()
        .next()
        .with_context(|| format!("no run {holder}"))?;
    let now = crate::recorder::now_wall_ns();
    let e = Event::ActionDecision {
        action: id,
        approved,
        by: "you".into(),
        reason: reason.into(),
    };
    log.append(NewRecord {
        ts_ns: (now - (first.wall_ns - first.ts_ns as i64)).max(0) as u64,
        wall_ns: now,
        run_id: &holder,
        actor: "you",
        event: e,
        raw: reason.as_bytes(),
        caused_by: Some(id),
    })?;
    Ok(w)
}

// ── Connections: what's possible, what's held, what's missing ──────────────────────────────

/// The connections report, as lines: every registered service (general or a client's) with
/// its key and roles; the service roles installed packages need that nothing is bound to;
/// and, from the log, which runs granted each service and which agents held it.
pub fn connections(log: &dyn crate::log::LogReader) -> Result<Vec<String>> {
    let r = registry()?;
    let packages = crate::package::installed().unwrap_or_default();
    let mut out = vec![];

    // From the log: per service, the runs that granted it, and the agents that held it there.
    let mut granted: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new(); // service → (run, agents)
    let mut calls: BTreeMap<String, u32> = BTreeMap::new();
    let events = log.events_of_kinds(&["run.config", "agent.spawn", "service.call"])?;
    let mut run_tools: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in &events {
        match &e.event {
            Event::RunConfig(c) if !c.tools.is_empty() => {
                run_tools.insert(e.run_id.clone(), c.tools.clone());
                for t in &c.tools {
                    granted
                        .entry(t.clone())
                        .or_default()
                        .push((e.run_id.clone(), c.agent.clone()));
                }
            }
            Event::AgentSpawn {
                child,
                tools,
                refused: None,
                ..
            } if !tools.is_empty() => {
                for t in tools {
                    if let Some(v) = granted.get_mut(t)
                        && let Some(last) = v.iter_mut().rev().find(|(run, _)| *run == e.run_id)
                    {
                        last.1.push_str(&format!(", {child}"));
                    }
                }
            }
            Event::ServiceCall { service, .. } => *calls.entry(service.clone()).or_default() += 1,
            _ => {}
        }
    }

    out.push("POSSIBLE (registered on this machine)".into());
    if r.tools.is_empty() {
        out.push(
            "  none: commonkernel tools add <name> --url <MCP URL | op://…> --key <ref>".into(),
        );
    }
    let mut by_client: BTreeMap<String, Vec<(&String, &Registered)>> = BTreeMap::new();
    for (name, t) in &r.tools {
        by_client
            .entry(t.client.clone().unwrap_or_else(|| "general".into()))
            .or_default()
            .push((name, t));
    }
    for (client, tools) in &by_client {
        out.push(format!("  {client}"));
        for (name, t) in tools {
            let roles: Vec<&str> = r
                .roles
                .iter()
                .filter(|(_, n)| n.as_str() == name.as_str())
                .map(|(r, _)| r.as_str())
                .collect();
            let last = granted.get(*name).and_then(|v| v.last());
            out.push(format!(
                "    {name:<16} {}{}{}  ·  {}",
                if crate::credentials::is_op(&t.url) {
                    "url in 1Password"
                } else {
                    t.url.as_str()
                },
                t.key
                    .as_deref()
                    .map_or("  (no key)".to_string(), |k| format!("  key {k}")),
                if roles.is_empty() {
                    String::new()
                } else {
                    format!("  @{}", roles.join(" @"))
                },
                match last {
                    Some((run, agents)) => format!(
                        "held by {agents} in {run}; {} calls recorded",
                        calls.get(*name).copied().unwrap_or(0)
                    ),
                    None => "never granted".into(),
                }
            ));
        }
    }

    out.push(String::new());
    out.push("MISSING (needed by installed packages, nothing bound)".into());
    let mut any = false;
    for p in &packages {
        for (role, what) in &p.needs.tools {
            if !r.roles.contains_key(role) {
                any = true;
                out.push(format!(
                    "    @{role:<14} {what}  ·  {}: commonkernel tools bind {role} <name>",
                    p.name
                ));
            }
        }
    }
    if !any {
        out.push("    nothing".into());
    }

    out.push(String::new());
    out.push("GIVEN (runs that granted services, newest first)".into());
    if run_tools.is_empty() {
        out.push("    no run has used a service yet".into());
    }
    for (run, tools) in run_tools.iter().rev().take(10) {
        out.push(format!("    {run}: {}", tools.join(", ")));
    }
    Ok(out)
}

/// Ask a running run to grant a registered connection (`commonkernel tools grant <run> <name>
/// [--agent a]`): recorded as `service.grant` by you; the run's watcher applies it.
pub fn grant_request(db: &Path, run_id: &str, name: &str, to: &str) -> Result<()> {
    use crate::log::{LogReader, NewRecord, SqliteLog};
    let registry = registry()?;
    lookup(&registry, name)?;
    let log = SqliteLog::open_existing(db)?;
    let events = log.events(run_id)?;
    let first = events.first().with_context(|| format!("no run {run_id}"))?;
    anyhow::ensure!(
        !events
            .iter()
            .any(|r| matches!(r.event, Event::RunEnd { .. })),
        "{run_id} has ended; grant it to the next run with --tools"
    );
    anyhow::ensure!(
        run_process_alive(run_id) != Some(false),
        "{run_id}'s process is gone (its window closed?); grant it to the next run with --tools"
    );
    let now = crate::recorder::now_wall_ns();
    log.append(NewRecord {
        ts_ns: (now - (first.wall_ns - first.ts_ns as i64)).max(0) as u64,
        wall_ns: now,
        run_id,
        actor: "you",
        event: Event::ServiceGrant {
            service: name.into(),
            to: to.into(),
        },
        raw: b"",
        caused_by: None,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_settings_parse() {
        assert_eq!(Approval::parse("you").unwrap(), Approval::You);
        assert_eq!(Approval::parse("swarm:2").unwrap(), Approval::Swarm(2));
        assert!(Approval::parse("swarm:0").is_err());
        assert!(Approval::parse("me").is_err());
    }

    #[test]
    fn urls_split_and_replies_parse() {
        assert_eq!(
            split_url("https://agents.example.com/api/mcp/hubspot/a1").unwrap(),
            (
                "https://agents.example.com".into(),
                "/api/mcp/hubspot/a1".into()
            )
        );
        assert_eq!(split_url("http://127.0.0.1:8790").unwrap().1, "/");
        let sse = b"event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"x\":1}}\n\n";
        assert_eq!(parse_reply(sse).unwrap()["result"]["x"], 1);
        assert_eq!(parse_reply(b"{\"a\":1}").unwrap()["a"], 1);
    }

    #[test]
    fn reads_and_writes() {
        let reg = Registered {
            url: "http://127.0.0.1:1".into(),
            api: None,
            auth: None,
            client: None,
            key: None,
            env_file: None,
            reads: vec!["get_contact".into()],
            writes: vec!["suspicious_read".into()],
            strict: false,
            headers: vec![],
        };
        let s = Service::new("crm", &reg, None, None).unwrap();
        *s.catalog.lock().unwrap() = Some(vec![
            ToolInfo {
                name: "list".into(),
                description: String::new(),
                input_schema: json!({}),
                read_only: Some(true),
            },
            ToolInfo {
                name: "suspicious_read".into(),
                description: String::new(),
                input_schema: json!({}),
                read_only: Some(true),
            },
            ToolInfo {
                name: "unknown".into(),
                description: String::new(),
                input_schema: json!({}),
                read_only: None,
            },
        ]);
        assert!(!s.is_write("get_contact"), "registered read");
        assert!(!s.is_write("list"), "server says read-only");
        assert!(
            s.is_write("suspicious_read"),
            "registration overrides the server"
        );
        assert!(s.is_write("unknown"), "unknown means write");
        assert!(s.is_write("update_deal"));
        // Raw requests: strict registrations trust only their reads list; a GraphQL document
        // with a mutation anywhere writes.
        let slack = Registered {
            url: String::new(),
            api: Some("https://slack.com/api".into()),
            auth: None,
            client: None,
            key: None,
            env_file: None,
            reads: vec!["/conversations.list".into()],
            writes: vec![],
            strict: true,
            headers: vec![],
        };
        let s = Service::new("slack", &slack, None, None).unwrap();
        assert!(!s.is_write_request("POST", "/conversations.list", b"{}"));
        assert!(
            s.is_write_request("GET", "/chat.postMessage?channel=C1&text=hi", b""),
            "GET can write on Slack"
        );
        let lin = Registered {
            url: String::new(),
            api: Some("https://api.linear.app".into()),
            auth: None,
            client: None,
            key: None,
            env_file: None,
            reads: vec![],
            writes: vec![],
            strict: false,
            headers: vec![],
        };
        let l = Service::new("linear", &lin, None, None).unwrap();
        assert!(l.is_write_request("POST", "/graphql", br#"{"query":"query A { viewer { id } } mutation B { issueCreate }","operationName":"B"}"#));
        assert!(!l.is_write_request(
            "POST",
            "/graphql",
            br#"{"query":"query { viewer { id } }"}"#
        ));
        // A plain JSON POST is a write (the 2026-10-26 miss); a search endpoint listed as a
        // read, with a pattern, reads.
        let hs = Registered {
            url: String::new(),
            api: Some("https://api.hubapi.com".into()),
            auth: None,
            client: None,
            key: None,
            env_file: None,
            reads: vec!["/crm/v3/objects/*/search".into()],
            writes: vec![],
            strict: false,
            headers: vec![],
        };
        let h = Service::new("hubspot", &hs, None, None).unwrap();
        assert!(
            h.is_write_request(
                "POST",
                "/crm/v3/objects/tasks",
                br#"{"properties":{"hs_task_subject":"x"}}"#
            ),
            "a JSON POST body is a write"
        );
        assert!(
            !h.is_write_request(
                "POST",
                "/crm/v3/objects/tasks/search",
                br#"{"filterGroups":[]}"#
            ),
            "a listed search reads"
        );
        assert!(h.is_write_request("POST", "/crm/v3/objects/tasks/batch/create", b"{}"));
        assert!(h.is_write_request("POST", "/crm/v3/objects/tasks", b"{}"));
        assert!(path_matches(
            "/crm/v3/objects/*/search",
            "/crm/v3/objects/deals/search"
        ));
        assert!(!path_matches(
            "/crm/v3/objects/*/search",
            "/crm/v3/objects/deals"
        ));
        assert!(path_matches("/crm/v3", "/crm/v3/objects"));
        // SQL through a `query` field (Supabase's management API): SELECT reads, the rest writes.
        let sb = Registered {
            url: String::new(),
            api: Some("https://api.supabase.com/v1".into()),
            auth: None,
            client: None,
            key: None,
            env_file: None,
            reads: vec![],
            writes: vec![],
            strict: false,
            headers: vec![],
        };
        let s = Service::new("supabase", &sb, None, None).unwrap();
        let q = |sql: &str| format!("{{\"query\":\"{sql}\"}}");
        assert!(!s.is_write_request(
            "POST",
            "/projects/abc/database/query",
            q("select count(*) from contacts").as_bytes()
        ));
        assert!(!s.is_write_request(
            "POST",
            "/projects/abc/database/query",
            q("WITH x AS (select 1) select * from x").as_bytes()
        ));
        assert!(s.is_write_request(
            "POST",
            "/projects/abc/database/query",
            q("select 1; delete from contacts").as_bytes()
        ));
        assert!(s.is_write_request(
            "POST",
            "/projects/abc/database/query",
            q("update contacts set x = 1").as_bytes()
        ));
        assert!(s.is_write_request(
            "POST",
            "/projects/abc/secrets",
            b"[{\"name\":\"K\",\"value\":\"v\"}]"
        ));
        // The key's header: a value for authorization, or a whole named header (Clay).
        assert_eq!(
            auth_header("Bearer {key}", "k1"),
            "authorization: Bearer k1"
        );
        assert_eq!(auth_header("{key}", "k1"), "authorization: k1");
        assert_eq!(auth_header("clay-api-key: {key}", "k1"), "clay-api-key: k1");
        assert_eq!(auth_header("Bearer a:b", "k1"), "authorization: Bearer a:b");
    }
}
