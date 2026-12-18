//! ACP v1 (Agent Client Protocol) JSON-RPC 2.0 NDJSON frames over stdio.
//!
//! This module is pure: it only encodes and decodes bounded JSON values. It
//! never spawns a process, reads a path or decides a permission. The Node
//! driver treats every incoming frame as untrusted agent output and bounds
//! every decoded string.
//!
//! Vocabulary mirrors the ACP v1 contract used by `@agentclientprotocol/sdk`
//! 1.4 and the DSH `--profile acp` host: `initialize`, `session/new`,
//! `session/prompt`, `session/update` (notifications), `session/request_permission`
//! (agent-to-client requests), `session/cancel`, `session/close` and the
//! `PromptResponse` receipt.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

/// The ACP protocol version this driver speaks.
pub const ACP_PROTOCOL_VERSION: u64 = 1;
pub const CLIENT_NAME: &str = "loom-node";
/// Hard per-line bound on the child's stdout. An over-long line is a protocol
/// failure, never buffered without limit.
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Upper bound on a single decoded message text chunk.
pub const MAX_TEXT_CHUNK_BYTES: usize = 256 * 1024;

/// JSON-RPC 2.0 error object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into().chars().take(512).collect(),
        }
    }
}

/// One decoded inbound line from the agent.
#[derive(Clone, Debug)]
pub enum Incoming {
    /// A response to a request the Node sent.
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<RpcError>,
    },
    /// A JSON-RPC notification (no `id`).
    Notification { method: String, params: Value },
    /// An agent-to-client request that must receive a response with the same id.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
}

/// A request id assigned by the Node. Monotonic within one session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequestIds(u64);

impl RequestIds {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.saturating_add(1);
        self.0
    }
}

pub fn encode(value: &Value) -> Result<String> {
    let mut text = serde_json::to_string(value)?;
    text.push('\n');
    if text.len() > MAX_LINE_BYTES {
        bail!("outbound ACP frame exceeds the {MAX_LINE_BYTES} byte line bound");
    }
    Ok(text)
}

pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

pub fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","method":method,"params":params})
}

pub fn success_response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

pub fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message.chars().take(512).collect::<String>()}})
}

/// `initialize` params. The client explicitly advertises that it does **not**
/// proxy host filesystem or terminal access; every tool permission decision
/// goes through `session/request_permission` and the local fence.
pub fn initialize_params() -> Value {
    json!({
        "protocolVersion": ACP_PROTOCOL_VERSION,
        "clientInfo": {"name": CLIENT_NAME, "version": crate::NODE_BINARY_VERSION},
        "clientCapabilities": {
            "fs": {"readTextFile": false, "writeTextFile": false},
            "terminal": false
        }
    })
}

pub fn session_new_params(canonical_root: &str) -> Value {
    json!({"cwd": canonical_root, "mcpServers": []})
}

pub fn session_prompt_params(session_id: &str, prompt: &str) -> Value {
    json!({
        "sessionId": session_id,
        "prompt": [{"type": "text", "text": prompt}]
    })
}

pub fn session_cancel_params(session_id: &str) -> Value {
    json!({"sessionId": session_id})
}

pub fn session_close_params(session_id: &str) -> Value {
    json!({"sessionId": session_id})
}

