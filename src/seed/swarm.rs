//! `synthetic-swarm`: 40 agents, each in its own container, looping over model calls and a
//! file tool, with no coordination. Some fail, some are still running.
//!
//! Events are first planned in memory per agent, then sorted by time and written in that
//! order. That keeps ids in time order, and lets the proxy's spend checks carry the total spent
//! *up to that moment* across all agents, as a real proxy would.

use anyhow::Result;
use serde_json::json;

use super::{WALL_START_NS, time_of_day};
use crate::event::Event;
use crate::log::{NewRecord, SqliteLog};
use crate::pricing::{PUSD_PER_USD, Pusd, usd_exact};

pub const RUN_ID: &str = "synthetic-swarm";
const AGENTS: u64 = 40;
const MODEL: &str = "deepseek-v4-flash";
const IMAGE: &str = "commonkernel-agent:synthetic";
const CAP: Pusd = 5 * PUSD_PER_USD;
const UPSTREAM: &str = "https://api.deepseek.com/anthropic/v1/messages";
/// One hour after the single-call run, so the two don't overlap in wall time.
const WALL_OFFSET_NS: i64 = 3_600_000_000_000;

/// Small deterministic generator, so the seed (and the snapshots) are identical every time.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % n.max(1)
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// An event waiting to be written. `cause` is an index into the plan, resolved to a database
/// id at write time.
struct Planned {
    us: u64,
    actor: String,
    event: Event,
    raw: Vec<u8>,
    cause: Option<usize>,
}

#[derive(Default)]
struct Plan(Vec<Planned>);
impl Plan {
    fn add(
        &mut self,
        us: u64,
        actor: &str,
        event: Event,
        raw: impl Into<Vec<u8>>,
        cause: Option<usize>,
    ) -> usize {
        self.0.push(Planned {
            us,
            actor: actor.to_string(),
            event,
            raw: raw.into(),
            cause,
        });
        self.0.len() - 1
    }
}

/// strace-style line for a synthetic syscall at `us` into the run.
fn strace(us: u64, pid: u32, call: &str) -> String {
    let wall = WALL_START_NS + WALL_OFFSET_NS + us as i64 * 1000;
    format!("{pid}     {} {call}", time_of_day(wall))
}

pub fn seed(log: &SqliteLog) -> Result<usize> {
    let mut rng = Rng(42);
    let mut plan = Plan::default();

    let image = plan.add(
        0,
        "launcher",
        Event::ImageReady {
            image: IMAGE.into(),
            built: false,
        },
        format!("docker image inspect {IMAGE} → sha256:5f1c09a2e7b4"),
        None,
    );

    for a in 1..=AGENTS {
        plan_agent(&mut plan, &mut rng, a, image);
    }

    // Write in time order. Ties keep plan order, so a cause always lands before its effects.
    let mut order: Vec<usize> = (0..plan.0.len()).collect();
    order.sort_by_key(|&i| (plan.0[i].us, i));
    let mut ids = vec![0i64; plan.0.len()];
    let mut spent: Pusd = 0;
    for i in order {
        let p = &mut plan.0[i];
        // The proxy's spend check reports what had been spent when it ran.
        if let Event::SpendCheck {
            spent_usd,
            spent_pusd,
            ..
        } = &mut p.event
        {
            *spent_usd = spent as f64 / PUSD_PER_USD as f64;
            *spent_pusd = Some(spent as i64);
            p.raw = format!(
                "spent {} of {} today → allowed",
                usd_exact(spent),
                usd_exact(CAP)
            )
            .into_bytes();
        }
        if let Event::Cost(q) = &p.event {
            spent += q.total().unwrap_or(0);
        }
        let ts_ns = p.us * 1000;
        ids[i] = log.append(NewRecord {
            ts_ns,
            wall_ns: WALL_START_NS + WALL_OFFSET_NS + ts_ns as i64,
            run_id: RUN_ID,
            actor: &p.actor,
            event: p.event.clone(),
            raw: &p.raw,
            caused_by: p.cause.map(|c| ids[c]),
        })?;
    }
    Ok(plan.0.len())
}

/// How this agent's run ends.
#[derive(PartialEq)]
enum Ending {
    Done,
    /// The last model call fails with a 500 and the agent exits 1.
    Crashed,
    /// Still streaming its last reply when the log ends.
    Running,
}

