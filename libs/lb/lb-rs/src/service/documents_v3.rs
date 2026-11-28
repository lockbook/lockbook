use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::documents::doc_log::DocEntry;
use crate::io::server::Server;
use crate::model::api::{GetChunkRequest, GetDocLogRequest, PushDocRequest, PutChunkRequest};
use crate::model::crypto::{AESKey, DecryptedDocument};
use crate::model::errors::LbResult;
use crate::model::file_like::FileLike;
use crate::model::file_metadata::{DocumentHmac, FileType};
use crate::model::tree_like::TreeLike;
use crate::model::validate;

use super::events::Actor;

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub(crate) async fn read_v3(
        &self, id: Uuid, key: AESKey,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        self.read_doc(id, key)
    }

    pub(crate) async fn write_v3(&self, id: Uuid, key: AESKey, content: &[u8]) -> LbResult<()> {
        self.write_snapshot(id, key, content.to_vec())?;
        self.events.doc_written(id, Actor::User(None));
        Ok(())
    }

    pub(crate) async fn safe_write_v3(
        &self, id: Uuid, key: AESKey, old_hmac: Option<DocumentHmac>, content: &[u8],
        origin: Option<Uuid>,
    ) -> LbResult<DocumentHmac> {
        let snapshot = self.safe_write_snapshot(id, key, old_hmac, content.to_vec())?;
        self.events.doc_written(id, Actor::User(origin));
        Ok(snapshot.version.timestamped_value.value.hmac)
    }

    pub async fn safe_write_diff(
        &self, id: Uuid, old_hmac: Option<DocumentHmac>, content: &[u8], origin: Option<Uuid>,
    ) -> LbResult<DocumentHmac> {
        let (id, key) = {
            let tx = self.ro_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
            let id = match tree.find(&id)?.file_type() {
                FileType::Document | FileType::Folder => id,
                FileType::Link { target } => target,
            };
            validate::is_document(tree.find(&id)?)?;
            (id, tree.decrypt_key(&id, &self.keychain)?)
        };

        let hmac = self.write_diff(id, key, old_hmac, content)?;
        self.events.doc_written(id, Actor::User(origin));
        Ok(hmac)
    }

    pub async fn push_doc_v3(&self, id: Uuid) -> LbResult<()> {
        let account = self.get_account()?;
        for entry in self.local_entries(id)? {
            if let DocEntry::Snapshot(snapshot) = &entry {
                for chunk in &snapshot.chunks {
                    let content = self.read_chunk(id, &chunk.hmac)?;
                    self.client
                        .put_doc_chunk(
                            account,
                            PutChunkRequest { id, hmac: chunk.hmac, chunk: content },
                        )
                        .await?;
                }
            }
            self.client
                .push_doc_entry(account, PushDocRequest { id, entry: entry.clone() })
                .await?;
            self.apply_to_base(id, vec![entry])?;
        }
        Ok(())
    }

    pub async fn pull_doc_v3(&self, id: Uuid) -> LbResult<()> {
        let account = self.get_account()?;
        let after = self.base_head(id)?;
        let log = self
            .client
            .get_doc_log(account, GetDocLogRequest { id, after })
            .await?;
        if log.entries.is_empty() {
            return Ok(());
        }
        for entry in &log.entries {
            if let DocEntry::Snapshot(snapshot) = entry {
                for chunk in &snapshot.chunks {
                    if !self.has_chunk(id, &chunk.hmac)? {
                        let response = self
                            .client
                            .get_doc_chunk(account, GetChunkRequest { id, hmac: chunk.hmac })
                            .await?;
                        self.write_chunk(id, &chunk.hmac, &response.chunk)?;
                    }
                }
            }
        }
        self.apply_to_base(id, log.entries)?;
        self.events.doc_written(id, Actor::Sync);
        Ok(())
    }

    pub async fn sync_doc_v3(&self, id: Uuid) -> LbResult<()> {
        self.pull_doc_v3(id).await?;
        self.push_doc_v3(id).await
    }
}
