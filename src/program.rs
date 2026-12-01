//! Running a workload's own programs (`prepare`, `evaluate`): each in a container with the
//! workload's folder at /work, its package's folder at /package (so a package's workloads can
//! share code in `/package/lib`), the `ck.py` helpers at /ck, whatever else the caller mounts,
//! and the kernel's fetch gateway (its own proxy listener, named after the role, so every fetch
//! is recorded as the program's). What it prints is recorded (`program.run`); the JSON lines in
//! it are its messages to the kernel, returned to the caller to act on.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde_json::Value;

use crate::event::Event;
use crate::launcher::{DockerLauncher, Launcher, Prepared};
use crate::proxy::{self, ProxyConfig, Spend, Upstream};
use crate::recorder::Recorder;

pub fn run(
    rec: &Arc<Recorder>,
    launcher: &DockerLauncher,
    prepared: &Prepared,
    role: &str,
    workload: &crate::workload::Workload,
    mounts: &[(PathBuf, &str, bool)],
    command: &[String],
) -> Result<Vec<Value>> {
    // Its own listener: fetch granted, model calls not (a cap of 0 blocks them).
    let listener = proxy::start(
        rec.clone(),
        ProxyConfig {
            providers: vec![],
            agent: role.into(),
            bind: ([127, 0, 0, 1], 0).into(),
            upstream: Upstream::parse("http://127.0.0.1:9")?,
            inject_key: None,
            credential_event: None,
            spend: Spend::new(0, 0),
            search: None,
            surfaces: None,
            fetch: true,
            account: None,
            spawner: None,
            knowledge: None,
            messages: None,
            waker: None,
            gateway: None,
            services: vec![],
        },
    )?;
    let fetch_url = format!(
        "http://{}:{}{}",
        launcher.host_alias,
        listener.addr.port(),
        proxy::FETCH_PATH
    );
    let mut all_mounts = vec![
        (workload.dir.clone(), "/work", false),
        (crate::home::program_helpers()?, "/ck", false),
    ];
    if let Some(p) = workload.package_dir() {
        all_mounts.push((p, "/package", false));
    }
    all_mounts.extend(mounts.iter().cloned());
    let env = [
        ("CK_FETCH_URL".to_string(), fetch_url),
        ("PYTHONPATH".to_string(), "/ck:/package/lib".to_string()),
    ];
    let (code, stdout, stderr) = launcher.program(prepared, &all_mounts, &env, command)?;
    listener.wait_idle(Duration::from_secs(10));
    listener.stop();
    rec.record(
        role,
        Event::ProgramRun {
            role: role.into(),
            command: command.to_vec(),
            code,
        },
        format!("{stdout}{stderr}").as_bytes(),
        None,
    )?;
    if code != 0 {
        eprintln!("{role} exited {code}:\n{}", stderr.trim_end());
    }
    Ok(messages(&stdout))
}

/// The JSON-object lines of a program's output.
pub fn messages(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .filter(|l| l.trim_start().starts_with('{'))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v.is_object())
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_json_object_lines_are_messages() {
        let out = "fetching…\n{\"items\": [\"a\"]}\n[1,2]\n{\"done\": true}\n{broken\n";
        let m = super::messages(out);
        assert_eq!(m.len(), 2);
        assert_eq!(m[1]["done"], true);
    }
}