/// Decode one NDJSON line. Non-JSON or structurally invalid frames are errors
/// that the driver treats as a protocol failure for that session.
pub fn decode_line(line: &str) -> Result<Incoming> {
    if line.len() > MAX_LINE_BYTES {
        bail!("ACP frame exceeds the {MAX_LINE_BYTES} byte line bound");
    }
    let value: Value = serde_json::from_str(line).context("ACP frame is not valid JSON")?;
    let object = value.as_object().context("ACP frame must be a JSON object")?;
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        bail!("ACP frame must declare jsonrpc 2.0");
    }
    let method = object.get("method").and_then(Value::as_str);
    let id = object.get("id").cloned();
    match (method, id) {
        (Some(method), Some(id)) => {
            if method.is_empty() || method.len() > 128 {
                bail!("ACP request method is missing or too long");
            }
            Ok(Incoming::Request {
                id,
                method: method.to_owned(),
                params: object.get("params").cloned().unwrap_or(Value::Null),
            })
        }
        (Some(method), None) => {
            if method.is_empty() || method.len() > 128 {
                bail!("ACP notification method is missing or too long");
            }
            Ok(Incoming::Notification {
                method: method.to_owned(),
                params: object.get("params").cloned().unwrap_or(Value::Null),
            })
        }
        (None, Some(id)) => {
            let error = object.get("error").filter(|v| !v.is_null()).map(|error| {
                RpcError {
                    code: error["code"].as_i64().unwrap_or(-32000),
                    message: error["message"]
                        .as_str()
                        .unwrap_or("agent returned an error")
                        .chars()
                        .take(512)
                        .collect(),
                }
            });
            let result = object.get("result").filter(|v| !v.is_null()).cloned();
            if result.is_none() && error.is_none() {
                bail!("ACP response carries neither result nor error");
            }
            Ok(Incoming::Response { id, result, error })
        }
        (None, None) => bail!("ACP frame has neither method nor id"),
    }
}

/// `initialize` result projection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitializeResponse {
    pub protocol_version: u64,
    pub close_capable: bool,
}

pub fn decode_initialize_response(result: &Value) -> Result<InitializeResponse> {
    let protocol_version = result["protocolVersion"].as_u64().unwrap_or(0);
    if protocol_version == 0 {
        bail!("initialize response is missing a protocolVersion");
    }
    // ACP negotiates the highest version both sides speak; the Node only
    // speaks v1 so the agent must answer with v1.
    if protocol_version != ACP_PROTOCOL_VERSION {
        bail!("agent negotiated an unsupported ACP protocol version {protocol_version}");
    }
    let close_capable = result["agentCapabilities"]["sessionCapabilities"]["close"].is_object();
    Ok(InitializeResponse {
        protocol_version,
        close_capable,
    })
}

pub fn decode_session_id(result: &Value) -> Result<String> {
    let id = result["sessionId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
        .context("session/new response has no bounded sessionId")?;
    Ok(id.to_owned())
}

/// `PromptResponse.stopReason`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    Cancelled,
    Refusal,
    MaxTokens,
    MaxTurnRequests,
    Other(String),
}

impl StopReason {
    pub fn parse(result: &Value) -> Self {
        match result["stopReason"].as_str().unwrap_or_default() {
            "end_turn" => Self::EndTurn,
            "cancelled" => Self::Cancelled,
            "refusal" => Self::Refusal,
            "max_tokens" => Self::MaxTokens,
            "max_turn_requests" => Self::MaxTurnRequests,
            other => Self::Other(other.chars().take(64).collect()),
        }
    }
}

/// `session/update` payload variants the driver consumes. Any other update
/// variant is ignored (never echoed, never treated as a permission).
#[derive(Clone, Debug)]
pub enum SessionUpdate {
    AgentMessageChunk(String),
    AgentThoughtChunk { chars: usize },
    ToolCall { tool_call_id: String, kind: Option<String> },
    ToolCallUpdate { tool_call_id: String, status: Option<String> },
    UsageUpdate { used: u64, input_tokens: Option<u64>, output_tokens: Option<u64> },
}

