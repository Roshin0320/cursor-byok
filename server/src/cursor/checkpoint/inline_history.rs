//! Strict, one-time import of inline historical roots; runtime decoding stays unchanged.
use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::{
    model::{CanonicalMessage, MessageContent, Role},
    store::BlobId,
    Error, Result,
};

use super::messages;

pub(super) fn decode(roots: &[Vec<u8>]) -> Result<Vec<CanonicalMessage>> {
    let mut decoded = Vec::with_capacity(roots.len());
    let mut pending = HashMap::new();
    let mut seen = HashSet::new();
    let mut pending_ordinal = 0;
    for (ordinal, raw) in roots.iter().enumerate() {
        let mut import = || -> Result<CanonicalMessage> {
            let value = serde_json::from_slice(raw).map_err(|_| invalid("invalid JSON"))?;
            let normalized = normalize(value)?;
            let id = format!("cursor-root:{}:{ordinal}", BlobId::digest(raw).to_base64());
            let bytes = serde_json::to_vec(&normalized).map_err(|_| invalid("invalid message"))?;
            let mut message = messages::decode(&bytes, id.clone())
                .map_err(|_| invalid("invalid message content or replay state"))?;
            // Wire ids may classify origins, but imported identities always use the raw root.
            message.message_id = id;
            if message.role == Role::System && ordinal != 0 {
                return Err(invalid("system message must be first and unique"));
            }
            if message.role != Role::Tool && !pending.is_empty() {
                return Err(invalid("missing tool result before next message"));
            }
            match &message.content {
                MessageContent::Assistant { tool_calls, .. } => {
                    for call in tool_calls {
                        if !seen.insert(call.call_id.clone()) {
                            return Err(invalid("duplicate tool call"));
                        }
                        pending.insert(call.call_id.clone(), call.name.clone());
                    }
                    if !tool_calls.is_empty() {
                        pending_ordinal = ordinal;
                    }
                }
                MessageContent::ToolResult(result) => {
                    let name = pending
                        .remove(&result.call_id)
                        .ok_or_else(|| invalid("orphan or duplicate tool result"))?;
                    if name != result.name {
                        return Err(invalid("tool result name does not match call"));
                    }
                }
                _ => {}
            }
            Ok(message)
        };
        // All errors below contain fixed descriptions, never source JSON or decoder errors.
        decoded.push(import().map_err(|error| at(ordinal, error))?);
    }
    if !pending.is_empty() {
        return Err(at(
            pending_ordinal,
            invalid("missing tool result at end of history"),
        ));
    }
    Ok(decoded)
}

fn invalid(description: &'static str) -> Error {
    Error::Protocol(description.into())
}

fn at(ordinal: usize, error: Error) -> Error {
    let Error::Protocol(description) = error else {
        return Error::Protocol(format!("inline root {ordinal}: invalid message"));
    };
    Error::Protocol(format!("inline root {ordinal}: {description}"))
}

fn fields(value: &Value, allowed: &[&str]) -> Result<()> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("expected object"))?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid("unrecognized field"));
    }
    Ok(())
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("missing or invalid string field"))
}

fn identifier(value: &Value, key: &str) -> Result<()> {
    if string(value, key)?.is_empty() {
        return Err(invalid("empty tool identifier"));
    }
    Ok(())
}

// Only inert metadata emitted by the current codec is accepted. In particular,
// pending execution contracts and unknown provider metadata must not be discarded.
fn options(value: &Value) -> Result<()> {
    if let Some(options) = value.get("providerOptions") {
        fields(options, &["cursor"])?;
        if let Some(cursor) = options.get("cursor") {
            fields(cursor, &["modelName"])?;
            if cursor.get("modelName").is_some() {
                string(cursor, "modelName")?;
            }
        }
    }
    Ok(())
}

