//! ck-agent: the reference agent for commonkernel M2.
//!
//! A `while` loop and its tools, nothing else: send the conversation to the model, run any
//! tool calls it asks for, append the results, repeat until it stops asking (or
//! `CK_MAX_TURNS`). Tools: `file`, and `search` when the run allows web search. No retries, no
//! context management, no policies; those get added only if a recorded run shows the need.
//! (So far: a reply cut off at `max_tokens` used to crash the agent mid tool call
//! (run-20261023-154305, and again in run-20261024-161539 when the provider closed the cut-off
//! block) or end it silently with nothing done (run-20261023-173420); now the model is told and
//! goes on.)
//!
//! It speaks plain HTTP to the commonkernel proxy (`ANTHROPIC_BASE_URL`), which does TLS and
//! records the wire. Each tool call and result is also printed on stdout as one JSON line
//! starting `{"ck":`; the launcher records those as self-reported loop events. Anything else
//! on stdout is the agent's own output.
//!
//! Environment: `ANTHROPIC_BASE_URL` (required), `CK_MODEL` (default deepseek-v4-flash),
//! `CK_MAX_TURNS` (default 0: no limit; the swarm's `--max-turns`, budgets and spend cap bound it),
//! `CK_MAX_TOKENS` (default 8192: room for one reply),
//! `CK_WORKDIR` (default /work), `CK_SEARCH_URL` (the proxy's search route; no `search` tool
//! without it), `CK_FETCH_URL` (the proxy's fetch gateway; no `fetch` tool without it),
//! `CK_SPAWN_URL` (the proxy's spawn route; no `spawn` tool without it),
//! `CK_KNOWLEDGE_URL` (the proxy's route to the run's knowledge base; no `knowledge` tool
//! without it), `CK_KNOWLEDGE_BRIEF` (`start` or `turn`: when to ask for the brief that goes in
//! the system prompt), `CK_KNOWLEDGE_PROPOSE` (the `knowledge` tool can propose changes),
//! `CK_AGENT_NAME` (its name in the run), `CK_CONVERSATION` (a file to keep its conversation in,
//! for the kernel), `CK_RESUME` (a conversation to continue: the agent was woken), `CK_MESSAGE_URL` (the proxy's message route: a
//! `message` tool, and messages from other agents added before each model call),
//! `CK_SURFACE_URL` + `CK_SURFACES` (the run's shared surfaces; no `surface` tool
//! without them), `DEEPSEEK_API_KEY` (only in agent-held mode; otherwise the proxy adds the key).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const SYSTEM: &str = "You work in a directory you can only reach through the `file` tool. \
Do the task. When it is done, reply with a one-line summary and no tool call.";
const CUT_OFF: &str = "Your reply was cut off (max_tokens) before you made any tool call, so \
nothing was done. Continue, in smaller steps: think less per reply and make the next tool call.";
const SYSTEM_SEARCH: &str = " You can search the web with the `search` tool.";

