use super::*;

pub(super) fn render(app: &App) -> Value {
    match app.stack.last().expect("view exists") {
        View::Trace {
            rv,
            actor,
            turn,
            items,
            table: selection,
        } => {
            let make = |i: usize| {
                let item = &items[i];
                let r = &rv.events[item.event];
                let (label, tone) = trace::label(rv, *actor, item.event);
                let mut c = colored(
                    label,
                    match tone {
                        trace::Tone::Agent => "ink",
                        trace::Tone::Error => "red",
                        trace::Tone::Mechanics => "muted",
                    },
                );
                if r.actor != rv.actors[*actor].name {
                    c["text"] = json!(format!(
                        "[{}] {}",
                        r.actor,
                        c["text"].as_str().unwrap_or_default()
                    ));
                }
                let mut raw = format!("{} B", r.raw.len());
                if let Some(index) = item.block
                    && let Some(b) = draw::find_block(rv, *actor, item.event, index)
                {
                    c = json!({"text":format!("{}{}",b.kind,b.name.map(|s|format!(" · {s}")).unwrap_or_default()),"body":b.text,"tone":if b.kind=="thinking"{"purple"}else{"ink"}});
                    raw = format!("{} frames", b.frames.len());
                }
                let mut out = row(
                    format!(
                        "{}:{}",
                        r.id,
                        item.block.map(|n| n.to_string()).unwrap_or_default()
                    ),
                    vec![
                        colored(run_time(r.ts_ns), "muted"),
                        c,
                        colored(raw, "muted"),
                    ],
                );
                out["depth"] = json!(item.depth);
                out
            };
            let trace_table = paged(
                "main",
                &["Time", "Event", "Raw"],
                items.len(),
                selection.selected(),
                &[2],
                make,
            );
            let lane_rows = if app.lanes {
                recorded_lanes(rv, items, selection.selected())
            } else {
                vec![]
            };
            let inspector = selection
                .selected()
                .and_then(|i| items.get(i))
                .map(|t| lines(&draw::detail_lines(&rv.events[t.event], false)));
            json!({"kind":"trace","title":format!("{} · {}",rv.actors[*actor].name,turn.map(|t|format!("Turn #{}",rv.actors[*actor].turns[t].n)).unwrap_or_else(||"Whole timeline".into())),"summary":if app.mechanics{"Mechanics on"}else{"Mechanics off"},"mechanics":app.mechanics,"lanes":app.lanes,"laneRows":lane_rows,"inspector":inspector,"table":trace_table,"controls":controls(&[("Read & wrote · r","r"),("Mechanics · m","m"),("Lanes · l","l")])})
        }
        View::Detail {
            record: r,
            hex,
            context,
            ..
        } => {
            // The preview is bounded, but the full redacted recording is always available
            // through /api/raw, rather than silently clipping a large model request.
            let preview = &r.raw[..r.raw.len().min(64 * 1024)];
            let payload = r.event.to_columns().1;
            let payload = serde_json::from_str::<Value>(&payload)
                .map(|v| serde_json::to_string_pretty(&v).unwrap_or_default())
                .unwrap_or(payload);
            json!({"kind":"detail","title":format!("Event {} · {}",r.id,r.event.kind()),"summary":format!("{} raw bytes",r.raw.len()),"fields":[["ID",r.id.to_string()],["Time",run_time(r.ts_ns)],["Wall",utc(r.wall_ns)],["Run",r.run_id.clone()],["Actor",r.actor.clone()],["Layer",r.layer.clone()],["Kind",r.event.kind()],["Caused by",opt(r.caused_by)]],"payload":payload,"context":lines(context),"raw":if *hex {lines(&hex_dump(preview))}else{lines(&text_dump(preview))},"rawTotal":r.raw.len(),"rawShown":preview.len(),"hex":hex,"controls":controls(&[("Text / hex · x","x"),("Wrap · w","w")])})
        }
        View::Text {
            crumb,
            facts,
            lines: l,
            ..
        } => {
            json!({"kind":"text","title":crumb,"summary":facts,"lines":lines(l),"controls":controls(&[("Wrap · w","w")])})
        }
        _ => unreachable!("view family checked by the adapter"),
    }
}
