//! The run's configuration, as recorded in its `run.config` event: one line collapsed, a list
//! of settings expanded. Each setting points at the event where it took effect.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::theme::*;
use crate::event::{Event, RunConfig};
use crate::model::RunView;

pub struct Setting {
    pub label: String,
    pub value: String,
    /// The event (index in `RunView::events`) where this setting took effect, if any.
    pub target: Option<usize>,
}

/// The run's recorded configuration, if it has one (runs before 2026-10-23 don't).
pub fn config(rv: &RunView) -> Option<&RunConfig> {
    rv.events.iter().find_map(|r| match &r.event {
        Event::RunConfig(c) => Some(c.as_ref()),
        _ => None,
    })
}

/// The collapsed one-line summary.
pub fn summary(rv: &RunView) -> Line<'static> {
    let label = Span::styled("config  ", Style::new().fg(DIM));
    match config(rv) {
        Some(c) => Line::from(vec![
            label,
            Span::styled(
                format!(
                    "{} ({}) · {} · {} · cap {}",
                    c.launch.image,
                    if c.launch.image_cached {
                        "cached"
                    } else {
                        "built"
                    },
                    c.launch.backend,
                    c.credential.mode,
                    crate::pricing::usd_exact(c.proxy.spend_cap_pusd as i128)
                ),
                Style::new().fg(TEXT),
            ),
            Span::styled("  · c to expand", Style::new().fg(DIM)),
        ]),
        None => Line::from(vec![
            label,
            Span::styled(
                "not recorded (this run predates run.config)",
                Style::new().fg(DIM).italic(),
            ),
        ]),
    }
}