fn main() {
    let code = match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ck-agent: {e}");
            1
        }
    };
    std::process::exit(code);
}

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn run() -> Result<(), String> {
    let task = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    if task.trim().is_empty() {
        return Err("usage: ck-agent <task>".into());
    }
    let base = std::env::var("ANTHROPIC_BASE_URL").map_err(|_| "ANTHROPIC_BASE_URL is not set")?;
    let endpoint = Endpoint::parse(&base)?;
    let model = env("CK_MODEL", "deepseek-v4-flash");
    // No limit unless the swarm sets one (`--max-turns`): the budget and the run's spend cap are
    // the bounds. A fixed 100 used to stop a working lead mid-run (run-20261025-203721).
    let max_turns: usize = match env("CK_MAX_TURNS", "0")
        .parse()
        .map_err(|_| "CK_MAX_TURNS")?
    {
        0 => usize::MAX,
        n => n,
    };
    let workdir = PathBuf::from(env("CK_WORKDIR", "/work"));
    // Room for a reply: thinking plus a long tool call (a whole document) didn't fit in 4096
    // (run-20261024-161539: 3 of 4 agents cut off mid-write).
    let max_tokens: u64 = env("CK_MAX_TOKENS", "8192")
        .parse()
        .map_err(|_| "CK_MAX_TOKENS")?;
    let key = std::env::var("DEEPSEEK_API_KEY").ok();
    let search = std::env::var("CK_SEARCH_URL")
        .ok()
        .map(|u| Endpoint::parse(&u))
        .transpose()?;

    let mut tools = json!([{
        "name": "file",
        "description": "Files in the working directory (paths are relative). list: what a \
            folder holds (path \".\" for the top). read: a text file, up to 40000 characters \
            at a time (offset to read on). write: replace a file's whole content.",
        "input_schema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "read", "write"]},
                "path": {"type": "string"},
                "content": {"type": "string", "description": "for write: the whole new content"},
                "offset": {"type": "integer", "description": "for read: the character to start at"}
            },
            "required": ["action", "path"]
        }
    }]);
    // Outside services (a CRM, chat, an issue tracker, …) through the proxy: one tool for all
    // of them; writes may be held for approval, and the outcome comes back as a message.
    let service_endpoint = std::env::var("CK_SERVICE_URL")
        .ok()
        .map(|u| Endpoint::parse(&u))
        .transpose()?;
    if service_endpoint.is_some() {
        let names = env("CK_SERVICES", "");
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "service",
            "description": format!(
                "Outside services this run may use: {names}. Operations: list (every service's \
                 tools, with their inputs and whether each is a read or a write); call(service, \
                 tool, args): run one tool on an MCP service; http(service, method, path, body): \
                 one request to a raw API (reason: required for a write: what it changes, why \
                 today, what you read); actions: the writes waiting for approval in this run; \
                 review(action, endorse, reason): your view of another agent's waiting write; \
                 withdraw(action, reason): retract a write of yours that no longer stands; \
                 update(action, body|args, reason, case): change a waiting write of yours in \
                 place (after the person asked about it), same number, same page; \
                 confirm(action): a write of yours that was held back (behind a question or \
                 access request of yours, or carried from an earlier run) still stands after \
                 your re-check, so it goes to the person. \
                 Reads run at once. A write is held for approval: you get an action number, \
                 carry on with other work, and the outcome (the result, or why it was rejected) \
                 arrives as a message. Say in your reason why a write is right; a reviewer reads it. \
                 While a question or access request of yours is open, your writes wait behind it \
                 (asking and writing are two answers to the same question): when it's answered, \
                 confirm or withdraw each; never write that something is blocked on what you've asked for."
            ),
            "input_schema": {
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ["list", "call", "http", "batch", "actions", "review", "update", "confirm", "withdraw"]},
                    "calls": {"type": "array", "items": {"type": "object"}, "description": "for batch: the calls, in order, each {method, path, body} (a raw API) or {tool, args} (MCP); staged as ONE action with one reason and one case; the person approves or rejects them all at once; they run in order and stop at the first failure. Use it for the rest after an approved sample, never one action per chunk."},
                    "service": {"type": "string"},
                    "tool": {"type": "string"},
                    "method": {"type": "string", "description": "for http: GET, POST, PATCH, PUT, DELETE"},
                    "path": {"type": "string", "description": "for http: the path under the API's base, with any query"},
                    "body": {"type": "string", "description": "for http: the request body (JSON)"},
                    "reason": {"type": "string", "description": "for a write: what it changes, why today, what you read (a person reads it)"},
                    "case": {"type": "object", "description": "for a write: the case the person decides on. evidence: what you read (records, counts, ids); scope: exactly what this touches (how many, which, a sample); checks: what you tested (a sample read back, a dry run, the search for a counter-example); risks: what could go wrong and what's excluded; rollback: how to undo it; open: what's still unknown. Strings or lists of strings. Required for anything that changes a client's data.",
                        "properties": {"evidence": {}, "scope": {}, "checks": {}, "risks": {}, "rollback": {}, "open": {}}},
                    "args": {"type": "object", "description": "the tool's input, as its schema says"},
                    "action": {"type": "integer"},
                    "endorse": {"type": "boolean"},
                    "reason": {"type": "string"}
                },
                "required": ["op"]
            }
        }));
    }
    // A shell in the container (`--shell`): commands run here, output goes back to the model
    // and is recorded like every tool call. Outside APIs are reached through the proxy
    // (`$CK_PROXY/api/<service>/…`), never directly, so the shell holds no keys.
    let shell = std::env::var("CK_SHELL").is_ok();
    if shell {
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "shell",
            "description": format!(
                "Run a shell command in your working directory (sh, curl, jq, python3, git and \
                 Claude Code are there: `claude -p \"<task>\" --dangerously-skip-permissions` \
                 does a coding task in the current folder with the model, billed to you; copy \
                 what it should change into your folder first, read-only inputs can't be \
                 edited in place). Output (stdout and stderr, up to 40000 characters) and the \
                 exit code come back. Outside services go through the proxy: \
                 curl -s \"$CK_PROXY/api/<service>/<path>\" (services: {}); the proxy adds the \
                 key, GETs run at once, other methods are held for approval (HTTP 202 with the \
                 action number) and need a reason: -H 'X-Reason: what it changes, why today, \
                 what you read', and for a client's data a case: -H 'X-Case: {{\"evidence\":…,\
                 \"scope\":…,\"checks\":…,\"risks\":…,\"rollback\":…,\"open\":…}}' (the \
                 service tool's `case`). timeout_s: at most 600 (default 120).",
                env("CK_SERVICES", "none")
            ),
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout_s": {"type": "integer", "minimum": 1, "maximum": 600}
                },
                "required": ["command"]
            }
        }));
    }
    // A question for the person running the swarm (`CK_ASK_URL`): held like a write; the
    // answer comes back as a message from "you" (waking this agent if it has finished).
    let ask_endpoint = std::env::var("CK_ASK_URL")
        .ok()
        .map(|u| Endpoint::parse(&u))
        .transpose()?;
    if ask_endpoint.is_some() {
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "ask",
            "description": "Ask the person running this swarm a question: a decision only they \
                can make, or something you need that you can't find. Give options when there \
                are clear ones (they can pick one or type their own). You get a question \
                number at once; the answer arrives later as a message from \"you\": carry on \
                with other work, or finish and you'll be woken with it. Don't ask what you can \
                find out yourself; one clear question beats three vague ones.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "question": {"type": "string", "description": "one sentence, self-contained: a reader with no context must understand it"},
                    "options": {"type": "array", "items": {"type": "string"}, "description": "the choices, each a full sentence saying what happens if picked"},
                    "context": {"type": "string", "description": "required (at least 20 words): what this is, why it's on the person's plate, what you read and where (ids, URLs, files), what you found, what each option leads to. The person reads the question cold, write it for someone who hasn't seen the ticket; shown next to the question. Up to 300 words."},
                    "keys": {"type": "array", "items": {"type": "string"}, "description": "board keys the person should read with the question; they're shown in full next to it"},
                    "replaces": {"type": "integer", "description": "an earlier question of yours (or one you took over) this one re-asks more clearly; it is withdrawn"},
                    "update": {"type": "integer", "description": "a waiting question of yours to change in place (new options, context or wording, e.g. after the person asked you about it): same number, same page, the chat stays; give only the fields that change"}
                },
                "required": ["context"]
            }
        }));
    }
    // Access to something this agent can't reach (`CK_ACCESS_URL`): a request held for the
    // person; granted, the connection appears in `service list` and a message says so.
    let access_endpoint = std::env::var("CK_ACCESS_URL")
        .ok()
        .map(|u| Endpoint::parse(&u))
        .transpose()?;
    if access_endpoint.is_some() {
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "access",
            "description": "Ask the person for access to a system or tool you need and don't \
                hold (a repository, a CRM, a calendar, a client's workspace). Say what it is, \
                which deliverable needs it, and what you would do with it (reads only? which \
                writes?). You get a request number; carry on with what doesn't need it. If \
                granted, a message tells you and `service list` shows the new connection.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "system": {"type": "string", "description": "what you need, named plainly (a GitHub repository; an example CRM with write scope; your calendar)"},
                    "why": {"type": "string", "description": "the deliverable it unblocks, in one sentence"},
                    "would": {"type": "string", "description": "what you would do with it: the reads, the writes (held anyway)"},
                    "for": {"type": "string", "description": "the work/ board key it belongs to"}
                },
                "required": ["system", "why"]
            }
        }));
    }
    let fetch_endpoint = std::env::var("CK_FETCH_URL")
        .ok()
        .map(|u| Endpoint::parse(&u))
        .transpose()?;
    if fetch_endpoint.is_some() {
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "fetch",
            "description": "Fetch a web page (https). HTML is turned into plain text. Returns up \
                to max_chars characters (default 20000).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "url": {"type": "string"},
                    "max_chars": {"type": "integer", "minimum": 500, "maximum": 100000}
                },
                "required": ["url"]
            }
        }));
    }
    let spawn_endpoint = std::env::var("CK_SPAWN_URL")
        .ok()
        .map(|u| Endpoint::parse(&u))
        .transpose()?;
    let knowledge_on = std::env::var("CK_KNOWLEDGE_URL").is_ok();
    if spawn_endpoint.is_some() {
        let mut properties = json!({
            "task": {"type": "string"},
            "budget_usd": {"type": "number"},
            "share_workdir": {"type": "boolean"},
            "wait": {"type": "boolean"},
            "model": {"type": "string", "description": format!(
                "the model the child calls (default: yours, {model}); only models the run has a \
                 provider for work"
            )}
        });
        if std::env::var("CK_SERVICE_URL").is_ok() {
            properties["tools"] = json!({
                "type": "array",
                "items": {"type": "string"},
                "description": format!(
                    "the outside services this child holds, a subset of yours ({}); omit to hand \
                     it all of yours; [] for none. Give each agent only what its job needs.",
                    env("CK_SERVICES", "")
                )
            });
        }
        if knowledge_on {
            // The parent composes its child: who it is, what done looks like, its rules, and
            // reusable modules from the project's library.
            properties["knowledge"] = json!({
                "type": "object",
                "description": "what this agent alone is given, on top of what the project \
                    gives everyone. Each part becomes a document of that kind in its \
                    instructions: identity (who it is: a name and a role), objective (what \
                    done looks like), policy (rules it must follow), knowledge (what it \
                    should know), reference (where to look things up); modules: names of \
                    documents in the project's module library (the knowledge tool lists them \
                    as module/<name>), added whole.",
                "properties": {
                    "identity": {"type": "string"},
                    "objective": {"type": "string"},
                    "policy": {"type": "string"},
                    "knowledge": {"type": "string"},
                    "reference": {"type": "string"},
                    "modules": {"type": "array", "items": {"type": "string"}}
                }
            });
        }
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "spawn",
            "description": "Start another agent with a task. It has the same tools you have. \
                Options: budget_usd, part of your budget handed to it (required if you have a \
                budget); share_workdir: true, work in your directory (otherwise it gets an \
                empty folder of its own, and files it writes there are invisible to you: get \
                its results from its answer, a surface or a message); wait, block until it \
                finishes and get its final answer (otherwise you get its name and carry on).",
            "input_schema": {
                "type": "object",
                "properties": properties,
                "required": ["task"]
            }
        }));
    }
    let surfaces: Vec<String> = env("CK_SURFACES", "")
        .split(',')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let surface_endpoint = std::env::var("CK_SURFACE_URL")
        .ok()
        .filter(|_| !surfaces.is_empty())
        .map(|u| Endpoint::parse(&u))
        .transpose()?;
    if surface_endpoint.is_some() {
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "surface",
            "description": "Shared surfaces: the other agents in this run can read and write \
                them too. Operations: read(key); write(key, value) replaces the entry; \
                append(key, value) adds to the entry's list; list(prefix) shows keys and who \
                last changed them; claim(key) takes the key if nobody has, and fails naming \
                the holder if someone did.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "surface": {"type": "string", "enum": surfaces},
                    "op": {"type": "string", "enum": ["read", "write", "append", "list", "claim"]},
                    "key": {"type": "string"},
                    "value": {"type": "string", "description": "for write and append"},
                    "prefix": {"type": "string", "description": "for list"}
                },
                "required": ["surface", "op"]
            }
        }));
    }
    let knowledge_endpoint = std::env::var("CK_KNOWLEDGE_URL")
        .ok()
        .map(|u| Endpoint::parse(&u))
        .transpose()?;
    let name = env("CK_AGENT_NAME", "agent");
    let message_endpoint = std::env::var("CK_MESSAGE_URL")
        .ok()
        .map(|u| Endpoint::parse(&u))
        .transpose()?;
    if message_endpoint.is_some() {
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "message",
            "description": "The other agents of this run, working at the same time as you. \
                Operations: roster (who is running); peek(agent): what that agent is doing (its \
                task, latest actions, what it has written); send(to, text): a note to one agent \
                (to: its name), a question or a comment, or a broadcast to every agent at once \
                (to: all). A message reaches its recipients within moments, after their current \
                step finishes: it interrupts their work, it doesn't stop it, and you carry on \
                with yours. A message to one agent that has finished wakes it up to read it \
                (broadcasts reach only running agents). reply_to: the message id you're answering. wait: true blocks until \
                the recipient replies (up to 3 minutes).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ["roster", "peek", "send"]},
                    "agent": {"type": "string", "description": "for peek"},
                    "to": {"type": "string", "description": "one agent's name, all to broadcast to every agent, or you (the person) only to answer a question they asked you about one of your actions: set reply_to to their message number"},
                    "text": {"type": "string"},
                    "reply_to": {"type": "integer"},
                    "wait": {"type": "boolean"}
                },
                "required": ["op"]
            }
        }));
    }
    let propose = std::env::var("CK_KNOWLEDGE_PROPOSE").is_ok();
    if knowledge_endpoint.is_some() {
        let mut ops = vec!["list", "read", "search"];
        let mut description = "The project's knowledge base. Operations: list (every document); \
            read(doc); search(query)."
            .to_string();
        if propose {
            ops.push("propose");
            description.push_str(
                " propose(doc, change, text, reason): add to a document (change: append) or \
                 replace part of it (change: edit, with excerpt: the exact text it replaces). \
                 It may apply at once or wait for a reviewer; the reply says which.",
            );
        }
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "knowledge",
            "description": description,
            "input_schema": {
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ops},
                    "doc": {"type": "string"},
                    "query": {"type": "string"},
                    "change": {"type": "string", "enum": ["append", "edit"]},
                    "excerpt": {"type": "string"},
                    "text": {"type": "string"},
                    "reason": {"type": "string"}
                },
                "required": ["op"]
            }
        }));
    }
    // The brief from the knowledge base, asked for at start or before every model call (so a
    // change made while this agent runs reaches it on its next turn).
    let brief_when = std::env::var("CK_KNOWLEDGE_BRIEF").ok();
    let mut system = SYSTEM.to_string();
    if message_endpoint.is_some() {
        system.push_str(&format!(
            " You are {name}, one of several agents working at the same time. With the \
             `message` tool you can see who they are, see what any of them is doing, send one \
             of them a question or a comment, or broadcast a note to all of them at once. \
             Messages to you appear in your conversation as they arrive, while you work."
        ));
    }
    if search.is_some() {
        system.push_str(SYSTEM_SEARCH);
        tools.as_array_mut().expect("tools is a list").push(json!({
            "name": "search",
            "description": "Search the web. Returns up to max_results results, each with its \
                title, URL, publication date when known, and the most relevant text.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "topic": {"type": "string", "enum": ["general", "news"]},
                    "time_range": {"type": "string", "enum": ["day", "week", "month", "year"]},
                    "max_results": {"type": "integer", "minimum": 1, "maximum": 10}
                },
                "required": ["query"]
            }
        }));
    }
    // A woken agent continues its recorded conversation (`CK_RESUME`); otherwise it starts
    // from its task.
    let mut messages = match std::env::var("CK_RESUME")
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
    {
        Some(earlier) if !earlier.is_empty() => earlier,
        _ => vec![json!({"role": "user", "content": task})],
    };
    // Where the conversation is kept for the kernel (`CK_CONVERSATION`), so it can wake this
    // agent after it finishes.
    let keep = std::env::var("CK_CONVERSATION").ok();
    let save = |messages: &[Value]| {
        if let Some(path) = &keep {
            let tmp = format!("{path}.tmp");
            if std::fs::write(&tmp, serde_json::to_vec(messages).unwrap_or_default()).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    };
    let mut brief = String::new();

    for turn in 0..max_turns {
        if let (Some(when), Some(k)) = (&brief_when, &knowledge_endpoint)
            && (turn == 0 || when == "turn")
        {
            brief = ask_brief(k)?;
        }
        let system = match brief.is_empty() {
            true => system.clone(),
            false => format!("{system}\n\n{brief}"),
        };
        save(&messages);
        // Messages from other agents, added after the latest tool results (the end of the
        // conversation, so the cached beginning stays the same).
        if let Some(m) = &message_endpoint {
            add_to_last_user(&mut messages, &inbox(m)?);
        }
        // Prompt caching (Claude models): the system prompt, the tool list and the last
        // message are cache breakpoints, so every turn re-reads the unchanged prefix at the
        // cached rate instead of full price. On 2026-10-26 a day's runs sent 10.9 M input
        // tokens to Claude with nothing cached: $21.74 of a $23.77 bill. DeepSeek caches on
        // its own and isn't sent the markers.
        let caching = model.starts_with("claude");
        let body = if caching {
            let mut messages = messages.clone();
            mark_last_block(&mut messages);
            let mut tools = tools.clone();
            if let Some(last) = tools.as_array_mut().and_then(|t| t.last_mut()) {
                last["cache_control"] = json!({"type": "ephemeral"});
            }
            json!({
                "model": model,
                "max_tokens": max_tokens,
                "stream": true,
                "system": [{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}],
                "tools": tools,
                "messages": messages,
            })
        } else {
            json!({
                "model": model,
                "max_tokens": max_tokens,
                "stream": true,
                "system": system,
                "tools": tools,
                "messages": messages,
            })
        };
        let reply = endpoint.call(key.as_deref(), &body)?;
        // The reply goes back into the conversation as received (thinking included), except
        // that a tool call cut off mid-input carries `{}` as its input and no marker.
        let sent: Vec<Value> = reply
            .content
            .iter()
            .map(|b| {
                let mut b = b.clone();
                if let Some(o) = b.as_object_mut() {
                    o.remove("truncated");
                }
                b
            })
            .collect();
        messages.push(json!({"role": "assistant", "content": sent}));

        let calls: Vec<&Value> = reply
            .content
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .collect();
        // Cut off (`max_tokens`) before any tool call, e.g. all of it spent thinking: that is
        // not "done". Say so and let the model go on (run-20261023-173420, a02 wrote nothing
        // and exited 0).
        if reply.stop_reason == "max_tokens" && calls.is_empty() {
            messages.push(json!({"role": "user", "content": CUT_OFF}));
            continue;
        }
        // `max_tokens` with tool calls: run the complete ones and report the cut-off one.
        let wants_tools = matches!(reply.stop_reason.as_str(), "tool_use" | "max_tokens");
        if !wants_tools || calls.is_empty() {
            // About to finish, but messages are waiting: read them and go on (the way Codex
            // keeps a turn going while input is pending).
            if let Some(m) = &message_endpoint {
                let waiting = inbox(m)?;
                if !waiting.is_empty() {
                    messages.push(json!({"role": "user", "content": waiting.join("\n\n")}));
                    continue;
                }
            }
            for b in reply.content.iter().filter(|b| b["type"] == "text") {
                println!("{}", b["text"].as_str().unwrap_or_default());
            }
            save(&messages);
            return Ok(());
        }
        let mut results = vec![];
        for call in calls {
            let id = call["id"].as_str().unwrap_or_default();
            let name = call["name"].as_str().unwrap_or_default();
            emit(json!({"ck": "tool.call", "id": id, "name": name, "input": call["input"]}));
            let (output, is_error) = match name {
                // The reply ended (max_tokens) before this call's input was complete.
                _ if call.get("truncated").is_some() => (
                    "Your reply was cut off (max_tokens) before this tool call was complete, \
                     so it was not run. Make fewer or smaller tool calls per reply."
                        .to_string(),
                    true,
                ),
                "file" => file_tool(&workdir, &call["input"]),
                "search" => match &search {
                    Some(endpoint) => search_tool(endpoint, &call["input"]),
                    None => ("web search is not enabled for this run".into(), true),
                },
                "knowledge" => match &knowledge_endpoint {
                    Some(endpoint) => knowledge_tool(endpoint, &call["input"]),
                    None => ("knowledge is not enabled for this run".into(), true),
                },
                "message" => match &message_endpoint {
                    Some(endpoint) => message_tool(endpoint, &call["input"]),
                    None => ("messages are not enabled for this run".into(), true),
                },
                "spawn" => match &spawn_endpoint {
                    Some(endpoint) => spawn_tool(endpoint, &call["input"]),
                    None => ("spawning is not enabled for this run".into(), true),
                },
                "shell" if shell => shell_tool(&workdir, &call["input"]),
                "service" => match &service_endpoint {
                    Some(endpoint) => service_tool(endpoint, &call["input"]),
                    None => ("no outside services in this run".into(), true),
                },
                "fetch" => match &fetch_endpoint {
                    Some(endpoint) => fetch_tool(endpoint, &call["input"]),
                    None => ("fetch is not enabled for this run".into(), true),
                },
                "access" => match &access_endpoint {
                    Some(endpoint) => ask_tool(endpoint, &call["input"]),
                    None => ("access requests are not enabled for this run".into(), true),
                },
                "ask" => match &ask_endpoint {
                    Some(endpoint) => ask_tool(endpoint, &call["input"]),
                    None => (
                        "questions to the person are not enabled for this run".into(),
                        true,
                    ),
                },
                "surface" => match &surface_endpoint {
                    Some(endpoint) => surface_tool(endpoint, &call["input"]),
                    None => ("this run has no surfaces".into(), true),
                },
                other => (format!("unknown tool {other}"), true),
            };
            emit(json!({"ck": "tool.result", "id": id, "is_error": is_error, "output": output}));
            results.push(json!({
                "type": "tool_result",
                "tool_use_id": id,
                "content": output,
                "is_error": is_error,
            }));
        }
        messages.push(json!({"role": "user", "content": results}));
    }
    save(&messages);
    Err(format!("stopped after {max_turns} turns (CK_MAX_TURNS)"))
}

