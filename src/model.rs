//! Everything the Swarm screens show, derived from one run's events.
//!
//! Nothing here is stored. Each number is computed from the log on load: turns are counted
//! from `http.request` events, tokens are parsed from the recorded SSE bytes, status comes from
//! `exec`/`exit`. So when real recordings replace the synthetic seed, these screens fill without
//! changes, and a number on screen can always be traced to the events that produced it.

use std::collections::HashMap;
use std::ops::Range;

use crate::event::Event;
use crate::log::Record;
use crate::pricing::{self, Pusd, Quote, Tokens};
use crate::wire::{self, Usage};

pub struct RunView {
    pub run_id: String,
    /// All events of the run, in time order.
    pub events: Vec<Record>,
    /// For each event (same index), which actor it belongs to (index into `actors`).
    pub owner: Vec<usize>,
    /// Agents first (in the order they started), then infrastructure.
    pub actors: Vec<Actor>,
    /// Per agent: how far its container's clock was ahead of this Mac's, as measured, and
    /// subtracted from its syscall times (see `align_clocks`).
    pub clock_offsets: HashMap<String, i64>,
    /// Event id → index in `events`.
    by_id: HashMap<i64, usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorKind {
    /// Something we launched: it has an `exec`.
    Agent,
    /// The proxy, the launcher: shared machinery that serves every agent.
    Infra,
}

pub struct Actor {
    pub name: String,
    pub kind: ActorKind,
    /// Indices into `RunView::events` of everything attributed to this actor, in time order.
    /// For an agent this includes work other actors did on its behalf (the proxy's DNS/TLS/
    /// forwarding for its requests, the launcher starting its container).
    pub events: Vec<usize>,
    pub turns: Vec<Turn>,
    pub stats: Stats,
}

pub struct Turn {
    /// 1-based.
    pub n: usize,
    /// Positions in `Actor::events`: from the connect that carried this turn's request (or the
    /// request itself) up to the next turn.
    pub slice: Range<usize>,
    /// Position in `Actor::events` of the agent's request that opened the turn.
    pub request: usize,
    pub model: Option<String>,
    /// HTTP status of the response, if one arrived.
    pub status: Option<u16>,
    pub stop_reason: Option<String>,
    /// None when the stream carried no usage (e.g. the request failed). While a reply is still
    /// streaming this holds `message_start`'s counts.
    pub usage: Option<Usage>,
    /// The final usage arrived (`message_delta`). Only then is the turn priced.
    pub complete: bool,
    /// Picodollars. None until the turn is complete, or when no price applies.
    pub cost: Option<Pusd>,
    /// How `cost` was computed: the proxy's recorded `cost` event, or for runs recorded before
    /// it existed, the same calculation redone at replay (`cost_recorded` false).
    pub quote: Option<Quote>,
    pub cost_recorded: bool,
    /// Request sent → last byte of the response.
    pub latency_ns: Option<u64>,
    /// Names of tools called during this turn.
    pub tools: Vec<String>,
    pub context_window: Option<u64>,
    /// Host the proxy forwarded this turn to (e.g. `api.deepseek.com`): which provider answered.
    pub provider: Option<String>,
    /// The full URL the proxy forwarded to (picks the price data's provider).
    pub upstream_url: Option<String>,
}

/// One content block of a model reply (thinking, answer text, a tool call), reassembled from
/// the recorded stream frames each time it is asked for. Never stored, so it can't drift from
/// the bytes it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// The block's `index` in the stream.
    pub index: u64,
    /// `thinking`, `text`, `tool_use`, … as the provider labelled it.
    pub kind: String,
    /// Tool name, for `tool_use`.
    pub name: Option<String>,
    /// Everything the deltas carried, concatenated in arrival order. For `tool_use` this is
    /// the tool input JSON as streamed.
    pub text: String,
    /// Event indices of the frames this block was built from (start + deltas), in order.
    pub frames: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Running,
    Exited(i32),
    /// Infrastructure has no process status of its own in the log.
    Infra,
}

