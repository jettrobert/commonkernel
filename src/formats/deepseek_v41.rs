//! DeepSeek-V4.1's prompt format, ported from DeepSeek's own `encoding/encoding.py`
//! (deepseek-ai/DeepSeek-V4.1-Flash-1017 on Hugging Face, revision `REVISION`, MIT licence).
//!
//! It turns a Messages API request into the exact text the model reads, and a reply into the
//! exact text it wrote, so both can be counted with DeepSeek's tokenizer and compared with the
//! billed `usage`. Only the text paths are ported (no images, no tool namespaces, no internal
//! "task" tokens); `tests/deepseek_v41.rs` checks the port against DeepSeek's published cases.
//!
//! Every piece of output is tagged with where it came from (see `Origin`), so a view can show
//! what we sent, what DeepSeek adds, and what is format markup.

use serde_json::{Map, Value};

/// The Hugging Face revision the port follows.
pub const REVISION: &str = "1bae0e1088993b9b82de08f59de5be5a34e42170";
pub const NAME: &str = "DeepSeek-V4.1-Flash-1017";

const BOS: &str = "<｜begin▁of▁sentence｜>";
pub const EOS: &str = "<｜end▁of▁sentence｜>";
const THINK_START: &str = "<think>";
const THINK_END: &str = "</think>";
const DSML: &str = "｜DSML｜";
const SYSTEM_SP: &str = "<｜System｜>";
const USER_SP: &str = "<｜User｜>";
const ASSISTANT_SP: &str = "<｜Assistant｜>";
const CALLS: &str = " calls";
const INVOKE: &str = " invoke";
const PARAMETER: &str = " parameter";

/// "high" in DeepSeek's mapping (low 50, high 75, max 100), the default when none is given.
pub const DEFAULT_EFFORT: u32 = 75;

/// Where a piece of the model's text came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// From the request (system prompt, tool schemas, messages) or the model's own words.
    Ours,
    /// Text DeepSeek adds that the request never contained (effort line, tool-call how-to).
    Provider,
    /// Special tokens, role markers and tool-call markup.
    Format,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub origin: Origin,
    pub text: String,
}

/// A sequence of tagged pieces; `text()` is the exact string the model sees.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Rendered(pub Vec<Piece>);

impl Rendered {
    fn push(&mut self, origin: Origin, text: impl Into<String>) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        // Merge with the previous piece of the same origin, to keep the list short.
        if let Some(last) = self.0.last_mut()
            && last.origin == origin
        {
            last.text.push_str(&text);
            return;
        }
        self.0.push(Piece { origin, text });
    }

    fn extend(&mut self, other: Rendered) {
        for p in other.0 {
            self.push(p.origin, p.text);
        }
    }

    pub fn text(&self) -> String {
        self.0.iter().map(|p| p.text.as_str()).collect()
    }
}

/// `json.dumps(value, ensure_ascii=False)`: Python's separators (`", "`, `": "`) and key order
/// as given. The tool schemas go into the prompt this way, so this must match byte for byte.
pub fn to_json(value: &Value) -> String {
    struct Py;
    impl serde_json::ser::Formatter for Py {
        fn begin_array_value<W: ?Sized + std::io::Write>(
            &mut self,
            w: &mut W,
            first: bool,
        ) -> std::io::Result<()> {
            if first { Ok(()) } else { w.write_all(b", ") }
        }
        fn begin_object_key<W: ?Sized + std::io::Write>(
            &mut self,
            w: &mut W,
            first: bool,
        ) -> std::io::Result<()> {
            if first { Ok(()) } else { w.write_all(b", ") }
        }
        fn begin_object_value<W: ?Sized + std::io::Write>(
            &mut self,
            w: &mut W,
        ) -> std::io::Result<()> {
            w.write_all(b": ")
        }
    }
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, Py);
    serde::Serialize::serialize(value, &mut ser).expect("JSON values always serialize");
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

/// A message in DeepSeek's internal shape (OpenAI-like), as `encoding.py` consumes it.
#[derive(Debug, Clone, Default)]
pub struct Message {
    pub role: String,
    pub content: String,
    /// For system messages: tool schemas `{name, description, parameters}`.
    pub tools: Vec<Value>,
    /// For assistant messages.
    pub reasoning: String,
    pub tool_calls: Vec<(String, Map<String, Value>)>,
    /// For user messages after merging: text and tool results, in order.
    pub blocks: Vec<UserBlock>,
}

#[derive(Debug, Clone)]
pub enum UserBlock {
    Text(String),
    ToolResult(String),
}

/// Text of a content field that may be a string or a list of `{type: text}` blocks.
fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

