use crate::ServerError::ClientError;
use crate::billing::app_store_client::AppStoreClient;
use crate::billing::google_play_client::GooglePlayClient;
use crate::billing::stripe_client::StripeClient;
use crate::document_service::DocumentService;
use crate::guard::ServerTx;
use crate::{RequestContext, ServerError, ServerState};
use lb_rs::io::documents::snapshot::CHUNK_SIZE;
use lb_rs::model::access_info::UserAccessMode;
use lb_rs::model::api::*;
use lb_rs::model::crypto::EncryptedDocument;
use lb_rs::model::doc_entry::{DocEntry, head, weight};
use lb_rs::model::file_like::FileLike;
use lb_rs::model::file_metadata::{FileType, Owner};
use lb_rs::model::pubkey;
use lb_rs::model::server_tree::ServerTree;
use lb_rs::model::tree_like::TreeLike;
use rayon::prelude::*;
use tracing::info;
use uuid::Uuid;

const MAX_CHUNK_BYTES: usize = CHUNK_SIZE + 64 * 1024;

pub type DocResult<T> = Result<T, ServerError<DocLogError>>;

impl<S, A, G, D> ServerState<S, A, G, D>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    async fn can_access(&self, requester: Owner, id: Uuid, write: bool) -> DocResult<()> {
        let mut lock = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut lock)?;
        let db = &mut *tx;
        let admins = &self.config.admin.admins;
        if self.config.features.v3_admins_only && !Self::is_admin(db, &requester.0, admins)? {
            return Err(ClientError(DocLogError::NotPermissioned));
        }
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

        let found = tree.maybe_find(&id).map(|file| file.file_type());
        let error = if found.is_none() && meta_exists {
            DocLogError::NotPermissioned
        } else if found != Some(FileType::Document) {
            DocLogError::DocumentNotFound
        } else if tree.calculate_deleted(&id)? {
            DocLogError::DocumentDeleted
        } else if write && tree.access_mode(requester, &id)? < Some(UserAccessMode::Write) {
            DocLogError::NotPermissioned
        } else {
            return Ok(tx.end()?);
        };
        Err(ClientError(error))
    }

    pub async fn put_doc_chunk(&self, context: RequestContext<PutChunkRequest>) -> DocResult<()> {
        let PutChunkRequest { id, hmac, chunk } = context.request;
        if chunk.value.len() > MAX_CHUNK_BYTES {
            return Err(ClientError(DocLogError::ChunkTooLarge));
        }
        self.can_access(Owner(context.public_key), id, true).await?;
        self.document_service.put_chunk(id, hmac, chunk)
    }

    pub async fn get_doc_chunk(
        &self, context: RequestContext<GetChunkRequest>,
    ) -> DocResult<EncryptedDocument> {
        let GetChunkRequest { id, hmac } = context.request;
        self.can_access(Owner(context.public_key), id, false)
            .await?;
        let chunk = self.document_service.get_chunk(id, hmac)?;
        chunk.ok_or(ClientError(DocLogError::ChunkNotFound))
    }

    pub async fn push_doc_entry(&self, context: RequestContext<PushDocRequest>) -> DocResult<()> {
        let PushDocRequest { id, entries } = context.request;
        let forged = |entry: &DocEntry| {
            let version = &entry.version;
            version.public_key != context.public_key || pubkey::verify_signature(version).is_err()
        };
        if entries.par_iter().any(forged) {
            return Err(ClientError(DocLogError::BadSignature));
        }
        self.can_access(Owner(context.public_key), id, true).await?;
        let (head, count, bytes) = (head(&entries), entries.len(), weight(&entries));
        if let Err(err) = self.document_service.push_entries(id, entries) {
            if let ClientError(reason) = &err {
                info!(%id, head, count, ?reason, "doc entries rejected");
            }
            return Err(err);
        }
        info!(%id, head, count, bytes, "doc entries pushed");
        let db = self.index_db.lock().await;
        let readers = crate::live::readers(&db.schema, id);
        if !readers.is_empty() {
            self.live.lock().unwrap().changed(&readers, id, head);
        }
        Ok(())
    }

    pub async fn get_doc_log(
        &self, context: RequestContext<GetDocLogRequest>,
    ) -> DocResult<Vec<DocEntry>> {
        let GetDocLogRequest { id, after, full } = context.request;
        self.can_access(Owner(context.public_key), id, false)
            .await?;
        let entries = self.document_service.entries(id, after, full)?;
        if !entries.is_empty() {
            let (head, count, bytes) = (head(&entries), entries.len(), weight(&entries));
            info!(%id, after, head, count, bytes, full, "doc log served");
        }
        Ok(entries)
    }
}
