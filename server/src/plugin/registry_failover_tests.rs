//! End-to-end registry orchestration with an isolated, newline-JSON worker subprocess.
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

use futures_util::StreamExt;
use serde_json::{json, Value};

use super::*;
use crate::model::{ModelRequest, ModelSpec, NewLlmCall, PromptSpec, ProviderType};
use crate::plugin::{asset::RuntimeAsset, installation, state::ResourceStateInput};

// The fake executable ignores Deno's argv. It never makes host calls or network requests.
// Logging independently of resource patches also detects duplicate attempts and cancellation.
const WORKER: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys, time

def send(value):
    print(json.dumps(value), flush=True)

for line in sys.stdin:
    request = json.loads(line)
    if request['type'] != 'request':
        continue
    assert request['method'] == 'provider.invoke'
    resource = request['params']['resource']
    data = resource['privateData']
    mode = data['mode']
    with open('attempts.jsonl', 'a') as log:
        log.write(json.dumps(resource) + '\n')
    if mode == 'hang':
        continue
    if mode == 'gate':
        while not pathlib.Path('continue').exists():
            time.sleep(0.005)
    if mode == 'success':
        for event in [{'type': 'text-start'}, {'type': 'text-delta', 'text': 'success'}, {'type': 'text-end'}, {'type': 'done', 'reason': 'stop'}]:
            send({'type': 'event', 'id': request['id'], 'event': event})
    if mode == 'partial':
        send({'type': 'event', 'id': request['id'], 'event': {'type': 'text-delta', 'text': 'partial'}})
    if mode == 'usage':
        send({'type': 'event', 'id': request['id'], 'event': {'type': 'usage', 'usage': {'inputTokens': 1, 'outputTokens': 0}}})
    data['attempts'] = data.get('attempts', 0) + 1
    data['token'] = 'rotated-' + resource['key']
    state = {'status': 'ready'}
    if mode in ('cooling', 'partial', 'usage', 'gate'):
        state = {'status': 'cooling', 'retryAtMs': int(time.time() * 1000) + 60000, 'message': '429'}
    if mode == 'expired':
        state = {'status': 'cooling', 'retryAtMs': 1, 'message': '429'}
    status = 'completed' if mode == 'success' else 'request-error' if mode == 'request' else 'resource-error'
    send({'type': 'result', 'id': request['id'], 'result': {
        'status': status, 'message': '429' if status == 'resource-error' else 'bad request',
        'patch': {'privateData': data, 'state': state}}})
"#;

struct Fixture {
    _root: tempfile::TempDir,
    directory: PathBuf,
    registry: PluginRegistry,
    recorder: CallRecorder,
}

