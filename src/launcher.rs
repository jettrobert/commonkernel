//! Starting an agent so that everything it does is observable.
//!
//! `Launcher` is the seam for where agents run: `DockerLauncher` runs each one in its own
//! local Linux container under `strace -f` (macOS can't trace syscalls without disabling SIP);
//! a remote runner can implement the same trait later.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};

use crate::recorder::Records;

/// Strace lines recorded per transaction while tailing.
const TAIL_BATCH: usize = 2000;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::credentials::Secret;
use crate::event::{Event, Grant, HostAlias, LaunchConfig, Mount, NotTraced};
use crate::recorder::Recorder;
use crate::strace::StraceParser;

/// What to start.
#[derive(Clone)]
pub struct AgentSpec {
    /// Actor name used in the log.
    pub name: String,
    pub argv: Vec<String>,
    /// The proxy port this agent should talk to.
    pub proxy_port: u16,
    /// Agent-held mode: this key is put in the agent's environment as `env_name`.
    pub held_key: Option<(String, Secret)>,
    /// A private host directory mounted as the agent's `/work` (its copy of a workload).
    pub workdir: Option<PathBuf>,
    /// Folders every agent reads (`--input-git`): (name, host folder), mounted read-only at
    /// `/work/<name>`. One snapshot serves every agent; nothing is copied per agent.
    pub inputs: Vec<(String, PathBuf)>,
    /// The agent may ask the person a question (`CK_ASK_URL`): the run holds it like a write.
    pub ask: bool,
    /// Web search through the proxy is allowed: the agent is told where (`CK_SEARCH_URL`).
    pub search: bool,
    /// Surfaces the agent may use: told where (`CK_SURFACE_URL`) and which (`CK_SURFACES`).
    pub surfaces: Vec<String>,
    /// The fetch gateway is granted: the agent is told where (`CK_FETCH_URL`).
    pub fetch: bool,
    /// Spawning is granted: the agent is told where (`CK_SPAWN_URL`).
    pub spawn: bool,
    /// The knowledge base is granted: the `knowledge` tool and the brief route
    /// (`CK_KNOWLEDGE_URL`).
    pub knowledge_tool: bool,
    /// When the agent asks for its brief: `start` or `turn` (`CK_KNOWLEDGE_BRIEF`; none: never).
    pub knowledge_brief: Option<String>,
    /// It may propose changes (`CK_KNOWLEDGE_PROPOSE`).
    pub knowledge_propose: bool,
    /// Messages between agents are granted (`CK_MESSAGE_URL`).
    pub messages: bool,
    /// Outside services granted, by name (`CK_SERVICE_URL`, `CK_SERVICES`).
    pub services: Vec<String>,
    /// The model to call (`CK_MODEL`), when the run sets one.
    pub model: Option<String>,
    /// A `shell` tool (`CK_SHELL`): commands run in the container, output recorded.
    pub shell: bool,
    /// A limit on the agent's model calls (`--max-turns`, `CK_MAX_TURNS`); none by default.
    pub max_turns: Option<u32>,
    /// Continue this recorded conversation instead of starting from the task (a wake): copied
    /// into the agent's /ck folder as resume.json (`CK_RESUME`).
    pub resume: Option<PathBuf>,
    /// How many times this agent has been started: 0 at first, +1 per wake. Each start gets
    /// its own /ck host folder (`…-w<n>`): on 2026-10-26 a wake that reused the folder path
    /// removed and recreated 18 minutes earlier found no /ck inside the container ("strace:
    /// Can't fopen '/ck/strace.log'"); the next wake, same path, worked. A fresh path never
    /// meets whatever cached the old one.
    pub generation: u32,
}

/// How an agent ended: its exit code and its own output (stdout without loop events).
pub struct Ended {
    pub code: i32,
    pub output: String,
}

/// What every launch in a run shares: the image, made ready once.
#[derive(Clone)]
pub struct Prepared {
    pub image: String,
    /// The `image.ready` event.
    pub image_event: i64,
    pub cached: bool,
}

pub trait Launcher {
    /// Make shared things ready once per run (the image), recording it.
    fn prepare(&self, rec: &Recorder) -> Result<Prepared>;
    /// Run one agent to completion, recording as it goes. Returns its exit code.
    fn run(&self, rec: &Arc<Recorder>, spec: &AgentSpec, prepared: &Prepared) -> Result<Ended>;
    /// Run one of a workload's own programs in a container: `mounts` are (host path, container
    /// path, writable); it starts in /work. Returns (exit code, stdout, stderr); the caller
    /// records them (see `program`).
    fn program(
        &self,
        prepared: &Prepared,
        mounts: &[(PathBuf, &str, bool)],
        env: &[(String, String)],
        command: &[String],
    ) -> Result<(i32, String, String)>;
    /// Run a check command over a finished agent's work directory, untraced and unrecorded
    /// (the caller records the results). Returns its combined output.
    fn check(&self, prepared: &Prepared, workdir: &Path, command: &[String]) -> Result<String>;
}

/// The agent image's name; its tag is a hash of the build context (see `context_hash`).
pub const IMAGE_REPO: &str = "commonkernel-agent";

