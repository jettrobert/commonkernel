//! What can happen, as one Rust type.
//!
//! Every recorded event is one variant of `Event`. Because views `match` on this enum, the
//! compiler refuses to build a view that forgets a kind. New kinds are added here only when
//! something actually records them.
//!
//! In the database, the variant name is stored in the `kind` column and its fields as JSON in
//! the `payload` column (serde's "adjacently tagged" layout does that split for us).

use serde::{Deserialize, Serialize};

/// Which boundary an event was observed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Os,
    Net,
    Model,
    Loop,
    Env,
    Surface,
}

impl Layer {
    pub fn as_str(self) -> &'static str {
        match self {
            Layer::Os => "os",
            Layer::Net => "net",
            Layer::Model => "model",
            Layer::Loop => "loop",
            Layer::Env => "env",
            Layer::Surface => "surface",
        }
    }
}

/// Every setting a run applied, recorded at its start, so a replay shows that run's settings
/// rather than whatever the code does today. Read-only: nothing here is editable yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunConfig {
    /// Effective runtime spec, when selected. Old logs remain readable without this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_spec: Option<crate::runtime_spec::RuntimeSpec>,
    pub agent: String,
    /// The command run inside the container.
    pub command: Vec<String>,
    pub launch: LaunchConfig,
    pub proxy: ProxySettings,
    pub credential: CredentialSettings,
    /// The hand-written price table runs used before 2026-10-23 (empty since).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prices: Vec<PriceEntry>,
    /// The price data that priced this run (absent before 2026-10-23).
    #[serde(default)]
    pub price_data: Option<PriceData>,
    /// Knowledge documents given to agents (`all` or names), when the run asked for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<String>,
    /// The model agents were told to call (`--model`), if the run set one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Agents had a shell in their containers (`--shell`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shell: bool,
    /// Outside services granted (`--tools`), by their registered names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// Who approves writes to those services (`--approve`: you, auto, swarm:<n>).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve: Option<String>,
    /// A limit on each agent's model calls (`--max-turns`), if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// When the kernel notes the coordinator that nothing is happening (`--idle`), as given:
    /// `<minutes>` or `<minutes>@HH:MM-HH:MM` (local time window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle: Option<String>,
    /// Folders every agent was given to read (`--input-git`), as given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    /// Agents could see each other and send messages (`--messages`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub messages: bool,
    /// The knowledge base used, when it isn't the run's own project's (`--knowledge-from`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge_from: Option<String>,
    /// Agents may propose changes to the project's knowledge documents.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub knowledge_propose: bool,
    /// Proposals were applied at once, without a person approving them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub knowledge_auto_approve: bool,
    /// What the run hands over in the end: a surface's name or a file path in agents'
    /// folders (absent: nothing declared).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable: Option<String>,
    /// The fetch gateway was granted to the run's agents.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fetch: bool,
    /// Spawning, when granted: how many agents may be spawned, and each starting agent's own
    /// budget (picodollars; none: no budget of its own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn: Option<SpawnSettings>,
    /// Surfaces the run declared (shared state its agents can read and write), by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub surfaces: Vec<String>,
    /// Web search through the proxy, when the run allowed it (absent otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<SearchSettings>,
    /// For runs of several agents on a workload (absent otherwise). `agent`, `command` and
    /// `launch` above describe the first agent; the others differ only as listed here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swarm: Option<SwarmSettings>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwarmSettings {
    pub workload: String,
    /// `all`, `partition` or `shuffle`.
    pub split: String,
    /// Seed for `shuffle`.
    pub seed: u64,
    pub agents: Vec<SwarmAgent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwarmAgent {
    pub name: String,
    pub container: String,
    pub proxy_port: u16,
    /// The items this agent was given, in the order it was asked to do them.
    pub items: Vec<String>,
}

