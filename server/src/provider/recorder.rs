//! Records provider requests, responses, usage, and timing.
use std::{
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        Arc,
    },
    time::Instant,
};

use tokio::sync::Mutex;

use crate::{
    model::{NewLlmCall, Usage},
    store::{BufferedLlmChunk, Store},
    Result,
};

use super::{is_valid_response_event, FinishReason, ModelEvent};

pub(crate) fn recorded_headers(
    config: &crate::config::ProviderConfig,
    defaults: &[(&str, &str)],
) -> serde_json::Value {
    let mut output = serde_json::Map::new();
    for (name, value) in defaults {
        output.insert((*name).into(), (*value).into());
    }
    for (name, value) in &config.custom_headers {
        if crate::model::is_sensitive_header(name.as_str()) {
            continue;
        }
        if let Ok(value) = value.to_str() {
            output.insert(name.as_str().into(), value.into());
        }
    }
    serde_json::Value::Object(output)
}

#[derive(Clone)]
pub struct CallRecorder {
    inner: Arc<Inner>,
}

pub(crate) struct CancelOnDrop {
    recorder: CallRecorder,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.recorder.is_finished() {
            return;
        }
        let recorder = self.recorder.clone();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(
                call_id = recorder.call_id(),
                "unfinished LLM call dropped outside Tokio runtime"
            );
            return;
        };
        runtime.spawn(async move {
            if let Err(error) = recorder.cancelled().await {
                tracing::warn!(call_id = recorder.call_id(), %error, "failed to mark dropped LLM call cancelled");
            }
        });
    }
}

struct Inner {
    store: Store,
    base_call: NewLlmCall,
    detailed: bool,
    attempt: Mutex<AttemptState>,
    next_generation: AtomicU64,
    finished: AtomicBool,
}

struct AttemptState {
    call_id: String,
    started: Instant,
    next_chunk: AtomicI64,
    chunks: ChunkBuffer,
    first_text_recorded: AtomicBool,
    first_valid_response_recorded: AtomicBool,
}

impl AttemptState {
    fn new(call_id: String) -> Self {
        Self {
            call_id,
            started: Instant::now(),
            next_chunk: AtomicI64::new(0),
            chunks: ChunkBuffer::default(),
            first_text_recorded: AtomicBool::new(false),
            first_valid_response_recorded: AtomicBool::new(false),
        }
    }
}

#[derive(Default)]
struct ChunkBuffer {
    chunks: Vec<BufferedLlmChunk>,
    bytes: usize,
    first_chunk_at: Option<Instant>,
    generation: u64,
}

const MAX_BUFFERED_CHUNKS: usize = 32;
const MAX_BUFFERED_BYTES: usize = 256 * 1024;
const MAX_BUFFER_AGE: std::time::Duration = std::time::Duration::from_millis(50);

impl CallRecorder {
    pub async fn start(store: Store, mut call: NewLlmCall) -> Result<Self> {
        call.detailed = store.detailed_logging().await?;
        store.start_llm_call(&call).await?;
        Ok(Self {
            inner: Arc::new(Inner {
                store,
                base_call: call.clone(),
                detailed: call.detailed,
                attempt: Mutex::new(AttemptState::new(call.call_id.clone())),
                next_generation: AtomicU64::new(0),
                finished: AtomicBool::new(false),
            }),
        })
    }

    pub fn detailed(&self) -> bool {
        self.inner.detailed
    }

    pub fn is_finished(&self) -> bool {
        self.inner.finished.load(Ordering::Acquire)
    }

    pub(crate) fn cancel_on_drop(&self) -> CancelOnDrop {
        CancelOnDrop {
            recorder: self.clone(),
        }
    }

    pub async fn request(
        &self,
        headers: serde_json::Value,
        body: &serde_json::Value,
    ) -> Result<()> {
        let attempt = self.inner.attempt.lock().await;
        self.inner
            .store
            .record_llm_request(&attempt.call_id, &headers, body, self.inner.detailed)
            .await?;
        Ok(())
    }

    pub async fn response_headers(&self, status: u16) -> Result<()> {
        let attempt = self.inner.attempt.lock().await;
        self.inner
            .store
            .record_llm_response_headers(&attempt.call_id, elapsed_ms(attempt.started), status)
            .await
    }

