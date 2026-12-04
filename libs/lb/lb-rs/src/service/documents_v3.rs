use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::documents::doc_log::DocEntry;
use crate::io::server::Server;
use crate::model::api::{GetChunkRequest, GetDocLogRequest, PushDocRequest, PutChunkRequest};
use crate::model::crypto::{AESKey, DecryptedDocument};
use crate::model::errors::{LbErrKind, LbResult};
use crate::model::file_like::FileLike;
use crate::model::file_metadata::{DocumentHmac, FileType};
use crate::model::filename::DocumentType;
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
        for entry in &entries {
            if let DocEntry::Snapshot(snapshot) = entry {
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
        }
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
        self.apply_to_base(id, key, log.entries, |base, ours, theirs| {
            document_type.merge(base, ours, theirs)
        })?;
        self.events.doc_written(id, Actor::Sync);
        Ok(())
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
}
