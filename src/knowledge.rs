//! Knowledge given to agents, kept in the knowledge base (cortex-local, see `cortex.rs`). Optional:
//! a swarm without `--knowledge` behaves as before. Mechanism only: the kernel doesn't decide
//! what an agent should know, which documents a swarm uses, or who may change them.
//!
//! - A project's documents live in its Cortex project, each with a kind (`identity`,
//!   `objective`, `policy`, `knowledge`, `reference`) and optionally the agents it's for.
//!   Add or replace one with `commonkernel knowledge add`.
//! - Each agent asks for its brief (Cortex assembles it: kinds in order, only documents for
//!   everyone or for that agent) at start or before every model call; each change in what it's
//!   given is recorded as `knowledge.given` with the documents' versions.
//! - With `--knowledge-propose`, agents propose changes (`knowledge.proposal`). Whether they
//!   apply at once or wait for a person is the swarm's `--knowledge-approve`; identity,
//!   objective and policy documents always wait for a person. Decisions are
//!   `knowledge.decision`, by `auto` or `you` (`commonkernel knowledge approve|reject`).

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::json;

use crate::cortex::Cortex;

/// The order kinds are given in: who you are, what for, the rules, then what's been learned
/// and what to look things up in.
pub const KINDS: &[&str] = &["identity", "objective", "policy", "knowledge", "reference"];

/// How agents are given knowledge (`--knowledge`): at `start`, or before every model call
/// (`turn`, so changes reach running agents). `all` is what saved swarms said before
/// 2026-10-24 (when documents could be picked by name); it means `start`.
pub fn brief_mode(setting: &str) -> Result<&'static str> {
    match setting.trim() {
        "start" | "all" => Ok("start"),
        "turn" => Ok("turn"),
        other => bail!("--knowledge is start or turn, not {other:?}"),
    }
}

/// The id an agent has in Cortex's `applies_to`: run and name, so a brief written for `a01.1`
/// of one run isn't given to `a01.1` of the next.
pub fn agent_id(run_id: &str, agent: &str) -> String {
    format!("{run_id}/{agent}")
}

/// First 12 hex digits of the SHA-256 of a text (to tell whether a brief changed).
pub fn hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Add or replace a project's document from a Markdown file. Returns Cortex's answer.
pub fn add(
    project: &str,
    file: &Path,
    slug: Option<&str>,
    kind: &str,
    for_agents: &[String],
) -> Result<String> {
    if !KINDS.contains(&kind) {
        bail!("a kind is one of {}, not {kind:?}", KINDS.join(", "));
    }
    let content =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let slug = slug
        .map(String::from)
        .unwrap_or_else(|| crate::home::slug(&stem));
    // A first line `# Title` is the document's title; Cortex puts the title in its own heading
    // when it assembles a brief, so it's taken out of the content rather than shown twice.
    let (title, content) = match content.strip_prefix("# ").and_then(|r| r.split_once('\n')) {
        Some((t, rest)) => (t.trim().to_string(), rest.trim_start().to_string()),
        None => (slug.clone(), content),
    };
    let reply = Cortex::new(project, false).call(
        "kb_import",
        json!({
            "slug": slug, "title": title, "category": crate::home::slug(project),
            "content": content, "doc_type": kind, "applies_to": for_agents,
            "change_reason": format!("commonkernel knowledge add {}", file.display()),
        }),
    )?;
    if reply.is_error {
        bail!("{}", reply.text);
    }
    Ok(reply.text)
}

/// A proposal waiting for a decision.
pub struct Pending {
    /// The `knowledge.proposal` event's id.
    pub id: i64,
    pub run_id: String,
    pub agent: String,
    pub project: String,
    pub doc: String,
    pub change: String,
    pub reason: String,
    pub text: String,
    /// Cortex's id for it (None: made before knowledge moved to Cortex).
    pub correction: Option<String>,
}

/// Every proposal in the log with no decision yet (optionally for one project).
pub fn pending(log: &dyn crate::log::LogReader, project: Option<&str>) -> Result<Vec<Pending>> {
    use crate::event::Event;
    let events = log.events_of_kinds(&["knowledge.proposal", "knowledge.decision"])?;
    let decided: std::collections::HashSet<i64> = events
        .iter()
        .filter_map(|r| match &r.event {
            Event::KnowledgeDecision { proposal, .. } => Some(*proposal),
            _ => None,
        })
        .collect();
    Ok(events
        .iter()
        .filter_map(|r| match &r.event {
            Event::KnowledgeProposal {
                project: p,
                doc,
                change,
                reason,
                correction,
            } if !decided.contains(&r.id)
                && project.is_none_or(|want| crate::home::slug(want) == crate::home::slug(p)) =>
            {
                Some(Pending {
                    id: r.id,
                    run_id: r.run_id.clone(),
                    agent: r.actor.clone(),
                    project: p.clone(),
                    doc: doc.clone(),
                    change: change.clone(),
                    reason: reason.clone(),
                    text: String::from_utf8_lossy(&r.raw).into_owned(),
                    correction: correction.clone(),
                })
            }
            _ => None,
        })
        .collect())
}

/// Approve or reject a pending proposal in Cortex, as a person, and record the decision in the
/// run it came from. Returns the document's new version when approved.
pub fn decide(db: &Path, id: i64, approve: bool, reason: &str) -> Result<Option<String>> {
    use crate::log::{LogReader, NewRecord, SqliteLog};
    let log = SqliteLog::open_existing(db)?;
    let p = pending(&log, None)?
        .into_iter()
        .find(|p| p.id == id)
        .with_context(|| format!("no pending proposal {id} (commonkernel knowledge proposals)"))?;
    let correction = p.correction.clone().with_context(|| {
        format!(
            "proposal {id} was made before knowledge moved to the knowledge base; nothing to apply"
        )
    })?;
    let reply = Cortex::new(&p.project, false).call(
        "kb_review_correction",
        json!({
            "id": correction,
            "decision": if approve { "approve" } else { "reject" },
            "reviewer": "human:you",
            "reason": reason,
        }),
    )?;
    if reply.is_error {
        bail!("{}", reply.text);
    }
    let version = approve
        .then(|| serde_json::from_str::<serde_json::Value>(&reply.text).ok())
        .flatten()
        .and_then(|v| v["version"].as_i64())
        .map(|v| v.to_string());
    let first = log
        .events(&p.run_id)?
        .into_iter()
        .next()
        .with_context(|| format!("no run {}", p.run_id))?;
    let now = crate::recorder::now_wall_ns();
    let e = crate::event::Event::KnowledgeDecision {
        proposal: id,
        approved: approve,
        by: "you".into(),
        reason: reason.into(),
        version: version.clone(),
    };
    log.append(NewRecord {
        ts_ns: (now - (first.wall_ns - first.ts_ns as i64)).max(0) as u64,
        wall_ns: now,
        run_id: &p.run_id,
        actor: "you",
        event: e,
        raw: &reply.response,
        caused_by: Some(id),
    })?;
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_modes_and_agent_ids() {
        assert_eq!(brief_mode("all").unwrap(), "start");
        assert_eq!(brief_mode("turn").unwrap(), "turn");
        assert!(brief_mode("rules,who").is_err());
        assert_eq!(agent_id("run-1", "a01.2"), "run-1/a01.2");
    }
}
