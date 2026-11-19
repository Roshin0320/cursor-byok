//! Verifies independent conversations survive a fresh service lifecycle and inline import.
#[path = "support/fake_provider.rs"]
mod fake_provider;
#[path = "support/fixtures.rs"]
mod fixtures;

use std::{collections::HashMap, sync::Arc};

use cursor_server::{
    cursor::{
        checkpoint::messages,
        prompting::{PromptAssets, PromptCompiler},
        protocol::{connect, proto::agent::v1 as pb},
        TransportCommand, TransportRegistry,
    },
    model::{ContentPart, ProjectedContent, ProjectedMessage},
    provider::{FinishReason, ModelEvent},
    store::{BlobId, Store},
};
use prost::Message;
use serde_json::{json, Value};

type ClientBlobs = HashMap<Vec<u8>, Vec<u8>>;

fn registry(store: Store, provider: &fake_provider::FakeProvider) -> TransportRegistry {
    let assets =
        PromptAssets::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("prompt/cursor"))
            .unwrap();
    TransportRegistry::new(
        store,
        Arc::new(provider.clone()),
        PromptCompiler::new(assets),
    )
}

fn reply(provider: &fake_provider::FakeProvider, text: &str) {
    provider.push(vec![
        ModelEvent::Start {
            model_call_id: "reply".into(),
        },
        ModelEvent::TextStart,
        ModelEvent::TextDelta(text.into()),
        ModelEvent::TextEnd,
        ModelEvent::Done(FinishReason::Stop),
    ]);
}

