//! Parsers for each CLI's streaming JSON output, turning one line into deltas / ids / errors.
//! Kept pure (no I/O) so they are unit-tested against real captured lines.

use serde_json::Value;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct LineResult {
    pub delta: Option<String>,
    /// Final full text (when the CLI sends the whole answer at the end)
    pub final_text: Option<String>,
    pub resume_id: Option<String>,
    pub error: Option<String>,
    pub status: Option<String>,
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
}

fn text_blocks(content: &Value) -> String {
    match content {
        Value::String(t) => t.clone(),
        Value::Array(items) => items
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<String>(),
        _ => String::new(),
    }
}

/// Claude Code `--output-format stream-json --include-partial-messages`
pub fn claude(line: &str) -> LineResult {
    let mut r = LineResult::default();
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return r;
    };
    r.resume_id = s(&v, "session_id");
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "stream_event" => {
            let ev = v.get("event").cloned().unwrap_or(Value::Null);
            if ev.get("type").and_then(Value::as_str) == Some("content_block_delta") {
                r.delta = ev
                    .pointer("/delta/text")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
        }
        "system" if v.get("subtype").and_then(Value::as_str) == Some("api_retry") => {
            let code = v.get("error_status").and_then(Value::as_i64).unwrap_or(0);
            if code == 401 || code == 403 {
                r.error = Some(format!(
                    "{} {}",
                    code,
                    s(&v, "error").unwrap_or_else(|| "authentication_failed".into())
                ));
            } else {
                r.status = Some("Claude is retrying…".into());
            }
        }
        "result" => {
            if v.get("is_error").and_then(Value::as_bool) == Some(true) {
                r.error = s(&v, "result").or_else(|| Some("Claude returned an error".into()));
            } else {
                r.final_text = s(&v, "result");
            }
        }
        _ => {}
    }
    r
}

/// Codex `exec --json`
pub fn codex(line: &str) -> LineResult {
    let mut r = LineResult::default();
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return r;
    };
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "thread.started" => r.resume_id = s(&v, "thread_id"),
        "item.agent_message.delta" | "response.output_text.delta" => r.delta = s(&v, "delta"),
        "item.completed" => {
            if v.pointer("/item/type").and_then(Value::as_str) == Some("agent_message") {
                r.final_text = v
                    .pointer("/item/text")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
        }
        "error" | "turn.failed" => {
            r.error = s(&v, "message")
                .or_else(|| {
                    v.pointer("/error/message")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .or_else(|| Some(line.to_string()));
        }
        _ => {}
    }
    r
}

/// Antigravity `agy --output-format=stream-json`
pub fn antigravity(line: &str) -> LineResult {
    let mut r = LineResult::default();
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return r;
    };
    r.resume_id = s(&v, "conversation_id").or_else(|| s(&v, "session_id"));
    let name = v
        .get("event")
        .or_else(|| v.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match name {
        "step_update" => {
            let su = v.get("step_update").cloned().unwrap_or(Value::Null);
            if r.resume_id.is_none() {
                r.resume_id = s(&su, "conversation_id");
            }
            if su.get("step_type").and_then(Value::as_str) == Some("agent_response") {
                r.delta = s(&su, "text_delta");
            }
        }
        "result" => match v.get("result") {
            Some(Value::Object(_)) => {
                let res = &v["result"];
                if r.resume_id.is_none() {
                    r.resume_id = s(res, "conversation_id");
                }
                if res.get("status").and_then(Value::as_str) == Some("ERROR")
                    || res.get("error").is_some_and(|e| !e.is_null())
                {
                    r.error = s(res, "error")
                        .or_else(|| s(res, "response"))
                        .or_else(|| Some("Antigravity error".into()));
                } else {
                    r.final_text = s(res, "response");
                }
            }
            Some(Value::String(t)) if !t.is_empty() => r.final_text = Some(t.clone()),
            _ => {}
        },
        "content_block_delta" => {
            r.delta = v
                .pointer("/delta/text")
                .and_then(Value::as_str)
                .map(str::to_string)
        }
        "assistant" => {
            let t = text_blocks(v.pointer("/message/content").unwrap_or(&Value::Null));
            if !t.is_empty() {
                r.final_text = Some(t);
            }
        }
        _ => {
            if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
                r.error = Some(
                    e.get("message")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| e.to_string()),
                );
            }
        }
    }
    r
}

/// OpenCode `run --format json`
pub fn opencode(line: &str) -> LineResult {
    let mut r = LineResult::default();
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return r;
    };
    r.resume_id = s(&v, "sessionID");
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => {
            r.delta = v
                .pointer("/part/text")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| s(&v, "text"))
        }
        "error" => {
            r.error = v
                .get("error")
                .map(|e| {
                    e.get("message")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| e.as_str().map(str::to_string))
                        .unwrap_or_else(|| e.to_string())
                })
                .or_else(|| Some("OpenCode error".into()));
        }
        _ => {}
    }
    r
}

