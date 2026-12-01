//! Accounts and spawning (pieces 3 and 2).
//!
//! An **account** is one agent's budget for model calls: what it may spend, what it has spent,
//! and what it has handed to children. The proxy enforces it before every model call.
//!
//! **Spawning**: an agent asks the kernel (through its proxy, `POST /spawn`) to start another
//! agent with a task. The child is named under its parent (`a01.1`, `a01.1.1`), gets the same
//! grants as its parent (search, fetch, surfaces, spawn) and its own proxy listener, and can be
//! given part of its parent's budget, its parent's working folder or an empty one of its own.
//! The parent either carries on or waits for the child's answer. All of these are choices the
//! asking agent makes; the run only sets the limit on how many may be spawned. Each request is
//! recorded as `agent.spawn` (granted or refused, and why).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::thread::JoinHandle;

use anyhow::Result;

use crate::credentials::Secret;
use crate::event::Event;
use crate::launcher::{AgentSpec, DockerLauncher, Launcher, Prepared};
use crate::pricing::Pusd;
use crate::proxy::{self, ProxyConfig, ProxyHandle, SearchRoute, Spend, Upstream};
use crate::recorder::Recorder;

/// One agent's budget. `limit: None` means no limit of its own (the run's cap still applies).
pub struct Account {
    pub agent: String,
    pub limit: Option<Pusd>,
    /// (spent on model calls, handed to children)
    used: Mutex<(Pusd, Pusd)>,
}

impl Account {
    pub fn new(agent: &str, limit: Option<Pusd>) -> Arc<Account> {
        Arc::new(Account {
            agent: agent.into(),
            limit,
            used: Mutex::new((0, 0)),
        })
    }
    pub fn spent(&self) -> Pusd {
        self.used.lock().unwrap().0
    }
    pub fn given(&self) -> Pusd {
        self.used.lock().unwrap().1
    }
    /// What's left to spend or hand on (None: no limit of its own).
    pub fn left(&self) -> Option<Pusd> {
        let (spent, given) = *self.used.lock().unwrap();
        self.limit.map(|l| l - spent - given)
    }
    pub fn charge(&self, p: Pusd) {
        self.used.lock().unwrap().0 += p;
    }
    /// Hand `amount` to a child, if it's there to give. Atomic: two children can't both take
    /// the last of it.
    pub fn give(&self, amount: Pusd) -> std::result::Result<(), String> {
        let mut used = self.used.lock().unwrap();
        if let Some(limit) = self.limit {
            let left = limit - used.0 - used.1;
            if amount > left {
                return Err(format!(
                    "{} has {} left, not {}",
                    self.agent,
                    crate::pricing::usd_exact(left),
                    crate::pricing::usd_exact(amount)
                ));
            }
        }
        used.1 += amount;
        Ok(())
    }
    /// Undo `give` (the child it was for was never started).
    pub fn take_back(&self, amount: Pusd) {
        self.used.lock().unwrap().1 -= amount;
    }
}

/// What an agent asks for when it spawns.
pub struct Request {
    pub task: String,
    /// Part of the parent's budget to hand over (None: the child has no limit of its own,
    /// allowed only when the parent has none either).
    pub budget: Option<Pusd>,
    /// Work in the parent's folder instead of an empty one.
    pub share_workdir: bool,
    /// Block until the child ends and return its answer.
    pub wait: bool,
    /// A brief for the child only, written to the knowledge base for it alone (needs the run's
    /// knowledge base): text, or parts by kind plus modules (see `RunSpawner::write_briefs`).
    pub knowledge: Option<serde_json::Value>,
    /// The services the child gets: a subset of the parent's (None: the same as the parent).
    pub tools: Option<Vec<String>>,
    /// The model the child calls (None: the run's, or the agent's own default).
    pub model: Option<String>,
}

pub struct Spawned {
    pub child: String,
    /// The child's (exit code, own output), when the parent asked to wait.
    pub done: Option<mpsc::Receiver<(i32, String)>>,
}

