use super::*;

pub(super) fn render(app: &App) -> Value {
    match app.stack.last().expect("view exists") {
        View::Projects { table: selection } => {
            let rows = app
                .projects
                .iter()
                .map(|p| {
                    let runs: Vec<_> = p.runs().collect();
                    let spend: Vec<_> = runs.iter().filter_map(|r| r.spend_pusd).collect();
                    row(
                        &p.name,
                        vec![
                            cell(&p.name),
                            cell(p.swarms.len()),
                            cell(runs.len()),
                            colored(
                                usd((!spend.is_empty()).then(|| spend.iter().sum())),
                                "amber",
                            ),
                            cell(
                                runs.iter()
                                    .map(|r| r.summary.started_wall_ns)
                                    .max()
                                    .map(utc)
                                    .unwrap_or_else(|| "—".into()),
                            ),
                        ],
                    )
                })
                .collect();
            json!({"kind":"table","title":"Projects","summary":format!("{} projects · {} runs",app.projects.len(),app.projects.iter().map(|p|p.runs().count()).sum::<usize>()),"table":table("main",&["Project","Swarms","Runs","Spent","Last run (UTC)"],rows,selection.selected(),&[1,2,3]),"controls":controls(&[("Connections · c","c"),("Report · d","d")])})
        }
        View::Swarms {
            project,
            table: selection,
        } => {
            let p = &app.projects[*project];
            let columns: Vec<_> = p.columns.iter().take(3).collect();
            let mut headers = vec![
                "Swarm", "Method", "Agents", "Runs", "$/run", "Credits", "Done", "Failed",
            ];
            headers.extend(columns.iter().map(|c| c.label.as_str()));
            let rows = p
                .swarms
                .iter()
                .map(|s| {
                    let latest = s.runs.first();
                    let mut cells = vec![
                        cell(&s.name),
                        cell(latest.and_then(|r| r.method.as_deref()).unwrap_or("—")),
                        cell(opt(latest.and_then(|r| r.agents))),
                        cell(s.runs.len()),
                        colored(usd(s.spend_per_run()), "amber"),
                        cell(
                            s.credits_per_run()
                                .filter(|c| *c > 0.)
                                .map(|v| format!("{v:.0}"))
                                .unwrap_or_else(|| "—".into()),
                        ),
                        cell(
                            latest
                                .and_then(|r| r.done)
                                .map(|(a, b)| format!("{a}/{b}"))
                                .unwrap_or_else(|| "—".into()),
                        ),
                        colored(
                            latest
                                .map(|r| {
                                    if r.failed.is_empty() {
                                        "0".into()
                                    } else {
                                        r.failed.iter().cloned().collect::<Vec<_>>().join(" ")
                                    }
                                })
                                .unwrap_or_else(|| "—".into()),
                            "red",
                        ),
                    ];
                    cells.extend(
                        columns
                            .iter()
                            .map(|c| cell(numeric(s.metric(&c.name), c.aggregate == "sum"))),
                    );
                    row(&s.name, cells)
                })
                .collect();
            json!({"kind":"table","title":"Swarms","summary":format!("{} swarms · {} runs",p.swarms.len(),p.runs().count()),"table":table("main",&headers,rows,selection.selected(),&[2,3,4,5,6]),"controls":controls(&[("Report · d","d")])})
        }
        View::Runs {
            project,
            swarm,
            table: selection,
        } => {
            let p = &app.projects[*project];
            let s = &p.swarms[*swarm];
            let columns: Vec<_> = p.columns.iter().take(3).collect();
            let mut headers = vec![
                "Run", "ID", "UTC", "Agents", "Spent", "Credits", "Done", "Failed", "Results",
            ];
            headers.extend(columns.iter().map(|c| c.label.as_str()));
            let rows = s
                .runs
                .iter()
                .map(|r| {
                    let mut cells = vec![
                        cell(&r.label),
                        colored(&r.summary.run_id, "muted"),
                        cell(utc(r.summary.started_wall_ns)),
                        cell(opt(r.agents)),
                        colored(usd(r.spend_pusd), "amber"),
                        cell(if r.search_credits > 0. {
                            format!("{:.0}", r.search_credits)
                        } else {
                            "—".into()
                        }),
                        cell(
                            r.done
                                .map(|(a, b)| format!("{a}/{b}"))
                                .unwrap_or_else(|| "—".into()),
                        ),
                        colored(
                            if r.failed.is_empty() {
                                "0".into()
                            } else {
                                r.failed.iter().cloned().collect::<Vec<_>>().join(" ")
                            },
                            if r.failed.is_empty() { "muted" } else { "red" },
                        ),
                        cell(if r.results > 0 {
                            r.results.to_string()
                        } else {
                            "—".into()
                        }),
                    ];
                    cells.extend(columns.iter().map(|c| {
                        cell(numeric(
                            r.metrics.get(&c.name).copied(),
                            c.aggregate == "sum",
                        ))
                    }));
                    row(&r.summary.run_id, cells)
                })
                .collect();
            json!({"kind":"table","title":"Runs","summary":format!("{} runs",s.runs.len()),"subtitle":s.recipe.as_ref().map(|r|r.run_args.join(" ")).unwrap_or_else(||"No saved recipe".into()),"table":table("main",&headers,rows,selection.selected(),&[3,4,5,6,8]),"controls":controls(&[("Report · d","d")])})
        }
        _ => unreachable!("view family checked by the adapter"),
    }
}
