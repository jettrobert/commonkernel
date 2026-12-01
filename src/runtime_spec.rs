//! A runtime's ten parts, with settings the local Rust implementation can actually apply.
//!
//! The vocabulary comes from the earlier common-kernel registry. This version has its own
//! schema: it is an executable local configuration, not an import of that registry's rows.
//! A free slot exposes settings; it does not promise arbitrary replacement of its internals.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::event::Event;
use crate::log::SqliteLog;
use crate::pricing::{Pusd, money::scaled, usd_exact};
use crate::run::RunOptions;

pub const SCHEMA: &str = "commonkernel.runtime/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotState {
    Free,
    Fixed,
    Opaque,
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    pub value: String,
    pub state: SlotState,
}

/// No credential values or machine paths belong in the portable settings. Connections are
/// registered separately; the normal run flags still supply key references and local paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Granules {
    pub model: Option<String>,
    pub upstream: String,
    pub max_turns: Option<u32>,
    pub cap_usd: String,
    pub budget_usd: Option<String>,
    pub shell: bool,
    pub messages: bool,
    pub knowledge: Option<String>,
    pub tools: Vec<String>,
    pub approve: String,
    pub surfaces: Vec<String>,
    pub spawn: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSpec {
    pub schema: String,
    pub name: String,
    pub slots: BTreeMap<String, Slot>,
    pub granules: Granules,
}

const PARTS: [(&str, &str, SlotState); 10] = [
    ("engine", "ck-agent", SlotState::Fixed),
    (
        "context_assembly",
        "ck-agent.history+cortex",
        SlotState::Free,
    ),
    ("model_client", "anthropic.messages", SlotState::Free),
    ("tool_routing", "commonkernel.proxy", SlotState::Free),
    ("ingress", "commonkernel.run", SlotState::Fixed),
    ("state", "commonkernel.sqlite+surfaces", SlotState::Free),
    ("run_policy", "commonkernel.limits", SlotState::Free),
    ("placement", "docker.local", SlotState::Fixed),
    ("control_hooks", "commonkernel.approvals", SlotState::Free),
    (
        "instrumentation",
        "commonkernel.events+strace",
        SlotState::Fixed,
    ),
];

impl RuntimeSpec {
    pub fn template() -> Self {
        Self {
            schema: SCHEMA.into(),
            name: "local-ck-agent".into(),
            slots: PARTS
                .iter()
                .map(|(name, value, state)| {
                    (
                        (*name).into(),
                        Slot {
                            value: (*value).into(),
                            state: *state,
                        },
                    )
                })
                .collect(),
            granules: Granules::from_options(&RunOptions::default()),
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading runtime spec {}", path.display()))?;
        let spec: Self = serde_json::from_str(&text)
            .with_context(|| format!("parsing runtime spec {}", path.display()))?;
        spec.validate()?;
        Ok(spec)
    }

    /// Validate the schema AND the local adapter's capabilities. Accepting a name here
    /// without an implementation would recreate the earlier registry's unfinished actions.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == SCHEMA,
            "unsupported runtime schema {:?}; expected {SCHEMA}",
            self.schema
        );
        ensure!(
            !self.name.trim().is_empty(),
            "runtime name must not be empty"
        );
        ensure!(
            self.slots.len() == PARTS.len(),
            "runtime spec needs exactly the ten named slots"
        );
        for (name, value, state) in PARTS {
            let slot = self
                .slots
                .get(name)
                .with_context(|| format!("missing runtime slot {name}"))?;
            ensure!(
                slot.value == value && slot.state == state,
                "unsupported runtime slot {name}: the local adapter requires {value:?} ({state:?}); another engine needs an adapter"
            );
        }
        let g = &self.granules;
        ensure!(
            g.model.as_ref().is_none_or(|m| !m.trim().is_empty()),
            "model must be nonempty or null (agent default)"
        );
        ensure!(
            g.max_turns.is_none_or(|n| n > 0),
            "max_turns must be positive or null (unlimited)"
        );
        ensure!(
            matches!(g.knowledge.as_deref(), None | Some("start" | "turn")),
            "knowledge must be null, start or turn"
        );
        // Base URLs must not become a back door for credential values in a shared spec/log.
        ensure!(
            !g.upstream.contains(['@', '?', '#']),
            "upstream must be a base URL without credentials, query or fragment"
        );
        let upstream = crate::proxy::Upstream::parse(&g.upstream)?;
        ensure!(
            !upstream.host.is_empty() && !g.upstream.chars().any(char::is_whitespace),
            "invalid upstream host"
        );
        amount(&g.cap_usd).context("cap_usd")?;
        if let Some(budget) = &g.budget_usd {
            amount(budget).context("budget_usd")?;
        }
        crate::service::Approval::parse(&g.approve)?;
        for surface in &g.surfaces {
            crate::surface::parse_spec(surface)?;
        }
        ensure!(
            g.tools.iter().all(|t| !t.trim().is_empty()),
            "tool names must not be empty"
        );
        Ok(())
    }

    /// Apply at this point in the command line, just like a group of run flags. Subsequent
    /// flags override these values. The recorded spec is rebuilt from the effective options.
    pub fn apply(&self, options: &mut RunOptions) -> Result<()> {
        self.validate()?;
        let g = &self.granules;
        options.model = g.model.clone();
        options.upstream = g.upstream.clone();
        options.max_turns = g.max_turns;
        options.cap = amount(&g.cap_usd)?;
        options.budget = g.budget_usd.as_deref().map(amount).transpose()?;
        options.shell = g.shell;
        options.messages = g.messages;
        options.knowledge = g.knowledge.clone();
        options.tools = g.tools.clone();
        options.approve = g.approve.clone();
        options.surfaces = g.surfaces.clone();
        options.spawn = g.spawn;
        options.runtime_spec = Some(self.clone());
        Ok(())
    }

    pub fn resolved(&self, options: &RunOptions) -> Result<Self> {
        let mut spec = self.clone();
        spec.granules = Granules::from_options(options);
        spec.validate()?;
        // The ten-part description is for our reference loop. Arbitrary commands remain
        // supported without --runtime, but must not be mislabeled as that implementation.
        ensure!(
            matches!(options.argv.first().map(String::as_str), Some("ck-agent"))
                || (options.argv.is_empty() && options.workload.is_some()),
            "this runtime spec requires ck-agent (or a workload using its default ck-agent command)"
        );
        Ok(spec)
    }
}

