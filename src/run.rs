//! `commonkernel run`: record one agent, or a swarm of agents on a workload, from credential
//! lookup to exit.
//!
//! Order of a run: open the log → resolve the key once (recorded, value never) → work out every
//! agent (items, private work copy, command, port) and record `run.config` → one proxy listener
//! per agent → make the image ready → launch every agent at once, each in its own container
//! under strace → wait → for a workload, record what each agent ended with and check it.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};

use crate::credentials;
use crate::event::{
    CredentialSettings, Event, PriceData, ProxySettings, RunConfig, SearchSettings, SwarmAgent,
    SwarmSettings,
};
use crate::launcher::{AgentSpec, DockerLauncher, Launcher, Prepared};
use crate::log::SqliteLog;
use crate::pricing::{self, PUSD_PER_USD, Pusd, usd_exact};
use crate::proxy::{self, SearchRoute, Spend, Upstream};
use crate::recorder::{Recorder, now_wall_ns};
use crate::workload::{ItemFiles, Split, Workload, parse_unittest};

/// Who holds the key during the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyMode {
    /// The proxy adds the key to outbound requests; the agent never sees a secret.
    ProxyInjected,
    /// The key is put in the agent's environment; the agent sends it itself.
    AgentHeld,
}

impl KeyMode {
    fn as_str(self) -> &'static str {
        match self {
            KeyMode::ProxyInjected => "proxy-injected",
            KeyMode::AgentHeld => "agent-held",
        }
    }
}

pub struct RunOptions {
    /// Optional ten-part runtime description; resolved settings are recorded with the run.
    pub runtime_spec: Option<crate::runtime_spec::RuntimeSpec>,
    pub db: PathBuf,
    /// Actor name for a single agent; defaults to the command's basename. With several agents,
    /// they are named a01, a02, …
    pub name: Option<String>,
    /// The command each agent runs. With a workload and no command: `ck-agent`. With a
    /// workload, each agent's task text is appended as its last argument.
    pub argv: Vec<String>,
    pub mode: KeyMode,
    /// `DEEPSEEK_API_KEY` (looked up in `env_file`) or an `op://` reference.
    pub key: String,
    pub env_file: PathBuf,
    /// Daily spend cap, picodollars.
    pub cap: Pusd,
    /// The first agent's proxy port; agent i listens on `port + i`.
    pub port: u16,
    pub upstream: String,
    /// Other providers (`--provider <prefix>=<upstream>=<key>`), see `proxy::Provider`.
    pub providers: Vec<String>,
    pub agents: usize,
    /// `workloads/<name>`: each agent gets a private copy at /work, checked afterwards.
    pub workload: Option<String>,
    pub split: Split,
    pub seed: u64,
    /// Web search key (`TAVILY_API_KEY` in `env_file`, or `op://…`). Allows web search.
    pub search_key: Option<String>,
    pub search_upstream: String,
    /// (project, swarm) this run is filed under; recorded as `run.filed`.
    pub filed: Option<(String, String)>,
    /// Surfaces to create for this run; every agent may use all of them.
    pub surfaces: Vec<String>,
    /// Share one search cache between the run's agents.
    pub search_cache: bool,
    /// Grant the fetch gateway (any https URL, recorded) to the run's agents.
    pub fetch: bool,
    /// What the run hands over in the end: a surface's name, or a file path in agents' folders.
    pub deliverable: Option<String>,
    /// Give agents their brief from the project's knowledge base: `start` or `turn`.
    pub knowledge: Option<String>,
    /// The knowledge base to use instead of the run's own project's (`--knowledge-from`), e.g.
    /// to compare two sets of documents in the same project.
    pub knowledge_from: Option<String>,
    /// A limit on each agent's model calls (`--max-turns`); none by default.
    pub max_turns: Option<u32>,
    /// When to tell the coordinator that nothing is happening (`--idle`, see `Idle`). None:
    /// never.
    pub idle: Option<Idle>,
    /// Agents get a shell in their container (`--shell`): commands run there, recorded.
    pub shell: bool,
    /// The model agents call (`--model`); the agent's own default otherwise.
    pub model: Option<String>,
    /// Outside services granted to agents (`--tools`): registered names or `@roles`.
    pub tools: Vec<String>,
    /// Who approves writes to them (`--approve`): you (default), auto, swarm:<n>.
    pub approve: String,
    /// Repos whose tracked files every agent gets to read (`--input-git <repo>[:<name>]`).
    pub inputs: Vec<String>,
    /// Agents can see each other, peek at what one is doing, and send messages (`--messages`).
    pub messages: bool,
    /// Agents may propose changes to the project's knowledge (a `knowledge` tool).
    pub knowledge_propose: bool,
    /// Proposals are applied at once instead of waiting for a person.
    pub knowledge_auto_approve: bool,
    /// An extra instruction appended to every starting agent's task: how a swarm design varies
    /// what agents are told, without the kernel knowing about roles.
    pub task_note: Option<String>,
    /// The run's id, if the caller chose it (the cockpit opens on it before the run starts).
    pub run_id: Option<String>,
    /// How many agents the run's agents may spawn in all (0: spawning isn't granted).
    pub spawn: usize,
    /// Each starting agent's own budget for model calls (None: no budget of its own).
    pub budget: Option<Pusd>,
}

impl Default for RunOptions {
    fn default() -> Self {
        RunOptions {
            runtime_spec: None,
            db: crate::home::log_path(),
            name: None,
            argv: vec![],
            mode: KeyMode::ProxyInjected,
            key: "DEEPSEEK_API_KEY".into(),
            env_file: ".env".into(),
            cap: 5 * PUSD_PER_USD,
            port: 8787,
            upstream: "https://api.deepseek.com/anthropic".into(),
            providers: vec![],
            agents: 1,
            workload: None,
            split: Split::All,
            seed: 1,
            search_key: None,
            search_upstream: "https://api.tavily.com".into(),
            filed: None,
            surfaces: vec![],
            search_cache: false,
            fetch: false,
            spawn: 0,
            budget: None,
            run_id: None,
            deliverable: None,
            task_note: None,
            knowledge: None,
            knowledge_from: None,
            messages: false,
            inputs: vec![],
            max_turns: None,
            idle: None,
            model: None,
            shell: false,
            tools: vec![],
            approve: "you".into(),
            knowledge_propose: false,
            knowledge_auto_approve: false,
        }
    }
}