/// Which price data a run used: the vendored genai-prices commit and the local rules on top.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceData {
    pub source: String,
    pub commit: String,
    pub commit_time: String,
    pub fetched: String,
    /// One line per local rule: kind, provider, from, source.
    pub local_rules: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchConfig {
    /// Where containers run, e.g. `local-orbstack`.
    pub backend: String,
    pub image: String,
    /// The directory the image is built from.
    pub image_context: String,
    /// The image already existed at run start (otherwise it was built for this run).
    pub image_cached: bool,
    pub container: String,
    pub grants: Vec<Grant>,
    pub mounts: Vec<Mount>,
    /// `--add-host` entries: alias → what Docker maps it to (e.g. `host-gateway`).
    pub hosts: Vec<HostAlias>,
    /// Environment variable names given to the agent (values never recorded).
    pub env_names: Vec<String>,
    /// The `strace -e trace=` list.
    pub traced_syscalls: Vec<String>,
    /// Notable syscalls *not* traced, and what that leaves out of the recording.
    pub not_traced: Vec<NotTraced>,
    /// strace `-s`: longest string shown in a syscall line.
    pub strace_string_limit: u32,
    /// The full `docker run` argv.
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotTraced {
    pub syscalls: String,
    pub effect: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxySettings {
    /// Where the proxy listens on this Mac.
    pub listen: String,
    /// The base URL agents are given (`ANTHROPIC_BASE_URL`).
    pub agent_url: String,
    pub upstream: String,
    /// Other providers, by model prefix (`--provider`): a model whose id starts with `prefix`
    /// goes to that upstream with its own key (absent before 2026-10-26).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderSetting>,
    /// Picodollars.
    pub spend_cap_pusd: i64,
    /// Spent earlier the same UTC day, counted from the log at run start.
    pub spent_before_pusd: i64,
}

/// One `--provider`: models with this prefix go to this upstream (the key is never recorded).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderSetting {
    pub prefix: String,
    pub upstream: String,
}

/// One knowledge document as given: name (Cortex slug), kind, version (Cortex's version number;
/// runs before Cortex: a content hash), size (0 when not known).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KnowledgeRef {
    pub name: String,
    pub kind: String,
    pub version: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpawnSettings {
    pub max: usize,
    pub budget_pusd: Option<i64>,
}

/// Web search as the run allowed it: agents call `agent_url`; the proxy adds the key and
/// forwards to `upstream`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchSettings {
    pub agent_url: String,
    pub upstream: String,
    pub credential: CredentialSettings,
    /// One cache shared by the run's agents: a repeated query isn't fetched again.
    #[serde(default)]
    pub shared_cache: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CredentialSettings {
    /// As given, e.g. `DEEPSEEK_API_KEY` or `op://…`.
    pub reference: String,
    /// The sources it went through, e.g. `env-file`, `1password`.
    pub sources: Vec<String>,
    /// `proxy-injected` or `agent-held`.
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceEntry {
    pub model: String,
    /// US dollars per million tokens.
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
    pub context_window: u64,
    /// Checked against the provider's own price page.
    pub verified: bool,
}

/// One certificate's subject and issuer, as the server presented it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CertName {
    pub subject: String,
    pub issuer: String,
}

/// A capability or security option granted to a container, and the reason it was needed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mount {
    pub source: String,
    pub target: String,
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostAlias {
    pub alias: String,
    /// What the alias resolved to inside the container (`/etc/hosts`), if found.
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload")]
pub enum Event {
    /// A credential was looked up. Records where from and for whom — never the value.
    #[serde(rename = "credential")]
    Credential {
        /// e.g. "env-file", "1password"
        source: String,
        /// e.g. ".env:DEEPSEEK_API_KEY" or "op://vault/item/field"
        reference: String,
        /// the actor that will use it
        for_actor: String,
        /// "agent-held" (put in the agent's environment) or "proxy-injected"
        mode: String,
    },

    /// What one reply cost and exactly how that was computed (see `pricing::Quote`). Recorded
    /// by the proxy when the reply's final usage arrives.
    #[serde(rename = "cost")]
    Cost(Box<crate::pricing::Quote>),

    /// A file an agent ended with in its private work copy (raw = its exact content).
    #[serde(rename = "output.file")]
    OutputFile {
        agent: String,
        /// The workload item this file is.
        #[serde(default)]
        item: String,
        path: String,
        bytes: u64,
    },

    /// One item of the workload, checked in one agent's copy.
    #[serde(rename = "check.item")]
    CheckItem {
        agent: String,
        item: String,
        tests_passed: u32,
        tests_total: u32,
    },

    /// The workload's result for the whole run: an item counts as done if any copy that was
    /// asked to do it passes all its tests.
    #[serde(rename = "check.summary")]
    CheckSummary {
        workload: String,
        split: String,
        items: u32,
        done: u32,
        /// Items not done by anyone.
        missing: Vec<String>,
    },

    /// A workload's `prepare` program made the run's items (its fetches are recorded as
    /// `fetch.*`, the files it wrote as `input.file`).
    #[serde(rename = "workload.prepared")]
    WorkloadPrepared {
        workload: String,
        items: Vec<String>,
    },

    /// A file an agent was given for an item at the start (raw = its exact content). With
    /// `output.file`, what an evaluator gets to look at later.
    #[serde(rename = "input.file")]
    InputFile {
        item: String,
        path: String,
        bytes: u64,
    },

    /// A folder every agent was given to read (`--input-git`): a snapshot of a repo's tracked
    /// files, at `/work/<name>/` in each agent's folder. raw = the files, one per line.
    #[serde(rename = "input.snapshot")]
    InputSnapshot {
        name: String,
        source: String,
        commit: String,
        /// The working tree had uncommitted changes (included as they stood).
        dirty: bool,
        files: u32,
        bytes: u64,
    },

    /// One of a workload's own programs ran (`prepare`, `check`, `evaluate`). raw = what it
    /// printed (stdout, then stderr).
    #[serde(rename = "program.run")]
    ProgramRun {
        role: String,
        command: Vec<String>,
        code: i32,
    },

    /// Something asked the kernel's fetch gateway for a URL (raw = the URL).
    #[serde(rename = "fetch.request")]
    FetchRequest { url: String },

    /// What the fetch gateway got back (raw = the body exactly as received).
    #[serde(rename = "fetch.result")]
    FetchResult { status: u16, bytes: u64 },

    /// One result an evaluator reported: about the run, an agent, or an agent's item. `value`
    /// is whatever the evaluator said: a number, a verdict, text. raw = its line as printed.
    /// Several results of the same name and subject: the latest counts.
    #[serde(rename = "eval.result")]
    EvalResult {
        /// The evaluator: a workload program (`evaluate`), an agent's name, or `human`.
        evaluator: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<String>,
        name: String,
        value: serde_json::Value,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        evidence: String,
    },

    /// An evaluator asked to be run again at a time (UTC, `2026-10-26T23:00:00Z`).
    #[serde(rename = "eval.schedule")]
    EvalSchedule {
        evaluator: String,
        at: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        note: String,
    },

    /// An evaluator said it has nothing more to evaluate for this run.
    #[serde(rename = "eval.done")]
    EvalDone { evaluator: String },

    /// An agent asked to start another (see `spawn`). `child` is empty when refused, and
    /// `refused` says why. raw = the task.
    #[serde(rename = "agent.spawn")]
    AgentSpawn {
        parent: String,
        child: String,
        task: String,
        /// Budget handed to the child (picodollars), if any.
        budget_pusd: Option<i64>,
        /// The child works in its parent's folder (otherwise an empty one of its own).
        shared_workdir: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
        /// The outside services the parent handed the child (a subset of its own).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tools: Vec<String>,
        /// The knowledge document the parent wrote for this child only (its Cortex slug).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        knowledge: Option<String>,
    },

    /// The proxy checked an agent's own budget before a model call (agents with a budget only).
    #[serde(rename = "budget.check")]
    BudgetCheck {
        agent: String,
        spent_pusd: i64,
        given_pusd: i64,
        limit_pusd: i64,
        allowed: bool,
    },

    /// What the agent printed on stdout besides its loop events, recorded once when it ended
    /// (raw = the text): its own output, e.g. the reference agent's final answer.
    #[serde(rename = "agent.output")]
    AgentOutput { agent: String, bytes: u64 },

    /// A line the agent wrote to stderr: its own error messages.
    #[serde(rename = "agent.stderr")]
    AgentStderr { agent: String, line: String },

    /// An agent asked the proxy to search the web. raw = its request as received.
    #[serde(rename = "search.request")]
    SearchRequest {
        query: String,
        url: String,
        bytes: u64,
    },

    /// What the search provider answered, read from its response (raw = the result URLs).
    #[serde(rename = "search.result")]
    SearchResult {
        status: u16,
        results: u32,
        /// The provider's own count of what the call used (Tavily credits), when it says.
        credits: Option<f64>,
        /// Answered from the run's shared search cache: the `search.result` event that first
        /// fetched it (credits 0). Absent for searches that went to the provider.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cached_from: Option<i64>,
    },

    /// One operation on a surface (see `surface`), by the agent that made it. raw = the
    /// request and the reply, as JSON.
    #[serde(rename = "surface.op")]
    SurfaceOp {
        surface: String,
        op: String,
        key: String,
        ok: bool,
        note: String,
        /// `run`, `swarm` or `project` (absent in logs from before scopes: `run`).
        #[serde(default = "run_scope", skip_serializing_if = "is_run_scope")]
        scope: String,
    },

    /// A swarm- or project-scoped surface was rebuilt at the start of a run from earlier runs'
    /// recorded operations (raw = who did each, in order).
    #[serde(rename = "surface.loaded")]
    SurfaceLoaded {
        surface: String,
        scope: String,
        ops: u32,
        runs: u32,
    },

    /// Which project and swarm this run belongs to. Recorded when a saved swarm is run, or
    /// when a run is imported from another log and filed. The latest one counts.
    #[serde(rename = "run.filed")]
    RunFiled { project: String, swarm: String },

    /// Knowledge given to an agent (`--knowledge`): which documents, at which version. Recorded
    /// by the agent each time what it's given changes (with `--knowledge turn`, it asks before
    /// every model call). raw = the exact text added to its system prompt. Runs before
    /// 2026-10-24 recorded one, by the kernel, for every agent.
    #[serde(rename = "knowledge.given")]
    KnowledgeGiven {
        project: String,
        docs: Vec<KnowledgeRef>,
        bytes: u64,
    },

    /// An agent proposed a change to a knowledge document (raw = the proposed text). Nothing
    /// changes until a `knowledge.decision` approves it.
    #[serde(rename = "knowledge.proposal")]
    KnowledgeProposal {
        project: String,
        doc: String,
        /// `append` or `edit` (runs before 2026-10-24: `append` or `replace`).
        change: String,
        reason: String,
        /// Cortex's id for the change (what a review decides on).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        correction: Option<String>,
    },

    /// A proposal was approved (the document now has `version`) or rejected, and why.
    #[serde(rename = "knowledge.decision")]
    KnowledgeDecision {
        /// The `knowledge.proposal` event's id.
        proposal: i64,
        approved: bool,
        by: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },

    /// An agent sent a message (`--messages`): to one agent, or to all (`to: "all"`, the agents
    /// it reached in `recipients`). raw = the text. It reaches each recipient after the
    /// recipient's current tool calls finish (`message.delivered`).
    #[serde(rename = "message.sent")]
    MessageSent {
        to: String,
        recipients: Vec<String>,
        /// The `message.sent` this answers, if it's a reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<i64>,
    },

    /// A message was put into an agent's conversation (recorded by the recipient; `message` is
    /// the `message.sent` event's id), before the recipient's next model call.
    #[serde(rename = "message.delivered")]
    MessageDelivered { message: i64, from: String },

    /// An agent's conversation as it ended (self-reported by `ck-agent`, raw = its messages as
    /// JSON): what a wake continues from.
    #[serde(rename = "agent.conversation")]
    AgentConversation { turns: u32 },

    /// A finished agent was started again to read a message sent to it (`by` sent it), from its
    /// last recorded `agent.conversation`. raw = the message.
    #[serde(rename = "agent.wake")]
    AgentWake { by: String, message: i64 },

    /// An agent fetched a service's tool catalog (`--tools`). raw = the catalog as JSON.
    #[serde(rename = "service.list")]
    ServiceList { service: String, tools: u32 },

    /// An agent called a tool on an outside service (raw = the arguments). A write is `held`
    /// until an `action.decision` on this event's id; a read, or an auto-approved write, ran at
    /// once (`service.result` follows).
    #[serde(rename = "service.call")]
    ServiceCall {
        service: String,
        tool: String,
        held: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approved_by: Option<String>,
    },

    /// What the service answered (raw = its reply). `action` is the `service.call` it settles
    /// when that call was held.
    #[serde(rename = "service.result")]
    ServiceResult {
        service: String,
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<i64>,
        ok: bool,
    },

    /// Another agent's view of a held write (raw = its reason).
    #[serde(rename = "action.review")]
    ActionReview { action: i64, endorse: bool },

    /// A write or question left waiting by an earlier run of the same swarm, taken over by
    /// this run (raw = the original call as recorded): decisions on it reach this run's
    /// coordinator, and an approved write runs here. `action` is the original call's id.
    #[serde(rename = "action.carried")]
    ActionCarried {
        action: i64,
        from_run: String,
        agent: String,
        service: String,
        tool: String,
    },

    /// A held write that isn't the person's to decide yet: its agent must re-check it and
    /// confirm or withdraw it first. Recorded when an agent stages a write while a question
    /// or access request of its own is open (`why` = "behind your open request N"), and when
    /// a write is carried over from an earlier run. Robert, 2026-10-27, on three carried
    /// comments that named a blocker he was granting access for at that moment: "It's not a
    /// blocker if it's being actively fixed… You should only be able to do one or the other."
    #[serde(rename = "action.recheck")]
    ActionRecheck { action: i64, why: String },

    /// The agent re-checked a held-back write and stands by it: now it waits for the person.
    #[serde(rename = "action.confirmed")]
    ActionConfirmed { action: i64 },

    /// The agent changed a waiting question or write of its own in place, usually after the
    /// person asked about it on its page (raw = the new recorded form, same shape as the
    /// original `service.call`'s): the id, the thread and the decision stay one. Robert,
    /// 2026-10-27: the options "should be editable by the agent".
    #[serde(rename = "action.updated")]
    ActionUpdated { action: i64 },

    /// The person asks the run to grant a registered connection to its agents (`commonkernel
    /// tools grant`, or an access request approved with the connection's name): `to` is `all`
    /// or an agent (and its sub-agents). The run applies it (`service.granted`).
    #[serde(rename = "service.grant")]
    ServiceGrant { service: String, to: String },

    /// The run granted a connection while running (`Gateway::grant`): the key resolved, the
    /// service added, the agents told. `ok: false` says why not (raw).
    #[serde(rename = "service.granted")]
    ServiceGranted {
        service: String,
        to: String,
        by: String,
        ok: bool,
    },

    /// A held write was approved (it then ran) or rejected, by `you`, `swarm` or `auto`.
    #[serde(rename = "action.decision")]
    ActionDecision {
        action: i64,
        approved: bool,
        by: String,
        reason: String,
    },

    /// An agent looked at what another agent is doing (`--messages`). raw = what it was shown.
    #[serde(rename = "agent.peek")]
    AgentPeek { target: String },

    /// The run is over: every agent, spawned ones included, has ended.
    #[serde(rename = "run.end")]
    RunEnd { agents: u32 },

    /// Someone stopped agents (the kill switch): `agents` are the ones stopped (an agent and
    /// its sub-agents, or the whole run).
    #[serde(rename = "agent.kill")]
    AgentKill { by: String, agents: Vec<String> },

    /// The person closed the run: nothing new starts; the coordinator is told to finish what
    /// the design calls for at the end, then end. Unlike a kill, agents keep running until
    /// they finish on their own. raw = the note, if any.
    #[serde(rename = "run.close")]
    RunClose { by: String, note: String },

    /// Every setting this run applied (see `RunConfig`).
    #[serde(rename = "run.config")]
    RunConfig(Box<RunConfig>),

    /// The proxy put a credential into an outgoing request (proxy-injected mode). `caused_by`
    /// is the credential's resolution, so every use of a credential can be listed.
    #[serde(rename = "credential.use")]
    CredentialUse {
        for_actor: String,
        /// Where it went, e.g. the `x-api-key` header.
        header: String,
    },

    /// A process started (execve). `ppid` is the process that started it, when known (absent
    /// in logs recorded before it was tracked).
    #[serde(rename = "exec")]
    Exec {
        pid: u32,
        argv: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ppid: Option<u32>,
    },

    /// A file was opened (openat). `flags` as strace prints them, e.g. `O_WRONLY|O_CREAT`.
    #[serde(rename = "openat")]
    Openat {
        pid: u32,
        path: String,
        flags: String,
        fd: i64,
    },

    /// Bytes read from a file descriptor.
    #[serde(rename = "read")]
    Read { pid: u32, fd: i64, bytes: i64 },

    /// Bytes written to a file descriptor.
    #[serde(rename = "write")]
    Write { pid: u32, fd: i64, bytes: i64 },

    /// A file descriptor was closed.
    #[serde(rename = "close")]
    Close { pid: u32, fd: i64 },

    /// Any other syscall strace reported. Kept whole so nothing it saw is dropped.
    #[serde(rename = "syscall")]
    Syscall {
        pid: u32,
        name: String,
        args: String,
        ret: String,
    },

    /// The launcher ran `docker run` (or a later backend's equivalent) for an agent.
    #[serde(rename = "container.run")]
    ContainerRun {
        agent: String,
        /// Where containers run, e.g. `local-orbstack`. A cloud runner is another value.
        backend: String,
        container: String,
        /// The full command, with env var names but never values.
        argv: Vec<String>,
    },

    /// The container is running, as the backend reports it (`docker inspect`). Timed at the
    /// backend's `StartedAt`. Fields other than the first three are absent in logs recorded
    /// before 2026-10-23, when this event was written at `docker run` time with less detail.
    #[serde(rename = "container.start")]
    ContainerStart {
        agent: String,
        image: String,
        container: String,
        #[serde(default)]
        backend: String,
        /// Full container ID.
        #[serde(default)]
        id: String,
        /// Image content digest (`sha256:…`).
        #[serde(default)]
        image_id: String,
        /// The image was already present (not built for this run).
        #[serde(default)]
        cached: Option<bool>,
        /// The container's first process, which Docker runs as pid 1.
        #[serde(default)]
        init_argv: Vec<String>,
        /// Capabilities and security options granted beyond Docker's defaults, with why.
        #[serde(default)]
        grants: Vec<Grant>,
        #[serde(default)]
        mounts: Vec<Mount>,
        /// Extra host names and the address each resolved to inside the container.
        #[serde(default)]
        hosts: Vec<HostAlias>,
        /// Environment variable names only; values are never recorded.
        #[serde(default)]
        env_names: Vec<String>,
        /// Docker removes the container on exit by itself (`--rm`).
        #[serde(default)]
        auto_remove: Option<bool>,
    },

    /// The container stopped. Timed at the backend's `FinishedAt`.
    #[serde(rename = "container.exit")]
    ContainerExit {
        agent: String,
        container: String,
        code: i64,
    },

    /// The container was deleted.
    #[serde(rename = "container.removed")]
    ContainerRemoved { agent: String, container: String },

    /// The launcher made sure an image exists (found or built).
    #[serde(rename = "image.ready")]
    ImageReady { image: String, built: bool },

    /// The proxy started listening, for one agent or for everyone.
    #[serde(rename = "listen")]
    Listen {
        addr: String,
        for_actor: Option<String>,
    },

    /// The proxy accepted a TCP connection from an agent.
    #[serde(rename = "accept")]
    Accept { peer: String },

    /// The proxy checked the spend cap before forwarding a request.
    #[serde(rename = "spend.check")]
    SpendCheck {
        /// Display only; decisions use the picodollar fields.
        spent_usd: f64,
        cap_usd: f64,
        allowed: bool,
        /// Exact amounts (absent before 2026-10-23).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spent_pusd: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cap_pusd: Option<i64>,
    },

    /// The agent says it is calling a tool. Self-reported (agent stdout), not observed.
    #[serde(rename = "tool.call")]
    ToolCall {
        id: String,
        name: String,
        input: serde_json::Value,
    },

    /// The agent says a tool finished. Self-reported.
    #[serde(rename = "tool.result")]
    ToolResult {
        id: String,
        is_error: bool,
        output: String,
    },

    /// A TCP connection was opened.
    #[serde(rename = "connect")]
    Connect { addr: String, port: u16 },

    /// A name was resolved to addresses.
    #[serde(rename = "dns")]
    Dns { name: String, addrs: Vec<String> },

    /// A TLS handshake completed.
    #[serde(rename = "tls")]
    Tls {
        version: String,
        cipher: String,
        cert_cn: String,
        issuer: String,
        /// Every certificate the server sent, leaf first. Absent before 2026-10-23, when only
        /// the leaf was kept.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chain: Vec<CertName>,
    },

    /// An HTTP request was sent. `bytes` is the body length.
    #[serde(rename = "http.request")]
    HttpRequest {
        method: String,
        url: String,
        bytes: u64,
    },

    /// HTTP response headers arrived.
    #[serde(rename = "http.response")]
    HttpResponse { status: u16 },

    /// One server-sent-event frame of a streamed response.
    #[serde(rename = "sse.chunk")]
    SseChunk { event: String, bytes: u64 },

    /// A process ended.
    #[serde(rename = "exit")]
    Exit { pid: u32, code: i32 },

    /// A row whose kind/payload this build can't decode (e.g. written by a newer version).
    /// Kept rather than dropped so the log is never silently filtered.
    #[serde(skip)]
    Undecoded {
        kind: String,
        payload: String,
        error: String,
    },
}

fn run_scope() -> String {
    "run".into()
}

fn is_run_scope(s: &String) -> bool {
    s == "run"
}

impl Event {
    pub fn layer(&self) -> Layer {
        match self {
            Event::Credential { .. }
            | Event::CredentialUse { .. }
            | Event::RunConfig(_)
            | Event::RunEnd { .. }
            | Event::AgentKill { .. }
            | Event::RunClose { .. }
            | Event::KnowledgeGiven { .. }
            | Event::KnowledgeDecision { .. }
            | Event::InputSnapshot { .. }
            | Event::RunFiled { .. }
            | Event::WorkloadPrepared { .. } => Layer::Env,
            Event::Exec { .. }
            | Event::Openat { .. }
            | Event::Read { .. }
            | Event::Write { .. }
            | Event::Close { .. }
            | Event::Syscall { .. }
            | Event::Exit { .. }
            | Event::ContainerRun { .. }
            | Event::ContainerStart { .. }
            | Event::ContainerExit { .. }
            | Event::ContainerRemoved { .. }
            | Event::OutputFile { .. }
            | Event::InputFile { .. }
            | Event::ProgramRun { .. }
            | Event::AgentStderr { .. }
            | Event::AgentOutput { .. }
            | Event::AgentConversation { .. }
            | Event::ImageReady { .. } => Layer::Os,
            Event::Connect { .. }
            | Event::Dns { .. }
            | Event::Tls { .. }
            | Event::Listen { .. }
            | Event::Accept { .. }
            | Event::SearchRequest { .. }
            | Event::SearchResult { .. }
            | Event::AgentSpawn { .. }
            | Event::AgentWake { .. }
            | Event::ServiceList { .. }
            | Event::ServiceCall { .. }
            | Event::ServiceResult { .. }
            | Event::FetchRequest { .. }
            | Event::FetchResult { .. } => Layer::Net,
            Event::HttpRequest { .. }
            | Event::HttpResponse { .. }
            | Event::SseChunk { .. }
            | Event::SpendCheck { .. }
            | Event::BudgetCheck { .. }
            | Event::Cost(_) => Layer::Model,
            Event::ToolCall { .. }
            | Event::ToolResult { .. }
            | Event::CheckItem { .. }
            | Event::CheckSummary { .. }
            | Event::EvalResult { .. }
            | Event::EvalSchedule { .. }
            | Event::EvalDone { .. } => Layer::Loop,
            Event::SurfaceOp { .. }
            | Event::SurfaceLoaded { .. }
            | Event::KnowledgeProposal { .. }
            | Event::MessageSent { .. }
            | Event::ActionReview { .. }
            | Event::ActionCarried { .. }
            | Event::ActionRecheck { .. }
            | Event::ActionConfirmed { .. }
            | Event::ActionUpdated { .. }
            | Event::ServiceGrant { .. }
            | Event::ServiceGranted { .. }
            | Event::ActionDecision { .. }
            | Event::MessageDelivered { .. }
            | Event::AgentPeek { .. } => Layer::Surface,
            // Unknown kinds have no known layer; `os` is only a placeholder, the stored
            // column is what the reader shows.
            Event::Undecoded { .. } => Layer::Os,
        }
    }

    /// The kind name as stored in the `kind` column, e.g. `http.request`.
    pub fn kind(&self) -> String {
        self.to_columns().0
    }

    /// The process id an OS event is about, when it has one.
    pub fn pid(&self) -> Option<u32> {
        match self {
            Event::Exec { pid, .. }
            | Event::Openat { pid, .. }
            | Event::Read { pid, .. }
            | Event::Write { pid, .. }
            | Event::Close { pid, .. }
            | Event::Syscall { pid, .. }
            | Event::Exit { pid, .. } => Some(*pid),
            _ => None,
        }
    }

    /// The agent an infrastructure event was done for, when the event names one.
    pub fn on_behalf_of(&self) -> Option<&str> {
        match self {
            Event::Credential { for_actor, .. } | Event::CredentialUse { for_actor, .. } => {
                Some(for_actor)
            }
            Event::ContainerRun { agent, .. }
            | Event::ContainerStart { agent, .. }
            | Event::ContainerExit { agent, .. }
            | Event::ContainerRemoved { agent, .. }
            | Event::OutputFile { agent, .. }
            | Event::CheckItem { agent, .. }
            | Event::AgentStderr { agent, .. }
            | Event::AgentOutput { agent, .. } => Some(agent),
            Event::EvalResult {
                agent: Some(agent), ..
            } => Some(agent),
            Event::Listen { for_actor, .. } => for_actor.as_deref(),
            _ => None,
        }
    }

    /// Events that serve the whole run, never one agent, even when an agent's request
    /// triggered them (the spend check is run-wide).
    pub fn is_shared(&self) -> bool {
        matches!(
            self,
            Event::SpendCheck { .. }
                | Event::ImageReady { .. }
                | Event::RunConfig(_)
                | Event::CheckSummary { .. }
                | Event::RunFiled { .. }
                | Event::RunEnd { .. }
                | Event::AgentKill { .. }
                | Event::KnowledgeGiven { .. }
                | Event::KnowledgeDecision { .. }
                | Event::SurfaceLoaded { .. }
                | Event::WorkloadPrepared { .. }
                | Event::InputFile { .. }
                | Event::ProgramRun { .. }
                | Event::EvalSchedule { .. }
                | Event::EvalDone { .. }
        )
    }

    /// Split into the `kind` and `payload` columns.
    pub fn to_columns(&self) -> (String, String) {
        if let Event::Undecoded { kind, payload, .. } = self {
            return (kind.clone(), payload.clone());
        }
        let v = serde_json::to_value(self).expect("Event always serializes");
        let kind = v["kind"].as_str().unwrap_or_default().to_string();
        (kind, v["payload"].to_string())
    }

    /// Rebuild from the `kind` and `payload` columns. Never fails: unknown rows become
    /// `Undecoded`.
    pub fn from_columns(kind: &str, payload: &str) -> Event {
        let parsed = serde_json::from_str::<serde_json::Value>(payload)
            .map_err(|e| e.to_string())
            .and_then(|p| {
                serde_json::from_value(serde_json::json!({ "kind": kind, "payload": p }))
                    .map_err(|e| e.to_string())
            });
        parsed.unwrap_or_else(|error| Event::Undecoded {
            kind: kind.to_string(),
            payload: payload.to_string(),
            error,
        })
    }

    /// One line describing the event, built only from its recorded fields.
    pub fn summary(&self) -> String {
        match self {
            Event::Credential {
                source,
                reference,
                for_actor,
                mode,
            } => {
                format!("{reference} via {source} for {for_actor} ({mode})")
            }
            Event::CredentialUse { for_actor, header } => format!("{header} for {for_actor}"),
            Event::OutputFile {
                agent, path, bytes, ..
            } => format!("{agent} {path} {bytes}B"),
            Event::CheckItem {
                agent,
                item,
                tests_passed,
                tests_total,
            } => format!("{agent} {item} {tests_passed}/{tests_total}"),
            Event::CheckSummary {
                workload,
                split,
                items,
                done,
                missing,
            } => format!(
                "{workload} · split {split} · {done}/{items} done{}",
                if missing.is_empty() {
                    String::new()
                } else {
                    format!(" · missing {}", missing.join(", "))
                }
            ),
            Event::RunFiled { project, swarm } => format!("{project} › {swarm}"),
            Event::RunEnd { agents } => format!("run over · {agents} agents"),
            Event::KnowledgeGiven {
                project,
                docs,
                bytes,
            } => format!(
                "{project}: {} ({bytes} B)",
                docs.iter()
                    .map(|d| format!("{}@{}", d.name, d.version))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Event::KnowledgeProposal {
                doc,
                change,
                reason,
                ..
            } => format!("propose {change} to {doc}: {reason}"),
            Event::MessageSent { to, reply_to, .. } => match reply_to {
                Some(m) => format!("reply to message {m} → {to}"),
                None => format!("message → {to}"),
            },
            Event::MessageDelivered { message, from } => {
                format!("message {message} from {from} delivered")
            }
            Event::AgentPeek { target } => format!("peeked at {target}"),
            Event::AgentConversation { turns } => format!("conversation kept ({turns} messages)"),
            Event::ServiceList { service, tools } => format!("{service}: {tools} tools"),
            Event::ServiceCall {
                service,
                tool,
                held,
                approved_by,
            } => format!(
                "{service} {tool}{}",
                match (held, approved_by) {
                    (true, _) => " (held for approval)",
                    (false, Some(_)) => " (write, auto-approved)",
                    (false, None) => "",
                }
            ),
            Event::ServiceResult {
                service, tool, ok, ..
            } => format!("{service} {tool}: {}", if *ok { "ok" } else { "failed" }),
            Event::ActionCarried {
                action,
                from_run,
                agent,
                service,
                tool,
            } => format!(
                "action {action} by {agent} ({service} {tool}) carried over from {from_run}"
            ),
            Event::ActionRecheck { action, why } => {
                format!("action {action} held back for its agent's re-check: {why}")
            }
            Event::ActionConfirmed { action } => {
                format!("action {action} confirmed by its agent; now waits for the person")
            }
            Event::ActionUpdated { action } => format!("action {action} updated by its agent"),
            Event::ServiceGrant { service, to } => format!("grant {service} to {to}"),
            Event::ServiceGranted {
                service,
                to,
                by,
                ok,
            } => format!(
                "{service} {} to {to} by {by}",
                if *ok { "granted" } else { "NOT granted" }
            ),
            Event::ActionReview { action, endorse } => format!(
                "{} action {action}",
                if *endorse { "endorses" } else { "objects to" }
            ),
            Event::ActionDecision {
                action,
                approved,
                by,
                reason,
            } => format!(
                "action {action} {} by {by}{}",
                if *approved { "approved" } else { "rejected" },
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(": {reason}")
                }
            ),
            Event::AgentWake { by, message } => format!("woken by {by} (message {message})"),
            Event::InputSnapshot {
                name,
                commit,
                dirty,
                files,
                bytes,
                ..
            } => format!(
                "{name}: {files} files, {bytes} B at {}{}",
                &commit[..commit.len().min(7)],
                if *dirty {
                    " (with uncommitted changes)"
                } else {
                    ""
                }
            ),
            Event::KnowledgeDecision {
                proposal,
                approved,
                by,
                reason,
                version,
            } => format!(
                "proposal {proposal} {} by {by}{}{}",
                if *approved { "approved" } else { "rejected" },
                version
                    .as_deref()
                    .map_or(String::new(), |v| format!(" → {v}")),
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(": {reason}")
                }
            ),
            Event::AgentKill { by, agents } => format!("{by} stopped {}", agents.join(", ")),
            Event::RunClose { by, note } => format!(
                "{by} closed the run{}",
                if note.is_empty() {
                    String::new()
                } else {
                    format!(": {note}")
                }
            ),
            Event::WorkloadPrepared { workload, items } => {
                format!("{workload} · {} items", items.len())
            }
            Event::InputFile { path, bytes, .. } => format!("{path} {bytes}B"),
            Event::ProgramRun {
                role,
                command,
                code,
            } => format!("{role}: {} → exit {code}", command.join(" ")),
            Event::FetchRequest { url } => url.clone(),
            Event::FetchResult { status, bytes } => format!("{status} · {bytes} B"),
            Event::EvalResult {
                evaluator,
                agent,
                item,
                name,
                value,
                ..
            } => {
                let subject = match (agent, item) {
                    (Some(a), Some(i)) => format!("{a} {i}"),
                    (Some(a), None) => a.clone(),
                    (None, Some(i)) => i.clone(),
                    (None, None) => "run".into(),
                };
                let v = match value {
                    serde_json::Value::String(t) => t.clone(),
                    other => other.to_string(),
                };
                format!("{subject} · {name} = {v} ({evaluator})")
            }
            Event::EvalSchedule {
                evaluator,
                at,
                note,
            } => {
                format!(
                    "{evaluator} again at {at}{}",
                    if note.is_empty() {
                        String::new()
                    } else {
                        format!(" · {note}")
                    }
                )
            }
            Event::EvalDone { evaluator } => format!("{evaluator} done"),
            Event::AgentStderr { agent, line } => format!("{agent}: {line}"),
            Event::AgentOutput { agent, bytes } => format!("{agent} said {bytes} B"),
            Event::AgentSpawn {
                parent,
                child,
                budget_pusd,
                shared_workdir,
                refused,
                ..
            } => match refused {
                Some(why) => format!("{parent} asked to spawn: refused, {why}"),
                None => format!(
                    "{parent} → {child}{}{}",
                    budget_pusd.map_or(String::new(), |b| format!(
                        " · budget {}",
                        crate::pricing::usd_exact(b as i128)
                    )),
                    if *shared_workdir {
                        " · shares its folder"
                    } else {
                        ""
                    }
                ),
            },
            Event::BudgetCheck {
                agent,
                spent_pusd,
                given_pusd,
                limit_pusd,
                allowed,
            } => format!(
                "{agent}: spent {} + gave {} of {} · {}",
                crate::pricing::usd_exact(*spent_pusd as i128),
                crate::pricing::usd_exact(*given_pusd as i128),
                crate::pricing::usd_exact(*limit_pusd as i128),
                if *allowed { "allowed" } else { "blocked" }
            ),
            Event::SearchRequest { query, .. } => format!("{query:?}"),
            Event::SearchResult {
                status,
                results,
                credits,
                cached_from,
            } => match (cached_from, credits) {
                (Some(from), _) => {
                    format!("{status} · {results} results · from cache (event {from})")
                }
                (None, Some(c)) => format!("{status} · {results} results · {c} credits"),
                (None, None) => format!("{status} · {results} results"),
            },
            Event::SurfaceLoaded {
                surface,
                scope,
                ops,
                runs,
            } => format!("{surface}@{scope} rebuilt from {ops} operations in {runs} earlier runs"),
            Event::SurfaceOp {
                surface,
                op,
                ok,
                note,
                ..
            } => format!(
                "{surface} · {op} · {}{note}",
                if *ok { "" } else { "failed: " }
            ),
            Event::RunConfig(c) => format!(
                "{} · {} · {} · cap {}",
                c.launch.image,
                c.launch.backend,
                c.credential.mode,
                crate::pricing::usd_exact(c.proxy.spend_cap_pusd as i128)
            ),
            Event::Exec { pid, argv, ppid } => match ppid {
                Some(pp) => format!("pid {pid} ← {pp}  {}", argv.join(" ")),
                None => format!("pid {pid}  {}", argv.join(" ")),
            },
            Event::Openat {
                pid,
                path,
                flags,
                fd,
            } => format!("pid {pid}  {path} ({flags}) = {fd}"),
            Event::Read { pid, fd, bytes } => format!("pid {pid}  fd {fd}, {bytes} bytes"),
            Event::Write { pid, fd, bytes } => format!("pid {pid}  fd {fd}, {bytes} bytes"),
            Event::Close { pid, fd } => format!("pid {pid}  fd {fd}"),
            Event::Syscall {
                pid,
                name,
                args,
                ret,
            } => format!("pid {pid}  {name}({args}) = {ret}"),
            Event::ContainerRun {
                container, backend, ..
            } => format!("{container} on {backend}"),
            Event::ContainerStart {
                agent,
                image,
                container,
                ..
            } => format!("{agent} in {image} ({container})"),
            Event::ContainerExit {
                container, code, ..
            } => format!("{container} code {code}"),
            Event::ContainerRemoved { container, .. } => container.clone(),
            Event::ImageReady { image, built } => {
                format!("{image} {}", if *built { "built" } else { "found" })
            }
            Event::Listen { addr, for_actor } => match for_actor {
                Some(a) => format!("{addr} for {a}"),
                None => addr.clone(),
            },
            Event::Accept { peer } => format!("from {peer}"),
            Event::SpendCheck {
                spent_usd,
                cap_usd,
                allowed,
                spent_pusd,
                cap_pusd,
            } => {
                let verdict = if *allowed { "allowed" } else { "blocked" };
                match (spent_pusd, cap_pusd) {
                    (Some(s), Some(c)) => format!(
                        "{} of {} · {verdict}",
                        crate::pricing::usd_exact(*s as i128),
                        crate::pricing::usd_exact(*c as i128)
                    ),
                    _ => format!("${spent_usd:.4} of ${cap_usd:.2} · {verdict}"),
                }
            }
            Event::Cost(q) => match q.total() {
                Some(t) => format!(
                    "{} · {} · {}",
                    crate::pricing::usd_exact(t),
                    q.priced_model.as_deref().unwrap_or("?"),
                    q.entry.as_deref().unwrap_or("")
                ),
                None => format!("no price · {}", q.notes.join("; ")),
            },
            Event::ToolCall { name, input, .. } => format!("{name} {input}"),
            Event::ToolResult {
                is_error, output, ..
            } => format!("{}{output:?}", if *is_error { "error " } else { "" }),
            Event::Connect { addr, port } => format!("{addr}:{port}"),
            Event::Dns { name, addrs } => format!("{name} → {}", addrs.join(", ")),
            Event::Tls {
                version,
                cipher,
                cert_cn,
                ..
            } => format!("{version} {cipher} CN={cert_cn}"),
            Event::HttpRequest { method, url, bytes } => format!("{method} {url} {bytes}B"),
            Event::HttpResponse { status } => format!("{status}"),
            Event::SseChunk { event, .. } => event.clone(),
            Event::Exit { pid, code } => format!("pid {pid}  code {code}"),
            Event::Undecoded { error, .. } => format!("undecoded: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_round_trip() {
        let e = Event::Dns {
            name: "api.deepseek.com".into(),
            addrs: vec!["3.165.1.2".into()],
        };
        let (kind, payload) = e.to_columns();
        assert_eq!(kind, "dns");
        // Fields keep their definition order (serde_json `preserve_order`).
        assert_eq!(
            payload,
            r#"{"name":"api.deepseek.com","addrs":["3.165.1.2"]}"#
        );
        assert_eq!(Event::from_columns(&kind, &payload), e);
    }

    #[test]
    fn logs_from_before_the_container_lifecycle_still_decode() {
        // container.start and exec as recorded in run-20261023-090446.
        let old = Event::from_columns(
            "container.start",
            r#"{"agent":"curl","container":"ck-run-20261023-090446-curl","image":"commonkernel-agent:1"}"#,
        );
        assert!(matches!(old, Event::ContainerStart { ref id, cached: None, .. } if id.is_empty()));
        let exec = Event::from_columns("exec", r#"{"argv":["curl"],"pid":8}"#);
        assert_eq!(
            exec,
            Event::Exec {
                pid: 8,
                argv: vec!["curl".into()],
                ppid: None
            }
        );
        // An absent ppid is not written back.
        assert_eq!(exec.to_columns().1, r#"{"pid":8,"argv":["curl"]}"#);
    }

    #[test]
    fn unknown_kind_is_kept_not_dropped() {
        let e = Event::from_columns("teleport", r#"{"to":"mars"}"#);
        assert!(matches!(e, Event::Undecoded { ref kind, .. } if kind == "teleport"));
        assert_eq!(
            e.to_columns(),
            ("teleport".into(), r#"{"to":"mars"}"#.into())
        );
    }
}