    pub async fn response_chunk(&self, data: &[u8]) -> Result<()> {
        let mut attempt = self.inner.attempt.lock().await;
        if self.is_finished() {
            return Ok(());
        }
        let seq = attempt.next_chunk.fetch_add(1, Ordering::Relaxed);
        let schedule_flush = if attempt.chunks.chunks.is_empty() {
            attempt.chunks.generation = self
                .inner
                .next_generation
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            attempt.chunks.first_chunk_at = Some(Instant::now());
            Some(attempt.chunks.generation)
        } else {
            None
        };
        attempt.chunks.bytes += data.len();
        let elapsed = elapsed_ms(attempt.started);
        attempt.chunks.chunks.push(if self.inner.detailed {
            BufferedLlmChunk::new(seq, elapsed, data)
        } else {
            BufferedLlmChunk::metrics(seq, elapsed, data.len())
        });
        let expired = attempt
            .chunks
            .first_chunk_at
            .is_some_and(|started| started.elapsed() >= MAX_BUFFER_AGE);
        if attempt.chunks.chunks.len() >= MAX_BUFFERED_CHUNKS
            || attempt.chunks.bytes >= MAX_BUFFERED_BYTES
            || expired
        {
            self.flush_locked(&mut attempt).await?;
        }
        drop(attempt);
        if let Some(generation) = schedule_flush {
            let recorder = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(MAX_BUFFER_AGE).await;
                if let Err(error) = recorder.flush_generation(generation).await {
                    tracing::warn!(call_id = recorder.call_id(), %error, "failed to flush LLM response chunks");
                }
            });
        }
        Ok(())
    }

    pub async fn event(&self, event: &ModelEvent) -> Result<()> {
        let attempt = self.inner.attempt.lock().await;
        if is_valid_response_event(event)
            && attempt
                .first_valid_response_recorded
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            if let Err(error) = self
                .inner
                .store
                .record_llm_first_valid_response(&attempt.call_id, elapsed_ms(attempt.started))
                .await
            {
                attempt
                    .first_valid_response_recorded
                    .store(false, Ordering::Release);
                return Err(error);
            }
        }
        drop(attempt);

        match event {
            ModelEvent::TextDelta(delta) if !delta.trim().is_empty() => {
                let attempt = self.inner.attempt.lock().await;
                if attempt
                    .first_text_recorded
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    if let Err(error) = self
                        .inner
                        .store
                        .record_llm_first_text(&attempt.call_id, elapsed_ms(attempt.started))
                        .await
                    {
                        attempt.first_text_recorded.store(false, Ordering::Release);
                        return Err(error);
                    }
                }
            }
            ModelEvent::Usage(usage) => self.usage(*usage).await?,
            ModelEvent::Done(reason) => self.completed(*reason).await?,
            _ => {}
        }
        Ok(())
    }

    pub async fn usage(&self, usage: Usage) -> Result<()> {
        let attempt = self.inner.attempt.lock().await;
        self.inner
            .store
            .record_llm_usage(&attempt.call_id, usage)
            .await
    }

    pub async fn completed(&self, reason: FinishReason) -> Result<()> {
        self.finish("completed", Some(finish_reason(reason)), None, None)
            .await
    }

    pub async fn failed(&self, error: &crate::Error) -> Result<()> {
        self.finish(
            "error",
            None,
            Some(error_kind(error)),
            Some(&error.to_string()),
        )
        .await
    }

    pub(crate) async fn restart_attempt(&self, error: &crate::Error) -> Result<()> {
        let mut attempt = self.inner.attempt.lock().await;
        if self.is_finished() {
            return Err(crate::Error::Protocol(
                "cannot restart a finished LLM call recorder".into(),
            ));
        }
        self.flush_locked(&mut attempt).await?;
        self.inner
            .store
            .finish_llm_call(
                &attempt.call_id,
                "error",
                None,
                elapsed_ms(attempt.started),
                Some(error_kind(error)),
                Some(&error.to_string()),
            )
            .await?;

        let mut call = self.inner.base_call.clone();
        call.call_id = uuid::Uuid::new_v4().to_string();
        if let Err(error) = self.inner.store.start_llm_call(&call).await {
            self.inner.finished.store(true, Ordering::Release);
            return Err(error);
        }
        *attempt = AttemptState::new(call.call_id);
        // Keep next_generation monotonic so old flush timers cannot flush this attempt.
        Ok(())
    }

    pub async fn cancelled(&self) -> Result<()> {
        self.finish("cancelled", None, None, None).await
    }

    async fn finish(
        &self,
        status: &str,
        reason: Option<&str>,
        error_kind: Option<&str>,
        error_message: Option<&str>,
    ) -> Result<()> {
        if self.is_finished() {
            return Ok(());
        }
        let mut attempt = self.inner.attempt.lock().await;
        if self.is_finished() {
            return Ok(());
        }
        self.flush_locked(&mut attempt).await?;
        self.inner
            .store
            .finish_llm_call(
                &attempt.call_id,
                status,
                reason,
                elapsed_ms(attempt.started),
                error_kind,
                error_message,
            )
            .await?;
        self.inner.finished.store(true, Ordering::Release);
        Ok(())
    }

    async fn flush_generation(&self, generation: u64) -> Result<()> {
        let mut attempt = self.inner.attempt.lock().await;
        if attempt.chunks.generation != generation {
            return Ok(());
        }
        self.flush_locked(&mut attempt).await
    }

    async fn flush_locked(&self, attempt: &mut AttemptState) -> Result<()> {
        let buffer = &mut attempt.chunks;
        if buffer.chunks.is_empty() {
            return Ok(());
        }
        let chunks = std::mem::take(&mut buffer.chunks);
        buffer.bytes = 0;
        buffer.first_chunk_at = None;
        if let Err(error) = self
            .inner
            .store
            .record_llm_chunks(&attempt.call_id, &chunks, self.inner.detailed)
            .await
        {
            buffer.bytes = chunks.iter().map(|chunk| chunk.byte_count).sum();
            buffer.first_chunk_at = Some(Instant::now());
            buffer.chunks = chunks;
            return Err(error);
        }
        Ok(())
    }

    fn call_id(&self) -> String {
        self.inner
            .attempt
            .try_lock()
            .map(|attempt| attempt.call_id.clone())
            .unwrap_or_else(|_| self.inner.base_call.call_id.clone())
    }
}