impl Granules {
    fn from_options(o: &RunOptions) -> Self {
        let dollars = |p| usd_exact(p).trim_start_matches('$').to_string();
        Self {
            model: o.model.clone(),
            upstream: o.upstream.clone(),
            max_turns: o.max_turns,
            cap_usd: dollars(o.cap),
            budget_usd: o.budget.map(dollars),
            shell: o.shell,
            messages: o.messages,
            knowledge: o.knowledge.clone(),
            tools: o.tools.clone(),
            approve: o.approve.clone(),
            surfaces: o.surfaces.clone(),
            spawn: o.spawn,
        }
    }
}

fn amount(value: &str) -> Result<Pusd> {
    // Keep malformed/huge numbers out before the shared money parser, and fit the existing
    // run.config's i64 money fields. JSON strings preserve decimal precision.
    ensure!(
        value.len() <= 32
            && !value.is_empty()
            && value.chars().all(|c| c.is_ascii_digit() || c == '.')
            && value.chars().filter(|c| *c == '.').count() <= 1,
        "expected a nonnegative decimal dollar amount"
    );
    let (n, exact) = scaled(value, 12).context("invalid dollar amount")?;
    ensure!(
        exact && n <= i64::MAX as i128,
        "dollar amount must fit the log and have at most 12 decimal places"
    );
    Ok(n)
}

const HELP: &str = "commonkernel runtime template\ncommonkernel runtime validate <spec.json>\ncommonkernel runtime show <run-id> [--db <path>]\n\nUse a spec: commonkernel run --runtime <spec.json> [overrides] -- ck-agent <task>\nTemplates and recorded specs print JSON. Validation makes no model calls.";

pub fn command(args: &[&str]) -> Result<()> {
    match args {
        [] | ["--help"] => println!("{HELP}"),
        ["template"] => println!(
            "{}",
            serde_json::to_string_pretty(&RuntimeSpec::template())?
        ),
        ["validate", file] => {
            let spec = RuntimeSpec::load(Path::new(file))?;
            println!(
                "{}: valid for the local ck-agent adapter ({SCHEMA}); no run executed",
                spec.name
            );
        }
        ["show", run_id, rest @ ..] => {
            let db = match rest {
                [] => crate::home::log_path(),
                ["--db", path] => (*path).into(),
                _ => bail!("{HELP}"),
            };
            let log = SqliteLog::open_existing(&db)?;
            let config = log.recent_by(run_id, "launcher", &["run.config"], 1)?;
            let spec = config.iter().find_map(|r| match &r.event {
                Event::RunConfig(c) => c.runtime_spec.as_ref(), _ => None,
            }).context("no runtime spec recorded for this run; older runs keep their original run.config without an inferred spec")?;
            println!("{}", serde_json::to_string_pretty(spec)?);
        }
        _ => bail!("{HELP}"),
    }
    Ok(())
}