const DAY_NS: i64 = 86_400_000_000_000;

/// One agent of the run, worked out before anything starts.
struct Member {
    spec: AgentSpec,
    items: Vec<String>,
}

pub fn run(opts: RunOptions) -> Result<()> {
    // Reject unsupported specs before reading credentials, preparing images or starting work.
    let runtime_spec = opts
        .runtime_spec
        .as_ref()
        .map(|s| s.resolved(&opts))
        .transpose()?;
    let mut workload = opts.workload.as_deref().map(Workload::load).transpose()?;
    if let Some(w) = &workload
        && w.needs.iter().any(|n| n == "search")
    {
        anyhow::ensure!(
            opts.search_key.is_some(),
            "workload {} needs web search: add --search-key <ref>",
            w.name
        );
    }
    let mut argv = opts.argv.clone();
    if argv.is_empty() && workload.is_some() {
        argv = vec!["ck-agent".into()];
    }
    anyhow::ensure!(
        !argv.is_empty(),
        "nothing to run: commonkernel run -- <command>"
    );
    anyhow::ensure!(opts.agents >= 1, "--agents must be at least 1");
    let names: Vec<String> = if opts.agents == 1 {
        vec![
            opts.name
                .clone()
                .unwrap_or_else(|| argv[0].rsplit('/').next().unwrap_or(&argv[0]).to_string()),
        ]
    } else {
        (1..=opts.agents).map(|i| format!("a{i:02}")).collect()
    };
    let upstream = Upstream::parse(&opts.upstream)?;

    if let Some(dir) = opts.db.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let log = SqliteLog::open(&opts.db)?;
    // The cap is per UTC day, counted from every run in this log.
    let midnight = now_wall_ns() - now_wall_ns().rem_euclid(DAY_NS);
    let spent_today = proxy::spent_since(&log, midnight)?;
    let run_id = opts.run_id.clone().unwrap_or_else(new_run_id);
    // This process's pid, so another process can tell whether the run is still being run
    // (`service::run_process_alive`); removed at the end.
    let pid_file = crate::home::dir()
        .join("runs")
        .join(format!("{run_id}.pid"));
    let _ = std::fs::create_dir_all(pid_file.parent().expect("has a folder"));
    let _ = std::fs::write(&pid_file, std::process::id().to_string());
    let rec = Arc::new(Recorder::new(log, &run_id));

    // The key: resolved once before anything starts, recorded as steps, scrubbed everywhere.
    let (key_ref, key_env) = credentials::through_role(&opts.key, &opts.env_file)?;
    let (secret, steps) = credentials::resolve(&key_ref, &key_env)
        .with_context(|| format!("resolving the API key ({})", opts.key))?;
    rec.add_secret(&secret);

    // Web search: its own key, resolved and recorded the same way.
    let search = match &opts.search_key {
        Some(reference) => {
            let (search_ref, search_env) = credentials::through_role(reference, &opts.env_file)?;
            let (key, steps) = credentials::resolve(&search_ref, &search_env)
                .with_context(|| format!("resolving the search key ({reference})"))?;
            rec.add_secret(&key);
            Some((reference.clone(), key, steps))
        }
        None => None,
    };

    // Other providers (`--provider`): each one's key resolved now, like the search key.
    let mut providers = vec![];
    for spec in &opts.providers {
        let (prefix, upstream, reference) = parse_provider(spec)?;
        let (r, e) = credentials::through_role(&reference, &opts.env_file)?;
        let (key, steps) = credentials::resolve(&r, &e)
            .with_context(|| format!("resolving the key of provider {prefix} ({reference})"))?;
        rec.add_secret(&key);
        let mut event = None;
        for step in &steps {
            event = Some(rec.record(
                "launcher",
                Event::Credential {
                    source: step.source.into(),
                    reference: step.reference.clone(),
                    for_actor: names.join(", "),
                    mode: KeyMode::ProxyInjected.as_str().into(),
                },
                format!(
                    "resolved {} via {} for models {prefix}* at {upstream} (value not recorded)",
                    step.reference, step.source
                )
                .as_bytes(),
                None,
            )?);
        }
        providers.push(proxy::Provider {
            prefix,
            upstream: Upstream::parse(&upstream)?,
            key,
            credential_event: event,
        });
    }

    // Outside services (`--tools`): each one's key resolved now, like the search key.
    let approval = crate::service::Approval::parse(&opts.approve)?;
    let registry = crate::service::registry()?;
    let mut services_to_make: Vec<ServiceToMake> = vec![];
    for spec in &opts.tools {
        for one in crate::service::expand(&registry, spec) {
            let (name, reg) = crate::service::lookup(&registry, &one)?;
            if services_to_make.iter().any(|(n, ..)| *n == name) {
                continue;
            }
            // A connection whose key or URL can't be resolved is left out of this run, recorded
            // and said, not fatal: on 2026-10-27 a GitHub item missing from 1Password killed the
            // day's run in its first seconds, taking eight working connections with it. An
            // agent that needs it asks for access; a fixed registration can be granted live.
            let resolved = (|| -> Result<ResolvedService> {
                let key = match &reg.key {
                    Some(reference) => {
                        let env_file = reg
                            .env_file
                            .clone()
                            .unwrap_or_else(|| opts.env_file.clone());
                        let (r, e) = credentials::through_role(reference, &env_file)?;
                        let (k, steps) = credentials::resolve(&r, &e).with_context(|| {
                            format!("resolving the key of service {name} ({reference})")
                        })?;
                        rec.add_secret(&k);
                        Some((k, steps))
                    }
                    None => None,
                };
                // The URL itself may be in 1Password (`op://…/url`): read it now, like the key.
                let url = match credentials::is_op(&reg.url) {
                    true => credentials::resolve(&reg.url, &opts.env_file)
                        .with_context(|| {
                            format!("reading the URL of service {name} ({})", reg.url)
                        })?
                        .0
                        .expose()
                        .trim()
                        .to_string(),
                    false => reg.url.clone(),
                };
                Ok((key, url))
            })();
            let (key, url) = match resolved {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("warning: {name} is left out of this run: {e:#}");
                    rec.record(
                        "launcher",
                        Event::ServiceGranted {
                            service: name.clone(),
                            to: "all".into(),
                            by: "launcher".into(),
                            ok: false,
                        },
                        format!("left out of the run at start: {e:#}").as_bytes(),
                        None,
                    )?;
                    continue;
                }
            };
            services_to_make.push((name, reg, key, url));
        }
    }
    let service_names: Vec<String> = services_to_make.iter().map(|(n, ..)| n.clone()).collect();

    // The image, ready before anything runs in a container (the workload's own programs too).
    let launcher = DockerLauncher::default();
    let prepared = launcher.prepare(&rec)?;

    // A workload that makes its items at launch: run its `prepare` program, which fetches what
    // it needs through the kernel (recorded) and writes each item's files.
    let snapshot_dir = std::env::temp_dir().join(format!("commonkernel-{run_id}-snapshot"));
    if let Some(w) = &mut workload
        && let Some(command) = w.prepare.clone()
    {
        let out = std::env::temp_dir().join(format!("commonkernel-{run_id}-prepared"));
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out)?;
        let said = crate::program::run(
            &rec,
            &launcher,
            &prepared,
            "prepare",
            w,
            &[(out.clone(), "/out", true)],
            &command,
        )?;
        let items: Vec<String> = said
            .iter()
            .filter_map(|m| m["items"].as_array())
            .flatten()
            .filter_map(|i| i.as_str().map(String::from))
            .collect();
        anyhow::ensure!(
            !items.is_empty(),
            "{}'s prepare made no items (see its program.run event for what it printed)",
            w.name
        );
        let mut files: Vec<ItemFiles> = vec![];
        for item in &items {
            let mut item_files = vec![];
            for template in &w.item_inputs {
                let rel = template.replace("{item}", item);
                let content = std::fs::read(out.join(&rel))
                    .with_context(|| format!("prepare didn't write {rel}"))?;
                rec.record(
                    "prepare",
                    Event::InputFile {
                        item: item.clone(),
                        path: rel.clone(),
                        bytes: content.len() as u64,
                    },
                    &content,
                    None,
                )?;
                item_files.push((rel, content));
            }
            files.push((item.clone(), item_files));
        }
        let prepared_event = Event::WorkloadPrepared {
            workload: w.qualified.clone(),
            items: items.clone(),
        };
        let raw = prepared_event.summary();
        rec.record("prepare", prepared_event, raw.as_bytes(), None)?;
        let _ = std::fs::remove_dir_all(&snapshot_dir);
        w.fill_from_snapshot(&files, &snapshot_dir)?;
        let _ = std::fs::remove_dir_all(&out);
    }

    // Ports for every agent this run could have (starting ones, then spawned ones), as one free
    // block from `--port` up: another run (or a program still open after one) may hold some.
    let port = free_ports(opts.port, opts.agents + opts.spawn)?;

    // The project's knowledge base (Cortex), if the swarm uses one: agents ask for their brief
    // (at start or every turn) and may read, search and propose through the proxy.
    let project = opts
        .filed
        .as_ref()
        .map_or(crate::catalog::UNFILED_PROJECT.to_string(), |(p, _)| {
            p.clone()
        });
    let knowledge_brief = match &opts.knowledge {
        Some(when) => Some(crate::knowledge::brief_mode(when)?.to_string()),
        None => None,
    };
    let knowledge_access = match opts.knowledge.is_some() || opts.knowledge_propose {
        true => {
            let from = opts.knowledge_from.as_deref().unwrap_or(&project);
            let cortex = crate::cortex::Cortex::new(from, opts.knowledge_auto_approve);
            cortex.check()?;
            Some(Arc::new(crate::proxy::KnowledgeAccess {
                cortex,
                run_id: run_id.clone(),
                propose: opts.knowledge_propose,
                given: std::sync::Mutex::new(Default::default()),
            }))
        }
        false => None,
    };

    // Agents reach surfaces by name; the scope (`@swarm`, `@project`) is the kernel's business.
    let surface_names: Vec<String> = opts
        .surfaces
        .iter()
        .map(|s| s.split_once('@').map_or(s.as_str(), |(n, _)| n).to_string())
        .collect();

    // Folders every agent reads: snapshots taken once, recorded, mounted read-only in every
    // container.
    let mut inputs = vec![];
    for spec in &opts.inputs {
        let s = crate::input::snapshot_git(spec, &run_id)?;
        rec.record(
            "launcher",
            Event::InputSnapshot {
                name: s.name.clone(),
                source: s.source.display().to_string(),
                commit: s.commit.clone(),
                dirty: s.dirty,
                files: s.files.len() as u32,
                bytes: s.bytes,
            },
            s.files.join("\n").as_bytes(),
            None,
        )?;
        inputs.push(s);
    }

    // Each agent: its items, its private work copy, its command, its proxy port.
    let mut members = vec![];
    for (i, name) in names.iter().enumerate() {
        let (items, workdir, mut agent_argv) = (vec![], None, argv.clone());
        let mut m = Member {
            spec: AgentSpec {
                name: name.clone(),
                argv: vec![],
                proxy_port: port + i as u16,
                held_key: (opts.mode == KeyMode::AgentHeld)
                    .then(|| (opts.key.clone(), secret.clone())),
                workdir,
                inputs: vec![],
                ask: approval == crate::service::Approval::You,
                search: search.is_some(),
                surfaces: surface_names.clone(),
                fetch: opts.fetch,
                spawn: opts.spawn > 0,
                knowledge_tool: knowledge_access.is_some(),
                knowledge_brief: knowledge_brief.clone(),
                knowledge_propose: opts.knowledge_propose,
                messages: opts.messages,
                max_turns: opts.max_turns,
                resume: None,
                services: service_names.clone(),
                model: opts.model.clone(),
                shell: opts.shell,
                generation: 0,
            },
            items,
        };
        if let Some(w) = &workload {
            m.items = w.assign(opts.split, names.len(), i, opts.seed);
            let dir = std::env::temp_dir().join(format!("commonkernel-{run_id}-{name}-work"));
            let _ = std::fs::remove_dir_all(&dir);
            w.prepare(&m.items, &dir)?;
            m.spec.workdir = Some(dir);
            agent_argv.push(w.task_text(&m.items));
        }
        if !inputs.is_empty() {
            // The mounts need a /work to sit in: an empty folder when there's no workload.
            let dir = m.spec.workdir.clone().unwrap_or_else(|| {
                std::env::temp_dir().join(format!("commonkernel-{run_id}-{name}-work"))
            });
            std::fs::create_dir_all(&dir)?;
            m.spec.workdir = Some(dir);
            m.spec.inputs = crate::input::mounts(&inputs);
        }
        if let Some(note) = &opts.task_note {
            // Appended to the task: the workload's task text, or the command's last argument.
            if agent_argv.len() > 1 {
                let last = agent_argv.last_mut().expect("has a last argument");
                last.push_str(&format!("\n\n{note}"));
            } else {
                agent_argv.push(note.clone());
            }
        }
        m.spec.argv = agent_argv;
        members.push(m);
    }

    // Every setting this run applies, recorded first, so a replay shows this run's settings.
    let first = launcher.plan(&run_id, &members[0].spec)?;
    let config = RunConfig {
        runtime_spec,
        agent: names[0].clone(),
        command: members[0].spec.argv.clone(),
        proxy: ProxySettings {
            listen: format!("127.0.0.1:{port}"),
            agent_url: format!("http://{}:{port}/anthropic", launcher.host_alias),
            upstream: opts.upstream.clone(),
            providers: providers
                .iter()
                .map(|p| crate::event::ProviderSetting {
                    prefix: p.prefix.clone(),
                    upstream: p.upstream.base() + &p.upstream.path,
                })
                .collect(),
            spend_cap_pusd: opts.cap as i64,
            spent_before_pusd: spent_today as i64,
        },
        credential: CredentialSettings {
            reference: opts.key.clone(),
            sources: steps.iter().map(|s| s.source.to_string()).collect(),
            mode: opts.mode.as_str().into(),
        },
        prices: vec![],
        price_data: Some(price_data()),
        launch: first.config,
        search: search.as_ref().map(|(reference, _, steps)| SearchSettings {
            agent_url: format!(
                "http://{}:{}{}",
                launcher.host_alias,
                port,
                proxy::SEARCH_PREFIX
            ),
            upstream: opts.search_upstream.clone(),
            credential: CredentialSettings {
                reference: reference.clone(),
                sources: steps.iter().map(|s| s.source.to_string()).collect(),
                mode: KeyMode::ProxyInjected.as_str().into(),
            },
            shared_cache: opts.search_cache,
        }),
        surfaces: opts.surfaces.clone(),
        deliverable: opts.deliverable.clone(),
        knowledge: opts.knowledge.clone(),
        knowledge_from: opts.knowledge_from.clone(),
        messages: opts.messages,
        inputs: opts.inputs.clone(),
        max_turns: opts.max_turns,
        model: opts.model.clone(),
        shell: opts.shell,
        tools: service_names.clone(),
        approve: (!service_names.is_empty()).then(|| opts.approve.clone()),
        idle: opts.idle.as_ref().map(|i| i.to_string()),
        knowledge_propose: opts.knowledge_propose,
        knowledge_auto_approve: opts.knowledge_auto_approve,
        fetch: opts.fetch,
        spawn: (opts.spawn > 0).then(|| crate::event::SpawnSettings {
            max: opts.spawn,
            budget_pusd: opts.budget.map(|b| b as i64),
        }),
        swarm: workload.as_ref().map(|w| SwarmSettings {
            workload: w.qualified.clone(),
            split: opts.split.as_str().into(),
            seed: opts.seed,
            agents: members
                .iter()
                .map(|m| SwarmAgent {
                    name: m.spec.name.clone(),
                    container: format!("ck-{run_id}-{}", m.spec.name),
                    proxy_port: m.spec.proxy_port,
                    items: m.items.clone(),
                })
                .collect(),
        }),
    };
    let config_raw = serde_json::to_vec_pretty(&config)?;
    rec.record(
        "launcher",
        Event::RunConfig(Box::new(config)),
        &config_raw,
        None,
    )?;
    if let Some((project, swarm)) = &opts.filed {
        let filed = Event::RunFiled {
            project: project.clone(),
            swarm: swarm.clone(),
        };
        let raw = filed.summary();
        rec.record("launcher", filed, raw.as_bytes(), None)?;
    }

    // Resolved once for every agent. The last step produced the value; each request it goes
    // into is recorded as a use of it.
    let mut credential_event = None;
    for step in &steps {
        credential_event = Some(
            rec.record(
                "launcher",
                Event::Credential {
                    source: step.source.into(),
                    reference: step.reference.clone(),
                    for_actor: names.join(", "),
                    mode: opts.mode.as_str().into(),
                },
                format!(
                    "resolved {} via {} (value not recorded)",
                    step.reference, step.source
                )
                .as_bytes(),
                None,
            )?,
        );
    }

    let mut search_route = None;
    if let Some((_, key, steps)) = &search {
        let mut event = None;
        for step in steps {
            event = Some(
                rec.record(
                    "launcher",
                    Event::Credential {
                        source: step.source.into(),
                        reference: step.reference.clone(),
                        for_actor: names.join(", "),
                        mode: KeyMode::ProxyInjected.as_str().into(),
                    },
                    format!(
                        "resolved {} via {} for web search (value not recorded)",
                        step.reference, step.source
                    )
                    .as_bytes(),
                    None,
                )?,
            );
        }
        search_route = Some(SearchRoute {
            upstream: Upstream::parse(&opts.search_upstream)?,
            key: key.clone(),
            credential_event: event,
            cache: opts
                .search_cache
                .then(|| Arc::new(crate::proxy::SearchCache::default())),
        });
    }

    // The gateway to outside services: the key resolutions recorded, then one gateway for the
    // run (a decision watcher picks up what you approve from another process).
    let mut services = vec![];
    for (name, reg, key, url) in &services_to_make {
        let mut event = None;
        if let Some((_, steps)) = key {
            for step in steps {
                event = Some(
                    rec.record(
                        "launcher",
                        Event::Credential {
                            source: step.source.into(),
                            reference: step.reference.clone(),
                            for_actor: names.join(", "),
                            mode: KeyMode::ProxyInjected.as_str().into(),
                        },
                        format!(
                            "resolved {} via {} for service {name} (value not recorded)",
                            step.reference, step.source
                        )
                        .as_bytes(),
                        None,
                    )?,
                );
            }
        }
        services.push(Arc::new(crate::service::Service::at(
            name,
            url,
            reg,
            key.as_ref().map(|(k, _)| k.clone()),
            event,
        )?));
    }
    // Always there: without services it still holds agents' questions for you.
    let gateway = Some(Arc::new(crate::service::Gateway::new(services, approval)));

    // One store for the run's surfaces, shared by every agent's listener.
    let surfaces =
        (!opts.surfaces.is_empty()).then(|| Arc::new(crate::surface::Store::new(&opts.surfaces)));
    // Swarm- and project-scoped surfaces carry on from earlier runs: replay what those runs did
    // to them, and record that it happened.
    if let Some(store) = &surfaces {
        let (project, swarm) = opts.filed.clone().unwrap_or_else(|| {
            (
                crate::catalog::UNFILED_PROJECT.into(),
                crate::catalog::UNFILED_SWARM.into(),
            )
        });
        let prior =
            rec.with_log(|l| crate::surface::prior_ops(l, &project, &swarm, &opts.surfaces))?;
        for spec in &opts.surfaces {
            let (name, scope) = crate::surface::parse_spec(spec)?;
            if scope == crate::surface::Scope::Run {
                continue;
            }
            let mine: Vec<_> = prior.iter().filter(|(_, n, _, _)| *n == name).collect();
            let mut runs: Vec<&str> = mine
                .iter()
                .filter_map(|(by, ..)| by.rsplit_once(" (").map(|(_, r)| r))
                .collect();
            runs.sort();
            runs.dedup();
            let mut who = String::new();
            for (by, n, op, args) in &mine {
                store.apply(by, n, op, args);
                who.push_str(&format!(
                    "{by} {op} {}\n",
                    args["key"].as_str().unwrap_or_default()
                ));
            }
            rec.record(
                "launcher",
                Event::SurfaceLoaded {
                    surface: name.clone(),
                    scope: scope.as_str().into(),
                    ops: mine.len() as u32,
                    runs: runs.len() as u32,
                },
                who.as_bytes(),
                None,
            )?;
        }
    }

    // Messages between agents: one mailbox for the run, every starting agent on its roster.
    let mailbox = opts
        .messages
        .then(|| Arc::new(crate::message::Mailbox::new(&names)));

    // What every agent of the run is started with, so spawned children get the same; and one
    // account per starting agent.
    let spend = Spend::new(opts.cap, spent_today);
    let spawner = crate::spawn::RunSpawner::new(
        crate::spawn::Kit {
            rec: rec.clone(),
            launcher: launcher.clone(),
            prepared: prepared.clone(),
            run_id: run_id.clone(),
            command: argv.iter().take(1).cloned().collect(),
            upstream: upstream.clone(),
            providers: providers.clone(),
            inject_key: (opts.mode == KeyMode::ProxyInjected).then(|| secret.clone()),
            held_key: (opts.mode == KeyMode::AgentHeld).then(|| (opts.key.clone(), secret.clone())),
            credential_event,
            spend: spend.clone(),
            search: search_route.clone(),
            surfaces: surfaces.clone(),
            surface_names: surface_names.clone(),
            fetch: opts.fetch,
            knowledge: knowledge_access.clone(),
            knowledge_brief: knowledge_brief.clone(),
            messages: mailbox.clone(),
            inputs: inputs.clone(),
            ask: approval == crate::service::Approval::You,
            max_turns: opts.max_turns,
            gateway: gateway.clone(),
            model: opts.model.clone(),
            shell: opts.shell,
        },
        opts.spawn,
        port + members.len() as u16,
    );

    // Outcomes of held writes reach agents as messages; a person's decisions (made in another
    // process) are read from the log about once a second until the run is over.
    if let Some(g) = &gateway {
        if let Some(first) = names.first() {
            g.set_coordinator(first);
        }
        g.connect(
            mailbox.clone(),
            opts.messages
                .then(|| spawner.clone() as Arc<dyn crate::message::Waker>),
        );
        g.set_env_file(&opts.env_file);
        // What earlier runs of this swarm left waiting for you is this run's now.
        if g.approval == crate::service::Approval::You
            && let Some((project, swarm)) = &opts.filed
            && let Some(first) = names.first()
        {
            let prior = rec.with_log(|l| {
                use crate::log::LogReader;
                let mine: std::collections::HashSet<String> = l
                    .events_of_kinds(&["run.filed"])
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|r| match &r.event {
                        Event::RunFiled {
                            project: p,
                            swarm: s,
                        } if p == project && s == swarm => Some(r.run_id.clone()),
                        _ => None,
                    })
                    .collect();
                crate::service::waiting(l, None)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|w| w.holder() != run_id && mine.contains(w.holder()))
                    .collect::<Vec<_>>()
            });
            let n = g.adopt(&rec, &prior, first);
            if n > 0 {
                eprintln!(
                    "{n} question{}/write{} left waiting by earlier runs of {swarm} are this run's now \
                     (commonkernel actions; writes wait for the coordinator's re-check first)",
                    if n == 1 { "" } else { "s" },
                    if n == 1 { "" } else { "s" }
                );
            }
            // Decisions you made after an earlier run's process was gone: carried out here.
            let left: Vec<_> = rec.with_log(|l| {
                use crate::log::LogReader;
                let mine: std::collections::HashSet<String> = l
                    .events_of_kinds(&["run.filed"])
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|r| match &r.event {
                        Event::RunFiled {
                            project: p,
                            swarm: s,
                        } if p == project && s == swarm => Some(r.run_id.clone()),
                        _ => None,
                    })
                    .collect();
                crate::service::unfinished(l)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(w, ..)| w.holder() != run_id && mine.contains(w.holder()))
                    .collect()
            });
            let n = g.finish(&rec, &left, first);
            if n > 0 {
                eprintln!(
                    "{n} decision{} made after an earlier run's process was gone, carried out now",
                    if n == 1 { "" } else { "s" }
                );
            }
        }
    }
    let run_over = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Your decisions on held writes, and your notes to agents, arrive through the log from
    // other processes (commonkernel actions, say, the cockpit): read about once a second.
    let decisions = (gateway.is_some() || mailbox.is_some()).then(|| {
        let (rec, over) = (rec.clone(), run_over.clone());
        let (g, mb) = (gateway.clone(), mailbox.clone());
        let waker: Option<Arc<dyn crate::message::Waker>> = opts
            .messages
            .then(|| spawner.clone() as Arc<dyn crate::message::Waker>);
        let idle = opts.idle.clone();
        let coordinator = names.first().cloned();
        std::thread::spawn(move || {
            let (mut seen_decisions, mut seen_notes, mut seen_grants) = (0, 0, 0);
            let mut ticks: u32 = 0;
            // The activity time the last idle note was about: one note per quiet stretch.
            let mut idle_told_at: i64 = 0;
            while !over.load(std::sync::atomic::Ordering::SeqCst) {
                // Nothing recorded by any agent for `--idle`: the coordinator is told once per
                // quiet stretch (what it does about it is its rules' business).
                if let (Some(rule), Some(mb), Some(first)) = (&idle, &mb, &coordinator) {
                    let last = rec.last_activity_ns();
                    let quiet = crate::recorder::now_wall_ns() - last;
                    if last > idle_told_at && rule.due(quiet, chrono::Local::now().time()) {
                        idle_told_at = last;
                        let text = format!(
                            "[Nothing has happened for {} minutes: no agent at work, no answer, no \
                             approval. If this run is plausibly over, do what your rules call for at \
                             its end; if not, finish again and wait. The person closes a run with \
                             `commonkernel close`.]",
                            quiet / 60_000_000_000
                        );
                        crate::message::note_from_kernel(
                            &rec,
                            mb,
                            waker.as_deref(),
                            first,
                            &text,
                            None,
                        );
                    }
                }
                if let Some(g) = &g {
                    seen_decisions = g.apply_decisions(&rec, seen_decisions);
                    seen_grants = g.apply_grants(&rec, seen_grants);
                }
                if let Some(mb) = &mb {
                    seen_notes = mb.apply_notes(&rec, waker.as_deref(), seen_notes);
                }
                // The writer keeps its own WAL in check (readers polling would starve the
                // automatic checkpoint): about once a minute.
                ticks += 1;
                if ticks.is_multiple_of(60) {
                    rec.checkpoint(false);
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })
    });

    // One proxy listener per agent, so every request is attributed without guessing.
    let mut proxies = vec![];
    for m in &members {
        spawner.remember(&m.spec, false);
        let account = crate::spawn::Account::new(&m.spec.name, opts.budget);
        spawner.register(&m.spec.name, account.clone(), m.spec.workdir.clone());
        proxies.push(proxy::start(
            rec.clone(),
            spawner.proxy_config(
                &m.spec.name,
                m.spec.proxy_port,
                account,
                m.spec.services.clone(),
            ),
        )?);
    }
    eprintln!(
        "recording {run_id} → {} ({} agent{}, {}, spent today {} of {})",
        opts.db.display(),
        members.len(),
        if members.len() == 1 { "" } else { "s" },
        opts.mode.as_str(),
        usd_exact(spent_today),
        usd_exact(opts.cap)
    );

    // Every agent at the same time.
    let codes: Vec<Result<i32>> = std::thread::scope(|scope| {
        let handles: Vec<_> = members
            .iter()
            .map(|m| {
                scope.spawn(|| {
                    let ended = launcher.run(&rec, &m.spec, &prepared).map(|e| e.code);
                    // A finished agent can't be messaged; senders are told so.
                    if let Some(mb) = &mailbox {
                        mb.end(&m.spec.name);
                    }
                    ended
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("agent thread panicked"))
            .collect()
    });
    // Spawned agents (and theirs) may still be running.
    spawner.wait_all();
    // With a person in the loop the run doesn't end when the agents run out of things to
    // do: it stays open, idle, until the person closes it (`commonkernel close`, then the
    // coordinator finishes and ends) or stops it (`kill`), so a note, an answer or an
    // approval always has a run to reach, and writes still waiting are decided here
    // (Robert, 2026-10-27: "the day ends when I say"; a run that ended on its own left "nobody
    // is there to read a note"). Stopping it leaves waiting writes to the next run.
    if let Some(g) = &gateway
        && g.approval == crate::service::Approval::You
    {
        let since = rec.with_log(|l| {
            crate::log::LogReader::events(l, &run_id).map(|e| e.last().map_or(0, |r| r.id))
        })?;
        let mut told = false;
        loop {
            spawner.wait_all();
            let pending = g.pending();
            let (closed, stopped) = rec.with_log(|l| {
                let closed = l
                    .recent_by(&run_id, "you", &["run.close"], 5)
                    .unwrap_or_default()
                    .iter()
                    .any(|r| r.id > since);
                let stopped = l
                    .recent_by(&run_id, "you", &["agent.kill"], 5)
                    .unwrap_or_default()
                    .iter()
                    .any(|r| r.id > since);
                (closed, stopped)
            });
            if closed && pending.is_empty() {
                break;
            }
            if !told {
                eprintln!(
                    "agents are done; the run stays open for your notes, answers and approvals \
                     ({} waiting) until you close it (commonkernel close {run_id}) or stop it \
                     (commonkernel kill {run_id})",
                    pending.len()
                );
                told = true;
            }
            if stopped {
                if !pending.is_empty() {
                    eprintln!(
                        "{} still wait for you; the next run of this swarm takes them over",
                        pending.len()
                    );
                }
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        spawner.wait_all();
    }
    run_over.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Some(t) = decisions {
        let _ = t.join();
    }
    rec.checkpoint(true);
    let child_listeners = std::mem::take(&mut *spawner.listeners.lock().unwrap());
    for p in proxies.iter().chain(&child_listeners) {
        if !p.wait_idle(Duration::from_secs(10)) {
            eprintln!(
                "warning: a proxy connection was still open after 10s; its last events may be missing"
            );
        }
        // Every agent has ended: free the port, so a program left open afterwards (the
        // cockpit) doesn't keep it from the next run.
        p.stop();
    }

    // The workload: what each agent ended with, and whether it passes.
    if let Some(w) = &workload {
        if w.check.is_empty() {
            // No check: still keep what each agent ended with in its folder.
            for m in &members {
                if let Some(dir) = &m.spec.workdir {
                    crate::spawn::record_files(&rec, &m.spec.name, dir)?;
                }
            }
        } else {
            check(&rec, &launcher, &prepared, w, &members, opts.split)?;
        }
        for m in &members {
            if let Some(dir) = &m.spec.workdir {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        let _ = std::fs::remove_dir_all(&snapshot_dir);
    }
    for s in &inputs {
        let _ = std::fs::remove_dir_all(&s.dir);
    }
    spawner.clean_up();
    // Without a workload, agents' folders exist only for the inputs: remove them too.
    if workload.is_none() && !inputs.is_empty() {
        for m in &members {
            if let Some(dir) = &m.spec.workdir {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    let agents = members.len() + spawner.ended.lock().unwrap().len();
    rec.record(
        "launcher",
        Event::RunEnd {
            agents: agents as u32,
        },
        format!("{agents} agents ended").as_bytes(),
        None,
    )?;
    let _ = std::fs::remove_file(&pid_file);
    let events = rec
        .with_log(|l| crate::log::LogReader::events(l, &run_id))?
        .len();
    eprintln!();
    for (m, code) in members.iter().zip(&codes) {
        match code {
            Ok(c) => eprintln!("{} exited {c}", m.spec.name),
            Err(e) => eprintln!("{} failed: {e:#}", m.spec.name),
        }
    }
    for (child, code) in spawner.ended.lock().unwrap().iter() {
        match code {
            Ok(c) => eprintln!("{child} (spawned) exited {c}"),
            Err(e) => eprintln!("{child} (spawned) failed: {e}"),
        }
    }
    eprintln!(
        "{events} events · spent today {}\nreplay: commonkernel replay {}",
        usd_exact(spend.spent()),
        opts.db.display()
    );
    Ok(())
}

/// Record each agent's item files as they ended up, run the workload's check over each copy,
/// and record per-item results and the run's combined result.
fn check(
    rec: &Recorder,
    launcher: &DockerLauncher,
    prepared: &Prepared,
    w: &Workload,
    members: &[Member],
    split: Split,
) -> Result<()> {
    let mut done: BTreeSet<String> = BTreeSet::new();
    for m in members {
        let Some(dir) = &m.spec.workdir else { continue };
        let agent = &m.spec.name;
        for item in &m.items {
            let rel = w.item_file(item);
            let content = std::fs::read(dir.join(&rel)).unwrap_or_default();
            rec.record(
                "check",
                Event::OutputFile {
                    agent: agent.clone(),
                    item: item.clone(),
                    path: rel,
                    bytes: content.len() as u64,
                },
                &content,
                None,
            )?;
        }
        let output = launcher.check(prepared, dir, &w.check)?;
        let results = parse_unittest(&output);
        for item in &m.items {
            let r = results.get(item).copied().unwrap_or_default();
            if r.done() {
                done.insert(item.clone());
            }
            // raw = this item's lines of the check output.
            let lines: String = output
                .lines()
                .filter(|l| l.contains(&format!(".test_{item}.")))
                .map(|l| format!("{l}\n"))
                .collect();
            rec.record(
                "check",
                Event::CheckItem {
                    agent: agent.clone(),
                    item: item.clone(),
                    tests_passed: r.passed,
                    tests_total: r.total,
                },
                lines.as_bytes(),
                None,
            )?;
        }
    }
    let missing: Vec<String> = w
        .items
        .iter()
        .filter(|i| !done.contains(*i))
        .cloned()
        .collect();
    let summary = Event::CheckSummary {
        workload: w.qualified.clone(),
        split: split.as_str().into(),
        items: w.items.len() as u32,
        done: done.len() as u32,
        missing: missing.clone(),
    };
    let raw = summary.summary();
    eprintln!("check: {raw}");
    rec.record("check", summary, raw.as_bytes(), None)?;
    Ok(())
}

fn price_data() -> PriceData {
    let (commit, commit_time, fetched) = pricing::data::version();
    PriceData {
        source: "pydantic/genai-prices prices/new_data/v2/data.json".into(),
        commit: commit.into(),
        commit_time: commit_time.into(),
        fetched: fetched.into(),
        local_rules: pricing::overlay()
            .iter()
            .map(|r| {
                format!(
                    "{} · {} · from {} · {}",
                    r.kind, r.provider, r.from, r.source
                )
            })
            .collect(),
    }
}

/// The first port at or above `from` with `n` free ports in a row (checked by binding them).
fn free_ports(from: u16, n: usize) -> Result<u16> {
    let n = n.max(1) as u16;
    let mut base = from;
    while base.checked_add(n).is_some() {
        let held: Vec<std::net::TcpListener> = (0..n)
            .map_while(|k| std::net::TcpListener::bind(("127.0.0.1", base + k)).ok())
            .collect();
        if held.len() == n as usize {
            return Ok(base);
        }
        base += held.len() as u16 + 1;
    }
    anyhow::bail!("no {n} free ports from {from} up")
}

/// A service's key (and how it was resolved) and its URL, once both resolved at run start.
type ResolvedService = (
    Option<(credentials::Secret, Vec<credentials::Resolution>)>,
    String,
);

/// A service to build once its key is resolved: (name, registration, key and how it was
/// resolved).
type ServiceToMake = (
    String,
    crate::service::Registered,
    Option<(credentials::Secret, Vec<credentials::Resolution>)>,
    String,
);

/// A fresh run id for now, unique even when several runs start in the same second: each id is
/// claimed by creating `~/.commonkernel/runs/<id>.id` (an atomic create, so two processes can't
/// both get it); a taken id gets `-2`, `-3`, … appended.
pub fn new_run_id() -> String {
    let base = run_id(now_wall_ns());
    let dir = crate::home::dir().join("runs");
    let _ = std::fs::create_dir_all(&dir);
    for n in 1..100 {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let claimed = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(format!("{id}.id")));
        match claimed {
            Ok(_) => return id,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // Can't claim (read-only home, …): the plain id, as before.
            Err(_) => return base,
        }
    }
    base
}

/// `run-20261022-175001`, UTC.
fn run_id(wall_ns: i64) -> String {
    // Reuse the UI's UTC formatter and keep only the digits that matter.
    let iso = crate::tui::utc(wall_ns); // 2026-10-22T17:50:01.031Z
    let digits: String = iso[..19].chars().filter(|c| c.is_ascii_digit()).collect();
    format!("run-{}-{}", &digits[..8], &digits[8..])
}

/// `<prefix>=<upstream>=<key reference>`: models whose id starts with `prefix` go to
/// `upstream` with that key (a reference or `@role`, resolved like `--key`).
fn parse_provider(spec: &str) -> Result<(String, String, String)> {
    let mut parts = spec.splitn(3, '=');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(p), Some(u), Some(k)) if !p.is_empty() && !u.is_empty() && !k.is_empty() => {
            Ok((p.into(), u.into(), k.into()))
        }
        _ => anyhow::bail!(
            "--provider wants <model prefix>=<upstream>=<key reference>, e.g. \
             claude=https://api.anthropic.com=@anthropic (got {spec})"
        ),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_block_of_free_ports_skips_ones_in_use() {
        // Hold one port, then ask for a block starting there: the block starts after it.
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = held.local_addr().unwrap().port();
        let base = super::free_ports(p, 3).unwrap();
        // (Not re-binding the block here: other tests running alongside may take those ports
        // the moment `free_ports` lets go of them.)
        assert!(base > p, "port {p} is taken, so the block starts after it");
    }

    #[test]
    fn run_ids_are_utc_timestamps() {
        assert_eq!(
            super::run_id(1_792_691_401_031_000_000),
            "run-20261022-175001"
        );
    }
}

/// `--idle <minutes>[@HH:MM-HH:MM]`: the coordinator is told that nothing is happening after
/// `minutes` of quiet, but only inside the local-time window when one is given (a quiet
/// three-quarters of an hour at 14:00 is a meeting; at 23:00 it's the end of the day). The
/// window may cross midnight (`18:00-06:00`).
#[derive(Clone, Debug, PartialEq)]
pub struct Idle {
    pub minutes: u64,
    /// (from, to) as minutes since midnight, local time.
    pub window: Option<(u32, u32)>,
}

impl Idle {
    pub fn parse(spec: &str) -> Result<Idle> {
        let (minutes, window) = match spec.split_once('@') {
            Some((m, w)) => (m, Some(w)),
            None => (spec, None),
        };
        let minutes: u64 = minutes
            .parse()
            .with_context(|| format!("--idle wants a number of minutes, got {minutes:?}"))?;
        let window = match window {
            None => None,
            Some(w) => {
                let (from, to) = w
                    .split_once('-')
                    .with_context(|| format!("--idle window wants HH:MM-HH:MM, got {w:?}"))?;
                Some((hhmm(from)?, hhmm(to)?))
            }
        };
        Ok(Idle { minutes, window })
    }

    /// Whether a stretch of `quiet_ns` at local time `now` calls for the note.
    pub fn due(&self, quiet_ns: i64, now: chrono::NaiveTime) -> bool {
        use chrono::Timelike;
        if quiet_ns < (self.minutes * 60) as i64 * 1_000_000_000 {
            return false;
        }
        match self.window {
            None => true,
            Some((from, to)) => {
                let m = now.hour() * 60 + now.minute();
                if from <= to {
                    (from..to).contains(&m)
                } else {
                    m >= from || m < to
                }
            }
        }
    }
}

impl std::fmt::Display for Idle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.window {
            None => write!(f, "{}", self.minutes),
            Some((a, b)) => write!(
                f,
                "{}@{:02}:{:02}-{:02}:{:02}",
                self.minutes,
                a / 60,
                a % 60,
                b / 60,
                b % 60
            ),
        }
    }
}

fn hhmm(s: &str) -> Result<u32> {
    let (h, m) = s
        .split_once(':')
        .with_context(|| format!("a time is HH:MM, got {s:?}"))?;
    let (h, m): (u32, u32) = (h.parse()?, m.parse()?);
    anyhow::ensure!(h < 24 && m < 60, "a time is HH:MM, got {s:?}");
    Ok(h * 60 + m)
}

#[cfg(test)]
mod idle_tests {
    use super::Idle;
    use chrono::NaiveTime;

    #[test]
    fn idle_counts_only_inside_its_window() {
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        let min = 60 * 1_000_000_000i64;
        let any = Idle::parse("45").unwrap();
        assert!(any.due(45 * min, t(14, 0)));
        assert!(!any.due(44 * min, t(23, 0)));
        let night = Idle::parse("45@18:00-06:00").unwrap();
        assert_eq!(night.to_string(), "45@18:00-06:00");
        assert!(
            !night.due(60 * min, t(14, 0)),
            "a quiet afternoon is a meeting"
        );
        assert!(night.due(60 * min, t(23, 0)));
        assert!(night.due(60 * min, t(2, 30)), "past midnight");
        assert!(!night.due(60 * min, t(6, 0)), "the window ends");
        assert!(night.due(60 * min, t(18, 0)), "the window starts");
        assert!(Idle::parse("45@25:00-06:00").is_err());
        assert!(Idle::parse("soon").is_err());
    }
}
