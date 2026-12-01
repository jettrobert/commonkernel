//! The DeepSeek-V4.1 format port against DeepSeek's own published test cases
//! (tests/fixtures/deepseek_v41/, see its README), byte for byte, and the Rust tokenizer
//! against counts from DeepSeek's tokenizer in Python.

use commonkernel::formats::{self, deepseek_v41 as v41};
use serde_json::{Map, Value};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/deepseek_v41");

fn read(name: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURES}/{name}")).unwrap()
}

/// DeepSeek's test inputs are in OpenAI's shape; turn them into the port's messages the way
/// `encoding.py`'s `load_cases` + `merge_tool_messages` do.
fn messages(case: &Value) -> Vec<v41::Message> {
    let list = case.get("messages").unwrap_or(case).as_array().unwrap();
    let tools: Vec<Value> = case
        .get("tools")
        .and_then(|t| t.as_array())
        .map(|ts| ts.iter().map(|t| t["function"].clone()).collect())
        .unwrap_or_default();
    list.iter()
        .enumerate()
        .map(|(i, m)| {
            let s = |k: &str| {
                m.get(k)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            match m["role"].as_str().unwrap() {
                "system" => v41::Message {
                    role: "system".into(),
                    content: s("content"),
                    tools: if i == 0 { tools.clone() } else { vec![] },
                    ..Default::default()
                },
                "assistant" => v41::Message {
                    role: "assistant".into(),
                    content: s("content"),
                    reasoning: s("reasoning_content"),
                    tool_calls: m
                        .get("tool_calls")
                        .and_then(|t| t.as_array())
                        .into_iter()
                        .flatten()
                        .map(|tc| {
                            let args: Map<String, Value> =
                                serde_json::from_str(tc["function"]["arguments"].as_str().unwrap())
                                    .unwrap();
                            (tc["function"]["name"].as_str().unwrap().to_string(), args)
                        })
                        .collect(),
                    ..Default::default()
                },
                "tool" => v41::Message {
                    role: "user".into(),
                    blocks: vec![v41::UserBlock::ToolResult(s("content"))],
                    ..Default::default()
                },
                _ => v41::Message {
                    role: "user".into(),
                    blocks: vec![v41::UserBlock::Text(s("content"))],
                    ..Default::default()
                },
            }
        })
        .collect()
}

#[test]
fn case_1_thinking_with_tools_matches_byte_for_byte() {
    let case: Value = serde_json::from_str(&read("test_input_1.json")).unwrap();
    let got = v41::encode_prompt(&messages(&case), true, v41::DEFAULT_EFFORT).text();
    assert_eq!(got, read("test_output_1.txt"));
}

#[test]
fn case_2_chat_without_tools_matches_byte_for_byte() {
    let case: Value = serde_json::from_str(&read("test_input_2.json")).unwrap();
    let got = v41::encode_prompt(&messages(&case), false, v41::DEFAULT_EFFORT).text();
    assert_eq!(got, read("test_output_2.txt"));
}

#[test]
fn origins_cover_the_text_and_mark_what_deepseek_adds() {
    let case: Value = serde_json::from_str(&read("test_input_1.json")).unwrap();
    let r = v41::encode_prompt(&messages(&case), true, v41::DEFAULT_EFFORT);
    let provider: String =
        r.0.iter()
            .filter(|p| p.origin == v41::Origin::Provider)
            .map(|p| p.text.as_str())
            .collect();
    assert!(provider.starts_with("Reasoning Effort: 75"));
    assert!(provider.contains("## Tools"));
    assert!(
        !provider.contains("get_weather"),
        "the schemas are ours, not DeepSeek's"
    );
}

/// Needs `commonkernel formats fetch` to have been run; otherwise says so and passes.
#[test]
fn rust_tokenizer_counts_like_deepseeks_python_tokenizer() {
    let f = formats::for_model("deepseek-v4-flash").unwrap();
    let Some(tok) = formats::tokenizer(f) else {
        eprintln!("skipped: tokenizer not fetched (run `commonkernel formats fetch`)");
        return;
    };
    // Counted with DeepSeek's tokenizer.json via Python `tokenizers` 0.22.2.
    assert_eq!(formats::count(&tok, &read("test_output_1.txt")), 548);
    assert_eq!(formats::count(&tok, &read("test_output_2.txt")), 40);
}