pub struct Stats {
    pub status: Status,
    /// Picodollars.
    pub cost: Option<Pusd>,
    pub turns: usize,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cache_pct: Option<f64>,
    /// None when this actor recorded no loop events at all, so "0" would be a guess.
    pub tool_calls: Option<usize>,
    pub errors: usize,
    /// Turns whose request rewrote or dropped earlier messages (see `ContextDiff::dropped`).
    /// None until the agent has two requests to compare.
    pub compactions: Option<usize>,
    pub alive_ns: Option<u64>,
    /// The agent that spawned this one (`agent.spawn`), if any.
    pub parent: Option<String>,
    /// The agent's container: name, and the short ID when the backend reported one.
    pub container: Option<String>,
}

/// Request N against request N−1 of one agent: what the harness sent the model this time
/// that it didn't last time.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextDiff {
    pub prev_turn: usize,
    pub prev_bytes: usize,
    pub cur_bytes: usize,
    /// Messages carried over unchanged, from the start.
    pub kept: usize,
    /// Earlier messages that are no longer there unchanged (removed or rewritten): a
    /// compaction or other context rewrite.
    pub dropped: usize,
    /// Messages after the unchanged prefix.
    pub added: Vec<serde_json::Value>,
    /// Other top-level request fields that differ (`system`, `tools`, `max_tokens`, …).
    pub changed_keys: Vec<String>,
}

/// One line of a trace: an event and how far to indent it under its cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceItem {
    pub event: usize,
    pub depth: u8,
    /// Set for an assembled content block (thinking, answer, tool call) shown in place of its
    /// stream frames: the block's stream `index`. `event` is then the block's first frame.
    pub block: Option<u64>,
}