/// One loop event on stdout, stamped with this machine's clock.
fn emit(mut event: Value) {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64);
    event["t"] = json!(t);
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{event}");
    let _ = out.flush();
}

/// The one tool. Paths must stay inside `root`: relative, no `..`.
/// The most a single read returns: one file shouldn't fill the model's context (a vendored price
/// table is several MB).
const READ_MAX: usize = 40_000;

fn file_tool(root: &Path, input: &Value) -> (String, bool) {
    let rel = input["path"].as_str().unwrap_or_default();
    let rel = if input["action"] == "list" && matches!(rel, "" | ".") {
        "."
    } else {
        rel
    };
    if rel == "." {
        return list_dir(root, ".");
    }
    let p = Path::new(rel);
    let inside = !rel.is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)));
    if !inside {
        return (
            format!("path must be relative and stay in the working directory: {rel:?}"),
            true,
        );
    }
    let path = root.join(p);
    match input["action"].as_str() {
        Some("list") => list_dir(&path, rel),
        Some("read") => match std::fs::read_to_string(&path) {
            Ok(text) => {
                let offset = input["offset"].as_u64().unwrap_or(0) as usize;
                let total = text.chars().count();
                let part: String = text.chars().skip(offset).take(READ_MAX).collect();
                let end = offset + part.chars().count();
                if end < total {
                    let more = format!(
                        "\n[{rel}: characters {offset}–{end} of {total}; read with offset {end} for more]"
                    );
                    (part + &more, false)
                } else {
                    (part, false)
                }
            }
            Err(e) => (format!("{rel}: {e}"), true),
        },
        Some("write") => {
            let content = input["content"].as_str().unwrap_or_default();
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            match std::fs::write(&path, content) {
                Ok(()) => (format!("wrote {} bytes to {rel}", content.len()), false),
                Err(e) => (format!("{rel}: {e}"), true),
            }
        }
        other => (
            format!("action must be list, read or write, got {other:?}"),
            true,
        ),
    }
}