pub fn decode_session_update(params: &Value) -> Option<SessionUpdate> {
    let session_id = params.get("sessionId").and_then(Value::as_str)?;
    if session_id.is_empty() || session_id.len() > 256 {
        return None;
    }
    let update = params.get("update")?;
    match update["sessionUpdate"].as_str()? {
        "agent_message_chunk" => {
            // Only text content is collected; resource links/images are ignored.
            let content_type = update["content"].get("type").and_then(Value::as_str);
            if content_type.is_none_or(|kind| kind != "text") {
                return None;
            }
            let text = update["content"]["text"].as_str().unwrap_or_default();
            let mut bounded = String::new();
            for ch in text.chars() {
                if bounded.len() + ch.len_utf8() > MAX_TEXT_CHUNK_BYTES {
                    break;
                }
                bounded.push(ch);
            }
            Some(SessionUpdate::AgentMessageChunk(bounded))
        }
        "agent_thought_chunk" => {
            let text = update["content"]["text"].as_str().unwrap_or_default();
            Some(SessionUpdate::AgentThoughtChunk { chars: text.chars().count() })
        }
        "tool_call" => {
            let id = update["toolCallId"].as_str().filter(|id| !id.is_empty() && id.len() <= 256)?;
            Some(SessionUpdate::ToolCall {
                tool_call_id: id.to_owned(),
                kind: update["kind"].as_str().map(|kind| kind.chars().take(64).collect()),
            })
        }
        "tool_call_update" => {
            let id = update["toolCallId"].as_str().filter(|id| !id.is_empty() && id.len() <= 256)?;
            Some(SessionUpdate::ToolCallUpdate {
                tool_call_id: id.to_owned(),
                status: update["status"].as_str().map(|status| status.chars().take(64).collect()),
            })
        }
        "usage_update" => {
            let used = update["used"].as_u64()?;
            let input_tokens = update["inputTokens"].as_u64();
            let output_tokens = update["outputTokens"].as_u64();
            Some(SessionUpdate::UsageUpdate { used, input_tokens, output_tokens })
        }
        _ => None,
    }
}

/// `session/request_permission` params projection. `rawInput` is retained only
/// inside the fence decision and never logged or reported.
#[derive(Clone, Debug)]
pub struct PermissionRequest {
    pub tool_call_id: String,
    pub title: Option<String>,
    pub kind: Option<String>,
    pub raw_input: Value,
    pub locations: Vec<String>,
    pub option_allow_once: Option<String>,
    pub option_reject_once: Option<String>,
    pub has_only_allow_always: bool,
}