fn plan_agent(plan: &mut Plan, rng: &mut Rng, a: u64, image: usize) {
    let name = format!("a{a:02}");
    let port = 8800 + a as u16;
    let ending = match a {
        _ if a % 13 == 5 => Ending::Crashed,
        _ if a % 11 == 3 => Ending::Running,
        _ => Ending::Done,
    };
    let mut t = 50_000 + a * 180_000 + rng.below(120_000);

    plan.add(
        t,
        "launcher",
        Event::Credential {
            source: "env-file".into(),
            reference: ".env:DEEPSEEK_API_KEY".into(),
            for_actor: name.clone(),
            mode: "proxy-injected".into(),
        },
        "resolved .env:DEEPSEEK_API_KEY (value not recorded)",
        None,
    );
    plan.add(
        t + 400,
        "proxy",
        Event::Listen {
            addr: format!("0.0.0.0:{port}"),
            for_actor: Some(name.clone()),
        },
        format!("listening on 0.0.0.0:{port} for {name}"),
        None,
    );
    // Container lifecycle: docker run → started (~150 ms later) → strace starts the agent.
    let container = format!("ck-{RUN_ID}-{name}");
    // 64 hex digits like a real container ID, distinct per agent from its first digits.
    let id = format!("{:016x}", a.wrapping_mul(0x9E37_79B9_7F4A_7C15)).repeat(4);
    let docker_argv = format!(
        "docker run --name {container} --cap-add SYS_PTRACE --security-opt seccomp=unconfined {IMAGE} strace -f -ttt -o /ck/strace.log -- agent --task t{a:02}"
    );
    let run = plan.add(
        t + 2_000,
        "launcher",
        Event::ContainerRun {
            agent: name.clone(),
            backend: "local-orbstack".into(),
            container: container.clone(),
            argv: docker_argv.split(' ').map(String::from).collect(),
        },
        docker_argv.clone(),
        Some(image),
    );
    let task = format!("t{a:02}");
    let (start_event, start_raw) =
        super::container_start(&name, &container, &id, &["agent", "--task", &task]);
    let started = plan.add(
        t + 150_000 + rng.below(60_000),
        "launcher",
        start_event,
        start_raw,
        Some(run),
    );
    t = plan.0[started].us + 80_000 + rng.below(40_000);
    let exec = plan.add(
        t,
        &name,
        Event::Exec {
            pid: 7,
            argv: vec!["agent".into(), "--task".into(), task.clone()],
            ppid: Some(1),
        },
        strace(t, 7, &format!(r#"execve("/usr/local/bin/agent", ["agent", "--task", "t{a:02}"], 0x7ffc1e2a9b40 /* 6 vars */) = 0"#)),
        Some(run),
    );

    let turns = 3 + rng.below(10);
    let mut context = 1_800 + rng.below(1_500);
    let mut cached = 0;
    let mut messages = 1;
    for k in 1..=turns {
        let last = k == turns;
        t += 30_000;
        let conn = plan.add(
            t,
            &name,
            Event::Connect {
                addr: "0.250.250.254".into(),
                port,
            },
            strace(t, 7, &format!(r#"connect(4, {{sa_family=AF_INET, sin_port=htons({port}), sin_addr=inet_addr("0.250.250.254")}}, 16) = 0"#)),
            Some(exec),
        );
        let body = json!({
            "model": MODEL,
            "max_tokens": 4096,
            "stream": true,
            "system": format!("You are agent {name}."),
            "messages": (0..messages).map(|m| json!({
                "role": if m % 2 == 0 { "user" } else { "assistant" },
                "content": format!("message {}", m + 1),
            })).collect::<Vec<_>>(),
        })
        .to_string();
        let path = "/anthropic/v1/messages";
        let req = plan.add(
            t + 300,
            &name,
            Event::HttpRequest {
                method: "POST".into(),
                url: format!("http://host.docker.internal:{port}{path}"),
                bytes: body.len() as u64,
            },
            format!(
                "POST {path} HTTP/1.1\r\nHost: host.docker.internal:{port}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            ),
            Some(conn),
        );
        plan.add(
            t + 500,
            "proxy",
            Event::SpendCheck {
                spent_usd: 0.0, // filled in at write time
                cap_usd: CAP as f64 / PUSD_PER_USD as f64,
                allowed: true,
                spent_pusd: None,
                cap_pusd: Some(CAP as i64),
            },
            "",
            Some(req),
        );
        // The proxy opens one upstream connection per agent and reuses it.
        let mut up_cause = req;
        if k == 1 {
            let dns = plan.add(
                t + 900,
                "proxy",
                Event::Dns {
                    name: "api.deepseek.com".into(),
                    addrs: vec!["3.165.102.17".into(), "3.165.102.64".into()],
                },
                "api.deepseek.com. 60 IN A 3.165.102.17\napi.deepseek.com. 60 IN A 3.165.102.64",
                Some(req),
            );
            let tcp = plan.add(
                t + 8_000,
                "proxy",
                Event::Connect {
                    addr: "3.165.102.17".into(),
                    port: 443,
                },
                "connect 3.165.102.17:443 ok",
                Some(dns),
            );
            up_cause = plan.add(
                t + 18_000,
                "proxy",
                Event::Tls {
                    version: "TLS 1.3".into(),
                    cipher: "TLS_AES_128_GCM_SHA256".into(),
                    cert_cn: "*.deepseek.com".into(),
                    issuer: "Amazon RSA 2048 M01".into(),
                    chain: vec![],
                },
                "subject=CN=*.deepseek.com\nissuer=C=US, O=Amazon, CN=Amazon RSA 2048 M01",
                Some(tcp),
            );
        }
        t += 19_000;
        let up = plan.add(
            t,
            "proxy",
            Event::HttpRequest {
                method: "POST".into(),
                url: format!("https://api.deepseek.com{path}"),
                bytes: body.len() as u64,
            },
            format!(
                ":method: POST\n:path: {path}\n:authority: api.deepseek.com\nx-api-key: [redacted]\nanthropic-version: 2023-06-01\ncontent-type: application/json\n\n{body}"
            ),
            Some(up_cause),
        );

        t += 300_000 + rng.below(600_000);
        let fail_status = if last && ending == Ending::Crashed {
            Some(500)
        } else if !last && rng.chance(4) {
            Some(429)
        } else {
            None
        };
        if let Some(status) = fail_status {
            let reason = if status == 500 {
                "internal_server_error"
            } else {
                "rate_limit_error"
            };
            plan.add(
                t,
                "proxy",
                Event::HttpResponse { status },
                format!(":status: {status}\ncontent-type: application/json\n\n{{\"type\":\"error\",\"error\":{{\"type\":\"{reason}\"}}}}"),
                Some(up),
            );
            if status == 500 {
                t += 20_000;
                plan.add(
                    t,
                    &name,
                    Event::Exit { pid: 7, code: 1 },
                    strace(t, 7, "+++ exited with 1 +++"),
                    Some(exec),
                );
                end_container(plan, t, &name, &container, &id, 1, started);
                return;
            }
            continue; // the agent retries on its next turn
        }

        let resp = plan.add(
            t,
            "proxy",
            Event::HttpResponse { status: 200 },
            ":status: 200\ncontent-type: text/event-stream; charset=utf-8\nx-amz-cf-pop: TXL52",
            Some(up),
        );
        // Every token after the first turn's is mostly a cache hit on the previous context.
        let usage_in = json!({
            "input_tokens": context - cached,
            "cache_read_input_tokens": cached,
        });
        let output = 60 + rng.below(700);
        let use_tool = !last;
        let tool = if rng.chance(50) {
            "write_file"
        } else {
            "read_file"
        };
        let file = ["notes.md", "src/lib.rs", "data.csv"][rng.below(3) as usize];
        let tool_id = format!("toolu_{a:02}_{k:02}");

        let mut frames: Vec<(String, serde_json::Value)> = vec![
            (
                "message_start".into(),
                json!({"type": "message_start", "message": {"id": format!("msg_{a:02}_{k:02}"), "model": MODEL, "usage": {"input_tokens": context - cached, "cache_read_input_tokens": cached, "output_tokens": 1}}}),
            ),
            (
                "content_block_delta".into(),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Planning the next step."}}),
            ),
        ];
        let running_now = last && ending == Ending::Running;
        if !running_now {
            if use_tool {
                frames.push(("content_block_start".into(), json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": tool_id, "name": tool, "input": {}}})));
                frames.push(("content_block_delta".into(), json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": format!("{{\"path\":\"{file}\"}}")}})));
            } else {
                frames.push(("content_block_delta".into(), json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Task complete."}})));
            }
            let mut usage = usage_in.clone();
            usage["output_tokens"] = json!(output);
            let stop = if use_tool { "tool_use" } else { "end_turn" };
            frames.push((
                "message_delta".into(),
                json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": usage}),
            ));
            frames.push(("message_stop".into(), json!({"type": "message_stop"})));
        }
        let stream_us = 400_000 + rng.below(4_000_000);
        let mut delta = resp;
        let n = frames.len() as u64;
        for (f, (event, data)) in frames.into_iter().enumerate() {
            let raw = format!("event: {event}\ndata: {data}\n\n");
            let id = plan.add(
                t + 2_000 + stream_us * f as u64 / n,
                "proxy",
                Event::SseChunk {
                    event: event.clone(),
                    bytes: raw.len() as u64,
                },
                raw,
                Some(resp),
            );
            if event == "message_delta" {
                delta = id;
                // The proxy prices each reply when its final usage arrives, at the request's
                // send time, and records how (as `commonkernel run` does).
                let tokens = crate::pricing::Tokens {
                    input: data["usage"]["input_tokens"].as_u64().unwrap_or(0),
                    cache_read: data["usage"]["cache_read_input_tokens"]
                        .as_u64()
                        .unwrap_or(0),
                    cache_write: 0,
                    output: data["usage"]["output_tokens"].as_u64().unwrap_or(0),
                };
                let sent = WALL_START_NS + WALL_OFFSET_NS + plan.0[req].us as i64 * 1000;
                let quote = crate::pricing::quote(UPSTREAM, MODEL, sent, tokens);
                let raw = serde_json::to_vec_pretty(&quote).expect("quote serializes");
                plan.add(
                    plan.0[id].us,
                    "proxy",
                    Event::Cost(Box::new(quote)),
                    raw,
                    Some(id),
                );
            }
        }
        t += 2_000 + stream_us;
        if running_now {
            return; // still streaming: no message_delta, no exit
        }

        cached = context;
        context += output;
        messages += 2;
        if !use_tool {
            break;
        }

        // The tool call, as the agent reports it, and the syscalls that carry it out.
        t += 5_000;
        let input = json!({ "path": file });
        let call = plan.add(
            t,
            &name,
            Event::ToolCall {
                id: tool_id.clone(),
                name: tool.into(),
                input: input.clone(),
            },
            json!({"type": "tool_call", "id": tool_id, "name": tool, "input": input}).to_string(),
            Some(delta),
        );
        let missing = tool == "read_file" && rng.chance(8);
        let flags = if tool == "write_file" {
            "O_WRONLY|O_CREAT|O_TRUNC"
        } else {
            "O_RDONLY"
        };
        let fd = if missing { -2 } else { 5 };
        let ret = if missing {
            "-1 ENOENT (No such file or directory)".to_string()
        } else {
            "5".into()
        };
        plan.add(
            t + 200,
            &name,
            Event::Openat {
                pid: 7,
                path: file.into(),
                flags: flags.into(),
                fd,
            },
            strace(
                t + 200,
                1,
                &format!(r#"openat(AT_FDCWD, "/work/{file}", {flags}, 0644) = {ret}"#),
            ),
            Some(call),
        );
        let bytes = 200 + rng.below(3_000) as i64;
        if !missing {
            let io = if tool == "write_file" {
                Event::Write {
                    pid: 7,
                    fd: 5,
                    bytes,
                }
            } else {
                Event::Read {
                    pid: 7,
                    fd: 5,
                    bytes,
                }
            };
            let verb = if tool == "write_file" {
                "write"
            } else {
                "read"
            };
            plan.add(
                t + 500,
                &name,
                io,
                strace(
                    t + 500,
                    1,
                    &format!(r#"{verb}(5, "..."..., {bytes}) = {bytes}"#),
                ),
                Some(call),
            );
            plan.add(
                t + 700,
                &name,
                Event::Close { pid: 7, fd: 5 },
                strace(t + 700, 7, "close(5) = 0"),
                Some(call),
            );
        }
        t += 1_000 + rng.below(30_000);
        let output = if missing {
            format!("ENOENT: {file}")
        } else if tool == "write_file" {
            format!("wrote {bytes} bytes")
        } else {
            format!("read {bytes} bytes")
        };
        plan.add(
            t,
            &name,
            Event::ToolResult {
                id: tool_id.clone(),
                is_error: missing,
                output: output.clone(),
            },
            json!({"type": "tool_result", "id": tool_id, "is_error": missing, "output": output})
                .to_string(),
            Some(call),
        );
        context += 150 + bytes as u64 / 4;
    }

    t += 15_000;
    plan.add(
        t,
        &name,
        Event::Exit { pid: 7, code: 0 },
        strace(t, 7, "+++ exited with 0 +++"),
        Some(exec),
    );
    end_container(plan, t, &name, &container, &id, 0, started);
}

/// The container stops shortly after its last process, then the launcher removes it.
fn end_container(
    plan: &mut Plan,
    t: u64,
    agent: &str,
    container: &str,
    id: &str,
    code: i64,
    started: usize,
) {
    let exit = plan.add(
        t + 30_000,
        "launcher",
        Event::ContainerExit {
            agent: agent.into(),
            container: container.into(),
            code,
        },
        format!(r#"{{"Status":"exited","ExitCode":{code}}}"#),
        Some(started),
    );
    plan.add(
        t + 95_000,
        "launcher",
        Event::ContainerRemoved {
            agent: agent.into(),
            container: container.into(),
        },
        format!("docker rm {id} → {id}"),
        Some(exit),
    );
}
