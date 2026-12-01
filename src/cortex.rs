//! The knowledge base: cortex-local (a local CortexKB, `~/dev/commonkernel/cortex-local`), reached
//! over MCP. Only the kernel talks to it: agents ask the proxy (`/knowledge/…`), and the proxy
//! calls Cortex with the run's project and approval setting, so an agent can neither read
//! another project's documents nor approve its own changes when the swarm says a person reviews.
//!
//! One commonkernel project is one Cortex project (`x-cortex-project`, created on first use).
//! `x-cortex-auto-apply: false` holds every change an agent proposes for review; with `true`
//! Cortex applies changes at once, except to identity, objective and policy documents, which
//! only a person can change (Cortex's override invariant).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::proxy::{Dechunk, parse_head, read_head};

/// Where cortex-local listens (`COMMONKERNEL_CORTEX_URL` moves it).
pub fn url() -> String {
    std::env::var("COMMONKERNEL_CORTEX_URL").unwrap_or_else(|_| "http://127.0.0.1:8790".into())
}

/// One project's knowledge base, as one swarm sees it.
#[derive(Clone, Debug)]
pub struct Cortex {
    /// `http://host:port` (plain HTTP: it runs on this machine).
    pub url: String,
    /// The Cortex project (a commonkernel project's slug).
    pub project: String,
    /// Agents' changes apply at once (`--knowledge-approve auto`).
    pub auto_apply: bool,
}

/// What a tool call returned: Cortex's text, whether it's an error, and the exact bytes sent
/// and received (for the recording).
pub struct Reply {
    /// Cortex's text parts, joined.
    pub text: String,
    /// The parts as returned (`kb_assemble_for_agent`: the brief, then its manifest).
    pub parts: Vec<String>,
    pub is_error: bool,
    pub request: Vec<u8>,
    pub response: Vec<u8>,
}

impl Cortex {
    pub fn new(project: &str, auto_apply: bool) -> Cortex {
        Cortex {
            url: url(),
            project: crate::home::slug(project),
            auto_apply,
        }
    }

    /// Fails with what to do when cortex-local isn't running.
    pub fn check(&self) -> Result<()> {
        let (status, _) = http(&self.url, "GET", "/health", &[], b"")
            .with_context(|| format!("knowledge needs cortex-local at {}", self.url))
            .context("start it: cd ~/dev/commonkernel/cortex-local && docker compose up -d")?;
        if status != 200 {
            bail!("cortex-local at {} answered {status} to /health", self.url);
        }
        Ok(())
    }

    /// Call one Cortex tool (`kb_read`, `kb_assemble_for_agent`, …).
    pub fn call(&self, tool: &str, args: Value) -> Result<Reply> {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": tool, "arguments": args}
        })
        .to_string();
        let auto = if self.auto_apply { "true" } else { "false" };
        let headers = [
            ("content-type", "application/json"),
            ("accept", "application/json, text/event-stream"),
            ("x-cortex-project", self.project.as_str()),
            ("x-cortex-auto-apply", auto),
        ];
        let (status, response) = http(&self.url, "POST", "/mcp", &headers, body.as_bytes())?;
        if status != 200 {
            bail!(
                "cortex {tool}: HTTP {status}: {}",
                String::from_utf8_lossy(&response)
            );
        }
        let v: Value = serde_json::from_slice(&response).context("cortex reply is not JSON")?;
        // A JSON-RPC error (bad arguments) or a tool's own error (`isError`) both come back as
        // an error reply the agent can read.
        let (parts, is_error) = match (&v["error"], &v["result"]) {
            (Value::Null, r) => (
                r["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["text"].as_str().map(String::from))
                    .collect::<Vec<_>>(),
                r["isError"] == true,
            ),
            (e, _) => (
                vec![e["message"].as_str().unwrap_or("error").to_string()],
                true,
            ),
        };
        Ok(Reply {
            text: parts.join("\n"),
            parts,
            is_error,
            request: body.into_bytes(),
            response,
        })
    }
}

/// A plain HTTP/1.1 request to `base` (`http://host:port`). Returns (status, body).
fn http(
    base: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<(u16, Vec<u8>)> {
    let host = base
        .strip_prefix("http://")
        .with_context(|| format!("cortex URL must be http://host:port, not {base}"))?
        .trim_end_matches('/');
    let mut tcp = TcpStream::connect(host).with_context(|| format!("connect {host}"))?;
    tcp.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nhost: {host}\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    tcp.write_all(req.as_bytes())?;
    tcp.write_all(body)?;
    let (head_bytes, mut rest) = read_head(&mut tcp)?;
    let head = parse_head(&head_bytes)?;
    tcp.read_to_end(&mut rest)?;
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
    Ok((status, rest))
}

/// The documents a brief was assembled from, from `kb_assemble_for_agent`'s manifest (its
/// second part): (slug, version, kind).
pub fn manifest(reply: &Reply) -> Vec<(String, i64, String)> {
    let v: Value = reply
        .parts
        .get(1)
        .and_then(|m| serde_json::from_str(m).ok())
        .unwrap_or_default();
    v["manifest"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            (
                d["slug"].as_str().unwrap_or_default().to_string(),
                d["version"].as_i64().unwrap_or(0),
                d["doc_type"].as_str().unwrap_or("knowledge").to_string(),
            )
        })
        .collect()
}