/// A folder's entries, folders first (marked `/`), files with their size.
fn list_dir(path: &Path, rel: &str) -> (String, bool) {
    let entries = match std::fs::read_dir(path) {
        Ok(e) => e,
        Err(e) => return (format!("{rel}: {e}"), true),
    };
    let mut dirs = vec![];
    let mut files = vec![];
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        match e.metadata() {
            Ok(m) if m.is_dir() => dirs.push(format!("{name}/")),
            Ok(m) => files.push(format!("{name} ({} bytes)", m.len())),
            Err(_) => files.push(name),
        }
    }
    dirs.sort();
    files.sort();
    match dirs.is_empty() && files.is_empty() {
        true => (format!("{rel} is empty"), false),
        false => (
            dirs.into_iter().chain(files).collect::<Vec<_>>().join("\n"),
            false,
        ),
    }
}

/// The search tool: ask the proxy's search route (which adds the key), then give the model
/// the results as plain text.
fn search_tool(endpoint: &Endpoint, input: &Value) -> (String, bool) {
    let Some(query) = input["query"].as_str().filter(|q| !q.trim().is_empty()) else {
        return ("search needs a query".into(), true);
    };
    let mut body = json!({
        "query": query,
        "topic": input["topic"].as_str().unwrap_or("general"),
        "max_results": input["max_results"].as_u64().unwrap_or(5).clamp(1, 10),
        "search_depth": "basic",
        "include_usage": true,
    });
    if let Some(t) = input["time_range"].as_str() {
        body["time_range"] = json!(t);
    }
    let (status, reply) = match endpoint.post("/search", &[], &body.to_string()) {
        Ok(r) => r,
        Err(e) => return (format!("search failed: {e}"), true),
    };
    if status != "200" {
        return (
            format!(
                "search failed: HTTP {status}: {}",
                String::from_utf8_lossy(&reply)
            ),
            true,
        );
    }
    let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
    let results = v["results"].as_array().cloned().unwrap_or_default();
    if results.is_empty() {
        return (format!("no results for {query:?}"), false);
    }
    let text = results
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let date = r["published_date"]
                .as_str()
                .map_or(String::new(), |d| format!(" · {d}"));
            format!(
                "{}. {}\n{}{date}\n{}\n",
                i + 1,
                r["title"].as_str().unwrap_or_default(),
                r["url"].as_str().unwrap_or_default(),
                r["content"].as_str().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    (text, false)
}

/// The brief for the system prompt (empty when the knowledge base has nothing for this agent).
/// Failing to get it stops the agent: running without the knowledge the swarm meant to give
/// would make the run's results mean something else.
fn ask_brief(endpoint: &Endpoint) -> Result<String, String> {
    let (status, reply) = endpoint.post("/brief", &[], "{}")?;
    let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
    match (status.as_str(), v["ok"] == true) {
        ("200", true) => Ok(v["reply"].as_str().unwrap_or_default().to_string()),
        _ => Err(format!(
            "no brief from the knowledge base: {}",
            v["error"]
                .as_str()
                .unwrap_or(&String::from_utf8_lossy(&reply))
        )),
    }
}

/// Messages waiting for this agent, as they should read in its conversation (the proxy records
/// each as delivered). A failure to ask is reported to the model rather than stopping the agent.
fn inbox(endpoint: &Endpoint) -> Result<Vec<String>, String> {
    match endpoint.post("/inbox", &[], "{}") {
        Ok((status, reply)) if status == "200" => {
            let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
            Ok(v["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str().map(String::from))
                .collect())
        }
        Ok((status, _)) => Ok(vec![format!(
            "[Your messages couldn't be fetched: HTTP {status}]"
        )]),
        Err(e) => Ok(vec![format!("[Your messages couldn't be fetched: {e}]")]),
    }
}

/// Add texts to the last message if it's the user's turn (the task, tool results, or a note);
/// after the model's own turn (a woken agent's last reply), as a new user turn.
fn add_to_last_user(messages: &mut Vec<Value>, texts: &[String]) {
    if texts.is_empty() {
        return;
    }
    if messages.last().is_none_or(|m| m["role"] != "user") {
        messages.push(json!({"role": "user", "content": texts.join("\n\n")}));
        return;
    }
    let last = messages.last_mut().expect("checked above");
    let mut blocks = match &last["content"] {
        Value::String(s) => vec![json!({"type": "text", "text": s})],
        Value::Array(a) => a.clone(),
        _ => vec![],
    };
    blocks.extend(texts.iter().map(|t| json!({"type": "text", "text": t})));
    last["content"] = Value::Array(blocks);
}

/// The message tool: one operation, answered by the proxy.
fn message_tool(endpoint: &Endpoint, input: &Value) -> (String, bool) {
    let op = input["op"].as_str().unwrap_or("roster");
    match endpoint.post(&format!("/{op}"), &[], &input.to_string()) {
        Ok((status, reply)) if status == "200" => {
            let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
            match v["ok"] == true {
                true => (v["reply"].as_str().unwrap_or_default().to_string(), false),
                false => (v["error"].as_str().unwrap_or("failed").to_string(), true),
            }
        }
        Ok((status, reply)) => (
            format!(
                "message failed: HTTP {status}: {}",
                String::from_utf8_lossy(&reply)
            ),
            true,
        ),
        Err(e) => (format!("message failed: {e}"), true),
    }
}

/// The knowledge tool: one operation, answered by the proxy.
fn knowledge_tool(endpoint: &Endpoint, input: &Value) -> (String, bool) {
    let op = input["op"].as_str().unwrap_or("list");
    match endpoint.post(&format!("/{op}"), &[], &input.to_string()) {
        Ok((status, reply)) if status == "200" => {
            let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
            match v["ok"] == true {
                true => (v["reply"].as_str().unwrap_or_default().to_string(), false),
                false => (v["error"].as_str().unwrap_or("failed").to_string(), true),
            }
        }
        Ok((status, reply)) => (
            format!(
                "knowledge failed: HTTP {status}: {}",
                String::from_utf8_lossy(&reply)
            ),
            true,
        ),
        Err(e) => (format!("knowledge failed: {e}"), true),
    }
}

/// The spawn tool: ask the kernel to start another agent; with `wait`, block until it ends.
fn spawn_tool(endpoint: &Endpoint, input: &Value) -> (String, bool) {
    let (status, reply) = match endpoint.post("", &[], &input.to_string()) {
        Ok(r) => r,
        Err(e) => return (format!("spawn failed: {e}"), true),
    };
    let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
    if status != "200" || v["ok"] != true {
        let why = v["error"].as_str().unwrap_or("no reason given");
        return (format!("spawn refused: {why}"), true);
    }
    let child = v["child"].as_str().unwrap_or("?");
    match v.get("exit") {
        Some(code) => (
            format!(
                "{child} finished (exit {code}). Its final answer:\n{}",
                v["answer"].as_str().unwrap_or_default()
            ),
            code != 0,
        ),
        None => (
            match input["share_workdir"].as_bool() == Some(true) {
                true => format!("started {child}, working in your directory"),
                false => format!(
                    "started {child} in a folder of its own: files it writes there are invisible \
                     to you; get its results from a surface, a message or its final answer"
                ),
            },
            false,
        ),
    }
}

/// The fetch tool: one GET through the proxy's fetch gateway (which records the bytes), handed
/// to the model as text: HTML without its tags, scripts and styles, cut at `max_chars`.
/// Put a cache breakpoint on the last content block of the last message, so the whole
/// conversation up to here is cached for the next turn. A message whose content is a plain
/// string becomes a one-block list first.
fn mark_last_block(messages: &mut [Value]) {
    let Some(last) = messages.last_mut() else {
        return;
    };
    if let Some(text) = last["content"].as_str().map(String::from) {
        last["content"] = json!([{"type": "text", "text": text}]);
    }
    if let Some(block) = last["content"].as_array_mut().and_then(|a| a.last_mut()) {
        block["cache_control"] = json!({"type": "ephemeral"});
    }
}

/// The ask tool: hand the question to the proxy, which holds it for the person.
fn ask_tool(endpoint: &Endpoint, input: &Value) -> (String, bool) {
    let (status, reply) = match endpoint.post("", &[], &input.to_string()) {
        Ok(r) => r,
        Err(e) => return (format!("ask failed: {e}"), true),
    };
    let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
    if status != "200" || v["ok"] != true {
        let why = v["error"].as_str().unwrap_or("no reason given");
        return (format!("ask refused: {why}"), true);
    }
    (
        format!(
            "{}{}",
            v["note"].as_str().unwrap_or("asked"),
            v["replaced"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| format!(" {s}"))
                .unwrap_or_default()
        ),
        false,
    )
}

/// The shell tool: one command, in the working directory, output and exit code back.
fn shell_tool(workdir: &Path, input: &Value) -> (String, bool) {
    use std::process::{Command, Stdio};
    let Some(command) = input["command"].as_str().filter(|c| !c.trim().is_empty()) else {
        return ("shell needs a command".into(), true);
    };
    let timeout = Duration::from_secs(input["timeout_s"].as_u64().unwrap_or(120).clamp(1, 600));
    let child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return (format!("couldn't start sh: {e}"), true),
    };
    // Wait up to the timeout, then kill: a hung command shouldn't hang the agent.
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if started.elapsed() > timeout => {
                let _ = child.kill();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break None,
        }
    };
    let out = child.wait_with_output();
    let (stdout, stderr) = match &out {
        Ok(o) => (
            String::from_utf8_lossy(&o.stdout).to_string(),
            String::from_utf8_lossy(&o.stderr).to_string(),
        ),
        Err(_) => (String::new(), String::new()),
    };
    let mut text: String = format!(
        "{stdout}{}",
        if stderr.is_empty() {
            String::new()
        } else {
            format!("\n[stderr]\n{stderr}")
        }
    );
    if text.chars().count() > 40_000 {
        text = text.chars().take(40_000).collect::<String>() + "\n[output cut at 40000 characters]";
    }
    match status {
        Some(s) if s.success() => (text, false),
        Some(s) => (format!("{text}\n[exit {}]", s.code().unwrap_or(-1)), true),
        None => (
            format!("{text}\n[killed after {} s]", timeout.as_secs()),
            true,
        ),
    }
}