/// Every setting, in the order a run applies them.
pub fn settings(rv: &RunView) -> Vec<Setting> {
    let Some(c) = config(rv) else { return vec![] };
    let first = |pick: &dyn Fn(&crate::log::Record) -> bool| rv.events.iter().position(pick);
    let image = first(&|r| matches!(r.event, Event::ImageReady { .. }));
    let run = first(&|r| matches!(r.event, Event::ContainerRun { .. }));
    let start = first(&|r| matches!(r.event, Event::ContainerStart { .. })).or(run);
    let exec = first(&|r| r.actor == c.agent && matches!(r.event, Event::Exec { .. }));
    let listen = first(&|r| matches!(r.event, Event::Listen { .. }));
    let upstream = first(&|r| r.actor == "proxy" && matches!(r.event, Event::Dns { .. }));
    let credential = first(&|r| matches!(r.event, Event::Credential { .. }));
    let spend = first(&|r| matches!(r.event, Event::SpendCheck { .. }));

    let mut out = vec![];
    let mut add = |label: &str, value: String, target: Option<usize>| {
        out.push(Setting {
            label: label.into(),
            value,
            target,
        })
    };
    let l = &c.launch;
    if let Some(spec) = &c.runtime_spec {
        let recorded = first(&|r| matches!(r.event, Event::RunConfig(_)));
        add(
            "runtime spec",
            format!("{} · {}", spec.name, spec.schema),
            recorded,
        );
        for (name, slot) in &spec.slots {
            add(
                &format!("runtime.{name}"),
                format!("{} · {:?}", slot.value, slot.state),
                recorded,
            );
        }
    }
    if let Some(sw) = &c.swarm {
        let shuffle_seed = if sw.split == "shuffle" {
            format!(" · seed {}", sw.seed)
        } else {
            String::new()
        };
        let snapshot = first(&|r| matches!(r.event, Event::WorkloadPrepared { .. }));
        add(
            "workload",
            format!("{} · split {}{shuffle_seed}", sw.workload, sw.split),
            snapshot,
        );
        for a in &sw.agents {
            add(
                "agent",
                format!(
                    "{} · {} · port {} · {} items: {}",
                    a.name,
                    a.container,
                    a.proxy_port,
                    a.items.len(),
                    a.items.join(", ")
                ),
                None,
            );
        }
    }
    add("command", c.command.join(" "), exec);
    add(
        "image",
        format!(
            "{} · {} · from {}",
            l.image,
            if l.image_cached {
                "already built"
            } else {
                "built for this run"
            },
            l.image_context
        ),
        image,
    );
    add("backend", l.backend.clone(), run);
    add("container", l.container.clone(), start);
    for g in &l.grants {
        add("grant", format!("{} · {}", g.name, g.reason), start);
    }
    for m in &l.mounts {
        let rw = if m.writable {
            "read-write"
        } else {
            "read-only"
        };
        add(
            "mount",
            format!("{} → {} ({rw})", m.source, m.target),
            start,
        );
    }
    for h in &l.hosts {
        let to = h.address.as_deref().unwrap_or("?");
        add("host alias", format!("{} → {to}", h.alias), start);
    }
    add("env (names)", l.env_names.join(", "), start);
    add("traced syscalls", l.traced_syscalls.join(", "), run);
    for n in &l.not_traced {
        add("not traced", format!("{} · {}", n.syscalls, n.effect), None);
    }
    add(
        "strace -s",
        format!(
            "{} bytes (longer strings in syscall lines are cut)",
            l.strace_string_limit
        ),
        run,
    );
    add("proxy listens", c.proxy.listen.clone(), listen);
    add("agents use", c.proxy.agent_url.clone(), listen);
    add("upstream", c.proxy.upstream.clone(), upstream);
    add(
        "credential",
        format!(
            "{} via {} · {}",
            c.credential.reference,
            c.credential.sources.join(" → "),
            c.credential.mode
        ),
        credential,
    );
    if let Some(k) = &c.knowledge {
        let given = rv
            .events
            .iter()
            .position(|r| matches!(r.event, Event::KnowledgeGiven { .. }));
        add(
            "knowledge",
            format!(
                "{}{}{}",
                match k.as_str() {
                    "turn" => "brief before every model call",
                    "start" => "brief at start",
                    other => other,
                },
                c.knowledge_from
                    .as_deref()
                    .map_or(String::new(), |f| format!(" · from {f}'s knowledge base")),
                match (c.knowledge_propose, c.knowledge_auto_approve) {
                    (true, true) => " · agents' proposals applied automatically",
                    (true, false) => " · agents may propose changes (you approve)",
                    _ => "",
                }
            ),
            given,
        );
    }
    if let Some(d) = &c.deliverable {
        add("deliverable", d.clone(), None);
    }
    if c.messages {
        let first = rv
            .events
            .iter()
            .position(|r| matches!(r.event, Event::MessageSent { .. }));
        add(
            "messages",
            "agents may see each other, peek at what one is doing and send messages".into(),
            first,
        );
    }
    if c.fetch {
        let first = rv
            .events
            .iter()
            .position(|r| matches!(r.event, Event::FetchRequest { .. }));
        add(
            "fetch",
            "agents may fetch any https URL through the kernel".into(),
            first,
        );
    }
    if !c.surfaces.is_empty() {
        let first_op = rv
            .events
            .iter()
            .position(|r| matches!(r.event, Event::SurfaceOp { .. }));
        add("surfaces", c.surfaces.join(", "), first_op);
    }
    if let Some(sr) = &c.search {
        let search_credential = rv.events.iter().position(|r| {
            matches!(&r.event, Event::Credential { reference, .. } if *reference == sr.credential.reference)
        });
        add(
            "web search",
            format!(
                "agents use {} → {}{}",
                sr.agent_url,
                sr.upstream,
                if sr.shared_cache {
                    " · one cache shared by all agents"
                } else {
                    ""
                }
            ),
            None,
        );
        add(
            "search key",
            format!(
                "{} via {} · {}",
                sr.credential.reference,
                sr.credential.sources.join(" → "),
                sr.credential.mode
            ),
            search_credential,
        );
    }
    add(
        "spend cap",
        format!(
            "{} per UTC day · {} spent earlier today",
            crate::pricing::usd_exact(c.proxy.spend_cap_pusd as i128),
            crate::pricing::usd_exact(c.proxy.spent_before_pusd as i128)
        ),
        spend,
    );
    if let Some(d) = &c.price_data {
        add(
            "price data",
            format!(
                "{} @ {} ({}), fetched {}",
                d.source,
                &d.commit[..7.min(d.commit.len())],
                d.commit_time,
                d.fetched
            ),
            None,
        );
        for r in &d.local_rules {
            add("local price rule", r.clone(), None);
        }
    }
    for p in &c.prices {
        add(
            "price",
            format!(
                "{} · {} · ${} in, ${} cached, ${} out per M tokens · window {}",
                p.model,
                if p.verified { "verified" } else { "UNVERIFIED" },
                p.input,
                p.cache_read,
                p.output,
                p.context_window
            ),
            None,
        );
    }
    out
}
