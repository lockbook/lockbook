use crate::ServerError::ClientError;
use crate::billing::app_store_client::AppStoreClient;
use crate::billing::google_play_client::GooglePlayClient;
use crate::billing::stripe_client::StripeClient;
use crate::document_service::{DocumentService, stored};
use crate::guard::ServerTx;
use crate::{RequestContext, ServerError, ServerState};
use lb_rs::io::documents::doc_log::{DocEntry, DocState};
use lb_rs::io::documents::snapshot::CHUNK_SIZE;
use lb_rs::model::access_info::UserAccessMode;
use lb_rs::model::api::*;
use lb_rs::model::file_like::FileLike;
use lb_rs::model::file_metadata::{DocumentHmac, FileType, Owner};
use lb_rs::model::pubkey;
use lb_rs::model::server_tree::ServerTree;
use lb_rs::model::tree_like::TreeLike;
use rayon::prelude::*;
use std::collections::HashSet;
use uuid::Uuid;

const MAX_CHUNK_BYTES: usize = CHUNK_SIZE + 64 * 1024;

pub fn check_entries(
    view: &DocState, id: Uuid, entries: &[DocEntry], has_chunk: impl Fn(&DocumentHmac) -> bool,
) -> Result<(), DocLogError> {
    let mut head = view.head;
    let mut latest = view.latest;
    for entry in entries {
        let version = &entry.version().timestamped_value.value;
        if entry.seq() != head + 1 {
            return Err(DocLogError::Behind { head: view.head });
        }
        if version.base != latest {
            return Err(DocLogError::BaseMismatch);
        }
        match entry {
            DocEntry::Diff(diff) => {
                if diff.doc_id != id {
                    return Err(DocLogError::WrongDocument);
                }
            }
            DocEntry::Snapshot(snapshot) => {
                let missing: Vec<DocumentHmac> = snapshot
                    .chunks
                    .iter()
                    .map(|chunk| chunk.hmac)
                    .filter(|hmac| !has_chunk(hmac))
                    .collect();
                if !missing.is_empty() {
                    return Err(DocLogError::ChunksMissing(missing));
                }
            }
        }
        head = entry.seq();
        latest = Some(version.hmac);
    }
    Ok(())
}

pub fn entries_after(view: &DocState, after: u64) -> Vec<DocEntry> {
    let mut entries = vec![];
    let mut from = after;
    if let Some(snapshot) = &view.last_snapshot {
        if snapshot.seq > after {
            entries.push(DocEntry::Snapshot(snapshot.clone()));
            from = snapshot.seq;
        }
    }
    for diff in &view.diffs {
        if diff.seq > from {
            entries.push(DocEntry::Diff(diff.clone()));
        }
    }
    entries
}

impl<S, A, G, D> ServerState<S, A, G, D>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    async fn doc_access(
        &self, requester: Owner, id: Uuid, write: bool,
    ) -> Result<(), ServerError<DocLogError>> {
        let mut lock = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut lock)?;
        let db = &mut *tx;
        let meta_exists = db.metas.get(&id).is_some();
        let mut tree = ServerTree::new(
            requester,
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();

        let Some(file_type) = tree.maybe_find(&id).map(|file| file.file_type()) else {
            return Err(ClientError(if meta_exists {
                DocLogError::NotPermissioned
            } else {
                DocLogError::DocumentNotFound
            }));
        };
        if file_type != FileType::Document {
            return Err(ClientError(DocLogError::DocumentNotFound));
        }
        if tree.calculate_deleted(&id)? {
            return Err(ClientError(DocLogError::DocumentDeleted));
        }
        if write
            && !matches!(
                tree.access_mode(requester, &id)?,
                Some(UserAccessMode::Write | UserAccessMode::Owner)
            )
        {
            return Err(ClientError(DocLogError::NotPermissioned));
        }
        tx.end()?;
        Ok(())
    }

    async fn doc_watchers(&self, id: Uuid) -> HashSet<Owner> {
        let db = self.index_db.lock().await;
        let mut watchers = HashSet::new();
        let mut at = id;
        while let Some(meta) = db.schema.metas.get(&at) {
            watchers.insert(meta.owner());
            for access in meta.user_access_keys() {
                if !access.deleted {
                    watchers.insert(Owner(access.encrypted_for));
                }
            }
            if meta.is_root() {
                break;
            }
            at = *meta.parent();
        }
        watchers
    }

    pub async fn put_doc_chunk(
        &self, context: RequestContext<PutChunkRequest>,
    ) -> Result<(), ServerError<DocLogError>> {
        let PutChunkRequest { id, hmac, chunk } = context.request;
        if chunk.value.len() > MAX_CHUNK_BYTES {
            return Err(ClientError(DocLogError::ChunkTooLarge));
        }
        self.doc_access(Owner(context.public_key), id, true).await?;
        self.document_service
            .put_chunk(id, hmac, &chunk)
            .map_err(stored)
    }

    pub async fn get_doc_chunk(
        &self, context: RequestContext<GetChunkRequest>,
    ) -> Result<GetChunkResponse, ServerError<DocLogError>> {
        let GetChunkRequest { id, hmac } = context.request;
        self.doc_access(Owner(context.public_key), id, false)
            .await?;
        match self.document_service.get_chunk(id, hmac).map_err(stored)? {
            Some(chunk) => Ok(GetChunkResponse { chunk }),
            None => Err(ClientError(DocLogError::ChunkNotFound)),
        }
    }

    pub async fn push_doc_entry(
        &self, context: RequestContext<PushDocRequest>,
    ) -> Result<PushDocResponse, ServerError<DocLogError>> {
        let PushDocRequest { id, entries } = context.request;
        if entries.par_iter().any(|entry| {
            let version = entry.version();
            version.public_key != context.public_key || pubkey::verify_signature(version).is_err()
        }) {
            return Err(ClientError(DocLogError::BadSignature));
        }
        self.doc_access(Owner(context.public_key), id, true).await?;
        let head = self
            .document_service
            .push_entries(id, entries)
            .map_err(stored)?
            .map_err(ClientError)?;
        self.doc_events
            .publish(&self.doc_watchers(id).await, DocEvent { id, head });
        Ok(PushDocResponse { head })
    }

    pub async fn get_doc_log(
        &self, context: RequestContext<GetDocLogRequest>,
    ) -> Result<GetDocLogResponse, ServerError<DocLogError>> {
        let GetDocLogRequest { id, after } = context.request;
        self.doc_access(Owner(context.public_key), id, false)
            .await?;
        let (head, entries) = self.document_service.get_log(id, after).map_err(stored)?;
        Ok(GetDocLogResponse { head, entries })
    }
}