impl RunView {
    /// Build from one run's events (as `LogReader::events` returns them: time order).
    pub fn build(run_id: &str, events: Vec<Record>) -> RunView {
        let (events, clock_offsets) = align_clocks(events);
        let by_id: HashMap<i64, usize> =
            events.iter().enumerate().map(|(i, r)| (r.id, i)).collect();

        // Actors in order of first appearance; agents are those with an `exec`.
        let mut names: Vec<String> = vec![];
        for r in &events {
            if !names.contains(&r.actor) {
                names.push(r.actor.clone());
            }
        }
        let is_agent = |name: &str| {
            events
                .iter()
                .any(|r| r.actor == name && matches!(r.event, Event::Exec { .. }))
        };
        let (mut agents, infra): (Vec<String>, Vec<String>) =
            names.into_iter().partition(|n| is_agent(n));
        let first_exec = |name: &str| {
            events
                .iter()
                .position(|r| r.actor == name && matches!(r.event, Event::Exec { .. }))
        };
        agents.sort_by_key(|n| first_exec(n));
        let agent_count = agents.len();
        let names: Vec<String> = agents.into_iter().chain(infra).collect();
        let index: HashMap<&str, usize> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i))
            .collect();

        // Attribute each event to an actor.
        let mut owner_memo: Vec<Option<usize>> = vec![None; events.len()];
        for i in 0..events.len() {
            owner_of(i, &events, &by_id, &index, agent_count, &mut owner_memo, 0);
        }
        let owner: Vec<usize> = owner_memo
            .into_iter()
            .map(|o| o.expect("every event resolved"))
            .collect();

        let mut actors: Vec<Actor> = names
            .iter()
            .enumerate()
            .map(|(a, name)| Actor {
                name: name.clone(),
                kind: if a < agent_count {
                    ActorKind::Agent
                } else {
                    ActorKind::Infra
                },
                events: (0..events.len()).filter(|&i| owner[i] == a).collect(),
                turns: vec![],
                stats: empty_stats(),
            })
            .collect();

        for actor in &mut actors {
            if actor.kind == ActorKind::Agent {
                actor.turns = turns(actor, &events, &by_id);
            }
            actor.stats = stats(actor, &events);
        }

        let mut rv = RunView {
            run_id: run_id.to_string(),
            events,
            owner,
            actors,
            clock_offsets,
            by_id,
        };
        // Compactions: turns whose request didn't carry the previous conversation over
        // unchanged. Known only once an agent has two comparable requests.
        for a in 0..rv.actors.len() {
            let diffs: Vec<ContextDiff> = (1..rv.actors[a].turns.len())
                .filter_map(|t| rv.context_diff(a, t))
                .collect();
            if !diffs.is_empty() {
                rv.actors[a].stats.compactions =
                    Some(diffs.iter().filter(|d| d.dropped > 0).count());
            }
        }
        rv
    }

    pub fn agents(&self) -> impl Iterator<Item = &Actor> {
        self.actors.iter().filter(|a| a.kind == ActorKind::Agent)
    }

    /// Is this event shown in a trace with mechanics off? Turns, tool calls and results,
    /// searches, scores and errors are; everything else (syscalls, DNS, TLS, stream frames…) is mechanics.
    pub fn is_agent_level(&self, i: usize) -> bool {
        let r = &self.events[i];
        let actor = &self.actors[self.owner[i]];
        if actor.kind != ActorKind::Agent {
            return false;
        }
        match &r.event {
            Event::HttpRequest { .. } => r.actor == actor.name,
            Event::SseChunk { event, .. } => event == "message_delta",
            Event::ToolCall { .. } | Event::ToolResult { .. } => true,
            // What the agent searched for and found, what it said on stderr, how it scored.
            Event::SearchRequest { .. }
            | Event::SearchResult { .. }
            | Event::SurfaceOp { .. }
            | Event::FetchRequest { .. }
            | Event::FetchResult { .. }
            | Event::AgentStderr { .. } => true,
            Event::HttpResponse { status } => *status != 200,
            Event::Exit { code, .. } => *code != 0,
            _ => false,
        }
    }

    /// The events of one actor's trace (its whole timeline, or a slice of positions in
    /// `Actor::events`). With `mechanics` off only agent-level events are kept. Infrastructure
    /// has no agent-level events, so its trace always shows everything.
    pub fn trace(
        &self,
        actor: usize,
        slice: Option<Range<usize>>,
        mechanics: bool,
    ) -> Vec<TraceItem> {
        let a = &self.actors[actor];
        let positions = slice.unwrap_or(0..a.events.len());
        let show_all = mechanics || a.kind == ActorKind::Infra;
        let mut items: Vec<TraceItem> = a.events[positions.clone()]
            .iter()
            .filter(|&&i| show_all || self.is_agent_level(i))
            .map(|&i| TraceItem {
                event: i,
                // Infrastructure traces don't show the agent events their causes hang from.
                depth: if show_all && a.kind == ActorKind::Agent {
                    self.depth(i)
                } else {
                    0
                },
                block: None,
            })
            .collect();
        // At the agent level, each reply's content appears as whole blocks (thinking, answer,
        // tool calls), placed where their first frame arrived. With mechanics on, the frames
        // themselves are shown instead.
        if !show_all {
            for turn in a.turns.iter().filter(|t| positions.contains(&t.request)) {
                for b in self.blocks(actor, turn) {
                    items.push(TraceItem {
                        event: b.frames[0],
                        depth: 0,
                        block: Some(b.index),
                    });
                }
            }
            items.sort_by_key(|it| (self.events[it.event].ts_ns, it.event));
        }
        items
    }

    /// How many `caused_by` steps separate a mechanics event from the nearest agent-level
    /// event above it (capped at 3 so deep chains stay readable). Agent-level events and
    /// events with no agent-level cause are at 0.
    fn depth(&self, i: usize) -> u8 {
        if self.is_agent_level(i) {
            return 0;
        }
        let mut cur = i;
        for hops in 1..=16u8 {
            let Some(cause) = self.events[cur]
                .caused_by
                .and_then(|id| self.position_of(id))
            else {
                return self.inside_tool_call(i).map_or(0, |_| 1);
            };
            if self.is_agent_level(cause) {
                return hops.min(3);
            }
            cur = cause;
        }
        0
    }

    /// The tool call an agent's own syscall happened during, if any: between the agent's
    /// `tool.call` and its matching `tool.result`, by time. Syscalls and tool reports arrive on
    /// separate channels (strace's file, the agent's stdout), so this link is derived from
    /// their times rather than recorded. A single-threaded agent does nothing else meanwhile.
    pub fn inside_tool_call(&self, i: usize) -> Option<usize> {
        let r = &self.events[i];
        if r.layer != "os" {
            return None;
        }
        let a = &self.actors[self.owner[i]];
        if a.kind != ActorKind::Agent || r.actor != a.name {
            return None;
        }
        let mut open: Option<(usize, &str)> = None;
        for &j in &a.events {
            let e = &self.events[j];
            if e.ts_ns > r.ts_ns {
                break;
            }
            match &e.event {
                Event::ToolCall { id, .. } => open = Some((j, id.as_str())),
                Event::ToolResult { id, .. } if open.is_some_and(|(_, o)| o == id) => open = None,
                _ => {}
            }
        }
        open.map(|(j, _)| j)
    }

    /// What changed in the context between this agent's request for turn `n` and the one
    /// before, read from the two recorded request bodies (the proxy's view, not the agent's
    /// account). None for the first turn or bodies that aren't JSON.
    pub fn context_diff(&self, actor: usize, turn_idx: usize) -> Option<ContextDiff> {
        let a = &self.actors[actor];
        let prev = a.turns.get(turn_idx.checked_sub(1)?)?;
        let cur = a.turns.get(turn_idx)?;
        let body = |t: &Turn| {
            let raw = &self.events[a.events[t.request]].raw;
            Some((wire::http_body(raw).len(), wire::http_json(raw)?))
        };
        let (prev_bytes, p) = body(prev)?;
        let (cur_bytes, c) = body(cur)?;
        let empty = vec![];
        let pm = p
            .get("messages")
            .and_then(|m| m.as_array())
            .unwrap_or(&empty);
        let cm = c
            .get("messages")
            .and_then(|m| m.as_array())
            .unwrap_or(&empty);
        let kept = pm.iter().zip(cm).take_while(|(x, y)| x == y).count();
        let mut changed_keys: Vec<String> = p
            .as_object()
            .into_iter()
            .flatten()
            .chain(c.as_object().into_iter().flatten())
            .map(|(k, _)| k.clone())
            .filter(|k| k != "messages" && p.get(k) != c.get(k))
            .collect();
        changed_keys.sort();
        changed_keys.dedup();
        Some(ContextDiff {
            prev_turn: prev.n,
            prev_bytes,
            cur_bytes,
            kept,
            dropped: pm.len() - kept,
            added: cm[kept..].to_vec(),
            changed_keys,
        })
    }

    /// Index in `events` of the event with this id.
    pub fn position_of(&self, id: i64) -> Option<usize> {
        self.by_id.get(&id).copied()
    }

    /// The content blocks of one turn's reply, in stream order, assembled from its SSE frames.
    pub fn blocks(&self, actor: usize, turn: &Turn) -> Vec<Block> {
        let a = &self.actors[actor];
        let mut blocks: Vec<Block> = vec![];
        for &i in &a.events[turn.slice.clone()] {
            let r = &self.events[i];
            if !matches!(r.event, Event::SseChunk { .. }) {
                continue;
            }
            let Some(frame) = wire::sse_frame(&r.raw) else {
                continue;
            };
            let d = &frame.data;
            let Some(index) = d.get("index").and_then(|v| v.as_u64()) else {
                continue;
            };
            let str_at = |p: &str| d.pointer(p).and_then(|v| v.as_str()).unwrap_or_default();
            let (kind, name, text) = match d.get("type").and_then(|t| t.as_str()) {
                Some("content_block_start") => {
                    let cb = "/content_block";
                    let kind = str_at(&format!("{cb}/type"));
                    let name = d
                        .pointer("/content_block/name")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    // A start frame can already carry text.
                    let text = format!(
                        "{}{}",
                        str_at(&format!("{cb}/thinking")),
                        str_at(&format!("{cb}/text"))
                    );
                    (kind.to_string(), name, text)
                }
                Some("content_block_delta") => {
                    // A delta's type names its block's kind, for streams that skip the start frame.
                    let kind = match str_at("/delta/type") {
                        "thinking_delta" => "thinking",
                        "text_delta" => "text",
                        "input_json_delta" => "tool_use",
                        other => other,
                    };
                    let text = format!(
                        "{}{}{}",
                        str_at("/delta/thinking"),
                        str_at("/delta/text"),
                        str_at("/delta/partial_json")
                    );
                    (kind.to_string(), None, text)
                }
                _ => continue,
            };
            match blocks.iter_mut().find(|b| b.index == index) {
                Some(b) => {
                    b.text.push_str(&text);
                    b.frames.push(i);
                    if b.name.is_none() {
                        b.name = name;
                    }
                }
                None => blocks.push(Block {
                    index,
                    kind,
                    name,
                    text,
                    frames: vec![i],
                }),
            }
        }
        blocks
    }

    /// The turn (of this actor) whose slice contains this position in `Actor::events`.
    pub fn turn_at(&self, actor: usize, pos: usize) -> Option<&Turn> {
        self.actors[actor]
            .turns
            .iter()
            .find(|t| t.slice.contains(&pos))
    }
}