/// Grok `--output-format streaming-messages-json` (Anthropic Messages wire format) and
/// `streaming-json` (ACP session updates). Both are accepted.
pub fn grok(line: &str) -> LineResult {
    let mut r = LineResult::default();
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return r;
    };
    // `streaming-json` events may be JSON-RPC notifications: {"method":"session/update","params":{...}}.
    let v = match v.get("params") {
        Some(p) if v.get("method").is_some() => p.clone(),
        _ => v,
    };
    r.resume_id = s(&v, "session_id").or_else(|| s(&v, "sessionId"));
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "error" => r.error = s(&v, "message").or_else(|| Some(line.to_string())),
        "content_block_delta" => {
            r.delta = v
                .pointer("/delta/text")
                .and_then(Value::as_str)
                .map(str::to_string)
        }
        "stream_event" => {
            r.delta = v
                .pointer("/event/delta/text")
                .and_then(Value::as_str)
                .map(str::to_string)
        }
        "assistant" | "message" => {
            let t = text_blocks(
                v.pointer("/message/content")
                    .or_else(|| v.get("content"))
                    .unwrap_or(&Value::Null),
            );
            if !t.is_empty() {
                r.final_text = Some(t);
            }
        }
        _ => {
            // ACP: {"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"..."}}
            let upd = v.get("update").unwrap_or(&v);
            if upd.get("sessionUpdate").and_then(Value::as_str) == Some("agent_message_chunk") {
                r.delta = upd
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
        }
    }
    r
}

/// GitHub Copilot `-p ... --output-format json`
pub fn copilot(line: &str) -> LineResult {
    let mut r = LineResult::default();
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        // Plain-text fallback: treat as content
        if !line.trim().is_empty() {
            r.delta = Some(format!("{line}\n"));
        }
        return r;
    };
    r.resume_id = s(&v, "sessionId").or_else(|| s(&v, "session_id"));
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "error" => r.error = s(&v, "message").or_else(|| Some(line.to_string())),
        "assistant.message_delta" | "message_delta" | "delta" => {
            r.delta = s(&v, "delta").or_else(|| {
                v.pointer("/data/deltaContent")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        }
        "assistant.message" | "message" | "result" => {
            r.final_text = s(&v, "content")
                .or_else(|| {
                    v.pointer("/data/content")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .or_else(|| s(&v, "result"))
        }
        _ => {}
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_stream() {
        let d = claude(
            r#"{"type":"stream_event","session_id":"s1","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}"#,
        );
        assert_eq!(d.delta.as_deref(), Some("Hel"));
        assert_eq!(d.resume_id.as_deref(), Some("s1"));
        let e = claude(
            r#"{"type":"system","subtype":"api_retry","attempt":2,"error_status":403,"error":"authentication_failed","session_id":"x"}"#,
        );
        assert!(e.error.unwrap().contains("403"));
        let f =
            claude(r#"{"type":"result","subtype":"success","is_error":false,"result":"Hello"}"#);
        assert_eq!(f.final_text.as_deref(), Some("Hello"));
    }

    #[test]
    fn codex_stream() {
        assert_eq!(
            codex(r#"{"type":"thread.started","thread_id":"t-1"}"#)
                .resume_id
                .as_deref(),
            Some("t-1")
        );
        assert_eq!(
            codex(r#"{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"hi"}}"#).final_text.as_deref(),
            Some("hi")
        );
        assert!(codex(
            r#"{"type":"turn.failed","error":{"message":"Unsupported value: 'minimal'"}}"#
        )
        .error
        .is_some());
    }

    #[test]
    fn antigravity_stream() {
        let r = antigravity(
            r#"{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"hin"}}"#,
        );
        assert_eq!(r.final_text.as_deref(), Some("hin"));
        assert_eq!(r.resume_id.as_deref(), Some("c1"));
        let d = antigravity(
            r#"{"event":"step_update","step_update":{"conversation_id":"c1","step_type":"agent_response","text_delta":"Gau"}}"#,
        );
        assert_eq!(d.delta.as_deref(), Some("Gau"));
        let e = antigravity(
            r#"{"event":"result","result":{"status":"ERROR","error":"stream input content block type \"image\" is not supported"}}"#,
        );
        assert!(e.error.unwrap().contains("not supported"));
    }

    #[test]
    fn opencode_and_grok_stream() {
        let o = opencode(r#"{"type":"text","sessionID":"ses_1","part":{"text":"Hi"}}"#);
        assert_eq!(
            (o.delta.as_deref(), o.resume_id.as_deref()),
            (Some("Hi"), Some("ses_1"))
        );
        assert!(grok(r#"{"type":"error","message":"Not signed in. To authenticate without a browser, run: grok login --device-code"}"#).error.is_some());
        assert_eq!(
            grok(r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"Yo"}}"#)
                .delta
                .as_deref(),
            Some("Yo")
        );
        assert_eq!(
            grok(
                r#"{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"acp"}}"#
            )
            .delta
            .as_deref(),
            Some("acp")
        );
        // `streaming-json` wraps ACP updates in a session/update notification.
        let wrapped = grok(
            r#"{"method":"session/update","params":{"sessionId":"g-9","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}"#,
        );
        assert_eq!(wrapped.delta.as_deref(), Some("hi"));
        assert_eq!(wrapped.resume_id.as_deref(), Some("g-9"));
    }
}
