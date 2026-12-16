use crate::ServerError::ClientError;
use crate::billing::app_store_client::AppStoreClient;
use crate::billing::google_play_client::GooglePlayClient;
use crate::billing::stripe_client::StripeClient;
use crate::doc_live::LiveStream;
use crate::document_service::DocumentService;
use crate::guard::ServerTx;
use crate::schema::ServerDb;
use crate::{RequestContext, ServerError, ServerState};
use lb_rs::io::documents::snapshot::CHUNK_SIZE;
use lb_rs::model::access_info::UserAccessMode;
use lb_rs::model::api::*;
use lb_rs::model::crypto::EncryptedDocument;
use lb_rs::model::doc_entry::{DocEntry, after, head};
use lb_rs::model::file_like::FileLike;
use lb_rs::model::file_metadata::{FileType, Owner};
use lb_rs::model::pubkey;
use lb_rs::model::server_tree::ServerTree;
use lb_rs::model::tree_like::TreeLike;
use rayon::prelude::*;
use std::collections::HashSet;
use uuid::Uuid;

const MAX_CHUNK_BYTES: usize = CHUNK_SIZE + 64 * 1024;
const MAX_SIGNAL_BYTES: usize = 4 * 1024;

pub type DocResult<T> = Result<T, ServerError<DocLogError>>;

impl<S, A, G, D> ServerState<S, A, G, D>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    pub async fn may_use_v3(&self, requester: &pubkey::PublicKey) -> DocResult<()> {
        if !self.config.features.v3_admins_only {
            return Ok(());
        }
        let mut lock = self.index_db.lock().await;
        let tx = ServerTx::begin(&mut lock)?;
        if !Self::is_admin(&tx, requester, &self.config.admin.admins)? {
            return Err(ClientError(DocLogError::NotPermissioned));
        }
        Ok(())
    }

    async fn can_access(&self, requester: Owner, id: Uuid, write: bool) -> DocResult<()> {
        let mut lock = self.index_db.lock().await;
        self.check_access(&mut lock, requester, id, write)
    }

    fn check_access(
        &self, db: &mut ServerDb, requester: Owner, id: Uuid, write: bool,
    ) -> DocResult<()> {
        let mut tx = ServerTx::begin(db)?;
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

    async fn users_with_access(&self, id: Uuid) -> HashSet<Owner> {
        let db = self.index_db.lock().await;
        let mut users = HashSet::new();
        let mut at = id;
        while let Some(meta) = db.schema.metas.get(&at) {
            let shared = meta
                .user_access_keys()
                .iter()
                .filter(|access| !access.deleted);
            users.extend(shared.map(|access| Owner(access.encrypted_for)));
            users.insert(meta.owner());
            if meta.is_root() {
                break;
            }
            at = *meta.parent();
        }
        users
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
        let event = DocEvent { id, head: head(&entries) };
        self.document_service.push_entries(id, entries)?;
        self.doc_events
            .publish(&self.users_with_access(id).await, event);
        Ok(())
    }

    pub async fn doc_live(&self, context: RequestContext<DocLiveRequest>) -> DocResult<LiveStream> {
        let DocLiveRequest { id, device, consent } = context.request;
        let owner = Owner(context.public_key);
        // Keep the index locked through registration so a concurrent unshare cannot miss us.
        let mut db = self.index_db.lock().await;
        self.check_access(&mut db, owner, id, false)?;
        Ok(self.doc_live.join(id, owner, device, consent))
    }

    pub async fn doc_signal(&self, context: RequestContext<DocSignalRequest>) -> DocResult<()> {
        let DocSignalRequest { id, device, signal } = context.request;
        if signal.value.len() > MAX_SIGNAL_BYTES {
            return Err(ClientError(DocLogError::ChunkTooLarge));
        }
        if signal.nonce.len() != 12 {
            return Err(ClientError(DocLogError::InvalidSignal));
        }
        let owner = Owner(context.public_key);
        let mut db = self.index_db.lock().await;
        self.check_access(&mut db, owner, id, false)?;
        self.doc_live.signal(id, owner, device, signal);
        Ok(())
    }

    pub async fn get_doc_log(
        &self, context: RequestContext<GetDocLogRequest>,
    ) -> DocResult<Vec<DocEntry>> {
        let GetDocLogRequest { id, after: seq } = context.request;
        self.can_access(Owner(context.public_key), id, false)
            .await?;
        Ok(after(&self.document_service.entries(id)?, seq))
    }
}
