//! A held write, readable: what it does and its fields, instead of the raw call. A raw-API
//! write is recorded as `METHOD /path`, a `reason:` line, then the body; the body is usually
//! JSON (Linear sends GraphQL with `query` + `variables`, Slack and HubSpot plain objects).
//! Robert, 2026-10-26, reading an `issueCreate` as one line of JSON: "very confusing".

use std::collections::HashMap;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;

use super::theme::*;

/// A short label for the list: `POST /graphql` becomes `issueCreate` when the body says so.
pub fn label(tool: &str, args: &str) -> String {
    if tool.starts_with("batch ") {
        return format!("▤ {}", tool.trim_start_matches("batch "));
    }
    match operation(args) {
        Some(op) => format!("{op} ({tool})"),
        None => tool.to_string(),
    }
}

/// The body of a recorded raw call: everything after the first line, minus the reason.
fn body(args: &str) -> String {
    args.lines()
        .skip(1)
        .filter(|l| {
            !l.starts_with("reason: ") && !l.starts_with("case: ") && !l.starts_with("calls: ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A batch's calls, readable: the count, the first three in full, the rest counted.
fn batch_lines(calls: &[Value], names: &HashMap<String, String>) -> Vec<Line<'static>> {
    let dim = Style::new().fg(DIM);
    let mut out = vec![Line::from(Span::styled(
        format!(
            "▤ {} calls, run in order on approval; stops at the first failure",
            calls.len()
        ),
        Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
    ))];
    for (i, c) in calls.iter().take(3).enumerate() {
        out.push(Line::from(vec![
            Span::styled(format!("{}. ", i + 1), dim),
            Span::styled(crate::service::call_label(c), Style::new().fg(TEAL)),
        ]));
        let shown = match c.get("args") {
            Some(a) => a.clone(),
            None => c
                .get("body")
                .and_then(|b| b.as_str())
                .and_then(|b| serde_json::from_str::<Value>(b).ok())
                .unwrap_or(Value::Null),
        };
        if !shown.is_null() {
            fields(&shown, 1, names, &mut out);
        }
    }
    if calls.len() > 3 {
        out.push(Line::from(Span::styled(
            format!("… and {} more like these", calls.len() - 3),
            dim,
        )));
    }
    out
}

/// The case for the write, as sections (see `service::case_line`), or one dim line saying
/// none was made: the person should know that too.
pub fn case_lines(args: &str) -> Vec<Line<'static>> {
    let case = crate::service::case_from_raw(args);
    let mut out = vec![];
    let Some(o) = case.as_object() else {
        out.push(Line::from(Span::styled(
            "no case made: the agent gave no evidence, scope, checks, risks or rollback",
            Style::new().fg(AMBER),
        )));
        return out;
    };
    for (key, title) in [
        ("evidence", "evidence (what was read)"),
        ("scope", "scope (exactly what this touches)"),
        ("checks", "checks (what was tested)"),
        ("risks", "risks (what could go wrong, what's excluded)"),
        ("rollback", "rollback (how to undo)"),
        ("open", "still open"),
    ] {
        let Some(v) = o.get(key) else { continue };
        out.push(Line::from(Span::styled(
            title.to_string(),
            Style::new().fg(TEAL).add_modifier(Modifier::BOLD),
        )));
        let items: Vec<String> = match v {
            Value::Array(a) => a.iter().map(scalar).collect(),
            other => vec![scalar(other)],
        };
        for item in items {
            for (i, l) in super::markdown::render(&item).into_iter().enumerate() {
                let mut spans = vec![Span::raw(if i == 0 { "• " } else { "  " })];
                spans.extend(l.spans);
                out.push(Line::from(spans));
            }
        }
    }
    for key in o.keys().filter(|k| {
        !["evidence", "scope", "checks", "risks", "rollback", "open"].contains(&k.as_str())
    }) {
        out.push(Line::from(vec![
            Span::styled(format!("{key}: "), Style::new().fg(TEAL)),
            Span::styled(scalar(&o[key]), Style::new().fg(TEXT)),
        ]));
    }
    out
}

/// The GraphQL operation a body carries (`issueCreate` in `mutation(...){issueCreate(...)`).
fn operation(args: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body(args).trim()).ok()?;
    let q = v.get("query")?.as_str()?;
    let after = q.find('{')? + 1;
    let name: String = q[after..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// The write's fields as lines: a GraphQL document shows its operation and variables; a JSON
/// object its keys; anything else the text as it is. Long text (a description, a message) is
/// rendered as Markdown under its key.
pub fn lines(tool: &str, args: &str, names: &HashMap<String, String>) -> Vec<Line<'static>> {
    let dim = Style::new().fg(DIM);
    let mut out = vec![];
    let calls = crate::service::calls_from_raw(args);
    if !calls.is_empty() {
        return batch_lines(&calls, names);
    }
    let text = body(args);
    let parsed: Option<Value> = serde_json::from_str(text.trim()).ok();
    match parsed {
        Some(Value::Object(o)) if o.contains_key("query") => {
            out.push(Line::from(vec![
                Span::styled("does: ", dim),
                Span::styled(
                    operation(args).unwrap_or_else(|| "a GraphQL request".into()),
                    Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  ({tool})"), dim),
            ]));
            if let Some(vars) = o.get("variables") {
                fields(vars, 0, names, &mut out);
            }
        }
        Some(v @ (Value::Object(_) | Value::Array(_))) => {
            out.push(Line::from(Span::styled(tool.to_string(), dim)));
            fields(&v, 0, names, &mut out);
        }
        _ => {
            out.push(Line::from(Span::styled(tool.to_string(), dim)));
            for l in text.lines() {
                out.push(Line::from(Span::styled(
                    l.to_string(),
                    Style::new().fg(TEXT),
                )));
            }
        }
    }
    out
}

/// One line per field, nested objects indented; a string with a newline or over 80 characters
/// goes under its key, rendered as Markdown.
fn fields(v: &Value, depth: usize, names: &HashMap<String, String>, out: &mut Vec<Line<'static>>) {
    let pad = "  ".repeat(depth);
    let key_style = Style::new().fg(TEAL);
    match v {
        Value::Object(o) => {
            for (k, v) in o {
                match v {
                    Value::Object(_) => {
                        out.push(Line::from(Span::styled(format!("{pad}{k}:"), key_style)));
                        fields(v, depth + 1, names, out);
                    }
                    Value::Array(a) if a.iter().any(|x| x.is_object()) => {
                        out.push(Line::from(Span::styled(format!("{pad}{k}:"), key_style)));
                        for x in a {
                            out.push(Line::from(Span::styled(format!("{pad}  -"), key_style)));
                            fields(x, depth + 2, names, out);
                        }
                    }
                    Value::String(s) if s.contains('\n') || s.chars().count() > 80 => {
                        out.push(Line::from(Span::styled(format!("{pad}{k}:"), key_style)));
                        for l in super::markdown::render(s) {
                            let mut spans = vec![Span::raw(format!("{pad}  "))];
                            spans.extend(l.spans);
                            out.push(Line::from(spans));
                        }
                    }
                    other => {
                        let mut spans = vec![
                            Span::styled(format!("{pad}{k}: "), key_style),
                            Span::styled(scalar(other), Style::new().fg(TEXT)),
                        ];
                        // An id the run has read a name for says the name too.
                        if let Some(n) = other.as_str().and_then(|s| names.get(s)) {
                            spans.push(Span::styled(format!("  ({n})"), Style::new().fg(TEAL)));
                        }
                        out.push(Line::from(spans));
                    }
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                out.push(Line::from(vec![
                    Span::styled(format!("{pad}- "), key_style),
                    Span::styled(scalar(x), Style::new().fg(TEXT)),
                ]));
            }
        }
        other => out.push(Line::from(Span::styled(
            scalar(other),
            Style::new().fg(TEXT),
        ))),
    }
}

fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_graphql_write_shows_its_operation_and_variables() {
        let args = "POST /graphql\nreason: no issue tracks it\n{\"query\":\"mutation($i:IssueCreateInput!){issueCreate(input:$i){success}}\",\"variables\":{\"i\":{\"teamId\":\"t1\",\"title\":\"Northstar: dedupe fixes\",\"description\":\"Taken over from Sam.\\n\\n- old import table still on\\n- 17 associations missing\"}}}";
        assert_eq!(label("POST /graphql", args), "issueCreate (POST /graphql)");
        let text: Vec<String> = lines("POST /graphql", args, &HashMap::new())
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert_eq!(text[0], "does: issueCreate  (POST /graphql)");
        assert!(text.contains(&"i:".to_string()), "{text:?}");
        assert!(
            text.contains(&"  title: Northstar: dedupe fixes".to_string()),
            "{text:?}"
        );
        assert!(
            text.iter().any(|l| l.contains("17 associations missing")),
            "{text:?}"
        );
        assert!(
            !text.iter().any(|l| l.contains("{\"query\"")),
            "no raw JSON"
        );
    }

    #[test]
    fn the_case_is_rendered_as_sections_and_kept_out_of_the_body() {
        let args = "DELETE /contacts/batch\nreason: blanks\ncase: {\"evidence\":[\"305 blank contacts\"],\"checks\":\"read back 20\",\"open\":[\"12 referenced by the portal?\"]}\n{\"ids\":[1,2,3]}";
        let text: Vec<String> = lines("DELETE /contacts/batch", args, &HashMap::new())
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert!(text.iter().any(|l| l == "ids: [1,2,3]"), "{text:?}");
        assert!(!text.iter().any(|l| l.contains("case:")), "{text:?}");
        let case: Vec<String> = case_lines(args)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert_eq!(case[0], "evidence (what was read)");
        assert_eq!(case[1], "• 305 blank contacts");
        assert!(case.contains(&"checks (what was tested)".to_string()));
        assert!(
            case.contains(&"• 12 referenced by the portal?".to_string()),
            "{case:?}"
        );
        let none: Vec<String> = case_lines("PATCH /x\nreason: r\n{}")
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert!(none[0].starts_with("no case made"));
    }

    #[test]
    fn a_plain_json_write_lists_its_fields() {
        let args = "POST /chat.postMessage\nreason: the update\n{\"channel\":\"U000EXAMPLE\",\"text\":\"Done today: …\"}";
        assert_eq!(
            label("POST /chat.postMessage", args),
            "POST /chat.postMessage"
        );
        let names = HashMap::from([("U000EXAMPLE".to_string(), "Example User".to_string())]);
        let text: Vec<String> = lines("POST /chat.postMessage", args, &names)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert_eq!(text[1], "channel: U000EXAMPLE  (Example User)");
        assert_eq!(text[2], "text: Done today: …");
    }
}
