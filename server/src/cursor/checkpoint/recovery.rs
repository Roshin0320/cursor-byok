//! Restores Conversation Messages and imports inline historical roots once.
use crate::{
    cursor::{checkpoint::messages, protocol::proto::agent::v1 as pb},
    model::CanonicalMessage,
    store::BlobId,
    Error, Result,
};

use super::{inline_history, CheckpointBuilder};

pub(crate) struct RestoredHistory {
    pub messages: Vec<CanonicalMessage>,
    pub imported: bool,
}

impl CheckpointBuilder {
    pub async fn import_prefetched(&self, blobs: &[pb::PreFetchedBlob]) -> Result<()> {
        for blob in blobs {
            let expected = BlobId::from_bytes(&blob.id)?;
            let actual = self.store.put_blob(&blob.value, &[]).await?;
            if expected != actual {
                return Err(Error::Protocol(format!(
                    "prefetched Blob hash mismatch: {}",
                    expected.to_base64()
                )));
            }
        }
        Ok(())
    }

    pub(crate) async fn hydrate_messages(
        &self,
        state: &pb::ConversationStateStructure,
    ) -> Result<RestoredHistory> {
        let roots = &state.root_prompt_messages_json;
        if roots.iter().any(|root| root.len() != 32) {
            if roots.iter().any(|root| root.len() == 32) {
                return Err(Error::Protocol(
                    "Cursor history mixes inline messages and BlobIDs; cannot import safely".into(),
                ));
            }
            if !state.pending_tool_calls.is_empty() {
                return Err(Error::Protocol(
                    "Cannot import inline Cursor history with pending tool calls".into(),
                ));
            }
            // Import only the roots. Other checkpoint fields must remain real BlobIDs.
            for raw_id in state
                .turns
                .iter()
                .chain(&state.todos)
                .chain(state.plan.iter())
                .chain(state.summary.iter())
                .chain(state.summary_archive.iter())
                .chain(&state.summary_archives)
            {
                BlobId::from_bytes(raw_id).map_err(|_| {
                    Error::Protocol(
                        "Inline Cursor history has an invalid checkpoint dependency BlobID".into(),
                    )
                })?;
            }
            return Ok(RestoredHistory {
                messages: inline_history::decode(roots)?,
                imported: true,
            });
        }
        let mut messages = Vec::new();
        for (ordinal, raw_id) in roots.iter().enumerate() {
            let id = BlobId::from_bytes(raw_id)?;
            let Some(data) = self.sync.get(&id).await? else {
                return Err(Error::Protocol(format!(
                    "missing message Blob {}",
                    id.to_base64()
                )));
            };
            messages.push(messages::decode(
                &data,
                format!("cursor-root:{}:{ordinal}", id.to_base64()),
            )?);
        }
        Ok(RestoredHistory {
            messages,
            imported: false,
        })
    }

    /// Replace imported roots with the same current-format projection used for new runs.
    /// Each Blob must be acknowledged by Cursor before a checkpoint can reference it.
    pub(crate) async fn import_history_roots(
        &mut self,
        messages: &[CanonicalMessage],
        instructions: &str,
        model: &str,
    ) -> Result<()> {
        let encoded = messages::stable_messages(instructions, messages, model)?;
        let mut roots = Vec::with_capacity(encoded.len());
        for message in encoded {
            roots.push(self.sync.persist(&message, &[]).await?.as_bytes().to_vec());
        }
        self.base.root_prompt_messages_json = roots;
        self.roots = None;
        Ok(())
    }
}