/// Only these syscalls are traced: process lifecycle, files, sockets. Enough to follow an
/// agent from exec to exit without drowning in memory-management calls.
const TRACE: &str =
    "trace=execve,open,openat,connect,read,write,close,sendto,recvfrom,clone,clone3,fork,vfork";

#[derive(Clone)]
pub struct DockerLauncher {
    /// The directory the agent image is built from: `agent/` in this repo (Dockerfile, the
    /// reference agent's source). Found at build time; a cloud runner would ship it instead.
    pub context: PathBuf,
    /// Hostname containers use to reach this Mac (OrbStack and Docker Desktop both provide it).
    pub host_alias: String,
}

impl Default for DockerLauncher {
    fn default() -> Self {
        DockerLauncher {
            // The agent's source is compiled into commonkernel and written out to build from.
            context: crate::home::agent_context()
                .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("agent")),
            host_alias: "host.docker.internal".into(),
        }
    }
}

/// A stable hash (FNV-1a) of every file in the build context except `target/`: path and
/// contents. Used as the image tag, so changing the agent's source builds a new image and an
/// unchanged one is reused.
fn context_hash(dir: &Path) -> Result<String> {
    fn walk(dir: &Path, base: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
        for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
            let path = entry?.path();
            if path.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            if path.is_dir() {
                walk(&path, base, files)?;
            } else {
                files.push(path.strip_prefix(base)?.to_path_buf());
            }
        }
        Ok(())
    }
    let mut files = vec![];
    walk(dir, dir, &mut files)?;
    files.sort();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h = (h ^ *b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for f in &files {
        eat(f.to_string_lossy().as_bytes());
        eat(&std::fs::read(dir.join(f))?);
    }
    Ok(format!("{:012x}", h & 0xffff_ffff_ffff))
}

impl DockerLauncher {
    /// The image tag for the current agent source.
    pub fn image(&self) -> Result<String> {
        Ok(format!("{IMAGE_REPO}:{}", context_hash(&self.context)?))
    }