/// Put every event on one clock.
///
/// Syscalls come from strace inside the agent's container, and container start/exit times
/// from Docker; both carry the container VM's clock. Everything else carries this Mac's. The two drift apart by about a millisecond, enough to
/// show an agent's request before the syscalls that sent it.
///
/// Each proxied connection measures the gap. The agent's `connect()` (container clock) happens
/// just before the proxy's `accept()` (Mac clock), linked by `caused_by`. So
/// `connect − accept = offset − network latency`, and the largest such value over a run is the
/// tightest lower bound on the offset. That offset is subtracted from the agent's syscall
/// times (`ts_ns` only; `wall_ns` stays as recorded) and events are re-sorted.
///
/// Logs without `accept` events (the synthetic seeds) pass through unchanged.
fn align_clocks(mut events: Vec<Record>) -> (Vec<Record>, HashMap<String, i64>) {
    let by_id: HashMap<i64, usize> = events.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
    let mut offsets: HashMap<String, i64> = HashMap::new();
    for r in &events {
        let Event::Accept { .. } = r.event else {
            continue;
        };
        let Some(c) = r
            .caused_by
            .and_then(|id| by_id.get(&id))
            .map(|&c| &events[c])
        else {
            continue;
        };
        if let Event::Connect { .. } = c.event {
            let sample = c.wall_ns - r.wall_ns;
            let entry = offsets.entry(c.actor.clone()).or_insert(sample);
            *entry = (*entry).max(sample);
        }
    }
    if offsets.is_empty() {
        return (events, offsets);
    }
    for r in &mut events {
        // On the VM's clock: the agent's own os/net/loop events (strace and the agent itself), and
        // the container's start and exit (Docker's `StartedAt`/`FinishedAt`). A container.start
        // without an `id` predates that and was stamped on this Mac.
        let vm_clock_agent = match &r.event {
            Event::ContainerStart { agent, id, .. } if !id.is_empty() => Some(agent.as_str()),
            Event::ContainerExit { agent, .. } => Some(agent.as_str()),
            // os/net: from strace. loop: the agent's own reports, stamped by its own clock.
            _ if matches!(r.layer.as_str(), "os" | "net" | "loop") => Some(r.actor.as_str()),
            _ => None,
        };
        if let Some(&off) = vm_clock_agent.and_then(|a| offsets.get(a)) {
            r.ts_ns = (r.ts_ns as i64 - off).max(0) as u64;
        }
    }
    events.sort_by_key(|r| (r.ts_ns, r.id));
    (events, offsets)
}