impl Fixture {
    async fn new(modes: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let runtime_root = root.path().join("runtime");
        let asset = RuntimeAsset::current().expect("supported Unix test target");
        let executable = installation::runtime_executable(&runtime_root, asset);
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, WORKER).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            executable.parent().unwrap().join(".ready"),
            "test runtime\n",
        )
        .unwrap();
        let runtime = PluginRuntime::for_test(runtime_root).unwrap();
        assert!(runtime.executable().is_some());
        let directory = root.path().join("plugin");
        fs::create_dir(&directory).unwrap();
        let entry_path = directory.join("entry.ts");
        fs::write(&entry_path, "// Not evaluated by the mock worker.\n").unwrap();
        let entry = PluginEntry {
            directory: directory.clone(),
            entry: entry_path,
            manifest: serde_json::from_value(json!({
                "apiVersion": 1, "id": "test.failover", "name": "Failover",
                "version": "1.0.0", "icon": "icon.svg", "entry": "entry.ts"
            }))
            .unwrap(),
            definition: serde_json::from_value(json!({
                "providers": [{"id": "provider", "displayName": "Provider",
                    "providerType": "openai-chat", "resourceType": "account", "hasModels": true}],
                "resources": []
            }))
            .unwrap(),
            icon: String::new(),
        };
        let store = Store::connect(&format!(
            "sqlite://{}",
            root.path().join("test.db").display()
        ))
        .await
        .unwrap();
        let state =
            PluginStateStore::new(PluginDataStore::for_test(root.path().join("data")).unwrap());
        state
            .upsert_resources(
                "test.failover",
                "account",
                modes
                    .iter()
                    .enumerate()
                    .map(|(i, mode)| ResourceDraft {
                        key: format!("account-{i}"),
                        private_data: json!({"mode": mode, "attempts": 0, "token": "original"}),
                        state: Some(ResourceStateInput::Ready),
                    })
                    .collect(),
            )
            .await
            .unwrap();
        state
            .replace_models(
                "test.failover",
                "provider",
                &[
                    StoredModel::from_definition(&json!({"id": "model", "displayName": "Model"}))
                        .unwrap(),
                ],
            )
            .await
            .unwrap();
        let recorder = CallRecorder::start(
            store.clone(),
            NewLlmCall {
                call_id: "call".into(),
                run_id: "run".into(),
                conversation_id: "conversation".into(),
                provider_call_index: 0,
                model_hash: "test".into(),
                provider_type: ProviderType::OpenAiChat,
                request_type: ProviderType::OpenAiChat,
                provider_url: "plugin://test.failover/provider".into(),
                request_url: "plugin://test.failover/provider".into(),
                model_id: "model".into(),
                display_name: "Model".into(),
                reasoning_effort: None,
                fast: false,
                message_count: 0,
                tool_count: 0,
                detailed: false,
            },
        )
        .await
        .unwrap();
        let registry = PluginRegistry {
            inner: Arc::new(RegistryInner {
                store,
                runtime,
                catalog: PluginCatalog::for_test(&root.path().join("catalog")).unwrap(),
                state,
                entries: RwLock::new(Some(vec![entry])),
                workers: Mutex::new(HashMap::new()),
                oauth_sessions: Mutex::new(HashMap::new()),
            }),
        };
        Self {
            _root: root,
            directory,
            registry,
            recorder,
        }
    }

    fn stream(&self, cancellation: CancellationToken) -> ProviderStream {
        self.registry.stream_model(
            ModelInvocation {
                call_id: "call".into(),
                run_id: "run".into(),
                conversation_id: "conversation".into(),
                provider_call_index: 0,
                request: ModelRequest {
                    prompt: PromptSpec {
                        instructions: String::new(),
                        tools: vec![],
                    },
                    model: ModelSpec::new("plugin:test.failover/provider/model"),
                    history: vec![],
                },
            },
            cancellation,
            self.recorder.clone(),
        )
    }

    async fn collect(&self) -> Vec<Result<ModelEvent>> {
        tokio::time::timeout(
            Duration::from_secs(5),
            self.stream(CancellationToken::new()).collect(),
        )
        .await
        .expect("account pool must terminate without waiting for cooldown")
    }

    fn attempts(&self) -> Vec<Value> {
        match fs::read_to_string(self.directory.join("attempts.jsonl")) {
            Ok(text) => text
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(error) => panic!("cannot read attempt log: {error}"),
        }
    }

    async fn records(&self) -> Vec<ResourceRecord> {
        self.registry
            .inner
            .state
            .resources("test.failover", "account")
            .await
            .unwrap()
    }

    async fn wait_for_attempt(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.attempts().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("mock worker must receive the first attempt");
    }

    async fn stop(&self) {
        for worker in self.registry.inner.workers.lock().await.values() {
            worker.stop().await;
        }
    }
}

fn assert_start_once(events: &[Result<ModelEvent>]) {
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Ok(ModelEvent::Start { .. })))
            .count(),
        1
    );
}

fn assert_resource_error(events: &[Result<ModelEvent>]) {
    assert!(
        matches!(
            events.last(),
            Some(Err(Error::Resource {
                retryable: false,
                ..
            }))
        ),
        "{events:?}"
    );
}

#[tokio::test]
async fn account_429_persists_patch_and_fails_over_with_one_start() {
    let fixture = Fixture::new(&["cooling", "success"]).await;
    let events = fixture.collect().await;
    assert_start_once(&events);
    assert!(events.iter().all(Result::is_ok), "{events:?}");
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0]["key"], "account-0");
    assert_eq!(attempts[1]["key"], "account-1");
    let records = fixture.records().await;
    assert!(matches!(records[0].state, ResourceState::Cooling { .. }));
    assert_eq!(records[0].private_data["token"], "rotated-account-0");
    assert_eq!(records[1].private_data["attempts"], 1);
    // A fresh store reads disk, not just the registry's in-memory view.
    let disk = PluginStateStore::new(
        PluginDataStore::for_test(fixture._root.path().join("data")).unwrap(),
    );
    let persisted = disk.resources("test.failover", "account").await.unwrap();
    assert_eq!(persisted[0].private_data, records[0].private_data);
    assert_eq!(persisted[0].state, records[0].state);
    let calls = fixture.registry.inner.store.llm_calls(10).await.unwrap();
    assert_eq!(calls.len(), 2, "failover must restart the recorder attempt");
    assert_eq!(
        calls.iter().filter(|call| call.status == "error").count(),
        1
    );
    fixture.stop().await;
}