    /// Make sure the image exists, building it from the context if not. Recorded. Returns the
    /// event id, the image's content digest, and whether it was already present.
    fn ensure_image(&self, rec: &Recorder, image: &str) -> Result<(i64, String, bool)> {
        let inspect = || {
            Command::new("docker")
                .args(["image", "inspect", "--format", "{{.Id}}", image])
                .output()
                .context("running docker (is OrbStack / Docker running?)")
        };
        let found = inspect()?;
        if found.status.success() {
            let id = String::from_utf8_lossy(&found.stdout).trim().to_string();
            let event = rec.record(
                "launcher",
                Event::ImageReady {
                    image: image.to_string(),
                    built: false,
                },
                format!("docker image inspect {} → {id}", image).as_bytes(),
                None,
            )?;
            return Ok((event, id, true));
        }
        eprintln!(
            "building {image} from {} (only when the agent changes)…",
            self.context.display()
        );
        let out = Command::new("docker")
            .args(["build", "-t", image])
            .arg(&self.context)
            .output()
            .context("docker build")?;
        if !out.status.success() {
            bail!(
                "docker build of {} failed:\n{}",
                image,
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let id = String::from_utf8_lossy(&inspect()?.stdout)
            .trim()
            .to_string();
        let event = rec.record(
            "launcher",
            Event::ImageReady {
                image: image.to_string(),
                built: true,
            },
            format!("docker build -t {image} {} → {id}", self.context.display()).as_bytes(),
            None,
        )?;
        Ok((event, id, false))
    }
}

/// `local-<docker context>`, e.g. `local-orbstack`: which machine and runtime ran containers.
fn backend() -> String {
    let ctx = Command::new("docker")
        .args(["context", "show"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "docker".into());
    format!("local-{ctx}")
}

fn docker(args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("docker")
        .args(args)
        .output()
        .context("running docker")?;
    if !out.status.success() {
        bail!(
            "docker {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

/// What the launcher knows going in, for building the `container.start` event.
struct StartContext {
    agent: String,
    image: String,
    container: String,
    backend: String,
    cached: bool,
}

/// Everything a launch will do, worked out before doing it. `run.config` records this, and
/// `run` performs exactly this, so the recorded settings can't drift from the applied ones.
pub struct LaunchPlan {
    pub config: LaunchConfig,
    /// Host directory mounted at `/ck`: strace's output file and the container ID file.
    dir: PathBuf,
}

/// Syscalls worth knowing are *not* traced, and what that leaves out. Shown with the run's
/// settings to explain gaps (e.g. libraries show up as opened and read, never mapped).
const NOT_TRACED: &[(&str, &str)] = &[
    (
        "mmap, munmap, mprotect, brk",
        "memory mapping: libraries show as opened and read, not as mapped",
    ),
    (
        "stat, fstat, newfstatat, statx, access",
        "checks for whether files exist are not seen",
    ),
    (
        "pread64, pwrite64, readv, writev",
        "positional and vectored file I/O is missed",
    ),
    (
        "sendmsg, recvmsg",
        "message-style socket I/O is missed (sendto/recvfrom are traced)",
    ),
    (
        "socket, bind, listen, accept",
        "socket setup is not seen; only connect is",
    ),
    (
        "poll, ppoll, epoll_wait, select",
        "time spent waiting on sockets is not seen",
    ),
    (
        "futex, nanosleep, clock_nanosleep",
        "waiting and sleeping are not seen",
    ),
    (
        "dup, dup2, dup3, fcntl, pipe",
        "file descriptor plumbing is not seen",
    ),
    ("getdents64", "directory listings are not seen"),
    (
        "exit_group",
        "not needed: exits are seen through strace's own '+++ exited' line",
    ),
];

/// strace `-s`: longest string shown in a syscall line.
const STRACE_STRING_LIMIT: u32 = 256;

impl DockerLauncher {
    /// Work out the launch for this run and agent: image, container, grants, mounts, env,
    /// and the full `docker run` argv. Only side effect: asking Docker whether the image exists.
    pub fn plan(&self, run_id: &str, spec: &AgentSpec) -> Result<LaunchPlan> {
        let image = self.image()?;
        let image_cached = Command::new("docker")
            .args(["image", "inspect", "--format", "{{.Id}}", &image])
            .output()
            .context("running docker (is OrbStack / Docker running?)")?
            .status
            .success();
        // strace writes to a file in a host directory mounted into the container, so its
        // output stays separate from the agent's own stdout/stderr. The container ID lands in a
        // file next to it (`--cidfile`).
        let dir = std::env::temp_dir().join(match spec.generation {
            0 => format!("commonkernel-{run_id}-{}", spec.name),
            n => format!("commonkernel-{run_id}-{}-w{n}", spec.name),
        });
        let container = format!("ck-{run_id}-{}", spec.name);
        let proxy = format!("http://{}:{}", self.host_alias, spec.proxy_port);
        let mut env = vec![
            ("CK_PROXY".to_string(), Some(proxy.clone())),
            (
                "ANTHROPIC_BASE_URL".to_string(),
                Some(format!("{proxy}/anthropic")),
            ),
        ];
        if !spec.services.is_empty() {
            env.push((
                "CK_SERVICE_URL".to_string(),
                Some(format!("{proxy}{}", crate::proxy::SERVICE_PREFIX)),
            ));
            env.push(("CK_SERVICES".to_string(), Some(spec.services.join(","))));
        }
        if let Some(m) = &spec.model {
            env.push(("CK_MODEL".to_string(), Some(m.clone())));
        }
        if spec.shell {
            env.push(("CK_SHELL".to_string(), Some("1".to_string())));
            // Claude Code is in the image for the shell: it calls the model through the proxy
            // like everything else (`ANTHROPIC_BASE_URL`; the key it holds is a placeholder the
            // proxy replaces). No updater, telemetry or error reports: only model calls leave.
            for (k, v) in [
                ("ANTHROPIC_API_KEY", "placeholder-the-proxy-adds-the-key"),
                ("DISABLE_AUTOUPDATER", "1"),
                ("DISABLE_TELEMETRY", "1"),
                ("DISABLE_ERROR_REPORTING", "1"),
                ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
                // Claude Code refuses --dangerously-skip-permissions as root unless sandboxed.
                ("IS_SANDBOX", "1"),
            ] {
                env.push((k.to_string(), Some(v.to_string())));
            }
        }
        if spec.ask {
            env.push((
                "CK_ASK_URL".to_string(),
                Some(format!("{proxy}{}", crate::proxy::ASK_PATH)),
            ));
            env.push((
                "CK_ACCESS_URL".to_string(),
                Some(format!("{proxy}{}", crate::proxy::ACCESS_PATH)),
            ));
        }
        if let Some(n) = spec.max_turns {
            env.push(("CK_MAX_TURNS".to_string(), Some(n.to_string())));
        }
        // The agent keeps its conversation where the launcher reads it at exit, so the kernel can
        // wake it later; a woken agent continues from it.
        env.push((
            "CK_CONVERSATION".to_string(),
            Some("/ck/conversation.json".into()),
        ));
        if spec.resume.is_some() {
            env.push(("CK_RESUME".to_string(), Some("/ck/resume.json".into())));
        }
        // Every agent knows its own name (others address it by this name).
        env.push(("CK_AGENT_NAME".to_string(), Some(spec.name.clone())));
        if spec.messages {
            env.push((
                "CK_MESSAGE_URL".to_string(),
                Some(format!("{proxy}{}", crate::proxy::MESSAGE_PREFIX)),
            ));
        }
        if spec.search {
            env.push((
                "CK_SEARCH_URL".to_string(),
                Some(format!("{proxy}{}", crate::proxy::SEARCH_PREFIX)),
            ));
        }
        if spec.knowledge_tool {
            env.push((
                "CK_KNOWLEDGE_URL".to_string(),
                Some(format!("{proxy}{}", crate::proxy::KNOWLEDGE_PREFIX)),
            ));
            if let Some(when) = &spec.knowledge_brief {
                env.push(("CK_KNOWLEDGE_BRIEF".to_string(), Some(when.clone())));
            }
            if spec.knowledge_propose {
                env.push(("CK_KNOWLEDGE_PROPOSE".to_string(), Some("1".to_string())));
            }
        }
        if spec.spawn {
            env.push((
                "CK_SPAWN_URL".to_string(),
                Some(format!("{proxy}{}", crate::proxy::SPAWN_PATH)),
            ));
        }
        if spec.fetch {
            env.push((
                "CK_FETCH_URL".to_string(),
                Some(format!("{proxy}{}", crate::proxy::FETCH_PATH)),
            ));
        }
        if !spec.surfaces.is_empty() {
            env.push((
                "CK_SURFACE_URL".to_string(),
                Some(format!("{proxy}{}", crate::proxy::SURFACE_PREFIX)),
            ));
            env.push(("CK_SURFACES".to_string(), Some(spec.surfaces.join(","))));
        }
        if let Some((env_name, _)) = &spec.held_key {
            // `-e NAME` without a value copies it from docker's own environment, so the key
            // never appears on a command line (where `ps` or the recorded argv would show it).
            env.push((env_name.clone(), None));
        }
        // No `--rm`: the launcher removes the container itself after reading its exit state,
        // so exit and removal are two recorded events with their own times.
        let mut args: Vec<String> = vec![
            "run".into(),
            "--name".into(),
            container.clone(),
            "--cidfile".into(),
            dir.join("cid").display().to_string(),
            // strace needs ptrace, which Docker's default profile forbids. Reasons are recorded
            // with the grants (see `GRANT_REASONS`).
            "--cap-add".into(),
            "SYS_PTRACE".into(),
            "--security-opt".into(),
            "seccomp=unconfined".into(),
            "--add-host".into(),
            format!("{}:host-gateway", self.host_alias),
            "-v".into(),
            format!("{}:/ck", dir.display()),
        ];
        // The agent's private copy of a workload, if any: its whole world to work in.
        if let Some(work) = &spec.workdir {
            args.extend(["-v".into(), format!("{}:/work", work.display())]);
        }
        for (name, dir) in &spec.inputs {
            args.extend(["-v".into(), format!("{}:/work/{name}:ro", dir.display())]);
        }
        for (name, value) in &env {
            args.push("-e".into());
            args.push(
                value
                    .as_ref()
                    .map_or(name.clone(), |v| format!("{name}={v}")),
            );
        }
        args.extend([
            image.clone(),
            "strace".into(),
            "-f".into(),
            "-ttt".into(),
            "-s".into(),
            STRACE_STRING_LIMIT.to_string(),
            "-e".into(),
            TRACE.into(),
            "-o".into(),
            "/ck/strace.log".into(),
            "--".into(),
        ]);
        args.extend(spec.argv.iter().cloned());

        let grant = |name: &str| Grant {
            name: name.into(),
            reason: GRANT_REASONS
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(String::new(), |(_, r)| r.to_string()),
        };
        let config = LaunchConfig {
            backend: backend(),
            image,
            image_context: self.context.display().to_string(),
            image_cached,
            container,
            grants: vec![grant("CAP_SYS_PTRACE"), grant("seccomp=unconfined")],
            mounts: std::iter::once(Mount {
                source: dir.display().to_string(),
                target: "/ck".into(),
                writable: true,
            })
            .chain(spec.workdir.iter().map(|w| Mount {
                source: w.display().to_string(),
                target: "/work".into(),
                writable: true,
            }))
            .chain(spec.inputs.iter().map(|(n, d)| Mount {
                source: d.display().to_string(),
                target: format!("/work/{n}"),
                writable: false,
            }))
            .collect(),
            hosts: vec![HostAlias {
                alias: self.host_alias.clone(),
                address: Some("host-gateway".into()),
            }],
            env_names: env.iter().map(|(n, _)| n.clone()).collect(),
            traced_syscalls: TRACE
                .trim_start_matches("trace=")
                .split(',')
                .map(String::from)
                .collect(),
            not_traced: NOT_TRACED
                .iter()
                .map(|(syscalls, effect)| NotTraced {
                    syscalls: syscalls.to_string(),
                    effect: effect.to_string(),
                })
                .collect(),
            strace_string_limit: STRACE_STRING_LIMIT,
            argv: std::iter::once("docker".to_string()).chain(args).collect(),
        };
        Ok(LaunchPlan { config, dir })
    }
}

impl Launcher for DockerLauncher {
    fn prepare(&self, rec: &Recorder) -> Result<Prepared> {
        let image = self.image()?;
        let (image_event, _, cached) = self.ensure_image(rec, &image)?;
        Ok(Prepared {
            image,
            image_event,
            cached,
        })
    }

    fn program(
        &self,
        prepared: &Prepared,
        mounts: &[(PathBuf, &str, bool)],
        env: &[(String, String)],
        command: &[String],
    ) -> Result<(i32, String, String)> {
        let mut cmd = Command::new("docker");
        cmd.args(["run", "--rm", "--add-host"])
            .arg(format!("{}:host-gateway", self.host_alias));
        for (host, target, writable) in mounts {
            cmd.arg("-v").arg(format!(
                "{}:{target}{}",
                host.display(),
                if *writable { "" } else { ":ro" }
            ));
        }
        for (k, v) in env {
            cmd.arg("-e").arg(format!("{k}={v}"));
        }
        let out = cmd
            .args(["-w", "/work", &prepared.image])
            .args(command)
            .output()
            .context("docker run (workload program)")?;
        Ok((
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ))
    }

    fn check(&self, prepared: &Prepared, workdir: &Path, command: &[String]) -> Result<String> {
        let out = Command::new("docker")
            .args(["run", "--rm", "-v"])
            .arg(format!("{}:/work", workdir.display()))
            .args(["-w", "/work", &prepared.image])
            .args(command)
            .output()
            .context("docker run (check)")?;
        // unittest reports on stderr; keep both.
        Ok(format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }

    fn run(&self, rec: &Arc<Recorder>, spec: &AgentSpec, prepared: &Prepared) -> Result<Ended> {
        let plan = self.plan(&rec.run_id, spec)?;
        let image = plan.config.image.clone();
        let (image_event, cached) = (prepared.image_event, prepared.cached);
        let backend = plan.config.backend.clone();
        let container = plan.config.container.clone();

        let dir = plan.dir.clone();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let trace_path = dir.join("strace.log");
        std::fs::write(&trace_path, b"")?;
        if let Some(from) = &spec.resume {
            std::fs::copy(from, dir.join("resume.json")).context("the conversation to resume")?;
        }
        let cid_path = dir.join("cid");

        let args: Vec<String> = plan.config.argv[1..].to_vec();
        let mut cmd = Command::new("docker");
        if let Some((env_name, key)) = &spec.held_key {
            cmd.env(env_name, key.expose());
        }
        let mut child = cmd
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("docker run")?;
        // The agent's stderr: its own error messages, recorded line by line (and still shown).
        let stderr_reader = {
            let rec = rec.clone();
            let agent = spec.name.clone();
            let stderr = child.stderr.take().expect("stderr is piped");
            std::thread::spawn(move || -> Result<()> {
                for line in BufReader::new(stderr).lines() {
                    let line = line?;
                    eprintln!("{agent}: {line}");
                    rec.record(
                        &agent,
                        Event::AgentStderr {
                            agent: agent.clone(),
                            line: line.clone(),
                        },
                        line.as_bytes(),
                        None,
                    )?;
                }
                Ok(())
            })
        };
        // The agent's stdout: loop events it reports about itself, and its own output.
        let stdout_reader = {
            let rec = rec.clone();
            let agent = spec.name.clone();
            let stdout = child.stdout.take().expect("stdout is piped");
            std::thread::spawn(move || read_agent_stdout(&rec, &agent, stdout))
        };
        let argv = plan.config.argv.clone();
        let run_event = rec.record(
            "launcher",
            Event::ContainerRun {
                agent: spec.name.clone(),
                backend: backend.clone(),
                container: container.clone(),
                argv: argv.clone(),
            },
            argv.join(" ").as_bytes(),
            Some(image_event),
        )?;

        // Watch for the container to be running and record what Docker reports about it, on
        // a separate thread so the strace tail below never waits on `docker inspect`.
        let ctx = StartContext {
            agent: spec.name.clone(),
            image: image.to_string(),
            container: container.clone(),
            backend,
            cached,
        };
        let watcher = {
            let rec = rec.clone();
            let cid_path = cid_path.clone();
            std::thread::spawn(move || record_start(&rec, &cid_path, &ctx, run_event))
        };

        // Tail the strace file until the container has exited and the file is drained.
        let mut file = std::fs::File::open(&trace_path)?;
        let mut tail = Tail::new(run_event);
        let mut pending = String::new();
        let status = loop {
            let exited = child.try_wait()?;
            let mut chunk = String::new();
            file.read_to_string(&mut chunk)?;
            pending.push_str(&chunk);
            // Every complete line in one pass, then one shift of what's left. Draining line
            // by line shifted the whole buffer per line: quadratic once the tailer fell
            // behind, and on 2026-10-27 two agents' 1.6 GB and 620 MB traces pegged two
            // cores for an hour after the agents had exited.
            if let Some(last) = pending.rfind('\n') {
                // In transactions of at most TAIL_BATCH lines: one commit per batch instead
                // of one per line (see `Recorder::batch`); bounded so the proxy's own records
                // never wait long behind a trace being caught up on.
                let mut lines = pending[..=last].split_inclusive('\n').peekable();
                while lines.peek().is_some() {
                    rec.batch(|b| {
                        for line in lines.by_ref().take(TAIL_BATCH) {
                            tail.line(b, &spec.name, line)?;
                        }
                        Ok(())
                    })?;
                }
                pending.drain(..=last);
            }
            if let Some(status) = exited
                && chunk.is_empty()
            {
                break status;
            }
            // Short, because the proxy waits on these lines to link requests to connects.
            std::thread::sleep(Duration::from_millis(10));
        };

        let output = match stdout_reader.join().expect("stdout reader panicked") {
            Ok(text) => text,
            Err(e) => {
                eprintln!("warning: agent stdout not fully recorded: {e:#}");
                String::new()
            }
        };
        // What the agent said on stdout besides its loop events: its own output (the reference
        // agent's final answer). Recorded once, whole.
        if !output.trim().is_empty() {
            rec.record(
                &spec.name,
                Event::AgentOutput {
                    agent: spec.name.clone(),
                    bytes: output.len() as u64,
                },
                output.as_bytes(),
                None,
            )?;
        }
        if let Err(e) = stderr_reader.join().expect("stderr reader panicked") {
            eprintln!("warning: agent stderr not fully recorded: {e:#}");
        }

        // Exit and removal, read from Docker after the container has stopped.
        match watcher.join().expect("watcher thread panicked") {
            Ok((id, start_event)) => {
                if let Err(e) =
                    record_exit_and_removal(rec, &spec.name, &container, &id, start_event)
                {
                    eprintln!("warning: container exit/removal not recorded: {e:#}");
                }
            }
            Err(e) => {
                eprintln!("warning: container start not recorded: {e:#}");
                let _ = docker(&["rm", "-f", &container]);
            }
        }
        // The conversation as it ended, kept in the log: what a wake continues from.
        if let Ok(conv) = std::fs::read(dir.join("conversation.json")) {
            let turns = serde_json::from_slice::<Vec<serde_json::Value>>(&conv)
                .map_or(0, |m| m.len() as u32);
            let _ = rec.record(&spec.name, Event::AgentConversation { turns }, &conv, None);
        }
        let _ = std::fs::remove_dir_all(&dir);
        Ok(Ended {
            code: status.code().unwrap_or(-1),
            output,
        })
    }
}

/// Read the agent's stdout line by line. Lines starting `{"ck":` are loop events the agent
/// reports about itself (the reference agent prints them); they are recorded at the agent's
/// own timestamp (`t`, container clock). Everything else is printed through unchanged and
/// returned: the agent's own output.
fn read_agent_stdout(rec: &Recorder, agent: &str, stdout: impl Read) -> Result<String> {
    let mut own = String::new();
    // tool call id → its event, so a result can point at its call.
    let mut calls: HashMap<String, i64> = HashMap::new();
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        let Some(v) = line
            .starts_with("{\"ck\":")
            .then(|| serde_json::from_str::<serde_json::Value>(&line).ok())
            .flatten()
        else {
            println!("{line}");
            own.push_str(&line);
            own.push('\n');
            continue;
        };
        let t = v["t"].as_i64().unwrap_or_else(crate::recorder::now_wall_ns);
        let id = v["id"].as_str().unwrap_or_default().to_string();
        match v["ck"].as_str().unwrap_or_default() {
            "tool.call" => {
                let event = Event::ToolCall {
                    id: id.clone(),
                    name: v["name"].as_str().unwrap_or_default().into(),
                    input: v["input"].clone(),
                };
                // Caused by the model reply that asked for it.
                let call =
                    rec.record_at(t, agent, event, line.as_bytes(), rec.last_reply(agent))?;
                calls.insert(id, call);
            }
            "tool.result" => {
                let event = Event::ToolResult {
                    id: id.clone(),
                    is_error: v["is_error"].as_bool().unwrap_or(false),
                    output: v["output"].as_str().unwrap_or_default().into(),
                };
                rec.record_at(t, agent, event, line.as_bytes(), calls.get(&id).copied())?;
            }
            // An event kind this build doesn't know: keep the line visible rather than drop it.
            _ => println!("{line}"),
        }
    }
    Ok(own)
}

/// Why each grant beyond Docker's defaults is needed. Recorded next to the grant.
pub(crate) const GRANT_REASONS: &[(&str, &str)] = &[
    (
        "CAP_SYS_PTRACE",
        "strace attaches to the agent with ptrace(2)",
    ),
    (
        "seccomp=unconfined",
        "Docker's default seccomp profile blocks ptrace, so strace could not attach",
    ),
];

/// Wait for the container ID and for Docker to report it started, then record
/// `container.start` at Docker's `StartedAt`. Returns the container ID and the event id.
fn record_start(
    rec: &Recorder,
    cid_path: &Path,
    ctx: &StartContext,
    run_event: i64,
) -> Result<(String, i64)> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let id = loop {
        if let Ok(id) = std::fs::read_to_string(cid_path)
            && !id.trim().is_empty()
        {
            break id.trim().to_string();
        }
        anyhow::ensure!(Instant::now() < deadline, "no container ID after 60s");
        std::thread::sleep(Duration::from_millis(5));
    };
    let inspect = loop {
        let raw = docker(&["inspect", &id])?;
        let v: serde_json::Value = serde_json::from_slice(&raw)?;
        let started = v[0]["State"]["StartedAt"].as_str().and_then(parse_rfc3339);
        // Docker reports year 1 (parsed as None) until the container has actually started.
        if started.is_some() {
            break raw;
        }
        anyhow::ensure!(Instant::now() < deadline, "container never started");
        std::thread::sleep(Duration::from_millis(5));
    };
    // What the extra host names resolved to, read from the container's own /etc/hosts.
    let hosts = docker(&["cp", &format!("{id}:/etc/hosts"), "-"])
        .ok()
        .and_then(|tar| first_file_in_tar(&tar).map(|f| String::from_utf8_lossy(f).to_string()))
        .unwrap_or_default();
    let (event, started_ns) = container_start_event(&inspect, &hosts, ctx)?;
    let event_id = rec.record_at(started_ns, "launcher", event, &inspect, Some(run_event))?;
    Ok((id, event_id))
}

/// Build `container.start` from `docker inspect` JSON and the container's /etc/hosts.
/// Returns the event and its time (`StartedAt`).
fn container_start_event(
    inspect: &[u8],
    etc_hosts: &str,
    ctx: &StartContext,
) -> Result<(Event, i64)> {
    let v: serde_json::Value = serde_json::from_slice(inspect).context("docker inspect JSON")?;
    let c = &v[0];
    let strs = |v: &serde_json::Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    let started = c["State"]["StartedAt"]
        .as_str()
        .and_then(parse_rfc3339)
        .context("StartedAt")?;
    let mut init_argv = vec![c["Path"].as_str().unwrap_or_default().to_string()];
    init_argv.extend(strs(&c["Args"]));
    let reason = |name: &str| {
        GRANT_REASONS
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(String::new(), |(_, r)| r.to_string())
    };
    let grants = strs(&c["HostConfig"]["CapAdd"])
        .into_iter()
        .chain(strs(&c["HostConfig"]["SecurityOpt"]))
        .map(|name| Grant {
            reason: reason(&name),
            name,
        })
        .collect();
    let mounts = c["Mounts"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|m| Mount {
                    source: m["Source"].as_str().unwrap_or_default().to_string(),
                    target: m["Destination"].as_str().unwrap_or_default().to_string(),
                    writable: m["RW"].as_bool().unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();
    let hosts = strs(&c["HostConfig"]["ExtraHosts"])
        .into_iter()
        .map(|entry| {
            let alias = entry.split(':').next().unwrap_or_default().to_string();
            let address = etc_hosts.lines().find_map(|l| {
                let mut parts = l.split_whitespace();
                let addr = parts.next()?;
                parts.any(|n| n == alias).then(|| addr.to_string())
            });
            HostAlias { alias, address }
        })
        .collect();
    // Names only. Values can hold a key (agent-held mode).
    let env_names = strs(&c["Config"]["Env"])
        .into_iter()
        .map(|e| e.split('=').next().unwrap_or_default().to_string())
        .collect();
    let event = Event::ContainerStart {
        agent: ctx.agent.clone(),
        image: ctx.image.clone(),
        container: ctx.container.clone(),
        backend: ctx.backend.clone(),
        id: c["Id"].as_str().unwrap_or_default().to_string(),
        image_id: c["Image"].as_str().unwrap_or_default().to_string(),
        cached: Some(ctx.cached),
        init_argv,
        grants,
        mounts,
        hosts,
        env_names,
        auto_remove: c["HostConfig"]["AutoRemove"].as_bool(),
    };
    Ok((event, started))
}

/// After the container stopped: record `container.exit` at Docker's `FinishedAt`, then remove
/// it and record `container.removed` when `docker rm` returns.
fn record_exit_and_removal(
    rec: &Recorder,
    agent: &str,
    container: &str,
    id: &str,
    start_event: i64,
) -> Result<()> {
    let raw = docker(&["inspect", "--format", "{{json .State}}", id])?;
    let state: serde_json::Value = serde_json::from_slice(&raw)?;
    let finished = state["FinishedAt"]
        .as_str()
        .and_then(parse_rfc3339)
        .context("FinishedAt")?;
    let exit_event = rec.record_at(
        finished,
        "launcher",
        Event::ContainerExit {
            agent: agent.into(),
            container: container.into(),
            code: state["ExitCode"].as_i64().unwrap_or(-1),
        },
        &raw,
        Some(start_event),
    )?;
    let out = docker(&["rm", id])?;
    rec.record(
        "launcher",
        Event::ContainerRemoved {
            agent: agent.into(),
            container: container.into(),
        },
        format!("docker rm {id} → {}", String::from_utf8_lossy(&out).trim()).as_bytes(),
        Some(exit_event),
    )?;
    Ok(())
}

/// `2026-10-23T10:21:13.389793278Z` → nanoseconds since the epoch (UTC only, as Docker writes).
fn parse_rfc3339(s: &str) -> Option<i64> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.split(':').map(|p| p.parse::<i64>());
    let (hh, mm, ss) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    let mut frac = frac.to_string();
    frac.truncate(9);
    while frac.len() < 9 {
        frac.push('0');
    }
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    // Docker's "not yet" value, year 1, is outside what i64 nanoseconds can hold: None.
    (days * 86_400 + hh * 3600 + mm * 60 + ss)
        .checked_mul(1_000_000_000)?
        .checked_add(frac.parse::<i64>().ok()?)
}

/// The contents of the first file in a tar stream (what `docker cp <id>:<file> -` writes).
fn first_file_in_tar(tar: &[u8]) -> Option<&[u8]> {
    let header = tar.get(..512)?;
    let size_field = std::str::from_utf8(&header[124..136]).ok()?;
    let size =
        usize::from_str_radix(size_field.trim_matches(|c: char| c == '\0' || c == ' '), 8).ok()?;
    tar.get(512..512 + size)
}

/// Follows strace lines for one agent, keeping track of which process is which so each
/// syscall can point at the `exec` it belongs to.
struct Tail {
    parser: StraceParser,
    /// The `container.run` event: the cause of the first exec.
    container_event: i64,
    /// pid → id of its latest exec event.
    exec_of: HashMap<u32, i64>,
    /// child pid → parent pid (from clone/fork).
    parent_of: HashMap<u32, u32>,
}

impl Tail {
    fn new(container_event: i64) -> Self {
        Tail {
            parser: StraceParser::default(),
            container_event,
            exec_of: HashMap::new(),
            parent_of: HashMap::new(),
        }
    }

    /// The exec this pid is running, or its parent's (a forked child before its own exec).
    fn current_exec(&self, pid: u32) -> Option<i64> {
        self.exec_of
            .get(&pid)
            .or_else(|| self.parent_of.get(&pid).and_then(|p| self.exec_of.get(p)))
            .copied()
    }

    fn line(&mut self, rec: &impl Records, agent: &str, line: &str) -> Result<()> {
        let Some(mut p) = self.parser.line(line) else {
            return Ok(());
        };
        // Who started this process: its parent from clone/fork, or else strace itself, which
        // Docker runs as the container's pid 1 and which starts the agent as its child.
        if let Event::Exec { ppid, .. } = &mut p.event {
            *ppid = Some(self.parent_of.get(&p.pid).copied().unwrap_or(1));
        }
        // An exec is caused by the process that started it (or the container); everything else
        // by the exec the process is currently running.
        let cause = match &p.event {
            Event::Exec { .. } => self
                .parent_of
                .get(&p.pid)
                .and_then(|parent| self.exec_of.get(parent))
                .copied()
                .or(self.exec_of.get(&p.pid).copied())
                .or(Some(self.container_event)),
            _ => self.current_exec(p.pid).or(Some(self.container_event)),
        };
        let id = rec.record_at(p.wall_ns, agent, p.event.clone(), p.raw.as_bytes(), cause)?;
        if matches!(p.event, Event::Exec { .. }) {
            self.exec_of.insert(p.pid, id);
        }
        if let Some(child) = p.spawned {
            self.parent_of.insert(child, p.pid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed from a real `docker inspect` on OrbStack (2026-10-23).
    const INSPECT: &str = r#"[{"Id":"a57bc0f86687769ca498a9b6ef58c7558ca00560d68b1533008c5acb697371d9","Path":"strace","Args":["-f","-o","/ck/s.log","--","curl"],"Image":"sha256:75e7710046055c8d8a5fd726999978117f9e8cff80ca19cc4911a106f9a13a78","State":{"Status":"running","StartedAt":"2026-10-23T10:21:13.389793278Z"},"HostConfig":{"CapAdd":["CAP_SYS_PTRACE"],"SecurityOpt":["seccomp=unconfined"],"ExtraHosts":["host.docker.internal:host-gateway"],"AutoRemove":false},"Mounts":[{"Type":"bind","Source":"/tmp/x","Destination":"/ck","RW":true}],"Config":{"Env":["DEEPSEEK_API_KEY=sk-should-not-appear","CK_PROXY=http://host.docker.internal:8787","PATH=/usr/bin"]}}]"#;

    #[test]
    fn container_start_from_inspect() {
        let ctx = StartContext {
            agent: "curl".into(),
            image: "commonkernel-agent:test".into(),
            container: "ck-r-curl".into(),
            backend: "local-orbstack".into(),
            cached: true,
        };
        let hosts = "127.0.0.1\tlocalhost\n0.250.250.254\thost.docker.internal\n";
        let (event, started) = container_start_event(INSPECT.as_bytes(), hosts, &ctx).unwrap();
        assert_eq!(
            started,
            parse_rfc3339("2026-10-23T10:21:13.389793278Z").unwrap()
        );
        let Event::ContainerStart {
            id,
            init_argv,
            grants,
            hosts,
            env_names,
            mounts,
            cached,
            auto_remove,
            ..
        } = &event
        else {
            panic!("{event:?}")
        };
        assert!(id.starts_with("a57bc0f8"));
        assert_eq!(init_argv[0], "strace");
        assert_eq!(grants.len(), 2);
        assert!(
            grants.iter().all(|g| !g.reason.is_empty()),
            "every grant has its reason"
        );
        assert_eq!(hosts[0].address.as_deref(), Some("0.250.250.254"));
        assert_eq!(env_names, &["DEEPSEEK_API_KEY", "CK_PROXY", "PATH"]);
        assert!(
            !event.to_columns().1.contains("sk-should-not-appear"),
            "env values never in the payload"
        );
        assert_eq!(mounts[0].target, "/ck");
        assert_eq!((*cached, *auto_remove), (Some(true), Some(false)));
    }

    #[test]
    fn rfc3339() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339("2026-10-22T17:50:01.031Z"),
            Some(1_792_691_401_031_000_000)
        );
        assert_eq!(parse_rfc3339("0001-01-01T00:00:00Z"), None);
    }

    #[test]
    fn tar_first_file() {
        let mut tar = vec![0u8; 512];
        tar[124..135].copy_from_slice(b"00000000005");
        tar.extend_from_slice(b"hosts");
        tar.extend(vec![0u8; 507]);
        assert_eq!(first_file_in_tar(&tar), Some(&b"hosts"[..]));
    }
}
