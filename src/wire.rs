//! Reading recorded wire bytes: HTTP messages and server-sent-event frames.
//!
//! Numbers shown in the UI (tokens, stop reasons, models) are parsed from the `raw` bytes with
//! these functions, so each one traces back to bytes that were actually on the wire.

use serde_json::Value;

/// The body of a recorded HTTP message: everything after the blank line ending the headers.
/// Returns the whole input when there is no header block.
pub fn http_body(raw: &[u8]) -> &[u8] {
    for sep in [&b"\r\n\r\n"[..], &b"\n\n"[..]] {
        if let Some(i) = raw.windows(sep.len()).position(|w| w == sep) {
            return &raw[i + sep.len()..];
        }
    }
    raw
}

/// The body of a recorded HTTP message, parsed as JSON.
pub fn http_json(raw: &[u8]) -> Option<Value> {
    serde_json::from_slice(http_body(raw)).ok()
}

/// One server-sent-event frame: `event: <name>` plus `data: <json>` lines.
#[derive(Debug, Clone, PartialEq)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: Value,
}

/// Parse one SSE frame. Multiple `data:` lines are joined with `\n`, as the SSE spec says.
pub fn sse_frame(raw: &[u8]) -> Option<SseFrame> {
    let text = std::str::from_utf8(raw).ok()?;
    let mut event = None;
    let mut data = Vec::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("event:") {
            event = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("data:") {
            data.push(v.strip_prefix(' ').unwrap_or(v));
        }
    }
    let data = serde_json::from_str(&data.join("\n")).ok()?;
    Some(SseFrame { event, data })
}

/// Token counts as the Anthropic Messages format reports them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// Input tokens not served from cache.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
}

impl Usage {
    /// Every input token, cached or not.
    pub fn total_in(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    /// Overwrite with any counts present in a `usage` JSON object. The stream reports usage in
    /// `message_start` and again (updated) in `message_delta`; later values win.
    pub fn merge(&mut self, usage: &Value) {
        let get = |k: &str| usage.get(k).and_then(Value::as_u64);
        if let Some(v) = get("input_tokens") {
            self.input = v;
        }
        if let Some(v) = get("cache_read_input_tokens") {
            self.cache_read = v;
        }
        if let Some(v) = get("cache_creation_input_tokens") {
            self.cache_write = v;
        }
        if let Some(v) = get("output_tokens") {
            self.output = v;
        }
    }
}

/// The `usage` object inside a frame, wherever this frame type keeps it.
pub fn frame_usage(frame: &SseFrame) -> Option<&Value> {
    frame
        .data
        .get("usage")
        .or_else(|| frame.data.get("message").and_then(|m| m.get("usage")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_after_headers() {
        assert_eq!(http_body(b"POST / HTTP/1.1\r\nA: b\r\n\r\n{}"), b"{}");
        assert_eq!(http_body(b":status: 200\n\n{\"x\":1}"), b"{\"x\":1}");
    }

    #[test]
    fn frame_and_usage() {
        let raw = b"event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":97}}\n\n";
        let f = sse_frame(raw).unwrap();
        assert_eq!(f.event.as_deref(), Some("message_delta"));
        let mut u = Usage {
            input: 36,
            ..Default::default()
        };
        u.merge(frame_usage(&f).unwrap());
        assert_eq!((u.input, u.output), (36, 97));
    }
}
