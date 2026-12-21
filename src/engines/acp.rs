//! Shared ACP transcript and permission decoding. Session negotiation stays engine specific.
use std::collections::HashMap;
use serde_json::{json, Value};
use super::{Block, Emitter, EngineEvent, PermOption, ToolStatus};

#[derive(Default)]
pub struct Stream {
    text_buf: String,
    think_buf: String,
    pub perms: HashMap<String, (Value, Vec<PermOption>)>,
}

impl Stream {
    pub fn flush_text(&mut self, em: &Emitter) {
        if !self.think_buf.is_empty() {
            let t = std::mem::take(&mut self.think_buf);
            em.emit(EngineEvent::Thinking { text: t, parent: None });
        }
        if !self.text_buf.is_empty() {
            let t = std::mem::take(&mut self.text_buf);
            em.emit(EngineEvent::Text { text: t, parent: None });
        }
    }

    pub fn on_update(&mut self, em: &Emitter, u: &Value) {

        let kind = u.get("sessionUpdate").and_then(|k| k.as_str()).unwrap_or("");
        let text = u
            .get("content")
            .filter(|c| c.get("type").and_then(|t| t.as_str()) == Some("text"))
            .and_then(|c| c.get("text"))
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        match kind {
            "agent_message_chunk" => {
                if !self.think_buf.is_empty() {
                    self.flush_text(em);
                }
                self.text_buf.push_str(&text);
                if !text.is_empty() {
                    em.emit(EngineEvent::Delta { block: Block::Text, text, parent: None });
                }
            }
            "agent_thought_chunk" => {
                if !self.text_buf.is_empty() {
                    self.flush_text(em);
                }
                self.think_buf.push_str(&text);
                if !text.is_empty() {
                    em.emit(EngineEvent::Delta { block: Block::Thinking, text, parent: None });
                }
            }
            "tool_call" => {
                self.flush_text(em);
                let id = u.get("toolCallId").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let title = u.get("title").and_then(|v| v.as_str()).map(String::from);
                let tk = u.get("kind").and_then(|v| v.as_str()).map(String::from);
                em.emit(EngineEvent::ToolCall {
                    id: id.clone(),
                    name: title.clone().or_else(|| tk.clone()).unwrap_or_else(|| "tool".into()),
                    input: u.get("rawInput").cloned().unwrap_or(json!({})),
                    title,
                    tool_kind: tk,
                    parent: None,
                });
                match u.get("status").and_then(|s| s.as_str()) {
                    Some("completed") => em.emit(EngineEvent::ToolUpdate { id, status: Some(ToolStatus::Done), output: Some(acp_content(u)), title: None }),
                    Some("failed") => em.emit(EngineEvent::ToolUpdate { id, status: Some(ToolStatus::Failed), output: Some(acp_content(u)), title: None }),
                    _ => {}
                }
            }
            "tool_call_update" => {
                let id = u.get("toolCallId").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let status = match u.get("status").and_then(|s| s.as_str()) {
                    Some("completed") => Some(ToolStatus::Done),
                    Some("failed") => Some(ToolStatus::Failed),
                    Some(_) => Some(ToolStatus::Running),
                    None => None,
                };
                let out = acp_content(u);
                if status.is_some() || !out.is_empty() {
                    em.emit(EngineEvent::ToolUpdate {
                        id,
                        status,
                        output: if out.is_empty() { None } else { Some(out) },
                        title: u.get("title").and_then(|v| v.as_str()).map(String::from),
                    });
                }
            }
            "usage_update" | "response_completed" => {
                let usage = u.get("usage").unwrap_or(u);
                let ctx = ["contextTokens", "context_tokens", "totalTokens", "total_tokens"].iter().find_map(|k| usage.get(k).and_then(|v| v.as_u64()));
                let win = ["contextWindow", "context_window"].iter().find_map(|k| usage.get(k).and_then(|v| v.as_u64())).unwrap_or(256_000);
                if let Some(c) = ctx {
                    em.emit(EngineEvent::Usage { context: Some(c), window: Some(win), input: None, output: None, cost: None });
                }
            }
            _ => {}
        }
    }

    pub fn on_permission(&mut self, em: &Emitter, msg: &Value) {
        let p = msg.get("params").cloned().unwrap_or(Value::Null);
        let tc = p.get("toolCall").cloned().unwrap_or(Value::Null);
        let rpc_id = msg.get("id").cloned().unwrap_or(Value::Null);
        let id = rpc_id.to_string();
        let options: Vec<PermOption> = p
            .get("options")
            .and_then(|o| o.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|o| PermOption {
                        option_id: o.get("optionId").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        kind: o.get("kind").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.perms.insert(id.clone(), (rpc_id, options.clone()));
        let title = tc.get("title").and_then(|v| v.as_str()).map(String::from);
        let tk = tc.get("kind").and_then(|v| v.as_str()).map(String::from);
        em.emit(EngineEvent::Permission {
            id,
            name: title.clone().or_else(|| tk.clone()).unwrap_or_else(|| "tool".into()),
            input: tc.get("rawInput").cloned().unwrap_or(json!({})),
            title,
            tool_kind: tk,
            options,
            parent: None,
        });
    }
}

fn acp_content(u: &Value) -> String {
    let mut parts: Vec<String> = vec![];
    if let Some(arr) = u.get("content").and_then(|c| c.as_array()) {
        for c in arr {
            match c.get("type").and_then(|t| t.as_str()) {
                Some("content") => {
                    if let Some(t) = c.get("content").filter(|cc| cc.get("type").and_then(|t| t.as_str()) == Some("text")).and_then(|cc| cc.get("text")).and_then(|t| t.as_str()) {
                        parts.push(t.to_string());
                    }
                }
                Some("diff") => parts.push(format!("diff {}", c.get("path").and_then(|p| p.as_str()).unwrap_or(""))),
                Some("terminal") => parts.push("[terminal]".into()),
                _ => {}
            }
        }
    }
    if parts.is_empty() {
        if let Some(r) = u.get("rawOutput") {
            parts.push(match r {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
        }
    }
    parts.join("\n")
}

/// The console's MCP endpoint as an ACP McpServer: streamable HTTP with the bearer token and the
/// agent's node id as headers (sent over the agent's stdin, never on its command line).
pub fn acp_mcp_server(url: &str, token: &str, node: &str) -> Value {
    json!({
        "type": "http",
        "name": "console",
        "url": url,
        "headers": [
            {"name": "Authorization", "value": format!("Bearer {token}")},
            {"name": "X-Console-Node", "value": node}
        ]
    })
}

/// The mcpServers of a session request: the console's server when the agent takes HTTP ones.
pub fn mcp_servers(http: bool, server: Option<&Value>) -> Value {
    match server {
        Some(s) if http => json!([s]),
        _ => json!([]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_mcp_server_for_acp() {
        let s = acp_mcp_server("http://127.0.0.1:4810/mcp", "tok", "a7");
        assert_eq!(s["type"], "http");
        assert_eq!(s["name"], "console");
        assert_eq!(s["url"], "http://127.0.0.1:4810/mcp");
        let h = s["headers"].as_array().unwrap();
        assert!(h.iter().any(|x| x["name"] == "Authorization" && x["value"] == "Bearer tok"));
        assert!(h.iter().any(|x| x["name"] == "X-Console-Node" && x["value"] == "a7"));
        // only when initialize said the agent takes HTTP MCP servers
        assert_eq!(mcp_servers(true, Some(&s)).as_array().unwrap().len(), 1);
        assert_eq!(mcp_servers(false, Some(&s)), json!([]));
        assert_eq!(mcp_servers(true, None), json!([]));
    }
}