/// A Messages API request body as DeepSeek-V4.1 messages: system + tools first, tool results
/// merged into the following user turn (V4.1 has no separate tool role).
pub fn from_messages_api(body: &Value) -> Vec<Message> {
    let mut out = vec![];
    let tools: Vec<Value> = body
        .get("tools")
        .and_then(|t| t.as_array())
        .map(|ts| {
            ts.iter()
                .map(|t| {
                    let mut f = Map::new();
                    f.insert("name".into(), t.get("name").cloned().unwrap_or(Value::Null));
                    f.insert(
                        "description".into(),
                        t.get("description")
                            .cloned()
                            .unwrap_or(Value::String(String::new())),
                    );
                    f.insert(
                        "parameters".into(),
                        t.get("input_schema").cloned().unwrap_or(Value::Null),
                    );
                    Value::Object(f)
                })
                .collect()
        })
        .unwrap_or_default();
    let system = body.get("system").map(text_of).unwrap_or_default();
    if !system.is_empty() || !tools.is_empty() {
        out.push(Message {
            role: "system".into(),
            content: system,
            tools,
            ..Default::default()
        });
    }
    for m in body
        .get("messages")
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
    {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or_default();
        let content = m.get("content").cloned().unwrap_or(Value::Null);
        if role == "assistant" {
            let mut msg = Message {
                role: "assistant".into(),
                ..Default::default()
            };
            match &content {
                Value::String(s) => msg.content = s.clone(),
                Value::Array(blocks) => {
                    for b in blocks {
                        match b.get("type").and_then(|t| t.as_str()) {
                            Some("thinking") => msg.reasoning.push_str(
                                b.get("thinking")
                                    .and_then(|t| t.as_str())
                                    .unwrap_or_default(),
                            ),
                            Some("text") => msg.content.push_str(
                                b.get("text").and_then(|t| t.as_str()).unwrap_or_default(),
                            ),
                            Some("tool_use") => msg.tool_calls.push((
                                b.get("name")
                                    .and_then(|n| n.as_str())
                                    .unwrap_or_default()
                                    .to_string(),
                                b.get("input")
                                    .and_then(|i| i.as_object())
                                    .cloned()
                                    .unwrap_or_default(),
                            )),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            out.push(msg);
            continue;
        }
        // A user turn: its text and tool results, merged into the previous user turn when that
        // one held only tool results (as `merge_tool_messages` does).
        let mut blocks = vec![];
        match &content {
            Value::String(s) => blocks.push(UserBlock::Text(s.clone())),
            Value::Array(items) => {
                for b in items {
                    match b.get("type").and_then(|t| t.as_str()) {
                        Some("tool_result") => blocks.push(UserBlock::ToolResult(text_of(
                            b.get("content").unwrap_or(&Value::Null),
                        ))),
                        Some("text") => blocks.push(UserBlock::Text(
                            b.get("text")
                                .and_then(|t| t.as_str())
                                .unwrap_or_default()
                                .into(),
                        )),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        out.push(Message {
            role: "user".into(),
            blocks,
            ..Default::default()
        });
    }
    out
}

fn tools_block(tools: &[Value]) -> Rendered {
    let mut r = Rendered::default();
    let schemas: Vec<String> = tools.iter().map(to_json).collect();
    let how_to = format!(
        "## Tools\n\nYou have access to a set of tools to help answer the user's question. You can invoke tools by writing a \"<{DSML}{CALLS}>\" block like the following:\n\n\
<{DSML}{CALLS}>\n<{DSML}{INVOKE} name=\"$TOOL_NAME\">\n<{DSML}{PARAMETER} name=\"$PARAMETER_NAME\" string=\"true|false\">$PARAMETER_VALUE</{DSML}{PARAMETER}>\n...\n</{DSML}{INVOKE}>\n<{DSML}{INVOKE} name=\"$TOOL_NAME2\">\n...\n</{DSML}{INVOKE}>\n</{DSML}{CALLS}>\n\n\
String parameters should be specified as is and set `string=\"true\"`. For all other types (numbers, booleans, arrays, objects), pass the value in JSON format and set `string=\"false\"`.\n\n\
If thinking_mode is enabled (triggered by {THINK_START}), you MUST output your complete reasoning inside {THINK_START}...{THINK_END} BEFORE any tool calls or final response.\n\n\
Otherwise, output directly after {THINK_END} with tool calls or final response.\n\n### Available Tool Schemas\n\n"
    );
    r.push(Origin::Provider, how_to);
    r.push(Origin::Ours, schemas.join("\n"));
    r.push(
        Origin::Provider,
        "\n\nYou MUST strictly follow the above defined tool name and parameter schemas to invoke tool calls.\n",
    );
    r
}

/// Tool calls as the model writes them (the API turns this into JSON).
pub fn tool_calls(calls: &[(String, Map<String, Value>)]) -> Rendered {
    let mut r = Rendered::default();
    r.push(Origin::Format, format!("\n\n<{DSML}{CALLS}>\n"));
    for (i, (name, args)) in calls.iter().enumerate() {
        if i > 0 {
            r.push(Origin::Format, "\n");
        }
        r.push(Origin::Format, format!("<{DSML}{INVOKE} name=\""));
        r.push(Origin::Ours, name.clone());
        r.push(Origin::Format, "\">\n");
        for (j, (k, v)) in args.iter().enumerate() {
            if j > 0 {
                r.push(Origin::Format, "\n");
            }
            let is_str = v.is_string();
            r.push(Origin::Format, format!("<{DSML}{PARAMETER} name=\""));
            r.push(Origin::Ours, k.clone());
            r.push(Origin::Format, format!("\" string=\"{is_str}\">"));
            r.push(
                Origin::Ours,
                v.as_str().map(String::from).unwrap_or_else(|| to_json(v)),
            );
            r.push(Origin::Format, format!("</{DSML}{PARAMETER}>"));
        }
        r.push(Origin::Format, format!("\n</{DSML}{INVOKE}>"));
    }
    r.push(Origin::Format, format!("\n</{DSML}{CALLS}>"));
    r
}

/// The index of the last user turn that carries text (tool-result-only turns don't count).
fn last_user_index(msgs: &[Message]) -> Option<usize> {
    msgs.iter().rposition(|m| {
        m.role == "user"
            && (m.blocks.is_empty() || m.blocks.iter().any(|b| matches!(b, UserBlock::Text(_))))
    })
}

/// The prompt the model reads for these messages (thinking mode or not), ending with the
/// assistant header it continues from. Mirrors `encode_messages` for text-only input.
pub fn encode_prompt(msgs: &[Message], thinking: bool, effort: u32) -> Rendered {
    // Consecutive user turns are one turn in V4.1 (tool results merged with the next text).
    let mut merged: Vec<Message> = vec![];
    for m in msgs {
        if m.role == "user"
            && let Some(prev) = merged.last_mut()
            && prev.role == "user"
        {
            prev.blocks.extend(m.blocks.clone());
            continue;
        }
        merged.push(m.clone());
    }
    let msgs = merged;
    // Earlier thinking is kept when tools are defined, dropped otherwise.
    let has_tools = msgs.iter().any(|m| !m.tools.is_empty());
    let drop_thinking = !has_tools;
    let last_user = last_user_index(&msgs);

    let mut r = Rendered::default();
    r.push(Origin::Format, BOS);
    for (i, m) in msgs.iter().enumerate() {
        if i == 0 && (thinking || m.role == "system") {
            r.push(Origin::Format, SYSTEM_SP);
        }
        if i == 0 && thinking {
            r.push(
                Origin::Provider,
                format!("Reasoning Effort: {effort} (range 1-100, the higher the value, the more thorough the reasoning)\n\n"),
            );
        }
        match m.role.as_str() {
            "system" => {
                r.push(Origin::Ours, m.content.clone());
                if !m.tools.is_empty() {
                    r.push(Origin::Format, "\n\n");
                    r.extend(tools_block(&m.tools));
                }
            }
            "user" => {
                r.push(Origin::Format, USER_SP);
                for (j, b) in m.blocks.iter().enumerate() {
                    if j > 0 {
                        r.push(Origin::Format, "\n\n");
                    }
                    match b {
                        UserBlock::Text(t) => r.push(Origin::Ours, t.clone()),
                        UserBlock::ToolResult(t) => {
                            r.push(Origin::Format, "<tool_result>");
                            r.push(Origin::Ours, t.clone());
                            r.push(Origin::Format, "</tool_result>");
                        }
                    }
                }
            }
            "assistant" => {
                let keep = !drop_thinking || last_user.is_none_or(|lu| i > lu);
                if thinking && keep {
                    r.push(Origin::Ours, m.reasoning.clone());
                    r.push(Origin::Format, THINK_END);
                }
                r.push(Origin::Ours, m.content.clone());
                if !m.tool_calls.is_empty() {
                    r.extend(tool_calls(&m.tool_calls));
                }
                r.push(Origin::Format, EOS);
            }
            _ => {}
        }
        // Header for the assistant's next turn, after a user turn that ends the prompt or is
        // followed by an assistant turn.
        let next_is_assistant_or_end = msgs.get(i + 1).is_none_or(|n| n.role == "assistant");
        if m.role == "user" && next_is_assistant_or_end {
            r.push(Origin::Format, ASSISTANT_SP);
            if thinking {
                let open = !drop_thinking || last_user.is_none_or(|lu| i >= lu);
                r.push(Origin::Format, if open { THINK_START } else { THINK_END });
            } else {
                r.push(Origin::Format, THINK_END);
            }
        }
    }
    r
}

/// What the model wrote for one reply: thinking, `</think>`, the answer, tool calls, and the
/// end token (which DeepSeek does not bill).
pub fn encode_reply(
    reasoning: &str,
    answer: &str,
    calls: &[(String, Map<String, Value>)],
    thinking: bool,
) -> Rendered {
    let mut r = Rendered::default();
    if thinking {
        r.push(Origin::Ours, reasoning);
        r.push(Origin::Format, THINK_END);
    }
    r.push(Origin::Ours, answer);
    if !calls.is_empty() {
        r.extend(tool_calls(calls));
    }
    r.push(Origin::Format, EOS);
    r
}