#[tokio::test]
async fn routed_failover_emits_one_response_and_completes_the_successful_recorder() {
    use crate::provider::{Provider, ProviderRouter};

    let fixture = Fixture::new(&["cooling", "success"]).await;
    let store = fixture.registry.inner.store.clone();
    let router = ProviderRouter::new(
        store.clone(),
        fixture.registry.clone(),
        crate::network::NetworkClients::new(store.clone()),
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let invocation = ModelInvocation {
        call_id: "routed-call".into(),
        run_id: "run".into(),
        conversation_id: "conversation".into(),
        provider_call_index: 1,
        request: ModelRequest {
            prompt: PromptSpec {
                instructions: String::new(),
                tools: vec![],
            },
            model: ModelSpec::new("plugin:test.failover/provider/model"),
            history: vec![],
        },
    };
    let events: Vec<_> = tokio::time::timeout(
        Duration::from_secs(5),
        router
            .stream(invocation, CancellationToken::new())
            .collect(),
    )
    .await
    .unwrap();
    assert_start_once(&events);
    assert!(events.iter().all(Result::is_ok), "{events:?}");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Ok(ModelEvent::TextDelta(text)) if text == "success"))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Ok(ModelEvent::Done(_))))
            .count(),
        1
    );
    assert_eq!(fixture.attempts().len(), 2);
    let calls = store.llm_calls(10).await.unwrap();
    let routed: Vec<_> = calls.iter().filter(|call| call.call_id != "call").collect();
    assert_eq!(routed.len(), 2);
    assert_eq!(
        routed.iter().filter(|call| call.status == "error").count(),
        1
    );
    assert_eq!(
        routed
            .iter()
            .filter(
                |call| call.status == "completed" && call.finish_reason.as_deref() == Some("stop")
            )
            .count(),
        1
    );
    fixture.stop().await;
}

#[tokio::test]
async fn exhausted_accounts_are_bounded_and_nonretryable() {
    let fixture = Fixture::new(&["cooling", "cooling", "cooling"]).await;
    let events = fixture.collect().await;
    assert_start_once(&events);
    assert_resource_error(&events);
    assert_eq!(fixture.attempts().len(), 3);
    assert!(fixture
        .records()
        .await
        .iter()
        .all(|record| record.private_data["attempts"] == 1));
    fixture.stop().await;
}

#[tokio::test]
async fn single_account_does_not_wait_for_cooldown() {
    let fixture = Fixture::new(&["cooling"]).await;
    let events = fixture.collect().await;
    assert_resource_error(&events);
    assert_eq!(fixture.attempts().len(), 1);
    fixture.stop().await;
}