/// Resolve who an event belongs to:
/// 1. an agent's own events are the agent's;
/// 2. shared events (the spend check) stay with the actor that did them;
/// 3. events that name the agent they were for (credential, container start) go to it;
/// 4. otherwise follow `caused_by`: the proxy's DNS for an agent's request is the agent's;
/// 5. anything left belongs to the actor that did it.
fn owner_of(
    i: usize,
    events: &[Record],
    by_id: &HashMap<i64, usize>,
    index: &HashMap<&str, usize>,
    agent_count: usize,
    memo: &mut Vec<Option<usize>>,
    depth: u32,
) -> usize {
    if let Some(o) = memo[i] {
        return o;
    }
    let r = &events[i];
    let own = index[r.actor.as_str()];
    let is_agent = |a: usize| a < agent_count;
    let o = if is_agent(own) || r.event.is_shared() {
        own
    } else if let Some(a) = r
        .event
        .on_behalf_of()
        .and_then(|n| index.get(n))
        .filter(|&&a| is_agent(a))
    {
        *a
    } else if let Some(&c) = r
        .caused_by
        .and_then(|id| by_id.get(&id))
        .filter(|_| depth < 64)
    {
        let co = owner_of(c, events, by_id, index, agent_count, memo, depth + 1);
        if is_agent(co) { co } else { own }
    } else {
        own
    };
    memo[i] = Some(o);
    o
}

