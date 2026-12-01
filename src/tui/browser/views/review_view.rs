use super::*;

pub(super) fn render(app: &App) -> Value {
    match app.stack.last().expect("view exists") {
        View::Friction {
            findings,
            table: selection,
            ..
        } => {
            let rows = findings
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    row(
                        i,
                        vec![
                            colored(
                                f.kind.label(),
                                if f.kind == crate::friction::Kind::Failure {
                                    "red"
                                } else {
                                    "ink"
                                },
                            ),
                            json!({"text":f.title,"body":f.detail}),
                            colored(usd(f.cost), "amber"),
                            cell(format!("{} events", f.events.len())),
                        ],
                    )
                })
                .collect();
            json!({"kind":"table","title":"Friction","summary":format!("{} findings",findings.len()),"table":table("main",&["Type","Finding","Cost","Evidence"],rows,selection.selected(),&[2,3]),"controls":[]})
        }
        View::Evidence {
            rv,
            events,
            table: selection,
            ..
        }
        | View::Surfaces {
            rv,
            ops: events,
            table: selection,
        } => {
            let title = match app.stack.last().unwrap() {
                View::Evidence { title, .. } => title.as_str(),
                _ => "Surfaces",
            };
            let rows = events
                .iter()
                .map(|&i| {
                    let r = &rv.events[i];
                    row(
                        r.id,
                        vec![
                            cell(run_time(r.ts_ns)),
                            cell(&r.actor),
                            cell(trace::label(rv, rv.owner[i], i).0),
                            cell(format!("{} B", r.raw.len())),
                        ],
                    )
                })
                .collect();
            json!({"kind":"table","title":title,"summary":format!("{} events",events.len()),"table":table("main",&["Time","Agent","Event","Raw"],rows,selection.selected(),&[3]),"controls":[]})
        }
        View::Answer {
            item,
            refs,
            names,
            options,
            option,
            text,
            index,
            total,
            ..
        } => {
            json!({"kind":"answer","title":if item.is_question(){format!("{} asks you",item.agent)}else{format!("{} · {} {}",item.agent,item.service,item.tool)},"summary":format!("{} of {} waiting",index+1,total),"item":waiting(item),"arguments":lines(&write::lines(&item.tool,&item.args,names)),"refs":refs,"options":options,"option":option,"text":text,"guard":item.id.to_string(),"controls":controls(&[("Ask agent · ?","?"),("Next · Tab","Tab")])})
        }
        View::Report {
            rendered,
            table: selection,
            at,
            ..
        } => {
            let page = selection.selected().and_then(|i| rendered.pages.get(i));
            let pages = rendered
                .pages
                .iter()
                .map(|p| row(&p.name, vec![cell(&p.title)]))
                .collect();
            json!({"kind":"report","title":rendered.title,"summary":format!("{} pages",rendered.pages.len()),"date":at.to_string(),"table":table("main",&["Pages"],pages,selection.selected(),&[]),"page":page.map(|p|json!({"name":p.name,"lines":lines(&crate::tui::markdown::render(&p.text)),"marks":rendered.marks_on(&p.name).map(|m|json!({"label":m.name,"key":m.key.to_string()})).collect::<Vec<_>>()})),"controls":controls(&[("←","ArrowLeft"),("→","ArrowRight"),("Re-run · r","r")])})
        }
        _ => unreachable!("view family checked by the adapter"),
    }
}