fn normalize(mut value: Value) -> Result<Value> {
    let role = string(&value, "role")?.to_owned();
    let legacy = value.get("content").is_some_and(Value::is_string);
    let allowed: &[&str] = match (role.as_str(), legacy) {
        ("assistant", true) => &[
            "role",
            "content",
            "id",
            "providerOptions",
            "tool_calls",
            "reasoning_content",
            "reasoning_signature",
        ],
        ("tool", true) => &[
            "role",
            "content",
            "id",
            "providerOptions",
            "name",
            "tool_call_id",
            "isError",
        ],
        ("system" | "user" | "assistant" | "tool", _) => {
            &["role", "content", "id", "providerOptions"]
        }
        _ => return Err(invalid("unknown role")),
    };
    fields(&value, allowed)?;
    options(&value)?;
    if value.get("id").is_some() {
        string(&value, "id")?;
    }
    if legacy {
        let text = string(&value, "content")?.to_owned();
        let mut parts = vec![json!({"type":"text", "text":text})];
        if role == "assistant" {
            if value.get("reasoning_content").is_some()
                || value.get("reasoning_signature").is_some()
            {
                let thinking = match value.get("reasoning_content") {
                    Some(_) => string(&value, "reasoning_content")?,
                    None => "",
                };
                let mut reasoning = json!({"type":"reasoning", "text":thinking});
                if value.get("reasoning_signature").is_some() {
                    reasoning["signature"] =
                        Value::String(string(&value, "reasoning_signature")?.into());
                }
                // Use the current codec to validate replay envelopes and retain opaque signatures.
                parts.insert(0, reasoning);
            }
            if let Some(calls) = value.get("tool_calls") {
                for call in calls
                    .as_array()
                    .ok_or_else(|| invalid("invalid tool calls"))?
                {
                    fields(call, &["id", "type", "function"])?;
                    identifier(call, "id")?;
                    if string(call, "type")? != "function" {
                        return Err(invalid("unknown tool call type"));
                    }
                    let function = &call["function"];
                    fields(function, &["name", "arguments"])?;
                    identifier(function, "name")?;
                    let args: Value = serde_json::from_str(string(function, "arguments")?)
                        .map_err(|_| invalid("invalid tool arguments JSON"))?;
                    parts.push(json!({"type":"tool-call", "toolCallId":call["id"],
                        "toolName":function["name"], "args":args}));
                }
            }
        } else if role == "tool" {
            identifier(&value, "name")?;
            identifier(&value, "tool_call_id")?;
            let is_error = match value.get("isError") {
                Some(flag) => flag
                    .as_bool()
                    .ok_or_else(|| invalid("invalid tool error flag"))?,
                None => false,
            };
            parts = vec![
                json!({"type":"tool-result", "toolCallId":value["tool_call_id"],
                "toolName":value["name"], "result":text, "isError":is_error}),
            ];
        }
        value["content"] = Value::Array(parts);
    }
    let parts = value["content"]
        .as_array()
        .ok_or_else(|| invalid("unknown content shape"))?;
    if role == "tool" && parts.len() != 1 {
        return Err(invalid("tool message must contain exactly one result"));
    }
    for part in parts {
        validate_part(&role, part)?;
    }
    Ok(value)
}