/// Something that can start a child agent; the proxy calls it for `/spawn`.
pub trait Spawner: Send + Sync {
    fn spawn(
        &self,
        parent: &str,
        req: Request,
        caused_by: Option<i64>,
    ) -> std::result::Result<Spawned, String>;
}

/// What every agent of a run is started with, so a child gets exactly what its parent got.
pub struct Kit {
    pub rec: Arc<Recorder>,
    pub launcher: DockerLauncher,
    pub prepared: Prepared,
    pub run_id: String,
    /// The agent command, without the task (`ck-agent`).
    pub command: Vec<String>,
    pub upstream: Upstream,
    pub providers: Vec<proxy::Provider>,
    pub inject_key: Option<Secret>,
    pub held_key: Option<(String, Secret)>,
    pub credential_event: Option<i64>,
    pub spend: Arc<Spend>,
    pub search: Option<SearchRoute>,
    pub surfaces: Option<Arc<crate::surface::Store>>,
    pub surface_names: Vec<String>,
    pub fetch: bool,
    /// The knowledge base, if granted.
    pub knowledge: Option<Arc<crate::proxy::KnowledgeAccess>>,
    /// When agents ask for their brief (`start` or `turn`), if they're given one.
    pub knowledge_brief: Option<String>,
    /// Messages between agents, if granted; spawned children join the roster.
    pub messages: Option<Arc<crate::message::Mailbox>>,
    /// Folders every agent reads (`--input-git`): mounted read-only in a child's container too.
    pub inputs: Vec<crate::input::Snapshot>,
    /// Agents may ask the person questions (held like writes).
    pub ask: bool,
    /// A limit on each agent's model calls, if the run set one.
    pub max_turns: Option<u32>,
    /// Outside services, if granted (children get the same).
    pub gateway: Option<Arc<crate::service::Gateway>>,
    pub model: Option<String>,
    pub shell: bool,
}

/// The run's spawner: starts children, keeps their listeners and threads so the run can wait
/// for every one of them, grandchildren included.
pub struct RunSpawner {
    pub kit: Kit,
    /// How many agents may be spawned in this run (0: spawning isn't granted).
    pub max: usize,
    spawned: AtomicUsize,
    next_port: AtomicU16,
    children: Mutex<HashMap<String, usize>>,
    accounts: Mutex<HashMap<String, Arc<Account>>>,
    workdirs: Mutex<HashMap<String, Option<PathBuf>>>,
    /// Every agent's spec (and whether its folder is its own), to start it again on a wake.
    specs: Mutex<HashMap<String, (AgentSpec, bool)>>,
    /// Spawned agents' own folders: kept until the run ends, so a woken agent finds its work.
    folders: Mutex<Vec<PathBuf>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    pub listeners: Mutex<Vec<ProxyHandle>>,
    /// Children as they end: (name, exit code or error).
    pub ended: Mutex<Vec<(String, std::result::Result<i32, String>)>>,
    me: OnceLock<Weak<RunSpawner>>,
}

impl RunSpawner {
    pub fn new(kit: Kit, max: usize, first_free_port: u16) -> Arc<RunSpawner> {
        let s = Arc::new(RunSpawner {
            kit,
            max,
            spawned: AtomicUsize::new(0),
            next_port: AtomicU16::new(first_free_port),
            children: Mutex::new(HashMap::new()),
            accounts: Mutex::new(HashMap::new()),
            workdirs: Mutex::new(HashMap::new()),
            specs: Mutex::new(HashMap::new()),
            folders: Mutex::new(vec![]),
            threads: Mutex::new(vec![]),
            listeners: Mutex::new(vec![]),
            ended: Mutex::new(vec![]),
            me: OnceLock::new(),
        });
        let _ = s.me.set(Arc::downgrade(&s));
        s
    }

    /// Note a starting agent (one the run launches itself) so it can spawn and fund children.
    pub fn register(&self, agent: &str, account: Arc<Account>, workdir: Option<PathBuf>) {
        self.accounts.lock().unwrap().insert(agent.into(), account);
        self.workdirs.lock().unwrap().insert(agent.into(), workdir);
    }