/// The service tool: one operation, answered by the proxy (which holds the keys and makes
/// the real calls).
fn service_tool(endpoint: &Endpoint, input: &Value) -> (String, bool) {
    let op = input["op"].as_str().unwrap_or("list");
    match endpoint.post(&format!("/{op}"), &[], &input.to_string()) {
        Ok((status, reply)) if status == "200" => {
            let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
            match v["ok"] == true {
                true => (v["reply"].as_str().unwrap_or_default().to_string(), false),
                false => (v["error"].as_str().unwrap_or("failed").to_string(), true),
            }
        }
        Ok((status, reply)) => (
            format!(
                "service failed: HTTP {status}: {}",
                String::from_utf8_lossy(&reply)
            ),
            true,
        ),
        Err(e) => (format!("service failed: {e}"), true),
    }
}

fn fetch_tool(endpoint: &Endpoint, input: &Value) -> (String, bool) {
    let Some(url) = input["url"].as_str().filter(|u| !u.trim().is_empty()) else {
        return ("fetch needs a url".into(), true);
    };
    let max = input["max_chars"]
        .as_u64()
        .unwrap_or(20_000)
        .clamp(500, 100_000) as usize;
    let (status, body) = match endpoint.post("", &[], &json!({"url": url}).to_string()) {
        Ok(r) => r,
        Err(e) => return (format!("fetch failed: {e}"), true),
    };
    let raw = String::from_utf8_lossy(&body);
    let looks_html =
        raw.trim_start().starts_with('<') || raw.contains("<html") || raw.contains("<body");
    let text = if looks_html {
        html_text(&raw)
    } else {
        raw.into_owned()
    };
    let total = text.chars().count();
    let shown: String = text.chars().take(max).collect();
    let head = format!(
        "fetched {url} · HTTP {status} · {total} characters of text from {} bytes{}",
        body.len(),
        if total > max {
            format!(" · showing the first {max}")
        } else {
            String::new()
        }
    );
    (format!("{head}\n\n{shown}"), status != "200")
}

