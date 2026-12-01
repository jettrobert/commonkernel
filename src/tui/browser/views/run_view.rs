use super::*;

pub(super) fn render(app: &App) -> Value {
    match app.stack.last().expect("view exists") {
        View::Cockpit {
            run_id,
            rv,
            model: m,
            feed,
            right,
            filters,
            agents,
            contributions,
            log,
            approvals,
            deliverable,
            ..
        } => {
            let agent_rows = m
                .agents
                .iter()
                .map(|a| {
                    row(
                        &a.name,
                        vec![
                            cell(format!("{}{}", "   ".repeat(a.depth), a.name)),
                            colored(
                                format!(
                                    "{} {}",
                                    if a.running {
                                        "●"
                                    } else if a.failed {
                                        "✗"
                                    } else {
                                        "✓"
                                    },
                                    a.state
                                ),
                                if a.running {
                                    "green"
                                } else if a.failed {
                                    "red"
                                } else {
                                    "muted"
                                },
                            ),
                            cell(a.turns),
                            colored(
                                format!(
                                    "{}{}",
                                    usd(a.spent),
                                    a.budget
                                        .map(|b| format!(" / {}", usd(Some(b))))
                                        .unwrap_or_default()
                                ),
                                "amber",
                            ),
                        ],
                    )
                })
                .collect();
            let (pane, rows, selected, headers) = match right {
                Right::Contributions => (
                    "Contributions",
                    m.contributions
                        .iter()
                        .map(|c| {
                            entry(
                                rv.events[c.event].id,
                                c.wall_ns,
                                m.started_wall_ns,
                                &c.agent,
                                &c.line,
                                c.deliverable,
                                c.kind == crate::cockpit::Kind::Talk,
                                c.kind == crate::cockpit::Kind::Problem,
                            )
                        })
                        .collect(),
                    contributions.selected(),
                    vec!["Time", "Agent", "Contribution"],
                ),
                Right::Log => (
                    "Log",
                    crate::tui::cockpit::shown_log(m, filters)
                        .map(|e| {
                            entry(
                                rv.events[e.event].id,
                                e.wall_ns,
                                m.started_wall_ns,
                                &e.agent,
                                &e.line,
                                e.deliverable,
                                e.talk,
                                e.group == crate::cockpit::Group::Problems,
                            )
                        })
                        .collect(),
                    log.selected(),
                    vec!["Time", "Agent", "Event"],
                ),
                Right::Approvals => (
                    "Waiting",
                    m.waiting
                        .iter()
                        .map(|w| {
                            row(
                                w.id,
                                vec![
                                    cell(w.id),
                                    colored(&w.agent, "purple"),
                                    colored(
                                        format!("{} {}", w.service, write::label(&w.tool, &w.args)),
                                        "amber",
                                    ),
                                    cell(&w.reason),
                                ],
                            )
                        })
                        .collect(),
                    approvals.selected(),
                    vec!["Action", "Agent", "Write / question", "Why"],
                ),
                Right::Deliverable => ("Deliverable", vec![], None, vec![]),
            };
            let detail = approvals
                .selected()
                .and_then(|i| m.waiting.get(i))
                .map(waiting);
            json!({"kind":"cockpit","title":run_id,"summary":run_id,"agents":table("agents",&["Agent","Now","Turns","Spent / budget"],agent_rows,agents.selected(),&[2,3]),"feed":feed,"pane":pane,"filters":filters,"table":table("feed",&headers,rows,selected,&[]),"waitingCount":m.waiting.len(),"detail":detail,"deliverable":deliverable.as_ref().map(|(name,l)|json!({"name":name,"lines":lines(l)})),"totals":{"spent":usd(Some(m.spent)),"limit":m.budgets.or(m.cap).map(|v|usd(Some(v))),"fraction":m.budgets.or(m.cap).filter(|v|*v>0).map(|v|m.spent as f64/v as f64),"credits":m.credits,"agents":m.agents.len(),"running":m.agents.iter().filter(|a|a.running).count(),"spawned":m.spawned,"searches":m.searches,"fetches":m.fetches,"writes":m.writes,"elapsed":crate::tui::cockpit::elapsed(m.ended_wall_ns.unwrap_or_else(crate::recorder::now_wall_ns)-m.started_wall_ns),"live":m.ended_wall_ns.is_none()},"controls":controls(&[("Actors · a","a"),("Report · d","d"),("Coordinator note · T","T"),("Stop · X","X")])})
        }
        View::Actors {
            rv,
            table: selection,
            config_open,
            config_table,
        } => {
            let rows = rv
                .actors
                .iter()
                .map(|a| {
                    let mut cells = vec![cell(&a.name)];
                    if a.kind == ActorKind::Infra {
                        cells.extend((0..11).map(|_| colored("—", "muted")));
                    } else {
                        cells.extend(counts(&a.stats));
                    }
                    row(&a.name, cells)
                })
                .collect();
            let settings = config::settings(rv);
            let cfg_rows = settings
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    row(
                        i,
                        vec![
                            cell(&s.label),
                            cell(&s.value),
                            cell(
                                s.target
                                    .map(|i| format!("Event {} →", rv.events[i].id))
                                    .unwrap_or_else(|| "—".into()),
                            ),
                        ],
                    )
                })
                .collect();
            json!({"kind":"actors","title":if *config_open {"Configuration"}else{"Actors"},"summary":draw::run_facts(rv),"configOpen":config_open,"subtitle":lines(&[config::summary(rv)]),"config":table("config",&["Setting","Value","Took effect"],cfg_rows,config_table.selected(),&[]),"table":table("main",&["Actor","Status","Cost","Turns","In","Out","Cache","Tools","Errors","Compactions","Alive","Parent"],rows,selection.selected(),&[2,3,4,5,6,7,8,9]),"controls":controls(&[("Configuration · c","c"),("Friction · f","f"),("Surfaces · s","s"),("Output · o","o"),("Cockpit · p","p")])})
        }
        View::Agent {
            rv,
            actor,
            table: selection,
        } => {
            let a = &rv.actors[*actor];
            let (start, end) = draw::actor_span(rv, a);
            let mut rows = vec![row(
                "all",
                vec![
                    cell("Whole timeline"),
                    cell(format!("{}–{}", run_time(start), run_time(end))),
                    cell(format!("{} events", a.events.len())),
                    cell("—"),
                    cell("—"),
                    cell("—"),
                    cell("—"),
                    cell("—"),
                    cell("—"),
                    cell("—"),
                ],
            )];
            let mut intervals = vec![];
            for t in &a.turns {
                let (s, e) = draw::turn_span(rv, a, t);
                intervals.push(json!({"n":t.n,"start":s.to_string(),"end":e.to_string()}));
                let u = t.usage;
                rows.push(row(
                    t.n,
                    vec![
                        cell(format!("#{}", t.n)),
                        cell(format!("{}–{}", run_time(s), run_time(e))),
                        match (t.status, t.stop_reason.as_deref(), t.complete) {
                            (Some(code), _, _) if code != 200 => {
                                colored(format!("http {code}"), "red")
                            }
                            (_, Some(stop), true) => colored(
                                stop,
                                if stop == "tool_use" {
                                    "purple"
                                } else {
                                    "green"
                                },
                            ),
                            (Some(200), _, false) => colored("streaming", "amber"),
                            _ => colored("—", "muted"),
                        },
                        cell(u.map(|v| k(v.total_in())).unwrap_or_else(|| "—".into())),
                        cell(
                            u.filter(|_| t.complete)
                                .map(|v| k(v.output))
                                .unwrap_or_else(|| "—".into()),
                        ),
                        cell(
                            u.filter(|v| v.total_in() > 0)
                                .map(|v| {
                                    format!(
                                        "{:.0}%",
                                        100. * v.cache_read as f64 / v.total_in() as f64
                                    )
                                })
                                .unwrap_or_else(|| "—".into()),
                        ),
                        colored(usd(t.cost), "amber"),
                        cell(t.latency_ns.map(secs).unwrap_or_else(|| "—".into())),
                        cell(
                            u.zip(t.context_window)
                                .map(|(u, w)| {
                                    format!("{:.1}%", 100. * u.total_in() as f64 / w as f64)
                                })
                                .unwrap_or_else(|| "—".into()),
                        ),
                        cell(t.tools.join(", ")),
                    ],
                ));
            }
            json!({"kind":"agent","title":a.name,"summary":format!("{} · {} · {} turns · {} in / {} out",draw::status_text(a.stats.status),usd(a.stats.cost),a.stats.turns,k(a.stats.tokens_in),k(a.stats.tokens_out)),"subtitle":a.stats.container,"intervals":{"start":start.to_string(),"end":end.to_string(),"turns":intervals},"table":table("main",&["Turn","Span","Result","In","Out","Cache","Cost","Latency","Context","Tools"],rows,selection.selected(),&[3,4,5,6,7,8]),"controls":controls(&[("Output · o","o"),("Read & wrote · r","r"),("Knowledge · k","k"),("Conversation · t","t"),("Mechanics · m","m")])})
        }
        _ => unreachable!("view family checked by the adapter"),
    }
}