pub fn decode_permission_request(params: &Value) -> Result<PermissionRequest> {
    let tool_call = params.get("toolCall").context("request_permission has no toolCall")?;
    let tool_call_id = tool_call["toolCallId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256)
        .context("request_permission toolCall has no bounded toolCallId")?
        .to_owned();
    let kind = tool_call["kind"].as_str().map(str::to_owned);
    let title = tool_call["title"].as_str().map(|t| t.chars().take(200).collect());
    let raw_input = tool_call.get("rawInput").cloned().unwrap_or(Value::Null);
    let mut locations = Vec::new();
    if let Some(entries) = tool_call.get("locations").and_then(Value::as_array) {
        for entry in entries {
            if let Some(path) = entry.get("path").and_then(Value::as_str) {
                if path.len() <= 4096 {
                    locations.push(path.to_owned());
                }
            }
        }
    }
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .context("request_permission has no options array")?;
    let mut option_allow_once = None;
    let mut option_reject_once = None;
    let mut has_only_allow_always = !options.is_empty();
    for option in options {
        let Some(id) = option["optionId"].as_str() else {
            continue;
        };
        if id.is_empty() || id.len() > 256 {
            continue;
        }
        match option["kind"].as_str() {
            Some("allow_once") if option_allow_once.is_none() => {
                option_allow_once = Some(id.to_owned());
                has_only_allow_always = false;
            }
            Some("reject_once") if option_reject_once.is_none() => {
                option_reject_once = Some(id.to_owned());
                has_only_allow_always = false;
            }
            Some("allow_once") | Some("reject_once") => {
                has_only_allow_always = false;
            }
            _ => {}
        }
    }
    Ok(PermissionRequest {
        tool_call_id,
        title,
        kind,
        raw_input,
        locations,
        option_allow_once,
        option_reject_once,
        has_only_allow_always,
    })
}

/// Build the JSON-RPC response to a `session/request_permission` request.
/// Never emits `allow_always`.
pub fn permission_response(id: &Value, decision: &PermissionDecision) -> Value {
    match decision {
        PermissionDecision::AllowOnce(option_id) => success_response(
            id,
            json!({"outcome":{"outcome":"selected","optionId":option_id}}),
        ),
        PermissionDecision::RejectOnce(option_id) => success_response(
            id,
            json!({"outcome":{"outcome":"selected","optionId":option_id}}),
        ),
        PermissionDecision::Cancelled => {
            success_response(id, json!({"outcome":{"outcome":"cancelled"}}))
        }
        PermissionDecision::Unsupported(reason) => error_response(id, -32602, reason),
    }
}

/// Deterministic local decision for one permission request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionDecision {
    AllowOnce(String),
    RejectOnce(String),
    Cancelled,
    Unsupported(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_response_notification_and_request_distinctly() {
        let response = decode_line(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#).unwrap();
        assert!(matches!(response, Incoming::Response { id: Value::Number(ref n), .. } if n.as_u64()==Some(1)));
        let notification = decode_line(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"secret"}}}}"#).unwrap();
        match notification {
            Incoming::Notification { method, params } => {
                assert_eq!(method, "session/update");
                assert!(matches!(decode_session_update(&params), Some(SessionUpdate::AgentThoughtChunk { chars: 6 })));
            }
            other => panic!("unexpected {other:?}"),
        }
        let request = decode_line(r#"{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{}}"#).unwrap();
        assert!(matches!(request, Incoming::Request { method, .. } if method == "session/request_permission"));
        assert!(decode_line(r#"{"jsonrpc":"1.0","id":1,"result":{}}"#).is_err());
        assert!(decode_line("not json").is_err());
        assert!(decode_line(r#"{"jsonrpc":"2.0","id":1}"#).is_err());
    }

    #[test]
    fn permission_projection_never_offers_allow_always_and_selects_once_options() {
        let params = json!({
            "sessionId":"s",
            "toolCall":{"toolCallId":"t1","kind":"edit","title":"write","rawInput":{"path":"a.txt"},"locations":[{"path":"a.txt"}]},
            "options":[
                {"optionId":"always","kind":"allow_always","name":"Always"},
                {"optionId":"once","kind":"allow_once","name":"Once"},
                {"optionId":"never","kind":"reject_once","name":"Never"}
            ]
        });
        let request = decode_permission_request(&params).unwrap();
        assert_eq!(request.option_allow_once.as_deref(), Some("once"));
        assert_eq!(request.option_reject_once.as_deref(), Some("never"));
        assert_eq!(request.locations, vec!["a.txt".to_owned()]);
        let response = permission_response(&json!(7), &PermissionDecision::AllowOnce("once".into()));
        assert_eq!(response["result"]["outcome"]["optionId"], "once");
        let reject = permission_response(&json!(7), &PermissionDecision::RejectOnce("never".into()));
        assert_eq!(reject["result"]["outcome"]["optionId"], "never");
        let cancelled = permission_response(&json!(7), &PermissionDecision::Cancelled);
        assert_eq!(cancelled["result"]["outcome"]["outcome"], "cancelled");
    }

    #[test]
    fn only_allow_always_options_are_flagged() {
        let params = json!({
            "toolCall":{"toolCallId":"t1"},
            "options":[{"optionId":"always","kind":"allow_always"}]
        });
        let request = decode_permission_request(&params).unwrap();
        assert!(request.has_only_allow_always);
        assert!(request.option_allow_once.is_none());
        assert!(request.option_reject_once.is_none());
    }

    #[test]
    fn initialize_must_negotiate_v1_and_report_close_capability() {
        let result = json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"close":{}}}});
        let decoded = decode_initialize_response(&result).unwrap();
        assert_eq!(decoded.protocol_version, 1);
        assert!(decoded.close_capable);
        assert!(decode_initialize_response(&json!({"protocolVersion":2})).is_err());
        assert!(decode_initialize_response(&json!({})).is_err());
    }
}