/// HTML → readable text: drops script, style and other non-content blocks, then every tag,
/// decodes the common entities, and squeezes blank space.
fn html_text(html: &str) -> String {
    let mut s = html.to_string();
    for block in ["script", "style", "noscript", "svg", "head"] {
        loop {
            let lower = s.to_ascii_lowercase();
            let Some(start) = lower.find(&format!("<{block}")) else {
                break;
            };
            let end = lower[start..]
                .find(&format!("</{block}>"))
                .map_or(s.len(), |e| start + e + block.len() + 3);
            s.replace_range(start..end, " ");
        }
    }
    let mut out = String::with_capacity(s.len() / 2);
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    out.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The surface tool: one operation, answered by the proxy, which keeps the surface and records
/// the operation.
fn surface_tool(endpoint: &Endpoint, input: &Value) -> (String, bool) {
    let (Some(name), Some(op)) = (input["surface"].as_str(), input["op"].as_str()) else {
        return ("surface needs a surface name and an op".into(), true);
    };
    let mut body = json!({});
    for field in ["key", "value", "prefix"] {
        if let Some(v) = input[field].as_str() {
            body[field] = json!(v);
        }
    }
    match endpoint.post(&format!("/{name}/{op}"), &[], &body.to_string()) {
        Ok((status, reply)) if status == "200" => {
            let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
            (
                v["reply"].as_str().unwrap_or_default().to_string(),
                v["ok"] != true,
            )
        }
        Ok((status, reply)) => (
            format!(
                "surface failed: HTTP {status}: {}",
                String::from_utf8_lossy(&reply)
            ),
            true,
        ),
        Err(e) => (format!("surface failed: {e}"), true),
    }
}

/// Where the Messages API is: host, port, and the path prefix (e.g. `/anthropic`).
struct Endpoint {
    host: String,
    port: u16,
    prefix: String,
}

struct Reply {
    content: Vec<Value>,
    stop_reason: String,
}

impl Endpoint {
    /// `http://host:port/prefix`. Plain HTTP only: the proxy does TLS.
    fn parse(url: &str) -> Result<Endpoint, String> {
        let rest = url
            .strip_prefix("http://")
            .ok_or("ANTHROPIC_BASE_URL must start with http:// (the proxy does TLS)")?;
        let (authority, prefix) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().map_err(|_| "bad port in ANTHROPIC_BASE_URL")?),
            None => (authority, 80),
        };
        let prefix = prefix.trim_end_matches('/');
        Ok(Endpoint {
            host: host.into(),
            port,
            prefix: if prefix.is_empty() {
                String::new()
            } else {
                format!("/{prefix}")
            },
        })
    }

    /// POST the body, read the whole streamed reply, and assemble its content blocks.
    fn call(&self, key: Option<&str>, body: &Value) -> Result<Reply, String> {
        let mut headers = vec![("anthropic-version", "2023-06-01".to_string())];
        if let Some(k) = key {
            headers.push(("x-api-key", k.to_string()));
        }
        let (status, body) = self.post("/v1/messages", &headers, &body.to_string())?;
        if status != "200" {
            return Err(format!("HTTP {status}: {}", String::from_utf8_lossy(&body)));
        }
        assemble(&String::from_utf8_lossy(&body))
    }

    /// POST JSON to `prefix + path` and read the whole reply: (status, body).
    fn post(
        &self,
        path: &str,
        headers: &[(&str, String)],
        body: &str,
    ) -> Result<(String, Vec<u8>), String> {
        let mut head = format!(
            "POST {}{path} HTTP/1.1\r\nHost: {}:{}\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n",
            self.prefix,
            self.host,
            self.port,
            body.len()
        );
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        let mut s = TcpStream::connect((self.host.as_str(), self.port))
            .map_err(|e| format!("connect: {e}"))?;
        s.write_all(head.as_bytes())
            .and_then(|_| s.write_all(body.as_bytes()))
            .map_err(|e| e.to_string())?;
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).map_err(|e| format!("read: {e}"))?;

        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("no HTTP head in reply")?;
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        let mut body = raw[split + 4..].to_vec();
        if head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            body = dechunk(&body);
        }
        let status = head.split_whitespace().nth(1).unwrap_or("?").to_string();
        Ok((status, body))
    }
}