fn turns(actor: &Actor, events: &[Record], by_id: &HashMap<i64, usize>) -> Vec<Turn> {
    // Positions (in `actor.events`) of the agent's own requests: one per turn.
    let requests: Vec<usize> = actor
        .events
        .iter()
        .enumerate()
        .filter(|(_, i)| {
            let r = &events[**i];
            r.actor == actor.name && matches!(r.event, Event::HttpRequest { .. })
        })
        .map(|(pos, _)| pos)
        .collect();

    // A turn starts at its request, or earlier at the connection that carried it: follow
    // `caused_by` back through `accept`/`connect` (request ← proxy accept ← agent connect)
    // while the cause belongs to this agent and comes after the previous request.
    let starts: Vec<usize> = requests
        .iter()
        .enumerate()
        .map(|(k, &pos)| {
            let floor = if k == 0 { 0 } else { requests[k - 1] + 1 };
            let mut start = pos;
            let mut cur = actor.events[pos];
            for _ in 0..4 {
                let Some(cpos) = events[cur]
                    .caused_by
                    .and_then(|id| by_id.get(&id))
                    .filter(|&&c| {
                        matches!(
                            events[c].event,
                            Event::Accept { .. } | Event::Connect { .. }
                        )
                    })
                    .and_then(|c| actor.events.binary_search(c).ok())
                    .filter(|&cpos| cpos >= floor && cpos < start)
                else {
                    break;
                };
                start = cpos;
                cur = actor.events[cpos];
            }
            start
        })
        .collect();

    starts
        .iter()
        .enumerate()
        .map(|(k, &start)| {
            let end = starts.get(k + 1).copied().unwrap_or(actor.events.len());
            let request = &events[actor.events[requests[k]]];
            let mut turn = Turn {
                n: k + 1,
                slice: start..end,
                request: requests[k],
                model: wire::http_json(&request.raw)
                    .and_then(|b| b.get("model").and_then(|m| m.as_str()).map(String::from)),
                status: None,
                stop_reason: None,
                usage: None,
                complete: false,
                cost: None,
                quote: None,
                cost_recorded: false,
                latency_ns: None,
                tools: vec![],
                context_window: None,
                provider: None,
                upstream_url: None,
            };
            let mut last_byte = None;
            for &i in &actor.events[start..end] {
                let r = &events[i];
                match &r.event {
                    Event::HttpResponse { status } if turn.status.is_none() => {
                        turn.status = Some(*status);
                        last_byte = Some(r.ts_ns);
                    }
                    Event::SseChunk { .. } => {
                        last_byte = Some(r.ts_ns);
                        let Some(frame) = wire::sse_frame(&r.raw) else {
                            continue;
                        };
                        if let Some(m) = frame
                            .data
                            .pointer("/message/model")
                            .and_then(|m| m.as_str())
                        {
                            turn.model = Some(m.to_string());
                        }
                        if let Some(s) = frame
                            .data
                            .pointer("/delta/stop_reason")
                            .and_then(|s| s.as_str())
                        {
                            turn.stop_reason = Some(s.to_string());
                        }
                        if let Some(u) = wire::frame_usage(&frame) {
                            turn.usage.get_or_insert_with(Usage::default).merge(u);
                        }
                        if frame.event.as_deref() == Some("message_delta") {
                            turn.complete = true;
                        }
                    }
                    Event::ToolCall { name, .. } => turn.tools.push(name.clone()),
                    // The proxy's forward of this turn's request names the provider's host.
                    Event::Cost(q) => {
                        turn.quote = Some((**q).clone());
                        turn.cost_recorded = true;
                    }
                    Event::HttpRequest { url, .. }
                        if r.actor != actor.name && turn.provider.is_none() =>
                    {
                        turn.upstream_url = Some(url.clone());
                        turn.provider = url
                            .split("://")
                            .nth(1)
                            .and_then(|rest| rest.split(['/', ':']).next())
                            .map(String::from);
                    }
                    _ => {}
                }
            }
            turn.latency_ns = last_byte.map(|t| t.saturating_sub(request.ts_ns));
            // No recorded cost (runs before 2026-10-23): price it now, the same way, at the
            // request's send time.
            if turn.quote.is_none()
                && turn.complete
                && let (Some(u), Some(url), Some(model)) =
                    (turn.usage, &turn.upstream_url, &turn.model)
            {
                turn.quote = Some(pricing::quote(
                    url,
                    model,
                    request.wall_ns,
                    Tokens::from_anthropic(&u),
                ));
            }
            turn.cost = turn.quote.as_ref().and_then(|q| q.total());
            turn.context_window = turn.quote.as_ref().and_then(|q| q.context_window);
            turn
        })
        .collect()
}

