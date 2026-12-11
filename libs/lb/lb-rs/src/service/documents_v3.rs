use std::collections::HashSet;
use std::fs;
use std::future::Future;
use std::path::Path;
use std::pin::pin;
use std::sync::atomic::Ordering;

use futures::{StreamExt, TryStreamExt, stream};
use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::documents::doc_journal::DocJournal;
use crate::io::documents::doc_log::DocLog;
use crate::io::documents::history::{self, DocHistory};
use crate::io::documents::store::{chunk_path, read_chunk, write_chunk};
use crate::io::server::Server;
use crate::model::api::*;
use crate::model::crypto::{AESKey, DecryptedDocument};
use crate::model::doc_entry::{DocEntry, after, from_last_snapshot, head};
use crate::model::errors::{LbErrKind, LbResult};
use crate::model::file_like::FileLike;
use crate::model::file_metadata::{DocumentHmac, FileType, Owner};
use crate::model::filename::DocumentType;
use crate::model::meta::Meta;
use crate::model::tree_like::TreeLike;
use crate::model::validate;

use super::events::Actor;

const CONCURRENT_REQUESTS: usize = 8;

async fn for_chunks<F: Future<Output = LbResult<()>>>(
    entries: &[DocEntry], each: impl Fn(DocumentHmac) -> F,
) -> LbResult<()> {
    let chunks = entries.iter().flat_map(DocEntry::chunks);
    let chunks: HashSet<DocumentHmac> = chunks.map(|chunk| chunk.hmac).collect();
    let jobs = stream::iter(chunks).map(each);
    jobs.buffer_unordered(CONCURRENT_REQUESTS)
        .try_collect()
        .await
}

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub async fn is_v3(&self, id: Uuid) -> LbResult<bool> {
        let tx = self.ro_tx().await;
        let db = tx.db();
        let tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
        let id = match tree.find(&id)?.file_type() {
            FileType::Document | FileType::Folder => id,
            FileType::Link { target } => target,
        };
        Ok(matches!(tree.find(&id)?.timestamped_value.value, Meta::V3 { .. }))
    }

    pub(crate) async fn v3_doc(&self, id: Uuid) -> LbResult<(Uuid, AESKey, DocumentType)> {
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
        self.read_v3(id, &key)
    }

    pub async fn safe_write_diff_v3(
        &self, id: Uuid, old_hmac: Option<DocumentHmac>, content: &[u8], origin: Option<Uuid>,
    ) -> LbResult<DocumentHmac> {
        let (id, key, _) = self.v3_doc(id).await?;
        self.write_v3(id, &key, Some(old_hmac), content, false, origin)
    }

    pub async fn write_snapshot_v3(&self, id: Uuid, content: Vec<u8>) -> LbResult<()> {
        let (id, key, _) = self.v3_doc(id).await?;
        self.write_v3(id, &key, None, &content, true, None)
            .map(drop)
    }

    pub async fn push_doc_v3(&self, id: Uuid) -> LbResult<()> {
        let account = self.get_account()?;
        let (id, key, _) = self.v3_doc(id).await?;
        let unpushed = |doc: DocLog| after(&doc.local, head(&doc.base));
        let (dir, entries) = (&self.doc_dir(id), unpushed(self.open_doc(id, false)?));
        if entries.is_empty() {
            return Ok(());
        }
        for_chunks(&entries, |hmac| async move {
            let request = PutChunkRequest { id, hmac, chunk: read_chunk(dir, &hmac)? };
            Ok(self.client.put_doc_chunk(account, request).await?)
        })
        .await?;
        let request = PushDocRequest { id, entries: entries.clone() };
        self.client.push_doc_entry(account, request).await?;
        self.apply_to_base(id, &key, entries, None)
    }

    pub async fn pull_doc_v3(&self, id: Uuid) -> LbResult<()> {
        let account = self.get_account()?;
        let (id, key, document_type) = self.v3_doc(id).await?;
        let request = GetDocLogRequest { id, after: self.base_head(id)? };
        let entries = self.client.get_doc_log(account, request).await?;
        if entries.is_empty() {
            return Ok(());
        }
        self.fetch_chunks(id, from_last_snapshot(&entries)).await?;
        self.apply_to_base(id, &key, entries, Some(document_type))?;
        self.events.doc_written(id, Actor::Sync);
        Ok(())
    }

    pub(crate) async fn fetch_chunks(&self, id: Uuid, entries: &[DocEntry]) -> LbResult<()> {
        let (account, dir) = (self.get_account()?, &self.doc_dir(id));
        for_chunks(entries, |hmac| async move {
            if !fs::exists(chunk_path(dir, &hmac))? {
                let request = GetChunkRequest { id, hmac };
                write_chunk(dir, &hmac, &self.client.get_doc_chunk(account, request).await?)?;
            }
            Ok(())
        })
        .await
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

    pub(crate) async fn sync_v3_docs(&self) -> LbResult<()> {
        let ids = {
            let tx = self.ro_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
            let mut ids = vec![];
            for id in tree.ids() {
                if matches!(tree.find(&id)?.timestamped_value.value, Meta::V3 { .. })
                    && !tree.is_invisible_id(id)?
                {
                    ids.push(id);
                }
            }
            ids
        };
        stream::iter(ids)
            .for_each_concurrent(CONCURRENT_REQUESTS, |id| async move {
                if let Err(err) = self.sync_doc_v3(id).await {
                    warn!("v3 sync of {id} failed: {err:?}");
                }
            })
            .await;
        Ok(())
    }

    pub async fn doc_history(&self, id: Uuid) -> LbResult<DocHistory> {
        let account = self.get_account()?;
        let (id, key, _) = self.v3_doc(id).await?;
        let dir = self.doc_dir(id);
        let journal = DocJournal::open(&dir)?;
        if let Err(err) = self.fetch_chunks(id, &journal.pushed()).await {
            debug!("v3 history of {id} is missing chunks: {err:?}");
        }
        let mut history = history::replay(&dir, &key, journal)?;
        let tx = self.ro_tx().await;
        for replayed in &mut history.entries {
            let author = Owner(replayed.entry.version.public_key);
            let public = author.0.serialize_compressed();
            let short = public[1..5].iter().map(|byte| format!("{byte:02x}"));
            replayed.name = match tx.db().pub_key_lookup.get(&author) {
                _ if author.0 == account.public_key() => account.username.clone(),
                Some(name) => name.clone(),
                None => short.collect(),
            };
        }
        Ok(history)
    }

    pub async fn follow_doc_events(&self) -> LbResult<()> {
        let Ok(account) = self.get_account() else {
            return Ok(());
        };
        let mut events = pin!(self.client.doc_events(account).await?);
        let docs = Path::new(&self.config.writeable_path).join("documents_v3");
        let docs = if fs::exists(&docs)? { fs::read_dir(docs)?.collect() } else { Ok(vec![]) };
        let id = |file: fs::DirEntry| file.file_name().to_str()?.parse::<Uuid>().ok();

        stream::iter(docs?.into_iter().filter_map(id))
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

    pub(crate) fn doc_events_worker(&self) {
        let wanted = self.config.background_work && !self.config.read_only;
        if !wanted || self.doc_events_started.swap(true, Ordering::Relaxed) {
            return;
        }
        #[cfg(not(target_family = "wasm"))]
        let lb = self.clone();
        #[cfg(not(target_family = "wasm"))]
        tokio::spawn(async move {
            let mut failures = 0;
            loop {
                failures = match lb.follow_doc_events().await {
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
