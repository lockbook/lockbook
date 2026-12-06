use std::collections::HashSet;
use std::pin::pin;

use futures::{StreamExt, TryStreamExt, stream};
use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::documents::doc_log::DocEntry;
use crate::io::documents::history::{self, DocHistory};
use crate::io::server::Server;
use crate::model::api::{
    DocEvent, GetChunkRequest, GetDocLogRequest, PushDocRequest, PutChunkRequest,
};
use crate::model::crypto::{AESKey, DecryptedDocument};
use crate::model::errors::{LbErr, LbErrKind, LbResult};
use crate::model::file_like::FileLike;
use crate::model::file_metadata::{DocumentHmac, FileType};
use crate::model::filename::DocumentType;
use crate::model::tree_like::TreeLike;
use crate::model::validate;

use super::events::Actor;

const CONCURRENT_REQUESTS: usize = 8;

fn snapshot_chunks(entries: &[DocEntry]) -> HashSet<DocumentHmac> {
    entries
        .iter()
        .flat_map(|entry| match entry {
            DocEntry::Snapshot(snapshot) => snapshot.chunks.as_slice(),
            DocEntry::Diff(_) => &[],
        })
        .map(|chunk| chunk.hmac)
        .collect()
}

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub(crate) async fn read_v3(
        &self, id: Uuid, key: AESKey,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        self.read_doc(id, key)
    }

    pub(crate) async fn write_v3(&self, id: Uuid, key: AESKey, content: &[u8]) -> LbResult<()> {
        self.write_snapshot(id, key, content)?;
        self.events.doc_written(id, Actor::User(None));
        Ok(())
    }

    pub(crate) async fn safe_write_v3(
        &self, id: Uuid, key: AESKey, old_hmac: Option<DocumentHmac>, content: &[u8],
        origin: Option<Uuid>,
    ) -> LbResult<DocumentHmac> {
        let snapshot = self.safe_write_snapshot(id, key, old_hmac, content)?;
        self.events.doc_written(id, Actor::User(origin));
        Ok(snapshot.version.timestamped_value.value.hmac)
    }

    async fn v3_doc(&self, id: Uuid) -> LbResult<(Uuid, AESKey, DocumentType)> {
        let tx = self.ro_tx().await;
        let db = tx.db();
        let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
        let id = match tree.find(&id)?.file_type() {
            FileType::Document | FileType::Folder => id,
            FileType::Link { target } => target,
        };
        validate::is_document(tree.find(&id)?)?;
        let key = tree.decrypt_key(&id, &self.keychain)?;
        let name = tree.name(&id, &self.keychain)?;
        Ok((id, key, DocumentType::from_file_name_using_extension(&name)))
    }

    pub async fn read_doc_v3(
        &self, id: Uuid,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        let (id, key, _) = self.v3_doc(id).await?;
        self.read_doc(id, key)
    }

    pub async fn safe_write_diff(
        &self, id: Uuid, old_hmac: Option<DocumentHmac>, content: &[u8], origin: Option<Uuid>,
    ) -> LbResult<DocumentHmac> {
        let (id, key, _) = self.v3_doc(id).await?;

        let hmac = self.write_diff(id, key, old_hmac, content)?;
        self.events.doc_written(id, Actor::User(origin));
        Ok(hmac)
    }

    pub async fn push_doc_v3(&self, id: Uuid) -> LbResult<()> {
        let account = self.get_account()?;
        let (id, key, _) = self.v3_doc(id).await?;
        let entries = self.local_entries(id)?;
        if entries.is_empty() {
            return Ok(());
        }
        stream::iter(snapshot_chunks(&entries))
            .map(|hmac| async move {
                let chunk = self.read_chunk(id, &hmac)?;
                self.client
                    .put_doc_chunk(account, PutChunkRequest { id, hmac, chunk })
                    .await?;
                Ok::<_, LbErr>(())
            })
            .buffer_unordered(CONCURRENT_REQUESTS)
            .try_collect::<()>()
            .await?;
        self.client
            .push_doc_entry(account, PushDocRequest { id, entries: entries.clone() })
            .await?;
        self.apply_to_base(id, key, entries, |_, ours, _| Some(ours.to_vec()))
    }

    pub async fn pull_doc_v3(&self, id: Uuid) -> LbResult<()> {
        let account = self.get_account()?;
        let (id, key, document_type) = self.v3_doc(id).await?;
        let after = self.base_head(id)?;
        let log = self
            .client
            .get_doc_log(account, GetDocLogRequest { id, after })
            .await?;
        if log.entries.is_empty() {
            return Ok(());
        }
        stream::iter(snapshot_chunks(&log.entries))
            .map(|hmac| async move {
                if !self.has_chunk(id, &hmac)? {
                    let response = self
                        .client
                        .get_doc_chunk(account, GetChunkRequest { id, hmac })
                        .await?;
                    self.write_chunk(id, &hmac, &response.chunk)?;
                }
                Ok::<_, LbErr>(())
            })
            .buffer_unordered(CONCURRENT_REQUESTS)
            .try_collect::<()>()
            .await?;
        self.apply_to_base(id, key, log.entries, |base, ours, theirs| {
            document_type.merge(base, ours, theirs)
        })?;
        self.events.doc_written(id, Actor::Sync);
        Ok(())
    }

    pub async fn write_snapshot_v3(&self, id: Uuid, content: Vec<u8>) -> LbResult<()> {
        let (id, key, _) = self.v3_doc(id).await?;
        self.write_snapshot(id, key, &content)?;
        self.events.doc_written(id, Actor::User(None));
        Ok(())
    }

    pub async fn doc_history(&self, id: Uuid) -> LbResult<DocHistory> {
        let account = self.get_account()?;
        let me = account.public_key();
        let (id, key, _) = self.v3_doc(id).await?;
        let mut history = history::replay(&self.doc_dir(id), &key)?;

        let tx = self.ro_tx().await;
        let db = tx.db();
        for entry in &mut history.entries {
            entry.name = if entry.author.0 == me {
                account.username.clone()
            } else if let Some(name) = db.pub_key_lookup.get(&entry.author) {
                name.clone()
            } else {
                entry.author.0.serialize_compressed()[1..5]
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect()
            };
        }
        Ok(history)
    }

    pub async fn sync_doc_v3(&self, id: Uuid) -> LbResult<()> {
        let mut attempts = 0;
        loop {
            self.pull_doc_v3(id).await?;
            match self.push_doc_v3(id).await {
                Err(err) if err.kind == LbErrKind::ReReadRequired && attempts < 5 => {
                    attempts += 1;
                }
                result => return result,
            }
        }
    }

    pub async fn follow_doc_events(&self) -> LbResult<()> {
        let Ok(account) = self.get_account() else {
            return Ok(());
        };
        let events = self.client.doc_events(account).await?;
        let mut events = pin!(events);

        stream::iter(self.v3_docs()?)
            .for_each_concurrent(CONCURRENT_REQUESTS, |id| self.pull_if_behind(id, u64::MAX))
            .await;
        while let Some(DocEvent { id, head }) = events.next().await {
            self.pull_if_behind(id, head).await;
        }
        Ok(())
    }

    async fn pull_if_behind(&self, id: Uuid, head: u64) {
        if self.base_head(id).is_ok_and(|base| base >= head) {
            return;
        }
        if let Err(err) = self.pull_doc_v3(id).await {
            debug!("v3 pull of {id} failed: {err:?}");
        }
    }

    pub(crate) fn doc_events_worker(self) {
        #[cfg(not(target_family = "wasm"))]
        tokio::spawn(async move {
            let mut failures = 0;
            loop {
                failures = match self.follow_doc_events().await {
                    Ok(()) => 0,
                    Err(_) => (failures + 1).min(6),
                };
                let seconds = rand::Rng::gen_range(&mut rand::thread_rng(), 1.0..10.0)
                    * f64::from(1 << failures);
                tokio::time::sleep(std::time::Duration::from_secs_f64(seconds)).await;
            }
        });
    }
}