#[tokio::test]
async fn expired_cooldown_and_ready_patch_never_reuse_an_attempted_account() {
    // Both patches leave the account immediately selectable, but neither may be reused.
    let fixture = Fixture::new(&["expired", "ready", "success"]).await;
    let events = fixture.collect().await;
    assert_start_once(&events);
    assert!(events.iter().all(Result::is_ok), "{events:?}");
    let attempts = fixture.attempts();
    assert_eq!(
        attempts
            .iter()
            .map(|record| record["key"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["account-0", "account-1", "account-2"]
    );
    assert!(fixture
        .records()
        .await
        .iter()
        .all(|record| record.private_data["attempts"] == 1));
    fixture.stop().await;
}

#[tokio::test]
async fn account_pool_larger_than_model_retry_cap_tries_each_account_once() {
    // run/model_retry.rs caps outer model retries at eight; this pool is deliberately larger.
    let mut modes = vec!["ready"; 10];
    modes.push("success");
    let fixture = Fixture::new(&modes).await;
    let events = fixture.collect().await;
    assert_start_once(&events);
    assert!(events.iter().all(Result::is_ok), "{events:?}");
    assert_eq!(fixture.attempts().len(), 11);
    assert!(fixture
        .records()
        .await
        .iter()
        .all(|record| record.private_data["attempts"] == 1));
    assert_eq!(
        fixture
            .registry
            .inner
            .store
            .llm_calls(20)
            .await
            .unwrap()
            .len(),
        11
    );
    fixture.stop().await;
}

#[tokio::test]
async fn any_emitted_model_event_blocks_failover() {
    for mode in ["partial", "usage"] {
        let fixture = Fixture::new(&[mode, "success"]).await;
        let events = fixture.collect().await;
        assert_start_once(&events);
        assert_resource_error(&events);
        assert_eq!(
            events.len(),
            3,
            "Start, plugin event, terminal error: {events:?}"
        );
        if mode == "partial" {
            assert!(matches!(&events[1], Ok(ModelEvent::TextDelta(text)) if text == "partial"));
        }
        assert_eq!(fixture.attempts().len(), 1);
        assert_eq!(fixture.records().await[1].private_data["attempts"], 0);
        fixture.stop().await;
    }
}

#[tokio::test]
async fn request_error_never_fails_over() {
    let fixture = Fixture::new(&["request", "success"]).await;
    let events = fixture.collect().await;
    assert_start_once(&events);
    assert!(
        matches!(events.last(), Some(Err(Error::Provider(message))) if message == "bad request")
    );
    assert_eq!(fixture.attempts().len(), 1);
    assert_eq!(fixture.records().await[1].private_data["attempts"], 0);
    fixture.stop().await;
}

#[tokio::test]
async fn cancellation_during_attempt_never_tries_next_account() {
    let fixture = Fixture::new(&["hang", "success"]).await;
    let cancellation = CancellationToken::new();
    let mut stream = fixture.stream(cancellation.clone());
    assert!(matches!(
        stream.next().await,
        Some(Ok(ModelEvent::Start { .. }))
    ));
    fixture.wait_for_attempt().await;
    cancellation.cancel();
    let events: Vec<_> = tokio::time::timeout(Duration::from_secs(5), stream.collect())
        .await
        .unwrap();
    assert!(
        matches!(events.last(), Some(Err(Error::Cancelled))),
        "{events:?}"
    );
    assert!(fixture.attempts().len() <= 1);
    assert_eq!(fixture.records().await[1].private_data["attempts"], 0);
    fixture.stop().await;
}

#[tokio::test]
async fn already_cancelled_call_never_starts_an_account() {
    let fixture = Fixture::new(&["success", "success"]).await;
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let events: Vec<_> = fixture.stream(cancellation).collect().await;
    assert!(
        matches!(events.last(), Some(Err(Error::Cancelled))),
        "{events:?}"
    );
    assert!(fixture.attempts().is_empty());
    fixture.stop().await;
}

#[tokio::test]
async fn retries_reread_resources_but_never_expand_the_initial_ready_pool() {
    let fixture = Fixture::new(&["gate", "success", "success", "success", "success"]).await;
    let records = fixture.records().await;
    let patch_state = |state| ResourcePatch {
        state: Some(state),
        ..Default::default()
    };
    for (index, state) in [
        (
            1,
            ResourceStateInput::Cooling {
                retry_at_ms: Some(now_ms() + 60_000),
                message: None,
            },
        ),
        (2, ResourceStateInput::Invalid { message: None }),
    ] {
        fixture
            .registry
            .inner
            .state
            .apply_patch(
                "test.failover",
                "account",
                &records[index].id,
                patch_state(state),
            )
            .await
            .unwrap();
    }
    let mut stream = fixture.stream(CancellationToken::new());
    assert!(matches!(
        stream.next().await,
        Some(Ok(ModelEvent::Start { .. }))
    ));
    fixture.wait_for_attempt().await;
    // These become ready during the first attempt, not in a new call lifecycle.
    for index in [1, 2] {
        fixture
            .registry
            .inner
            .state
            .apply_patch(
                "test.failover",
                "account",
                &records[index].id,
                patch_state(ResourceStateInput::Ready),
            )
            .await
            .unwrap();
    }
    // A resource from the initial pool becomes invalid and must now be skipped.
    fixture
        .registry
        .inner
        .state
        .apply_patch(
            "test.failover",
            "account",
            &records[3].id,
            patch_state(ResourceStateInput::Invalid { message: None }),
        )
        .await
        .unwrap();
    // The remaining resource's credentials change before selection: use its latest snapshot.
    fixture
        .registry
        .inner
        .state
        .apply_patch(
            "test.failover",
            "account",
            &records[4].id,
            ResourcePatch {
                private_data: Some(json!({"mode": "success", "attempts": 0,
            "token": "fresh-before-retry"})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    fs::write(fixture.directory.join("continue"), "go").unwrap();
    let events: Vec<_> = tokio::time::timeout(Duration::from_secs(5), stream.collect())
        .await
        .unwrap();
    assert!(events.iter().all(Result::is_ok), "{events:?}");
    let attempts = fixture.attempts();
    assert_eq!(
        attempts
            .iter()
            .map(|record| record["key"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["account-0", "account-4"]
    );
    assert_eq!(attempts[1]["privateData"]["token"], "fresh-before-retry");
    fixture.stop().await;
}

#[tokio::test]
async fn no_ready_account_is_nonretryable_without_worker_invocation() {
    let fixture = Fixture::new(&["success"]).await;
    let record = fixture.records().await.remove(0);
    fixture
        .registry
        .inner
        .state
        .apply_patch(
            "test.failover",
            "account",
            &record.id,
            ResourcePatch {
                state: Some(ResourceStateInput::Invalid { message: None }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let events = fixture.collect().await;
    assert_resource_error(&events);
    assert!(fixture.attempts().is_empty());
    fixture.stop().await;
}