/// Undo HTTP chunked encoding (the whole body is already here).
fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(i) = b.windows(2).position(|w| w == b"\r\n") {
        let size_text = String::from_utf8_lossy(&b[..i]).to_string();
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("0").trim(), 16)
            .unwrap_or(0);
        b = &b[i + 2..];
        if size == 0 || b.len() < size {
            break;
        }
        out.extend_from_slice(&b[..size]);
        b = &b[(size + 2).min(b.len())..];
    }
    out
}

/// Build the reply's content blocks from its server-sent events.
fn assemble(stream: &str) -> Result<Reply, String> {
    let mut blocks: Vec<Value> = vec![];
    let mut tool_json: Vec<String> = vec![];
    let mut stop_reason = String::new();
    for frame in stream.split("\n\n") {
        let data: String = frame
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(str::trim_start)
            .collect::<Vec<_>>()
            .join("\n");
        let Ok(d) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        let i = d["index"].as_u64().unwrap_or(0) as usize;
        match d["type"].as_str().unwrap_or_default() {
            "content_block_start" => {
                while blocks.len() <= i {
                    blocks.push(Value::Null);
                    tool_json.push(String::new());
                }
                blocks[i] = d["content_block"].clone();
            }
            "content_block_delta" => {
                let Some(b) = blocks.get_mut(i) else { continue };
                let delta = &d["delta"];
                let mut append = |field: &str, text: &Value| {
                    let old = b[field].as_str().unwrap_or_default().to_string();
                    b[field] = json!(old + text.as_str().unwrap_or_default());
                };
                match delta["type"].as_str().unwrap_or_default() {
                    "text_delta" => append("text", &delta["text"]),
                    "thinking_delta" => append("thinking", &delta["thinking"]),
                    "signature_delta" => append("signature", &delta["signature"]),
                    "input_json_delta" => {
                        tool_json[i].push_str(delta["partial_json"].as_str().unwrap_or_default())
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if blocks.get(i).is_some_and(|b| b["type"] == "tool_use")
                    && !tool_json[i].is_empty()
                {
                    // Input that doesn't parse was cut off: some providers close the block anyway
                    // when the reply hits max_tokens. Leave it in `tool_json` so it's marked
                    // truncated below and the model is told, rather than crashing on it.
                    if let Ok(input) = serde_json::from_str::<Value>(&tool_json[i]) {
                        blocks[i]["input"] = input;
                        tool_json[i].clear();
                    }
                }
            }
            "message_delta" => {
                stop_reason = d["delta"]["stop_reason"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
            }
            "error" => return Err(format!("stream error: {}", d["error"])),
            _ => {}
        }
    }
    // A tool call whose input never finished (the reply hit max_tokens): mark it, so the loop
    // tells the model instead of running half an input.
    for (b, partial) in blocks.iter_mut().zip(&tool_json) {
        if b["type"] == "tool_use" && !partial.is_empty() {
            b["input"] = json!({});
            b["truncated"] = json!(true);
        }
    }
    Ok(Reply {
        content: blocks.into_iter().filter(|b| !b.is_null()).collect(),
        stop_reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_block_gets_a_cache_breakpoint() {
        let mut m = vec![
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "hello"}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "ok"}]}),
        ];
        mark_last_block(&mut m);
        assert_eq!(m[2]["content"][0]["cache_control"]["type"], "ephemeral");
        assert!(m[0]["content"].is_string(), "earlier messages untouched");
        // A plain-string last message becomes one marked block.
        let mut one = vec![json!({"role": "user", "content": "task"})];
        mark_last_block(&mut one);
        assert_eq!(one[0]["content"][0]["text"], "task");
        assert_eq!(one[0]["content"][0]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn messages_join_the_last_user_turn() {
        let mut m = vec![json!({"role": "user", "content": "the task"})];
        add_to_last_user(&mut m, &["[Message from a02]\nhi".into()]);
        assert_eq!(m[0]["content"][0]["text"], "the task");
        assert_eq!(m[0]["content"][1]["text"], "[Message from a02]\nhi");
        // After tool results (an array), the message is one more block.
        let mut m = vec![
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "ok"}]}),
        ];
        add_to_last_user(&mut m, &["x".into()]);
        assert_eq!(m[0]["content"].as_array().unwrap().len(), 2);
        // Never into the model's own turn: after it (a woken agent), a new user turn.
        let mut m = vec![json!({"role": "assistant", "content": "done"})];
        add_to_last_user(&mut m, &["x".into()]);
        assert_eq!(m[0]["content"], "done");
        assert_eq!(
            (m[1]["role"].as_str(), m[1]["content"].as_str()),
            (Some("user"), Some("x"))
        );
    }

    #[test]
    fn assembles_thinking_text_and_tool_use() {
        let stream = [
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Need a file."}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"abc"}}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"t1","name":"file","input":{}}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"action\":\"write\","}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"path\":\"a.txt\",\"content\":\"aaa\"}"}}"#,
            r#"{"type":"content_block_stop","index":1}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"}}"#,
        ]
        .iter()
        .map(|d| format!("event: x\ndata: {d}\n\n"))
        .collect::<String>();
        let r = assemble(&stream).unwrap();
        assert_eq!(r.stop_reason, "tool_use");
        assert_eq!(r.content[0]["thinking"], "Need a file.");
        assert_eq!(r.content[0]["signature"], "abc");
        assert_eq!(r.content[1]["input"]["path"], "a.txt");
    }

    #[test]
    fn a_tool_call_cut_off_at_max_tokens_is_marked_not_fatal() {
        let stream = [
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t1","name":"file","input":{}}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"action\":\"write\",\"path\":\"a"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#,
        ]
        .iter()
        .map(|d| format!("event: x\ndata: {d}\n\n"))
        .collect::<String>();
        let r = assemble(&stream).unwrap();
        assert_eq!(r.stop_reason, "max_tokens");
        assert_eq!(r.content[0]["truncated"], true);
        assert_eq!(r.content[0]["input"], json!({}));
    }

    #[test]
    fn a_cut_off_tool_call_that_the_provider_closes_is_marked_too() {
        // As in run-20261024-161539: the block is closed, its JSON is not.
        let stream = [
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t1","name":"surface","input":{}}}"#,
            r##"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"op\":\"write\",\"value\":\"# Lease abstr"}}"##,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#,
        ]
        .iter()
        .map(|d| format!("event: x\ndata: {d}\n\n"))
        .collect::<String>();
        let r = assemble(&stream).unwrap();
        assert_eq!(r.content[0]["truncated"], true);
        assert_eq!(r.content[0]["input"], json!({}));
    }

    #[test]
    fn html_becomes_text() {
        let html = "<html><head><title>x</title></head><body><script>var a=1;</script>\
                    <h1>Fleet &amp; agents</h1>\n<p>Paying   for\n<b>compute</b></p></body></html>";
        assert_eq!(html_text(html), "Fleet & agents\nPaying for\ncompute");
    }

    #[test]
    fn file_tool_stays_in_its_directory() {
        let dir = std::env::temp_dir().join(format!("ck-agent-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (out, err) = file_tool(
            &dir,
            &json!({"action": "write", "path": "a.txt", "content": "aaa"}),
        );
        assert_eq!((out.as_str(), err), ("wrote 3 bytes to a.txt", false));
        assert_eq!(
            file_tool(&dir, &json!({"action": "read", "path": "a.txt"})),
            ("aaa".into(), false)
        );
        assert!(file_tool(&dir, &json!({"action": "read", "path": "../etc/passwd"})).1);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let (listing, err) = file_tool(&dir, &json!({"action": "list", "path": "."}));
        assert!(
            !err && listing.starts_with("sub/") && listing.contains("a.txt (3 bytes)"),
            "{listing}"
        );
        assert!(file_tool(&dir, &json!({"action": "list", "path": "../"})).1);
        let big = "x".repeat(READ_MAX + 10);
        file_tool(
            &dir,
            &json!({"action": "write", "path": "big.txt", "content": big}),
        );
        let (first, _) = file_tool(&dir, &json!({"action": "read", "path": "big.txt"}));
        assert!(first.contains(&format!("read with offset {READ_MAX} for more")));
        let (rest, _) = file_tool(
            &dir,
            &json!({"action": "read", "path": "big.txt", "offset": READ_MAX}),
        );
        assert_eq!(rest, "x".repeat(10));
        assert!(file_tool(&dir, &json!({"action": "read", "path": "/etc/passwd"})).1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn endpoint_and_chunks() {
        let e = Endpoint::parse("http://host.docker.internal:8787/anthropic").unwrap();
        assert_eq!(
            (e.host.as_str(), e.port, e.prefix.as_str()),
            ("host.docker.internal", 8787, "/anthropic")
        );
        assert_eq!(dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"), b"abcde");
    }
}
