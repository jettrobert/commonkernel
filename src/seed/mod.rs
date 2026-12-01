//! Synthetic runs for building and testing views before anything real is recorded.
//!
//! Every value here is made up. Run ids start with `synthetic-` so they can never be mistaken
//! for recordings. The seeds write raw *events* only (never precomputed stats), so the views
//! derive their numbers the same way they will for real runs.

pub mod single;
pub mod swarm;

use anyhow::Result;

use crate::event::{
    CredentialSettings, Event, Grant, HostAlias, LaunchConfig, Mount, NotTraced, ProxySettings,
    RunConfig,
};
use crate::log::{LogReader, SqliteLog};

/// 2026-10-22T17:50:01Z. Fixed so snapshot tests are reproducible.
pub const WALL_START_NS: i64 = 1_792_691_401_000_000_000;

pub const RUN_IDS: [&str; 2] = [single::RUN_ID, swarm::RUN_ID];

/// Write both synthetic runs into `log`. Returns the number of events written.
pub fn seed(log: &SqliteLog) -> Result<usize> {
    // The log is append-only, so seeding twice would duplicate the runs rather than replace them.
    let existing = log.runs()?;
    for id in RUN_IDS {
        anyhow::ensure!(
            !existing.iter().any(|r| r.run_id == id),
            "{id} is already in this log"
        );
    }
    log.batch(|| Ok(single::seed(log)? + swarm::seed(log)?))
}

/// Time of day as strace's `-tt` prints it (`HH:MM:SS.micros`, UTC), for synthetic raw lines.
pub(crate) fn time_of_day(wall_ns: i64) -> String {
    let us = wall_ns.rem_euclid(86_400_000_000_000) / 1000;
    let s = us / 1_000_000;
    format!(
        "{:02}:{:02}:{:02}.{:06}",
        s / 3600,
        (s / 60) % 60,
        s % 60,
        us % 1_000_000
    )
}

/// A `container.start` shaped like the real one (see `launcher::container_start_event`), and
/// a small stand-in for the `docker inspect` JSON as its raw bytes.
pub(crate) fn container_start(
    agent: &str,
    container: &str,
    id: &str,
    argv: &[&str],
) -> (Event, Vec<u8>) {
    let mut init_argv: Vec<String> = ["strace", "-f", "-ttt", "-o", "/ck/strace.log", "--"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    init_argv.extend(argv.iter().map(|s| s.to_string()));
    let event = Event::ContainerStart {
        agent: agent.into(),
        image: "commonkernel-agent:1".into(),
        container: container.into(),
        backend: "local-orbstack".into(),
        id: id.into(),
        image_id: "sha256:75e7710046055c8d8a5fd726999978117f9e8cff80ca19cc4911a106f9a13a78".into(),
        cached: Some(true),
        init_argv,
        grants: crate::launcher::GRANT_REASONS
            .iter()
            .map(|(n, r)| Grant {
                name: n.to_string(),
                reason: r.to_string(),
            })
            .collect(),
        mounts: vec![Mount {
            source: format!("/tmp/commonkernel-{container}"),
            target: "/ck".into(),
            writable: true,
        }],
        hosts: vec![HostAlias {
            alias: "host.docker.internal".into(),
            address: Some("0.250.250.254".into()),
        }],
        env_names: vec![
            "CK_PROXY".into(),
            "ANTHROPIC_BASE_URL".into(),
            "PATH".into(),
        ],
        auto_remove: Some(false),
    };
    let raw = serde_json::json!([{"Id": id, "Name": format!("/{container}"), "Path": "strace", "State": {"Status": "running"}}])
        .to_string()
        .into_bytes();
    (event, raw)
}

/// A `run.config` shaped like the one `commonkernel run` records for a single curl agent.
pub(crate) fn run_config(agent: &str, container: &str) -> RunConfig {
    let command: Vec<String> = [
        "curl",
        "-sS",
        "-N",
        "http://host.docker.internal:8787/anthropic/v1/messages",
        "-d",
        "@body.json",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    RunConfig {
        runtime_spec: None,
        idle: None,
        agent: agent.into(),
        command: command.clone(),
        launch: LaunchConfig {
            backend: "local-orbstack".into(),
            image: "commonkernel-agent:7dfd7e1e967e".into(),
            image_context: "/repo/agent".into(),
            image_cached: true,
            container: container.into(),
            grants: crate::launcher::GRANT_REASONS
                .iter()
                .map(|(n, r)| Grant {
                    name: n.to_string(),
                    reason: r.to_string(),
                })
                .collect(),
            mounts: vec![Mount {
                source: format!("/tmp/commonkernel-{container}"),
                target: "/ck".into(),
                writable: true,
            }],
            hosts: vec![HostAlias {
                alias: "host.docker.internal".into(),
                address: Some("host-gateway".into()),
            }],
            env_names: vec!["CK_PROXY".into(), "ANTHROPIC_BASE_URL".into()],
            traced_syscalls: ["execve", "openat", "connect", "read", "write", "close"]
                .map(String::from)
                .to_vec(),
            not_traced: vec![NotTraced {
                syscalls: "mmap, munmap, mprotect, brk".into(),
                effect: "memory mapping: libraries show as opened and read, not as mapped".into(),
            }],
            strace_string_limit: 256,
            argv: ["docker", "run", "--name", container]
                .map(String::from)
                .to_vec(),
        },
        proxy: ProxySettings {
            providers: vec![],
            listen: "127.0.0.1:8787".into(),
            agent_url: "http://host.docker.internal:8787/anthropic".into(),
            upstream: "https://api.deepseek.com".into(),
            spend_cap_pusd: 5_000_000_000_000,
            spent_before_pusd: 0,
        },
        credential: CredentialSettings {
            reference: "DEEPSEEK_API_KEY".into(),
            sources: vec!["env-file".into()],
            mode: "proxy-injected".into(),
        },
        prices: vec![],
        price_data: Some(crate::event::PriceData {
            source: "pydantic/genai-prices prices/new_data/v2/data.json".into(),
            commit: "3c7d3751f8c80dbcaf6e9fdb2a7459fd5d882f7e".into(),
            commit_time: "2026-10-23T02:16:52Z".into(),
            fetched: "2026-10-23".into(),
            local_rules: vec!["weekdays_only_windows · deepseek · from 2026-08-23".into()],
        }),
        search: None,
        surfaces: vec![],
        knowledge: None,
        knowledge_from: None,
        messages: false,
        inputs: vec![],
        max_turns: None,
        model: None,
        shell: false,
        tools: vec![],
        approve: None,
        knowledge_propose: false,
        knowledge_auto_approve: false,
        deliverable: None,
        fetch: false,
        spawn: None,
        swarm: None,
    }
}