    /// Keep an agent's spec, so it can be woken after it finishes.
    pub fn remember(&self, spec: &AgentSpec, own_folder: bool) {
        self.specs
            .lock()
            .unwrap()
            .insert(spec.name.clone(), (spec.clone(), own_folder));
    }

    /// Remove spawned agents' folders (at the end of the run).
    pub fn clean_up(&self) {
        for d in std::mem::take(&mut *self.folders.lock().unwrap()) {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// The proxy settings an agent of this run gets.
    /// `services`: the outside services this agent holds (its parent's choice).
    pub fn proxy_config(
        &self,
        agent: &str,
        port: u16,
        account: Arc<Account>,
        services: Vec<String>,
    ) -> ProxyConfig {
        let k = &self.kit;
        ProxyConfig {
            agent: agent.into(),
            services,
            // Loopback only: OrbStack forwards host.docker.internal to the Mac's localhost.
            bind: ([127, 0, 0, 1], port).into(),
            upstream: k.upstream.clone(),
            providers: k.providers.clone(),
            inject_key: k.inject_key.clone(),
            credential_event: k.credential_event,
            spend: k.spend.clone(),
            search: k.search.clone(),
            surfaces: k.surfaces.clone(),
            fetch: k.fetch,
            knowledge: k.knowledge.clone(),
            messages: k.messages.clone(),
            waker: k.messages.is_some().then(|| {
                let me = self
                    .me
                    .get()
                    .and_then(Weak::upgrade)
                    .expect("spawner is alive");
                me as Arc<dyn crate::message::Waker>
            }),
            gateway: k.gateway.clone(),
            account: Some(account),
            spawner: (self.max > 0).then(|| {
                let me = self
                    .me
                    .get()
                    .and_then(Weak::upgrade)
                    .expect("spawner is alive");
                me as Arc<dyn Spawner>
            }),
        }
    }

    /// Wait for every spawned agent, including ones spawned while waiting.
    pub fn wait_all(&self) {
        loop {
            let threads: Vec<JoinHandle<()>> = std::mem::take(&mut *self.threads.lock().unwrap());
            if threads.is_empty() {
                return;
            }
            for t in threads {
                let _ = t.join();
            }
        }
    }

    fn refuse(&self, parent: &str, req: &Request, why: String, caused_by: Option<i64>) -> String {
        let e = Event::AgentSpawn {
            parent: parent.into(),
            child: String::new(),
            task: req.task.clone(),
            budget_pusd: req.budget.map(|b| b as i64),
            shared_workdir: req.share_workdir,
            refused: Some(why.clone()),
            knowledge: None,
            tools: vec![],
        };
        let _ = self
            .kit
            .rec
            .record(parent, e, req.task.as_bytes(), caused_by);
        why
    }
}

impl RunSpawner {
    /// Write the child's brief to the knowledge base, applying to the child alone. `spec` is
    /// text (one `knowledge` document), or parts: `identity`, `objective`, `policy`,
    /// `knowledge`, `reference` (each a document of that kind) and `modules` (names of
    /// documents in the project's module library, `module/<name>`, copied in with their own
    /// kind). Returns the slugs written; an error says why nothing should start.
    fn write_briefs(
        &self,
        k: &crate::proxy::KnowledgeAccess,
        parent: &str,
        child: &str,
        spec: &serde_json::Value,
    ) -> std::result::Result<Vec<String>, String> {
        use serde_json::json;
        let base = format!("brief/{}/{child}", self.kit.run_id);
        let mut docs: Vec<(String, String, String, String)> = vec![]; // slug, title, kind, content
        match spec {
            serde_json::Value::String(text) if !text.trim().is_empty() => {
                docs.push((base.clone(), format!("Brief for {child} from {parent}"), "knowledge".into(), text.clone()));
            }
            serde_json::Value::Object(parts) => {
                for kind in crate::knowledge::KINDS {
                    if let Some(text) = parts.get(*kind).and_then(|v| v.as_str()).filter(|t| !t.trim().is_empty()) {
                        docs.push((format!("{base}/{kind}"), format!("{child}: {kind}"), kind.to_string(), text.into()));
                    }
                }
                let wanted: Vec<&str> = parts
                    .get("modules")
                    .and_then(|m| m.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
                    .unwrap_or_default();
                for name in wanted {
                    let slug = if name.starts_with("module/") { name.to_string() } else { format!("module/{name}") };
                    let r = k.cortex.call("kb_read", json!({"slug": slug})).map_err(|e| format!("{e:#}"))?;
                    let d: serde_json::Value = serde_json::from_str(&r.text).unwrap_or_default();
                    let Some(content) = d["content"].as_str().filter(|_| !r.is_error) else {
                        return Err(format!("no module {name:?}; the module library: {}", self.module_names(k)));
                    };
                    let kind = d["doc_type"].as_str().unwrap_or("knowledge").to_string();
                    let short = slug.trim_start_matches("module/").to_string();
                    let title = d["title"].as_str().unwrap_or(&short).to_string();
                    docs.push((format!("{base}/module-{short}"), title, kind, content.into()));
                }
            }
            serde_json::Value::String(_) | serde_json::Value::Null => {}
            _ => return Err("knowledge is text, or parts: identity, objective, policy, knowledge, reference, modules".into()),
        }
        let mut written = vec![];
        for (slug, title, kind, content) in docs {
            let r = k.cortex.call(
                "kb_import",
                json!({
                    "slug": slug, "title": title, "category": "brief", "content": content,
                    "doc_type": kind,
                    "applies_to": [crate::knowledge::agent_id(&self.kit.run_id, child)],
                    "change_reason": format!("{parent} spawned {child}"),
                }),
            );
            match r {
                Ok(r) if !r.is_error => written.push(slug),
                Ok(r) => return Err(format!("the brief couldn't be written: {}", r.text)),
                Err(e) => return Err(format!("the brief couldn't be written: {e:#}")),
            }
        }
        Ok(written)
    }

    /// The module library's names, for an error message.
    fn module_names(&self, k: &crate::proxy::KnowledgeAccess) -> String {
        let listed = k
            .cortex
            .call("kb_list", serde_json::json!({}))
            .map(|r| r.text)
            .unwrap_or_default();
        let docs: Vec<serde_json::Value> = serde_json::from_str(&listed).unwrap_or_default();
        let names: Vec<&str> = docs
            .iter()
            .filter_map(|d| d["slug"].as_str()?.strip_prefix("module/"))
            .collect();
        if names.is_empty() {
            "empty".into()
        } else {
            names.join(", ")
        }
    }
}

impl crate::message::Waker for RunSpawner {
    fn budget(&self, agent: &str) -> Option<crate::message::Budget> {
        self.accounts
            .lock()
            .unwrap()
            .get(agent)
            .map(|a| crate::message::Budget {
                spent: a.spent() + a.given(),
                limit: a.limit,
            })
    }

    /// Start a finished agent again: its container, from its last recorded conversation, on the
    /// same proxy listener, folder and budget, with the message waiting in its inbox. An agent
    /// that was stopped (`agent.kill`) is never woken.
    fn wake(
        &self,
        agent: &str,
        by: &str,
        message: i64,
        caused_by: i64,
    ) -> std::result::Result<(), String> {
        let k = &self.kit;
        let run = k.rec.run_id.clone();
        let (stopped, conversation) = k.rec.with_log(|l| {
            let stopped = l
                .recent_by(&run, "you", &["agent.kill"], 1000)
                .unwrap_or_default()
                .iter()
                .any(|r| matches!(&r.event, Event::AgentKill { agents, .. } if agents.iter().any(|a| a == agent)));
            let conversation = l
                .recent_by(&run, agent, &["agent.conversation"], 1)
                .unwrap_or_default()
                .into_iter()
                .next()
                .map(|r| r.raw);
            (stopped, conversation)
        });
        if stopped {
            return Err(format!("{agent} was stopped by you"));
        }
        if let Some(b) = crate::message::Waker::budget(self, agent)
            && b.used_up()
        {
            return Err(b.describe());
        }
        let conversation = conversation.ok_or("it left no conversation to continue from")?;
        let (mut spec, own_folder) = self
            .specs
            .lock()
            .unwrap()
            .get(agent)
            .cloned()
            .ok_or_else(|| format!("no agent {agent} in this run"))?;
        // A fresh /ck folder for this start (see `AgentSpec::generation`), remembered for
        // the next wake.
        spec.generation += 1;
        self.specs
            .lock()
            .unwrap()
            .insert(agent.to_string(), (spec.clone(), own_folder));
        let resume = std::env::temp_dir().join(format!("commonkernel-{run}-{agent}-resume.json"));
        std::fs::write(&resume, &conversation).map_err(|e| e.to_string())?;
        spec.resume = Some(resume.clone());
        let e = Event::AgentWake {
            by: by.into(),
            message,
        };
        let _ = k.rec.record(agent, e, b"", Some(caused_by));
        let me = self
            .me
            .get()
            .and_then(Weak::upgrade)
            .expect("spawner is alive");
        let name = agent.to_string();
        let handle = std::thread::spawn(move || {
            let k = &me.kit;
            let ended = k.launcher.run(&k.rec, &spec, &k.prepared);
            if let Some(mb) = &k.messages {
                mb.end(&name);
            }
            if own_folder && let Some(dir) = &spec.workdir {
                let _ = record_files(&k.rec, &name, dir);
            }
            let _ = std::fs::remove_file(&resume);
            // Not another agent: a wake isn't counted in `ended` (the run's agent count).
            let (code, output) = match &ended {
                Ok(e) => (e.code, e.output.clone()),
                Err(e) => (-1, format!("{e:#}")),
            };
            if let Some(parent) = parent_of(&name) {
                let account = me.accounts.lock().unwrap().get(&name).cloned();
                tell_parent(k, &*me, &parent, &name, code, &output, account.as_deref());
            }
            if let Err(e) = ended {
                eprintln!("{name} (woken) failed: {e:#}");
            }
        });
        self.threads.lock().unwrap().push(handle);
        Ok(())
    }
}

/// `a01.2.1` → `a01.2`; a starting agent has no parent.
fn parent_of(name: &str) -> Option<String> {
    name.rsplit_once('.').map(|(p, _)| p.to_string())
}

/// A note to `parent` from the launcher: `child` ended, how, with what budget, and its final
/// answer (clipped). Posted like any message, and the parent is woken if it had finished
/// (on 2026-10-27 a coordinator that finished "waiting on two workers" was never woken when
/// they ended; the note sat in its inbox).
fn tell_parent(
    k: &Kit,
    waker: &dyn crate::message::Waker,
    parent: &str,
    child: &str,
    code: i32,
    output: &str,
    account: Option<&Account>,
) {
    let Some(mb) = &k.messages else {
        return;
    };
    let budget = account.map(|a| crate::message::Budget {
        spent: a.spent() + a.given(),
        limit: a.limit,
    });
    let mut text = format!("[{child} ended (exit {code})");
    if let Some(b) = budget {
        text.push_str(&format!("; {}", b.describe()));
    }
    text.push(']');
    let answer = output.trim();
    if answer.is_empty() {
        text.push_str("\nIt left no final answer.");
    } else {
        let clipped: String = answer.chars().take(1500).collect();
        text.push_str(&format!(
            "\nIts final answer:\n{clipped}{}",
            if clipped.len() < answer.len() {
                "…"
            } else {
                ""
            }
        ));
    }
    crate::message::note_from_kernel(&k.rec, mb, Some(waker), parent, &text, None);
}

impl Spawner for RunSpawner {
    fn spawn(
        &self,
        parent: &str,
        req: Request,
        caused_by: Option<i64>,
    ) -> std::result::Result<Spawned, String> {
        if req.task.trim().is_empty() {
            return Err(self.refuse(parent, &req, "a spawn needs a task".into(), caused_by));
        }
        // The run's limit on how many may be spawned, taken atomically.
        let n = self.spawned.fetch_add(1, Ordering::SeqCst);
        if n >= self.max {
            self.spawned.fetch_sub(1, Ordering::SeqCst);
            let why = format!("this run allows {} spawned agents, all used", self.max);
            return Err(self.refuse(parent, &req, why, caused_by));
        }
        let parent_account = self.accounts.lock().unwrap().get(parent).cloned();
        let limit = match (req.budget, parent_account.as_ref().and_then(|a| a.limit)) {
            (Some(b), _) => {
                if let Some(a) = &parent_account
                    && let Err(why) = a.give(b)
                {
                    self.spawned.fetch_sub(1, Ordering::SeqCst);
                    return Err(self.refuse(parent, &req, why, caused_by));
                }
                Some(b)
            }
            (None, None) => None,
            (None, Some(_)) => {
                self.spawned.fetch_sub(1, Ordering::SeqCst);
                let why =
                    format!("{parent} has a budget, so its children need one too (budget_usd)");
                return Err(self.refuse(parent, &req, why, caused_by));
            }
        };
        // Which services the child holds: what the parent asked for, within what the parent
        // holds (a child can't get more than its parent).
        let parent_services = self
            .specs
            .lock()
            .unwrap()
            .get(parent)
            .map(|(s, _)| s.services.clone())
            .unwrap_or_default();
        let child_services = match &req.tools {
            None => parent_services.clone(),
            Some(wanted) => {
                let beyond: Vec<&str> = wanted
                    .iter()
                    .filter(|t| !parent_services.contains(t))
                    .map(String::as_str)
                    .collect();
                if !beyond.is_empty() {
                    self.spawned.fetch_sub(1, Ordering::SeqCst);
                    if let (Some(a), Some(b)) = (&parent_account, req.budget) {
                        a.take_back(b);
                    }
                    let why = format!(
                        "you can't hand a child services you don't hold ({}); yours: {}",
                        beyond.join(", "),
                        parent_services.join(", ")
                    );
                    return Err(self.refuse(parent, &req, why, caused_by));
                }
                wanted.clone()
            }
        };
        let child = {
            let mut c = self.children.lock().unwrap();
            let k = c.entry(parent.into()).or_default();
            *k += 1;
            format!("{parent}.{k}")
        };
        let own_dir = !req.share_workdir;
        let workdir = if req.share_workdir {
            self.workdirs.lock().unwrap().get(parent).cloned().flatten()
        } else {
            let d =
                std::env::temp_dir().join(format!("commonkernel-{}-{child}-work", self.kit.run_id));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
            Some(d)
        };
        // The parent's brief for the child: documents in the knowledge base that apply to the
        // child alone, written before it starts so its first brief has them.
        let brief_docs = match (&req.knowledge, &self.kit.knowledge) {
            (Some(spec), Some(k)) => match self.write_briefs(k, parent, &child, spec) {
                Ok(slugs) => slugs,
                Err(why) => {
                    // Undo what this spawn took: its place in the run's limit and its budget.
                    self.spawned.fetch_sub(1, Ordering::SeqCst);
                    if let (Some(a), Some(b)) = (&parent_account, req.budget) {
                        a.take_back(b);
                    }
                    return Err(self.refuse(parent, &req, why, caused_by));
                }
            },
            (Some(_), None) => {
                self.spawned.fetch_sub(1, Ordering::SeqCst);
                let why = "this run has no knowledge base, so a spawn can't carry a brief".into();
                return Err(self.refuse(parent, &req, why, caused_by));
            }
            _ => vec![],
        };
        let brief_doc = (!brief_docs.is_empty()).then(|| brief_docs.join(", "));
        let account = Account::new(&child, limit);
        self.register(&child, account.clone(), workdir.clone());
        if let Some(mb) = &self.kit.messages {
            mb.join(&child);
        }
        let port = self.next_port.fetch_add(1, Ordering::SeqCst);
        let listener = proxy::start(
            self.kit.rec.clone(),
            self.proxy_config(&child, port, account.clone(), child_services.clone()),
        )
        .map_err(|e| format!("{e:#}"))?;
        self.listeners.lock().unwrap().push(listener);
        let e = Event::AgentSpawn {
            parent: parent.into(),
            child: child.clone(),
            task: req.task.clone(),
            budget_pusd: limit.map(|b| b as i64),
            shared_workdir: req.share_workdir,
            refused: None,
            knowledge: brief_doc,
            tools: child_services.clone(),
        };
        let _ = self
            .kit
            .rec
            .record(parent, e, req.task.as_bytes(), caused_by);

        let k = &self.kit;
        let spec = AgentSpec {
            name: child.clone(),
            argv: k
                .command
                .iter()
                .cloned()
                .chain([req.task.clone()])
                .collect(),
            proxy_port: port,
            held_key: k.held_key.clone(),
            workdir: workdir.clone(),
            inputs: crate::input::mounts(&k.inputs),
            ask: k.ask,
            search: k.search.is_some(),
            surfaces: k.surface_names.clone(),
            fetch: k.fetch,
            spawn: self.max > 0,
            knowledge_tool: k.knowledge.is_some(),
            knowledge_brief: k.knowledge_brief.clone(),
            knowledge_propose: k.knowledge.as_ref().is_some_and(|k| k.propose),
            messages: k.messages.is_some(),
            max_turns: k.max_turns,
            resume: None,
            services: child_services,
            model: req.model.clone().or_else(|| k.model.clone()),
            shell: k.shell,
            generation: 0,
        };
        self.remember(&spec, own_dir);
        let (tx, rx) = mpsc::channel();
        let me = self
            .me
            .get()
            .and_then(Weak::upgrade)
            .expect("spawner is alive");
        let name = child.clone();
        let (parent_name, waited) = (parent.to_string(), req.wait);
        let handle = std::thread::spawn(move || {
            let k = &me.kit;
            let ended = k.launcher.run(&k.rec, &spec, &k.prepared);
            if let Some(mb) = &k.messages {
                mb.end(&name);
            }
            if own_dir && let Some(dir) = &workdir {
                let _ = record_files(&k.rec, &name, dir);
                // Kept until the run ends (a wake continues in it).
                me.folders.lock().unwrap().push(dir.clone());
            }
            let (code, output) = match &ended {
                Ok(e) => (e.code, e.output.clone()),
                Err(e) => (-1, format!("{e:#}")),
            };
            // The parent hears that its child ended (unless it waited for the answer): the
            // exit, the budget, the final answer. Without this a parent sees only "finished"
            // and may wait on a child that can never reply.
            if !waited {
                tell_parent(k, &*me, &parent_name, &name, code, &output, Some(&account));
            }
            me.ended
                .lock()
                .unwrap()
                .push((name, ended.map(|e| e.code).map_err(|e| format!("{e:#}"))));
            let _ = tx.send((code, output));
        });
        self.threads.lock().unwrap().push(handle);
        Ok(Spawned {
            child,
            done: req.wait.then_some(rx),
        })
    }
}

/// Every file an agent left in its own folder, recorded as `output.file` (raw = content).
pub fn record_files(rec: &Recorder, agent: &str, dir: &Path) -> Result<()> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, base, out);
            } else if let Ok(rel) = p.strip_prefix(base) {
                out.push(rel.to_path_buf());
            }
        }
    }
    let mut files = vec![];
    walk(dir, dir, &mut files);
    files.sort();
    for rel in files {
        let content = std::fs::read(dir.join(&rel))?;
        rec.record(
            "launcher",
            Event::OutputFile {
                agent: agent.into(),
                item: String::new(),
                path: rel.display().to_string(),
                bytes: content.len() as u64,
            },
            &content,
            None,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_hands_on_only_what_it_has() {
        let a = Account::new("a01", Some(1_000));
        a.charge(300);
        assert_eq!(a.left(), Some(700));
        assert!(a.give(500).is_ok());
        assert_eq!(a.left(), Some(200));
        assert!(a.give(201).unwrap_err().contains("a01 has"));
        let unlimited = Account::new("a02", None);
        assert!(unlimited.give(1_000_000).is_ok());
        assert_eq!(unlimited.left(), None);
    }
}