fn validate_part(role: &str, part: &Value) -> Result<()> {
    match (role, string(part, "type")?) {
        ("system" | "user" | "assistant", "text") => {
            fields(part, &["type", "text"])?;
            string(part, "text")?;
        }
        ("system" | "user", "image") => {
            fields(part, &["type", "image", "mimeType"])?;
            if part.get("image").is_none() {
                return Err(invalid("missing image content"));
            }
            // The shared message decoder validates both base64 and native Uint8Array bytes.
            string(part, "mimeType")?;
        }
        ("assistant", "reasoning") => {
            fields(part, &["type", "text", "signature", "providerOptions"])?;
            string(part, "text")?;
            if part.get("signature").is_some() {
                string(part, "signature")?;
            }
            options(part)?;
        }
        ("assistant", "tool-call") => {
            fields(part, &["type", "toolCallId", "toolName", "args"])?;
            identifier(part, "toolCallId")?;
            identifier(part, "toolName")?;
            if part.get("args").is_none() {
                return Err(invalid("missing tool arguments"));
            }
        }
        ("tool", "tool-result") => {
            fields(
                part,
                &[
                    "type",
                    "toolCallId",
                    "toolName",
                    "result",
                    "isError",
                    "experimental_content",
                ],
            )?;
            identifier(part, "toolCallId")?;
            identifier(part, "toolName")?;
            let text = string(part, "result")?;
            if part.get("isError").is_some_and(|flag| !flag.is_boolean()) {
                return Err(invalid("invalid tool error flag"));
            }
            if let Some(content) = part.get("experimental_content") {
                if *content != json!([{"type":"text", "text":text}]) {
                    return Err(invalid("unsupported tool result content"));
                }
            }
        }
        _ => return Err(invalid("unknown content part")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ContentPart;

    fn roots(values: Vec<Value>) -> Vec<Vec<u8>> {
        values
            .iter()
            .map(|value| serde_json::to_vec(value).unwrap())
            .collect()
    }

    fn assistant() -> Value {
        json!({"role":"assistant", "content":"calling both", "tool_calls":[
            {"id":"a", "type":"function", "function":{"name":"read", "arguments":"{\"path\":\"one\"}"}},
            {"id":"b", "type":"function", "function":{"name":"read", "arguments":"{\"path\":\"two\"}"}}
        ]})
    }

    fn result(id: &str) -> Value {
        json!({"role":"tool", "name":"read", "tool_call_id":id, "content":"output", "isError":true})
    }

    fn rejected(values: Vec<Value>, ordinal: usize, description: &str) {
        let error = decode(&roots(values)).unwrap_err().to_string();
        assert!(
            error.contains(&format!("inline root {ordinal}:")),
            "{error}"
        );
        assert!(error.contains(description), "{error}");
    }

    #[test]
    fn preserves_text_and_raw_root_identity_without_system() {
        let raw = roots(vec![
            json!({"role":"user", "content":"question"}),
            json!({"role":"assistant", "content":"answer\nexactly"}),
        ]);
        let messages = decode(&raw).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[0].content,
            MessageContent::Parts {
                parts: vec![ContentPart::Text {
                    text: "question".into()
                }]
            }
        );
        let MessageContent::Assistant { text, .. } = &messages[1].content else {
            panic!()
        };
        assert_eq!(text, "answer\nexactly");
        assert_eq!(
            messages[1].message_id,
            format!("cursor-root:{}:1", BlobId::digest(&raw[1]).to_base64())
        );
        assert_eq!(decode(&raw).unwrap(), messages);
        assert!(decode(&[]).unwrap().is_empty());
    }

    #[test]
    fn preserves_complete_multi_call_round_and_result_order() {
        let messages = decode(&roots(vec![
            assistant(),
            result("b"),
            result("a"),
            json!({"role":"assistant", "content":"done"}),
        ]))
        .unwrap();
        let MessageContent::Assistant {
            text,
            tool_calls,
            tool_round_id,
            ..
        } = &messages[0].content
        else {
            panic!()
        };
        assert_eq!(text, "calling both");
        assert!(tool_round_id.is_some());
        assert_eq!(tool_calls.len(), 2);
        for (index, call) in tool_calls.iter().enumerate() {
            assert_eq!(call.index, index);
            assert_eq!(call.name, "read");
            assert_eq!(
                call.arguments,
                json!({"path":if index == 0 {"one"} else {"two"}})
            );
        }
        for (index, id) in [(1, "b"), (2, "a")] {
            let MessageContent::ToolResult(result) = &messages[index].content else {
                panic!()
            };
            assert_eq!(result.call_id, id);
            assert_eq!(result.name, "read");
            assert_eq!(result.content, "output");
            assert!(result.is_error);
        }
    }

    #[test]
    fn system_is_optional_but_unique_and_first() {
        let system = json!({"role":"system", "content":"historical instructions"});
        assert_eq!(
            decode(&roots(vec![system.clone()])).unwrap()[0].role,
            Role::System
        );
        rejected(vec![system.clone(), system.clone()], 1, "system message");
        rejected(
            vec![json!({"role":"user", "content":"hi"}), system],
            1,
            "system message",
        );
    }

    #[test]
    fn rejects_incomplete_or_inconsistent_tool_rounds() {
        rejected(vec![result("a")], 0, "orphan");
        rejected(vec![assistant(), result("a"), result("a")], 2, "duplicate");
        rejected(vec![assistant(), result("a")], 0, "missing tool result");
        for role in ["user", "assistant"] {
            rejected(
                vec![assistant(), json!({"role":role, "content":"next"})],
                1,
                "missing tool result",
            );
        }
        let mut duplicate = assistant();
        duplicate["tool_calls"][1]["id"] = json!("a");
        rejected(vec![duplicate], 0, "duplicate tool call");
        let mut mismatch = result("a");
        mismatch["name"] = json!("other");
        rejected(vec![assistant(), mismatch], 1, "name does not match");
    }

    #[test]
    fn rejects_invalid_arguments_unknown_content_and_metadata_without_leaking() {
        let mut bad = assistant();
        bad["tool_calls"][0]["function"]["arguments"] = json!("secret-not-json");
        let error = decode(&roots(vec![bad.clone()])).unwrap_err().to_string();
        assert!(!error.contains("secret-not-json"));
        rejected(vec![bad], 0, "invalid tool arguments JSON");
        let mut bad = assistant();
        bad["tool_calls"][0]["type"] = json!("unknown");
        rejected(vec![bad], 0, "unknown tool call type");
        for bad in [
            json!({"role":"assistant", "content":[{"type":"attachment", "data":"secret"}]}),
            json!({"role":"assistant", "content":null}),
            json!({"role":"assistant", "content":"text", "reasoning":"secret"}),
            json!({"role":"user", "content":"text", "providerOptions":{"unknown":{}}}),
            json!({"role":"assistant", "content":[{"type":"text", "text":"ok", "extra":"secret"}]}),
        ] {
            assert!(decode(&roots(vec![bad])).is_err());
        }
    }

    #[test]
    fn legacy_reasoning_and_replay_envelope_survive_tool_import_and_reencoding() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let replay = json!({"provider_kind":"anthropic", "value":[
            {"type":"thinking", "thinking":"signed thought", "signature":"provider-signature"}
        ]});
        let signature = format!(
            "cursor-byok:v1:{}",
            STANDARD.encode(serde_json::to_vec(&replay).unwrap())
        );
        let mut call = assistant();
        call["reasoning_content"] = json!("signed thought");
        call["reasoning_signature"] = json!(signature);
        let decoded = decode(&roots(vec![call, result("a"), result("b")])).unwrap();
        let MessageContent::Assistant {
            text,
            thinking,
            replay_state,
            tool_calls,
            ..
        } = &decoded[0].content
        else {
            panic!()
        };
        assert_eq!(text, "calling both");
        assert_eq!(thinking, "signed thought");
        assert_eq!(tool_calls.len(), 2);
        assert_eq!(serde_json::to_value(replay_state).unwrap(), replay);
        let encoded = messages::stable_messages("", &decoded, "model").unwrap();
        let wire: Value = serde_json::from_slice(&encoded[0]).unwrap();
        assert_eq!(wire["content"][0]["signature"], signature);
        let recovered = messages::decode(&encoded[0], "after-restart".into()).unwrap();
        let MessageContent::Assistant {
            thinking,
            replay_state,
            ..
        } = recovered.content
        else {
            panic!()
        };
        assert_eq!(thinking, "signed thought");
        assert_eq!(serde_json::to_value(replay_state).unwrap(), replay);
    }

    #[test]
    fn legacy_reasoning_fields_are_independently_optional() {
        let decoded = decode(&roots(vec![
            json!({"role":"assistant", "content":"text", "reasoning_content":"thought"}),
            json!({"role":"assistant", "content":"signature only", "reasoning_signature":"opaque"}),
        ]))
        .unwrap();
        let MessageContent::Assistant {
            text,
            thinking,
            replay_state,
            ..
        } = &decoded[0].content
        else {
            panic!()
        };
        assert_eq!(text, "text");
        assert_eq!(thinking, "thought");
        assert!(replay_state.is_none());
        let MessageContent::Assistant {
            text,
            thinking,
            replay_state,
            ..
        } = &decoded[1].content
        else {
            panic!()
        };
        assert_eq!(text, "signature only");
        assert_eq!(thinking, "");
        assert_eq!(replay_state.as_ref().unwrap().value, json!("opaque"));
    }

    #[test]
    fn malformed_legacy_reasoning_is_rejected_without_leaking() {
        for fields in [
            json!({"reasoning_content":123}),
            json!({"reasoning_signature":{"secret":"not a string"}}),
            json!({"reasoning_signature":"cursor-byok:v1:secret-not-base64"}),
        ] {
            let mut message = json!({"role":"assistant", "content":"answer"});
            message
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let error = decode(&roots(vec![message])).unwrap_err().to_string();
            assert!(error.contains("inline root 0:"));
            assert!(!error.contains("secret"));
        }
    }

    #[test]
    fn native_binary_image_uses_the_same_decoder_during_inline_import() {
        let decoded = decode(&roots(vec![json!({"role":"user", "content":[
            {"type":"image", "image":{"__type":"Uint8Array", "hex":"00017f80ff"}, "mimeType":"image/png"}
        ]})])).unwrap();
        assert_eq!(
            decoded[0].content,
            MessageContent::Parts {
                parts: vec![ContentPart::Image {
                    mime_type: "image/png".into(),
                    data: vec![0, 1, 127, 128, 255]
                }]
            }
        );
        rejected(
            vec![json!({"role":"user", "content":[
                {"type":"image", "image":{"__type":"Uint8Array", "hex":"private-invalid-image"}, "mimeType":"image/png"}
            ]})],
            0,
            "invalid message content",
        );
    }

    #[test]
    fn modern_reasoning_signature_and_text_are_retained() {
        let replay = json!({"provider_kind":"cursor_opaque", "value":"signature"});
        let message = json!({"role":"assistant", "id":"1", "providerOptions":{"cursor":{"modelName":"model"}},
            "content":[{"type":"reasoning", "text":"thought", "signature":"signature",
                "providerOptions":{"cursor":{"modelName":"model"}}}, {"type":"text", "text":"answer"}]});
        let decoded = decode(&roots(vec![message])).unwrap();
        let MessageContent::Assistant {
            text,
            thinking,
            replay_state,
            ..
        } = &decoded[0].content
        else {
            panic!()
        };
        assert_eq!(text, "answer");
        assert_eq!(thinking, "thought");
        assert_eq!(
            serde_json::to_value(replay_state.as_ref().unwrap()).unwrap(),
            replay
        );
    }

    #[test]
    fn modern_tool_result_requires_lossless_shape() {
        let call = json!({"role":"assistant", "content":[{"type":"tool-call", "toolCallId":"a", "toolName":"read", "args":{}}]});
        let output = json!({"role":"tool", "content":[{"type":"tool-result", "toolCallId":"a", "toolName":"read",
            "result":"output", "isError":true, "experimental_content":[{"type":"text", "text":"output"}]}]});
        assert!(decode(&roots(vec![call.clone(), output.clone()])).is_ok());
        let mut bad = output.clone();
        bad["content"][0]["experimental_content"][0]["text"] = json!("different");
        rejected(
            vec![call.clone(), bad],
            1,
            "unsupported tool result content",
        );
        let mut bad = output;
        bad["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"text", "text":"lost"}));
        rejected(vec![call, bad], 1, "exactly one result");
    }
}
