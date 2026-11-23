use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::server::Server;
use crate::model::crypto::{AESKey, DecryptedDocument};
use crate::model::errors::LbResult;
use crate::model::file_like::FileLike;
use crate::model::file_metadata::{DocumentHmac, FileType};
use crate::model::tree_like::TreeLike;
use crate::model::validate;

use super::events::Actor;

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub fn new_document(&self, id: Uuid) {
        let _ = id;
    }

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
        Ok(snapshot.hmac)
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
}