fn request(
    conversation: &str,
    text: &str,
    state: Option<pb::ConversationStateStructure>,
) -> pb::AgentClientMessage {
    pb::AgentClientMessage {
        message: Some(pb::agent_client_message::Message::RunRequest(
            pb::AgentRunRequest {
                conversation_state: state,
                conversation_id: Some(conversation.into()),
                requested_model: Some(pb::RequestedModel {
                    model_id: "test-model".into(),
                    ..Default::default()
                }),
                action: Some(pb::ConversationAction {
                    action: Some(pb::conversation_action::Action::UserMessageAction(
                        pb::UserMessageAction {
                            user_message: Some(pb::UserMessage {
                                text: text.into(),
                                message_id: format!("{conversation}:{text}"),
                                mode: pb::AgentMode::Agent as i32,
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )),
    }
}

async fn drive(
    registry: &TransportRegistry,
    request_id: &str,
    message: pb::AgentClientMessage,
    blobs: &mut ClientBlobs,
) -> Result<pb::ConversationStateStructure, Value> {
    let handle = registry.get_or_create(request_id).await.unwrap();
    let mut output = handle.subscribe();
    handle
        .command(TransportCommand::Append {
            seqno: 0,
            message: Box::new(message),
        })
        .await
        .unwrap();
    let mut seqno = 1;
    let mut checkpoint = None;
    loop {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), output.recv())
            .await
            .unwrap()
            .unwrap();
        let (flags, payload) = connect::decode_frames(&frame).unwrap().pop().unwrap();
        if flags & connect::END_STREAM_FLAG != 0 {
            let end: Value = serde_json::from_slice(&payload).unwrap();
            return if end.get("error").is_some() {
                Err(end)
            } else {
                Ok(checkpoint.expect("settled checkpoint"))
            };
        }
        let server = pb::AgentServerMessage::decode(payload).unwrap();
        match server.message {
            Some(pb::agent_server_message::Message::KvServerMessage(kv)) => {
                let result = match kv.message.unwrap() {
                    pb::kv_server_message::Message::SetBlobArgs(args) => {
                        assert_eq!(
                            BlobId::digest(&args.blob_data).as_bytes().as_slice(),
                            args.blob_id
                        );
                        blobs.insert(args.blob_id, args.blob_data);
                        pb::kv_client_message::Message::SetBlobResult(pb::SetBlobResult {
                            error: None,
                        })
                    }
                    pb::kv_server_message::Message::GetBlobArgs(args) => {
                        pb::kv_client_message::Message::GetBlobResult(pb::GetBlobResult {
                            blob_data: blobs.get(&args.blob_id).cloned(),
                            error: None,
                        })
                    }
                };
                handle
                    .command(TransportCommand::Append {
                        seqno,
                        message: Box::new(pb::AgentClientMessage {
                            message: Some(pb::agent_client_message::Message::KvClientMessage(
                                pb::KvClientMessage {
                                    id: kv.id,
                                    message: Some(result),
                                },
                            )),
                        }),
                    })
                    .await
                    .unwrap();
                seqno += 1;
            }
            Some(pb::agent_server_message::Message::ConversationCheckpointUpdate(state))
                if state.pending_tool_calls.is_empty() =>
            {
                assert!(state
                    .root_prompt_messages_json
                    .iter()
                    .chain(&state.turns)
                    .all(|id| id.len() == 32));
                assert!(
                    state
                        .root_prompt_messages_json
                        .iter()
                        .chain(&state.turns)
                        .all(|id| blobs.contains_key(id)),
                    "checkpoint may reference only acknowledged client blobs"
                );
                checkpoint = Some(state);
            }
            _ => {}
        }
    }
}

fn has_text(messages: &[ProjectedMessage], expected: &str) -> bool {
    messages.iter().any(|message| match &message.content {
        ProjectedContent::Parts(parts) => parts
            .iter()
            .any(|part| matches!(part, ContentPart::Text { text } if text.contains(expected))),
        ProjectedContent::Assistant { text, .. } => text == expected,
        ProjectedContent::ToolResult(result) => result.content == expected,
    })
}

#[tokio::test]
async fn independent_conversations_keep_history_after_store_and_registry_restart() {
    let (directory, store) = fixtures::temp_store().await;
    let provider = fake_provider::FakeProvider::default();
    reply(&provider, "answer-a");
    reply(&provider, "answer-b");
    let first = registry(store.clone(), &provider);
    let (mut blobs_a, mut blobs_b) = (ClientBlobs::new(), ClientBlobs::new());
    let state_a = drive(
        &first,
        "first-a",
        request("a", "question-a", None),
        &mut blobs_a,
    )
    .await
    .unwrap()
    .encode_to_vec();
    let state_b = drive(
        &first,
        "first-b",
        request("b", "question-b", None),
        &mut blobs_b,
    )
    .await
    .unwrap()
    .encode_to_vec();
    first.shutdown().await;
    drop(first);
    store.pool().close().await;
    drop(store);

    let reopened = Store::connect(&format!(
        "sqlite://{}",
        directory.path().join("test.db").display()
    ))
    .await
    .unwrap();
    let provider = fake_provider::FakeProvider::default();
    reply(&provider, "continued");
    reply(&provider, "continued");
    let second = registry(reopened, &provider);
    let (a, b) = tokio::join!(
        drive(
            &second,
            "second-a",
            request(
                "a",
                "continue-a",
                Some(pb::ConversationStateStructure::decode(state_a.as_slice()).unwrap())
            ),
            &mut blobs_a
        ),
        drive(
            &second,
            "second-b",
            request(
                "b",
                "continue-b",
                Some(pb::ConversationStateStructure::decode(state_b.as_slice()).unwrap())
            ),
            &mut blobs_b
        ),
    );
    a.unwrap();
    b.unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    for (own, other) in [("a", "b"), ("b", "a")] {
        let messages = &requests
            .iter()
            .find(|request| has_text(&request.history, &format!("continue-{own}")))
            .unwrap()
            .history;
        assert!(has_text(messages, &format!("question-{own}")));
        assert!(has_text(messages, &format!("answer-{own}")));
        assert!(
            !has_text(messages, &format!("question-{other}")),
            "conversation history leaked across windows"
        );
    }
    second.shutdown().await;
}

fn assert_native_image(history: &[ProjectedMessage]) {
    let images = history
        .iter()
        .flat_map(|message| match &message.content {
            ProjectedContent::Parts(parts) => parts.as_slice(),
            _ => &[],
        })
        .filter_map(|part| match part {
            ContentPart::Image { mime_type, data } => Some((mime_type.as_str(), data.as_slice())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        images,
        vec![("image/png", [0, 1, 127, 128, 255].as_slice())]
    );
    assert!(has_text(history, "native question"));
    assert!(has_text(history, "native answer"));
    let result = history
        .iter()
        .find_map(|message| match &message.content {
            ProjectedContent::ToolResult(result) if result.call_id == "native-read" => Some(result),
            _ => None,
        })
        .expect("native tool result");
    assert_eq!(
        serde_json::from_str::<Value>(&result.content).unwrap(),
        json!({"path":"/tmp/native", "content":"native file contents", "success":true})
    );
    let reasoning = history
        .iter()
        .find_map(|message| match &message.content {
            ProjectedContent::Assistant {
                replay_state: Some(state),
                ..
            } => Some(state),
            _ => None,
        })
        .expect("native reasoning signature");
    assert_eq!(reasoning.provider_kind, "cursor_opaque");
    assert_eq!(reasoning.value, json!("native-opaque-signature"));
}

#[tokio::test]
async fn native_model_blob_history_with_binary_images_continues_and_survives_restart() {
    let (directory, store) = fixtures::temp_store().await;
    let provider = fake_provider::FakeProvider::default();
    reply(&provider, "BYOK continuation");
    let first = registry(store.clone(), &provider);
    let roots = [
        json!({"role":"system", "content":"native instructions"}),
        json!({"role":"user", "content":[
            {"type":"text", "text":"native question"},
            {"type":"image", "image":{"__type":"Uint8Array", "hex":"00017f80ff"}, "mimeType":"image/png"}
        ]}),
        json!({"role":"assistant", "content":[
            {"type":"reasoning", "text":"native thought", "signature":"native-opaque-signature"},
            {"type":"tool-call", "toolCallId":"native-read", "toolName":"Read", "args":{"path":"/tmp/native"}}
        ]}),
        json!({"role":"tool", "content":[{"type":"tool-result", "toolCallId":"native-read", "toolName":"Read", "result":{"path":"/tmp/native", "content":"native file contents", "success":true}}]}),
        json!({"role":"assistant", "content":[{"type":"text", "text":"native answer"}]}),
    ];
    // Start with client-owned native blobs, not BYOK-generated messages or a warm server CAS.
    let mut blobs = ClientBlobs::new();
    let mut state = pb::ConversationStateStructure::default();
    for root in roots {
        let data = serde_json::to_vec(&root).unwrap();
        let id = BlobId::digest(&data).as_bytes().to_vec();
        assert!(store
            .get_blob(&BlobId::from_bytes(&id).unwrap())
            .await
            .unwrap()
            .is_none());
        blobs.insert(id.clone(), data);
        state.root_prompt_messages_json.push(id);
    }
    let original_refs = state.root_prompt_messages_json.clone();
    let continued = drive(
        &first,
        "switch-from-native",
        request("native", "continue with BYOK", Some(state)),
        &mut blobs,
    )
    .await
    .unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_native_image(&requests[0].history);
    assert_eq!(
        &continued.root_prompt_messages_json[1..original_refs.len()],
        &original_refs[1..]
    );
    first.shutdown().await;
    drop(first);
    store.pool().close().await;
    drop(store);

    let reopened = Store::connect(&format!(
        "sqlite://{}",
        directory.path().join("test.db").display()
    ))
    .await
    .unwrap();
    let provider = fake_provider::FakeProvider::default();
    reply(&provider, "continued after restart");
    let second = registry(reopened, &provider);
    drive(
        &second,
        "native-after-restart",
        request("native", "continue again", Some(continued)),
        &mut blobs,
    )
    .await
    .unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_native_image(&requests[0].history);
    assert!(has_text(&requests[0].history, "BYOK continuation"));
    second.shutdown().await;
}

fn historical_replay() -> Value {
    json!({"provider_kind":"openai_responses", "value":{"items":[
        {"type":"reasoning", "id":"historical-reasoning", "status":"completed",
         "summary":[{"type":"summary_text", "text":"historical thought"}],
         "encrypted_content":"original-provider-signature"}
    ]}})
}

fn historical_signature() -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    format!(
        "cursor-byok:v1:{}",
        STANDARD.encode(serde_json::to_vec(&historical_replay()).unwrap())
    )
}

fn assert_historical_reasoning(history: &[ProjectedMessage]) {
    let (thinking, replay) = history
        .iter()
        .find_map(|message| match &message.content {
            ProjectedContent::Assistant {
                text,
                thinking,
                replay_state,
                ..
            } if text == "checking the file" => Some((thinking, replay_state)),
            _ => None,
        })
        .expect("historical assistant message");
    assert_eq!(thinking, "historical thought");
    assert_eq!(serde_json::to_value(replay).unwrap(), historical_replay());
}

fn inline_state(system: bool) -> pb::ConversationStateStructure {
    let mut roots = Vec::new();
    if system {
        roots.push(json!({"role":"system","content":"historical instructions"}));
    }
    roots.extend([
        json!({"role":"user","content":"old question"}),
        json!({"role":"assistant","content":"checking the file", "reasoning_content":"historical thought", "reasoning_signature":historical_signature(), "tool_calls":[{"id":"read-old","type":"function","function":{"name":"Read","arguments":"{\"path\":\"/tmp/old\"}"}}]}),
        json!({"role":"tool","name":"Read","tool_call_id":"read-old","content":"old file contents"}),
        json!({"role":"assistant","content":"old answer"}),
    ]);
    pb::ConversationStateStructure {
        root_prompt_messages_json: roots
            .iter()
            .map(|root| serde_json::to_vec(root).unwrap())
            .collect(),
        mode: Some(pb::AgentMode::Agent as i32),
        ..Default::default()
    }
}

#[tokio::test]
async fn inline_history_is_imported_once_and_survives_another_restart() {
    for system in [false, true] {
        let (directory, store) = fixtures::temp_store().await;
        let provider = fake_provider::FakeProvider::default();
        reply(&provider, "imported reply");
        let first = registry(store.clone(), &provider);
        let mut blobs = ClientBlobs::new();
        let state = drive(
            &first,
            "import",
            request("old", "continue old chat", Some(inline_state(system))),
            &mut blobs,
        )
        .await
        .unwrap();
        let requests = provider.requests();
        assert_eq!(
            requests.len(),
            1,
            "finished historical tools must not execute again"
        );
        for text in [
            "old question",
            "checking the file",
            "old file contents",
            "old answer",
        ] {
            assert!(
                has_text(&requests[0].history, text),
                "lost imported text: {text}"
            );
        }
        let calls = requests[0]
            .history
            .iter()
            .find_map(|message| match &message.content {
                ProjectedContent::Assistant { calls, .. } if !calls.is_empty() => Some(calls),
                _ => None,
            })
            .unwrap();
        assert_eq!(calls[0].name, "Read");
        assert_eq!(calls[0].arguments, json!({"path":"/tmp/old"}));
        assert_historical_reasoning(&requests[0].history);
        for root in &state.root_prompt_messages_json {
            messages::decode(&blobs[root], "validation".into())
                .expect("import must publish only current-format messages");
        }
        first.shutdown().await;
        drop(first);
        store.pool().close().await;
        drop(store);

        let reopened = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        let provider = fake_provider::FakeProvider::default();
        reply(&provider, "after restart");
        let second = registry(reopened, &provider);
        drive(
            &second,
            "after-import-restart",
            request("old", "continue again", Some(state)),
            &mut blobs,
        )
        .await
        .unwrap();
        let requests = provider.requests();
        assert_eq!(requests.len(), 1);
        for text in [
            "old question",
            "checking the file",
            "old file contents",
            "old answer",
            "imported reply",
        ] {
            assert!(
                has_text(&requests[0].history, text),
                "lost restored text: {text}"
            );
        }
        assert_historical_reasoning(&requests[0].history);
        second.shutdown().await;
    }
}

#[tokio::test]
async fn unsafe_inline_history_is_rejected_before_invoking_the_model() {
    let (_directory, store) = fixtures::temp_store().await;
    let provider = fake_provider::FakeProvider::default();
    let registry = registry(store, &provider);
    for case in ["mixed", "pending", "resume"] {
        let mut state = inline_state(false);
        if case == "mixed" {
            state.root_prompt_messages_json.push(vec![0; 32]);
        }
        if case == "pending" {
            state.pending_tool_calls.push("unfinished".into());
        }
        let mut message = request(case, "continue", Some(state));
        if case == "resume" {
            let Some(pb::agent_client_message::Message::RunRequest(run)) = message.message.as_mut()
            else {
                unreachable!()
            };
            run.action.as_mut().unwrap().action = Some(
                pb::conversation_action::Action::ResumeAction(pb::ResumeAction::default()),
            );
        }
        let error = drive(&registry, case, message, &mut ClientBlobs::new())
            .await
            .unwrap_err();
        assert_eq!(error["error"]["code"], "invalid_argument");
        assert!(provider.requests().is_empty());
    }
    registry.shutdown().await;
}