fn elapsed_ms(started: Instant) -> i64 {
    started.elapsed().as_millis().min(i64::MAX as u128) as i64
}

fn finish_reason(reason: FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolUse => "tool_use",
    }
}

fn error_kind(error: &crate::Error) -> &'static str {
    match error {
        crate::Error::Provider(_) | crate::Error::Resource { .. } | crate::Error::Http(_) => {
            "provider"
        }
        crate::Error::Cancelled => "cancelled",
        crate::Error::Database(_) | crate::Error::Store(_) => "store",
        _ => "internal",
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{
        ModelConfigInput, ModelType, NewLlmCall, ProviderType, OPENAI_CHAT_ENDPOINT,
    };

    use super::*;

    async fn restart_test_recorder() -> (tempfile::TempDir, Store, CallRecorder) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        store.set_detailed_logging(true).await.unwrap();
        let recorder = CallRecorder::start(
            store.clone(),
            NewLlmCall {
                call_id: "first-attempt".into(),
                run_id: "run".into(),
                conversation_id: "conversation".into(),
                provider_call_index: 3,
                model_hash: "test-model-hash".into(),
                provider_type: ProviderType::OpenAiChat,
                provider_url: "https://example.com".into(),
                request_type: ProviderType::OpenAiChat,
                request_url: "https://example.com/v1/chat/completions".into(),
                model_id: "test-model".into(),
                display_name: "Test Model".into(),
                reasoning_effort: Some("high".into()),
                fast: true,
                message_count: 2,
                tool_count: 1,
                detailed: false,
            },
        )
        .await
        .unwrap();
        (directory, store, recorder)
    }

    #[tokio::test]
    async fn restart_keeps_failed_and_completed_attempts_independent() {
        let (_directory, store, recorder) = restart_test_recorder().await;
        let first_body = serde_json::json!({"attempt": 1});
        recorder
            .request(serde_json::json!({}), &first_body)
            .await
            .unwrap();
        recorder.response_headers(429).await.unwrap();
        recorder.response_chunk(b"rate limited").await.unwrap();
        recorder
            .usage(Usage {
                input_tokens: Some(7),
                ..Usage::default()
            })
            .await
            .unwrap();
        let error = crate::Error::Provider("rate limited".into());
        recorder.restart_attempt(&error).await.unwrap();
        assert!(!recorder.is_finished());

        let first = store.llm_call("first-attempt").await.unwrap().unwrap();
        let calls = store.llm_calls(10).await.unwrap();
        assert_eq!(calls.len(), 2);
        let second = calls
            .iter()
            .find(|call| call.call_id != first.call_id)
            .unwrap();
        assert!(uuid::Uuid::parse_str(&second.call_id).is_ok());
        assert_eq!(first.status, "error");
        assert_eq!(first.http_status, Some(429));
        assert_eq!(first.error_kind.as_deref(), Some("provider"));
        assert_eq!(first.error_message, Some(error.to_string()));
        assert!(first.finished_at_ms.is_some());
        assert!(first.duration_ms.is_some());
        assert_eq!(second.status, "running");
        assert_eq!(second.http_status, None);
        assert_eq!(second.response_headers_at_ms, None);
        assert_eq!(second.first_event_at_ms, None);
        assert_eq!(second.first_text_at_ms, None);
        assert_eq!(second.first_valid_response_at_ms, None);
        assert_eq!(second.finished_at_ms, None);
        assert_eq!(second.duration_ms, None);
        assert_eq!(second.usage, None);
        assert_eq!(second.response_bytes, 0);
        assert_eq!(second.run_id, first.run_id);
        assert_eq!(second.conversation_id, first.conversation_id);
        assert_eq!(second.provider_call_index, first.provider_call_index);
        assert_eq!(second.model_hash, first.model_hash);
        assert_eq!(second.provider_type, first.provider_type);
        assert_eq!(second.provider_url, first.provider_url);
        assert_eq!(second.request_type, first.request_type);
        assert_eq!(second.request_url, first.request_url);
        assert_eq!(second.model_id, first.model_id);
        assert_eq!(second.display_name, first.display_name);
        assert_eq!(second.reasoning_effort, first.reasoning_effort);
        assert_eq!(second.fast, first.fast);
        assert_eq!(second.message_count, first.message_count);
        assert_eq!(second.tool_count, first.tool_count);
        assert!(second.detailed);

        let second_body = serde_json::json!({"attempt": 2});
        recorder
            .request(serde_json::json!({}), &second_body)
            .await
            .unwrap();
        recorder.response_headers(200).await.unwrap();
        recorder.response_chunk(b"success").await.unwrap();
        recorder
            .event(&ModelEvent::TextDelta("success".into()))
            .await
            .unwrap();
        recorder
            .usage(Usage {
                input_tokens: Some(11),
                output_tokens: Some(2),
                ..Usage::default()
            })
            .await
            .unwrap();
        recorder.completed(FinishReason::Stop).await.unwrap();
        assert!(recorder.is_finished());

        let first = store.llm_call(&first.call_id).await.unwrap().unwrap();
        let second = store.llm_call(&second.call_id).await.unwrap().unwrap();
        assert_eq!(first.status, "error");
        assert_eq!(first.http_status, Some(429));
        assert_eq!(first.input_tokens, Some(7));
        assert_eq!(first.output_tokens, None);
        assert_eq!(first.first_text_at_ms, None);
        assert_eq!(first.first_valid_response_at_ms, None);
        assert_eq!(second.status, "completed");
        assert_eq!(second.http_status, Some(200));
        assert_eq!(second.finish_reason.as_deref(), Some("stop"));
        assert_eq!(second.error_kind, None);
        assert_eq!(second.error_message, None);
        assert_eq!(second.input_tokens, Some(11));
        assert_eq!(second.output_tokens, Some(2));
        assert!(second.first_text_at_ms.is_some());
        assert!(second.first_valid_response_at_ms.is_some());
        assert!(second.duration_ms.is_some());
        for (call, body, data) in [
            (&first, first_body, "rate limited"),
            (&second, second_body, "success"),
        ] {
            assert_eq!(
                store
                    .llm_call_request(&call.call_id)
                    .await
                    .unwrap()
                    .unwrap()
                    .body,
                body
            );
            let chunks = store.llm_call_chunks(&call.call_id).await.unwrap();
            assert_eq!(chunks.len(), 1);
            assert_eq!(chunks[0].seq, 0);
            assert_eq!(chunks[0].data, data);
            assert_eq!(call.response_bytes, data.len() as i64);
            assert_eq!(call.stream_event_count, 1);
        }
        assert!(matches!(
            recorder.restart_attempt(&error).await,
            Err(crate::Error::Protocol(_))
        ));
        assert_eq!(store.llm_calls(10).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn dropping_guard_after_restart_cancels_only_the_new_attempt() {
        let (_directory, store, recorder) = restart_test_recorder().await;
        let guard = recorder.cancel_on_drop();
        recorder.response_headers(429).await.unwrap();
        recorder.response_chunk(b"rate limited").await.unwrap();
        recorder
            .restart_attempt(&crate::Error::Provider("rate limited".into()))
            .await
            .unwrap();
        recorder.response_headers(200).await.unwrap();
        recorder.response_chunk(b"pending").await.unwrap();
        drop(guard);

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !recorder.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let calls = store.llm_calls(10).await.unwrap();
        assert_eq!(calls.len(), 2);
        for call in calls {
            let chunks = store.llm_call_chunks(&call.call_id).await.unwrap();
            assert_eq!(chunks.len(), 1);
            assert_eq!(chunks[0].seq, 0);
            if call.call_id == "first-attempt" {
                assert_eq!(call.status, "error");
                assert_eq!(call.http_status, Some(429));
                assert_eq!(chunks[0].data, "rate limited");
            } else {
                assert_eq!(call.status, "cancelled");
                assert_eq!(call.http_status, Some(200));
                assert_eq!(chunks[0].data, "pending");
            }
        }
        assert!(matches!(
            recorder.restart_attempt(&crate::Error::Cancelled).await,
            Err(crate::Error::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn dropping_an_unfinished_call_guard_marks_the_call_cancelled() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        let model = store
            .create_model(&ModelConfigInput {
                sort_order: 0,
                display_name: "Test Model".into(),
                group_name: None,
                model_type: ModelType::OpenAi,
                base_url: "https://example.com/v1/chat/completions".into(),
                use_full_url: true,
                api_key: "test-key".into(),
                tooltip_data: "Test Model".into(),
                model_id: "test-model".into(),
                reasoning_effort: None,
                openai_endpoint: OPENAI_CHAT_ENDPOINT.into(),
                openai_extra_params_enabled: false,
                openai_extra_params: serde_json::json!({}),
                custom_headers_enabled: false,
                custom_headers: serde_json::json!({}),
                anthropic_extra_params_enabled: false,
                anthropic_extra_params: serde_json::json!({}),
                context_window_tokens: None,
                max_completion_tokens: None,
                anthropic_max_tokens: None,
                anthropic_thinking_effort: None,
                thinking_budget_tokens: None,
            })
            .await
            .unwrap();
        let recorder = CallRecorder::start(
            store.clone(),
            NewLlmCall {
                call_id: "cancel-on-drop".into(),
                run_id: "run".into(),
                conversation_id: "conversation".into(),
                provider_call_index: 0,
                model_hash: model.model_hash,
                provider_type: ProviderType::OpenAiChat,
                provider_url: "https://example.com".into(),
                request_type: ProviderType::OpenAiChat,
                request_url: "https://example.com/v1/chat/completions".into(),
                model_id: "test-model".into(),
                display_name: "Test Model".into(),
                reasoning_effort: None,
                fast: false,
                message_count: 1,
                tool_count: 0,
                detailed: false,
            },
        )
        .await
        .unwrap();

        drop(recorder.cancel_on_drop());

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            let status: String =
                sqlx::query_scalar("SELECT status FROM llm_calls WHERE call_id = ?")
                    .bind("cancel-on-drop")
                    .fetch_one(store.pool())
                    .await
                    .unwrap();
            if status == "cancelled" {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "unfinished recorder stayed running after its stream was dropped"
            );
            tokio::task::yield_now().await;
        }
    }
}
