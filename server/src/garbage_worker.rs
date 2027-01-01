use crate::guard::ServerTx;
use std::collections::HashMap;
use std::time::Duration;
use tracing::{debug, error, info};

use lb_rs::model::clock::get_time;
use lb_rs::model::errors::LbResult;
use lb_rs::model::file_like::FileLike;
use lb_rs::model::file_metadata::Owner;
use lb_rs::model::server_tree::ServerTree;
use lb_rs::model::tree_like::TreeLike;
use uuid::Uuid;

use crate::{
    ServerState,
    billing::{
        app_store_client::AppStoreClient, google_play_client::GooglePlayClient,
        stripe_client::StripeClient,
    },
    document_service::DocumentService,
};

impl<S, A, G, D> ServerState<S, A, G, D>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    pub fn start_garbage_worker(&self) {
        let bg_self = self.clone();

        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                info!("garbage collecting");
                bg_self.garbage_collect().await;
                if let Err(error) = bg_self.delete_logs_of_deleted_docs().await {
                    error!(?error, "failed to delete logs of deleted documents");
                }
                info!("garbage collected");
            }
        });
    }

    pub async fn delete_logs_of_deleted_docs(&self) -> LbResult<()> {
        let logs = self.document_service.logs()?;
        let mut deleted = vec![];
        {
            let mut guard = self.index_db.lock().await;
            let db = &mut guard.schema;
            let mut by_owner: HashMap<Owner, Vec<Uuid>> = HashMap::new();
            for id in logs {
                if let Some(meta) = db.metas.get(&id) {
                    by_owner.entry(meta.owner()).or_default().push(id);
                }
            }
            for (owner, ids) in by_owner {
                let mut tree = ServerTree::new(
                    owner,
                    &mut db.owned_files,
                    &mut db.shared_files,
                    &mut db.file_children,
                    &mut db.file_attachments,
                    &mut db.metas,
                )?
                .to_lazy();
                for id in ids {
                    if tree.calculate_deleted(&id)? {
                        deleted.push(id);
                    }
                }
            }
        }
        for id in deleted {
            self.document_service.delete_log(id)?;
            info!(%id, "deleted the log of a deleted document");
        }
        Ok(())
    }

    pub async fn garbage_collect(&self) {
        let mut guard = self.index_db.lock().await;
        let mut db = match ServerTx::begin(&mut guard) {
            Ok(tx) => tx,
            Err(error) => {
                error!(?error, "failed to begin garbage collection transaction");
                return;
            }
        };
        let files = db.scheduled_file_cleanups.iter();
        let mut cleaned = 0;
        let mut skipped = 0;
        let mut remove = vec![];
        for ((id, hmac), time) in files {
            if get_time().0 - time > 1000 * 60 * 5 {
                cleaned += 1;
                if let Err(e) = self.document_service.delete(*id, *hmac).await {
                    error!(
                        "failed to garbage collect {:?} {e:?}",
                        self.document_service.get_path(*id, *hmac)
                    );
                } else {
                    remove.push((*id, *hmac));
                }
                debug!("garbage collected: {:?}", self.document_service.get_path(*id, *hmac));
            } else {
                skipped += 1;
            }
        }

        for (id, hmac) in remove {
            db.scheduled_file_cleanups.remove(&(id, hmac)).unwrap();
        }

        if let Err(error) = db.end() {
            error!(?error, "failed to flush garbage collection transaction");
        }

        info!("cleaned {cleaned}, skipped {skipped}");
    }
}
