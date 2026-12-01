//! `synthetic-1`: one curl call to DeepSeek through the proxy (the M0 seed).
//!
//! It is shaped after the raw DeepSeek call observed on 2026-10-22 (curl → proxy → DeepSeek,
//! streamed reply), but every value here is made up. The run id starts with `synthetic-` so
//! it can never be mistaken for a recording.

use anyhow::Result;

use crate::event::Event;
use crate::log::{NewRecord, SqliteLog};

pub const RUN_ID: &str = "synthetic-1";

use super::WALL_START_NS;

const BODY: &str = r#"{"model":"deepseek-v4-flash","max_tokens":256,"stream":true,"messages":[{"role":"user","content":"Say hi in six words."}]}"#;

/// Write the run into `log`. Returns the number of events written.
pub fn seed(log: &SqliteLog) -> Result<usize> {
    let mut n = 0;
    // `at` appends one event at `ms` milliseconds into the run and returns its id, so later
    // events can point back at it with `caused_by`.
    let mut at = |ms: u64, actor: &str, event: Event, raw: &[u8], caused_by: Option<i64>| {
        n += 1;
        let ts_ns = ms * 1_000_000;
        log.append(NewRecord {
            ts_ns,
            wall_ns: WALL_START_NS + ts_ns as i64,
            run_id: RUN_ID,
            actor,
            event,
            raw,
            caused_by,
        })
    };

    // The run's settings, as `commonkernel run` records them before anything else.
    let config = super::run_config("curl", &format!("ck-{RUN_ID}-curl"));
    let config_raw = serde_json::to_vec_pretty(&config).expect("config serializes");
    at(
        0,
        "launcher",
        Event::RunConfig(Box::new(config)),
        &config_raw,
        None,
    )?;
    let credential = at(
        0,
        "launcher",
        Event::Credential {
            source: "env-file".into(),
            reference: ".env:DEEPSEEK_API_KEY".into(),
            for_actor: "curl".into(),
            mode: "proxy-injected".into(),
        },
        b"resolved .env:DEEPSEEK_API_KEY (value not recorded)",
        None,
    )?;

    let argv = [
        "curl",
        "-sS",
        "-N",
        "http://host.docker.internal:8787/anthropic/v1/messages",
        "-d",
        "@body.json",
    ];
    // The container: docker run, then running, then strace (pid 1) starts curl as pid 7.
    let container = format!("ck-{RUN_ID}-curl");
    let id = "c0ffee5eed00000000000000000000000000000000000000000000000000000001";
    let docker_argv = format!(
        "docker run --name {container} commonkernel-agent:1 strace -f -ttt -o /ck/strace.log -- {}",
        argv.join(" ")
    );
    let run = at(
        0,
        "launcher",
        Event::ContainerRun {
            agent: "curl".into(),
            backend: "local-orbstack".into(),
            container: container.clone(),
            argv: docker_argv.split(' ').map(String::from).collect(),
        },
        docker_argv.as_bytes(),
        None,
    )?;
    let (start_event, start_raw) = super::container_start("curl", &container, id, &argv);
    let started = at(1, "launcher", start_event, &start_raw, Some(run))?;
    let exec = at(
        2,
        "curl",
        Event::Exec { pid: 7, argv: argv.iter().map(|s| s.to_string()).collect(), ppid: Some(1) },
        br#"7     17:50:01.002113 execve("/usr/bin/curl", ["curl", "-sS", "-N", "http://host.docker.internal:8787/anthropic/v1/messages", "-d", "@body.json"], 0x7ffd2f0c8a40 /* 9 vars */) = 0"#,
        Some(run),
    )?;
    let open = at(
        5,
        "curl",
        Event::Openat {
            pid: 7,
            path: "body.json".into(),
            flags: "O_RDONLY".into(),
            fd: 3,
        },
        br#"7     17:50:01.005402 openat(AT_FDCWD, "body.json", O_RDONLY) = 3"#,
        Some(exec),
    )?;
    let conn = at(
        9,
        "curl",
        Event::Connect { addr: "192.168.65.254".into(), port: 8787 },
        br#"7     17:50:01.009871 connect(4, {sa_family=AF_INET, sin_port=htons(8787), sin_addr=inet_addr("192.168.65.254")}, 16) = 0"#,
        Some(open),
    )?;

    let agent_req = format!(
        "POST /anthropic/v1/messages HTTP/1.1\r\nHost: host.docker.internal:8787\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{BODY}",
        BODY.len()
    );
    let req = at(
        11,
        "curl",
        Event::HttpRequest {
            method: "POST".into(),
            url: "http://host.docker.internal:8787/anthropic/v1/messages".into(),
            bytes: BODY.len() as u64,
        },
        agent_req.as_bytes(),
        Some(conn),
    )?;

    let dns = at(
        14,
        "proxy",
        Event::Dns {
            name: "api.deepseek.com".into(),
            addrs: vec!["3.165.102.17".into(), "3.165.102.64".into()],
        },
        b"api.deepseek.com. 60 IN A 3.165.102.17\napi.deepseek.com. 60 IN A 3.165.102.64",
        Some(req),
    )?;
    let tcp = at(
        21,
        "proxy",
        Event::Connect {
            addr: "3.165.102.17".into(),
            port: 443,
        },
        b"connect 3.165.102.17:443 ok",
        Some(dns),
    )?;
    let tls = at(
        31,
        "proxy",
        Event::Tls {
            version: "TLS 1.3".into(),
            cipher: "TLS_AES_128_GCM_SHA256".into(),
            cert_cn: "*.deepseek.com".into(),
            issuer: "Amazon RSA 2048 M01".into(),
            chain: vec![],
        },
        b"subject=CN=*.deepseek.com\nissuer=C=US, O=Amazon, CN=Amazon RSA 2048 M01",
        Some(tcp),
    )?;
    // The key is held by the proxy and added here; the recorded bytes carry a placeholder.
    let upstream_req = format!(
        ":method: POST\n:path: /anthropic/v1/messages\n:authority: api.deepseek.com\nx-api-key: [redacted]\nanthropic-version: 2023-06-01\ncontent-type: application/json\n\n{BODY}"
    );
    at(
        33,
        "proxy",
        Event::CredentialUse {
            for_actor: "curl".into(),
            header: "x-api-key".into(),
        },
        b"x-api-key: [redacted] added to the request to https://api.deepseek.com",
        Some(credential),
    )?;
    let up = at(
        33,
        "proxy",
        Event::HttpRequest {
            method: "POST".into(),
            url: "https://api.deepseek.com/anthropic/v1/messages".into(),
            bytes: BODY.len() as u64,
        },
        upstream_req.as_bytes(),
        Some(tls),
    )?;
    let resp = at(
        412,
        "proxy",
        Event::HttpResponse { status: 200 },
        b":status: 200\ncontent-type: text/event-stream; charset=utf-8\nx-amz-cf-pop: TXL52",
        Some(up),
    )?;

    let chunks: [(u64, &str, &str); 5] = [
        (
            415,
            "message_start",
            r#"{"type":"message_start","message":{"id":"msg_synthetic","model":"deepseek-v4-flash","usage":{"input_tokens":36,"output_tokens":0}}}"#,
        ),
        (
            640,
            "content_block_delta",
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Six words, friendly."}}"#,
        ),
        (
            1180,
            "content_block_delta",
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hi there, hope you're well!"}}"#,
        ),
        (
            1230,
            "message_delta",
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":97}}"#,
        ),
        (1232, "message_stop", r#"{"type":"message_stop"}"#),
    ];
    // Every frame is caused by the response it belongs to.
    for (ms, name, data) in chunks {
        let frame = format!("event: {name}\ndata: {data}\n\n");
        at(
            ms,
            "proxy",
            Event::SseChunk {
                event: name.into(),
                bytes: frame.len() as u64,
            },
            frame.as_bytes(),
            Some(resp),
        )?;
    }

    at(
        1240,
        "curl",
        Event::Exit { pid: 7, code: 0 },
        b"7     17:50:02.240518 +++ exited with 0 +++",
        Some(exec),
    )?;
    let exit = at(
        1262,
        "launcher",
        Event::ContainerExit {
            agent: "curl".into(),
            container: container.clone(),
            code: 0,
        },
        br#"{"Status":"exited","ExitCode":0}"#,
        Some(started),
    )?;
    at(
        1318,
        "launcher",
        Event::ContainerRemoved {
            agent: "curl".into(),
            container,
        },
        format!("docker rm {id} → {id}").as_bytes(),
        Some(exit),
    )?;
    Ok(n)
}
