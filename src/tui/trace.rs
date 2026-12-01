//! How one event reads as a line of a trace.

use crate::event::Event;
use crate::model::RunView;

use super::format::{gap, k};

/// How a trace line is styled.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// A turn, tool call or tool result.
    Agent,
    /// Something failed: a non-200 response, a tool error, a failed open, a non-zero exit.
    Error,
    /// Syscalls, network, stream frames, proxy plumbing.
    Mechanics,
}

/// The text and tone for event `i` in the trace of `actor`.
pub fn label(rv: &RunView, actor: usize, i: usize) -> (String, Tone) {
    let r = &rv.events[i];
    let a = &rv.actors[actor];
    let turn = a
        .events
        .binary_search(&i)
        .ok()
        .and_then(|pos| rv.turn_at(actor, pos));
    let tone = if rv.is_agent_level(i) {
        Tone::Agent
    } else {
        Tone::Mechanics
    };
    let kind = r.event.kind();

    let text = match &r.event {
        Event::HttpRequest { method, bytes, .. } if r.actor == a.name => match turn {
            Some(t) => {
                // How the context grew since the previous request (the proxy's view).
                let grew =
                    rv.context_diff(actor, t.n - 1)
                        .map_or(String::new(), |d| match d.dropped {
                            0 => format!(" · +{} messages", d.added.len()),
                            n => format!(" · +{} messages, {n} dropped/rewritten", d.added.len()),
                        });
                format!("turn #{} request · {method} {}B{grew}", t.n, bytes)
            }
            None => format!("{kind} {}", r.event.summary()),
        },
        Event::SseChunk { event, .. } if event == "message_delta" => match turn {
            Some(t) => {
                let stop = t.stop_reason.as_deref().unwrap_or("?");
                match t.usage {
                    Some(u) => format!(
                        "turn #{} response · {stop} · {} in / {} out{}",
                        t.n,
                        k(u.total_in()),
                        k(u.output),
                        t.provider
                            .as_deref()
                            .map_or(String::new(), |p| format!(" · {p}"))
                            + &t.cost.map_or(String::new(), |c| format!(
                                " · {}",
                                crate::pricing::usd_short(c)
                            ))
                    ),
                    None => format!("turn #{} response · {stop}", t.n),
                }
            }
            None => format!("sse {event}"),
        },
        Event::SseChunk { event, .. } => {
            // Name what kind of content the frame carries, read from its bytes.
            let detail = crate::wire::sse_frame(&r.raw).and_then(|f| {
                let block = f
                    .data
                    .pointer("/content_block/type")
                    .or_else(|| f.data.pointer("/delta/type"));
                let name = f
                    .data
                    .pointer("/content_block/name")
                    .and_then(|n| n.as_str());
                block.and_then(|b| b.as_str()).map(|b| match name {
                    Some(n) => format!("{b} {n}"),
                    None => b.to_string(),
                })
            });
            match detail {
                Some(d) => format!("sse {event} · {d}"),
                None => format!("sse {event}"),
            }
        }
        Event::ToolCall { name, input, .. } => format!("tool_call {name} {input}"),
        // The container block: each step with the time since the step before it.
        Event::ContainerRun {
            container, backend, ..
        } => format!("container.run docker run {container} · {backend}"),
        Event::ContainerStart {
            id,
            cached,
            init_argv,
            ..
        } => {
            // The gap first: it is the fact most worth seeing, and long lines get cut.
            let mut t = format!(
                "container.start running{}",
                since_cause(rv, i, "after docker run")
            );
            if let Some(init) = init_argv.first() {
                t.push_str(&format!(" · pid 1 {init}"));
            }
            if !id.is_empty() {
                t.push_str(&format!(" · {}", &id[..id.len().min(12)]));
            }
            if let Some(c) = cached {
                t.push_str(if *c {
                    " · image cached"
                } else {
                    " · image built"
                });
            }
            t
        }
        Event::Exec { pid, argv, ppid } => {
            let parent = ppid.map_or(String::new(), |p| format!(" ← pid {p}"));
            let mut t = format!("exec pid {pid}{parent}");
            // The agent's first process: how long after the container started.
            if *ppid == Some(1)
                && let Some(start) = a
                    .events
                    .iter()
                    .find(|&&j| matches!(rv.events[j].event, Event::ContainerStart { .. }))
            {
                let s = rv.events[*start].ts_ns;
                if r.ts_ns >= s {
                    t.push_str(&format!(" · +{} after container start", gap(r.ts_ns - s)));
                }
            }
            t + "  " + &argv.join(" ")
        }
        Event::ContainerExit { code, .. } => {
            format!(
                "container.exit code {code}{}",
                since_cause(rv, i, "after start")
            )
        }
        Event::ContainerRemoved { .. } => {
            format!("container.removed{}", since_cause(rv, i, "after exit"))
        }
        Event::ToolResult {
            is_error, output, ..
        } => {
            let verdict = if *is_error { "error" } else { "ok" };
            return (
                format!("tool_result {verdict} {output:?}"),
                if *is_error { Tone::Error } else { Tone::Agent },
            );
        }
        _ => format!("{kind} {}", r.event.summary()),
    };

    let failed = match &r.event {
        Event::HttpResponse { status } => *status != 200,
        Event::Exit { code, .. } => *code != 0,
        Event::ContainerExit { code, .. } => *code != 0,
        Event::Openat { fd, .. } => *fd < 0,
        Event::SpendCheck { allowed, .. } => !allowed,
        _ => false,
    };
    (text, if failed { Tone::Error } else { tone })
}

/// ` · +246 ms <what>`: time since this event's `caused_by` event, when it is earlier.
fn since_cause(rv: &RunView, i: usize, what: &str) -> String {
    let r = &rv.events[i];
    r.caused_by
        .and_then(|id| rv.position_of(id))
        .map(|c| rv.events[c].ts_ns)
        .filter(|&t| t <= r.ts_ns)
        .map_or(String::new(), |t| {
            format!(" · +{} {what}", gap(r.ts_ns - t))
        })
}