fn empty_stats() -> Stats {
    Stats {
        status: Status::Infra,
        cost: None,
        turns: 0,
        tokens_in: 0,
        tokens_out: 0,
        cache_pct: None,
        tool_calls: None,
        errors: 0,
        compactions: None,
        alive_ns: None,
        parent: None,
        container: None,
    }
}

fn stats(actor: &Actor, events: &[Record]) -> Stats {
    let mut s = empty_stats();
    if actor.kind == ActorKind::Infra {
        return s;
    }
    let own = |i: &&usize| events[**i].actor == actor.name;
    // Spawned by another agent? (Recorded among the parent's events.)
    s.parent = events.iter().find_map(|r| match &r.event {
        Event::AgentSpawn { parent, child, .. } if *child == actor.name => Some(parent.clone()),
        _ => None,
    });

    // Status: the first process started decides; its exit ends the agent.
    let root = actor
        .events
        .iter()
        .filter(own)
        .find_map(|&i| match &events[i].event {
            Event::Exec { pid, .. } => Some((*pid, events[i].ts_ns)),
            _ => None,
        });
    let exit = root.and_then(|(root_pid, _)| {
        actor
            .events
            .iter()
            .filter(own)
            .find_map(|&i| match &events[i].event {
                Event::Exit { pid, code } if *pid == root_pid => Some((*code, events[i].ts_ns)),
                _ => None,
            })
    });
    // A woken agent runs again in a new container: what decides is whether its last wake came
    // after its last exit (a fresh container's first process has the same pid).
    let last_exit = root.and_then(|(root_pid, _)| {
        actor
            .events
            .iter()
            .filter(own)
            .rev()
            .find_map(|&i| match &events[i].event {
                Event::Exit { pid, code } if *pid == root_pid => Some((*code, events[i].ts_ns)),
                _ => None,
            })
    });
    let last_wake = actor
        .events
        .iter()
        .rev()
        .find_map(|&i| match &events[i].event {
            Event::AgentWake { .. } => Some(events[i].ts_ns),
            _ => None,
        });
    s.status = match (last_exit, last_wake) {
        (Some((_, exited)), Some(woken)) if woken > exited => Status::Running,
        (Some((code, _)), _) => Status::Exited(code),
        (None, _) => Status::Running,
    };
    let last_ts = actor.events.last().map(|&i| events[i].ts_ns);
    s.alive_ns = root.and_then(|(_, start)| {
        exit.map(|(_, t)| t)
            .or(last_ts)
            .map(|end| end.saturating_sub(start))
    });

    // Model numbers, summed over turns. Tokens include a reply still streaming; cost counts
    // only complete turns, and is unknown if any complete turn is unpriced.
    s.turns = actor.turns.len();
    let mut cost: Option<Pusd> = Some(0);
    let mut cache_read = 0;
    for t in &actor.turns {
        if let Some(u) = t.usage {
            s.tokens_in += u.total_in();
            s.tokens_out += u.output;
            cache_read += u.cache_read;
            if t.complete {
                cost = match (cost, t.cost) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
            }
        }
    }
    s.cost = cost;
    s.cache_pct = (s.tokens_in > 0).then(|| 100.0 * cache_read as f64 / s.tokens_in as f64);

    let has_loop_events = actor.events.iter().any(|&i| {
        matches!(
            events[i].event,
            Event::ToolCall { .. } | Event::ToolResult { .. }
        )
    });
    s.tool_calls = has_loop_events.then(|| {
        actor
            .events
            .iter()
            .filter(|&&i| matches!(events[i].event, Event::ToolCall { .. }))
            .count()
    });

    s.container = actor
        .events
        .iter()
        .rev()
        .find_map(|&i| match &events[i].event {
            Event::ContainerStart { container, id, .. } if !id.is_empty() => {
                Some(format!("{container} ({})", &id[..id.len().min(12)]))
            }
            Event::ContainerStart { container, .. } | Event::ContainerRun { container, .. } => {
                Some(container.clone())
            }
            _ => None,
        });

    s.errors = actor
        .events
        .iter()
        .filter(|&&i| match &events[i].event {
            Event::HttpResponse { status } => *status != 200,
            Event::ToolResult { is_error, .. } => *is_error,
            Event::Exit { code, .. } => *code != 0,
            _ => false,
        })
        .count();
    s
}
