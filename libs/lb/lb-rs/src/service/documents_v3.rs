use std::collections::{HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::Path;
use std::sync::Mutex;
use std::time::SystemTime;

use db_rs::views::hashmap::DbHashMap;
use futures::{StreamExt, TryStreamExt, stream};
use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::documents::doc_log::DocLog;
use crate::io::documents::store::{chunk_path, read_chunk, write_chunk};
use crate::io::server::Server;
use crate::model::api::*;
use crate::model::crypto::{AESKey, DecryptedDocument};
use crate::model::doc_entry::{DocEntry, after, from_last_snapshot, head};
use crate::model::errors::{LbErrKind, LbResult};
use crate::model::file::File;
use crate::model::file_like::FileLike;
use crate::model::file_metadata::{DocumentHmac, FileType, Owner};
use crate::model::filename::DocumentType;
use crate::model::signed_meta::SignedMeta;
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

type LogState = Vec<(SystemTime, u64)>;
type LastEdit = Option<(u64, Owner)>;

#[derive(Clone, Copy, Default)]
pub(crate) struct LogSummary {
    edit: LastEdit,
    pub(crate) synced: u64,
    pub(crate) local: u64,
}

#[derive(Default)]
pub(crate) struct LogSummaries(Mutex<HashMap<Uuid, (LogState, LogSummary)>>);

fn target(tree: &impl TreeLike<F = SignedMeta>, id: Uuid) -> LbResult<&SignedMeta> {
    let file = tree.find(&id)?;
    match file.file_type() {
        FileType::Link { target } => tree.find(&target),
        _ => Ok(file),
    }
}

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub async fn is_v3(&self, id: Uuid) -> LbResult<bool> {
        let tx = self.ro_tx().await;
        let db = tx.db();
        let tree = (&db.base_metadata).to_staged(&db.local_metadata);
        Ok(target(&tree, id)?.timestamped_value.value.is_v3_document())
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn live_document(&self, id: Uuid) -> LbResult<Option<(Uuid, AESKey)>> {
        let tx = self.ro_tx().await;
        let db = tx.db();
        let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
        let file = target(&tree, id)?;
        let doc = *file.id();
        if !file.timestamped_value.value.is_v3_document() || tree.calculate_deleted(&doc)? {
            return Ok(None);
        }
        Ok(Some((doc, tree.decrypt_key(&doc, &self.keychain)?)))
    }

    async fn v3_doc(&self, id: Uuid) -> LbResult<(Uuid, AESKey, DocumentType)> {
        let tx = self.ro_tx().await;
        let db = tx.db();
        let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
        let file = target(&tree, id)?;
        validate::is_document(file)?;
        let id = *file.id();
        let key = tree.decrypt_key(&id, &self.keychain)?;
        let name = tree.name(&id, &self.keychain)?;
        Ok((id, key, DocumentType::from_file_name_using_extension(&name)))
    }

    pub(crate) fn fill_v3_docs<T: TreeLike<F = SignedMeta>>(
        &self, tree: &T, names: &DbHashMap<Owner, String>, files: &mut [File],
    ) -> LbResult<()> {
        for file in files {
            if !tree
                .find(&file.id)?
                .timestamped_value
                .value
                .is_v3_document()
            {
                continue;
            }
            let log = self.log_summary(file.id);
            file.size_bytes = log.local + METADATA_FEE;
            if let Some((at, by)) = log.edit.filter(|(at, _)| *at > file.last_modified) {
                file.last_modified = at;
                file.last_modified_by = names.get(&by).cloned().unwrap_or("<unknown>".into());
            }
        }
        Ok(())
    }

    pub(crate) fn log_summary(&self, id: Uuid) -> LogSummary {
        self.try_log_summary(id).unwrap_or_else(|err| {
            debug!("v3 log of {id} is unreadable: {err:?}");
            LogSummary::default()
        })
    }

    fn try_log_summary(&self, id: Uuid) -> LbResult<LogSummary> {
        let Ok(log) = fs::read_dir(self.doc_dir(id).join("log")) else {
            return Ok(LogSummary::default());
        };
        let mut state: LogState = log
            .filter_map(|file| file.ok()?.metadata().ok())
            .filter_map(|file| Some((file.modified().ok()?, file.len())))
            .collect();
        state.sort();
        let summaries = &self.thread_cache.log_summaries.0;
        let known = summaries.lock().unwrap().get(&id).cloned();
        if let Some((_, summary)) = known.filter(|(seen, _)| *seen == state) {
            return Ok(summary);
        }
        let doc = self.open_doc(id, false)?;
        let edit = doc.local.last().or(doc.base.last()).map(|entry| {
            let at = entry.version.timestamped_value.timestamp as u64;
            (at, Owner(entry.version.public_key))
        });
        let (synced, local) = doc.stored_bytes()?;
        let summary = LogSummary { edit, synced, local };
        summaries.lock().unwrap().insert(id, (state, summary));
        Ok(summary)
    }

    pub async fn read_doc_v3(
        &self, id: Uuid,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        let (id, key, _) = self.v3_doc(id).await?;
        self.read_v3(id, &key)
    }

    pub async fn safe_write_diff(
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
                if tree.find(&id)?.timestamped_value.value.is_v3_document()
                    && !tree.is_invisible_id(id)?
                {
                    ids.push(id);
                }
            }
            ids
        };
        if !ids.is_empty() {
            self.start_live_if_enabled();
        }
        stream::iter(ids)
            .for_each_concurrent(CONCURRENT_REQUESTS, |id| async move {
                if let Err(err) = self.sync_doc_v3(id).await {
                    warn!("v3 sync of {id} failed: {err:?}");
                }
            })
            .await;
        Ok(())
    }

    fn held_v3_docs(&self) -> LbResult<Vec<Uuid>> {
        let docs = Path::new(&self.config.writeable_path).join("documents_v3");
        let Ok(docs) = fs::read_dir(docs) else {
            return Ok(vec![]);
        };
        let docs = docs.collect::<Result<Vec<_>, _>>()?;
        let id = |file: fs::DirEntry| file.file_name().to_str()?.parse().ok();
        Ok(docs.into_iter().filter_map(id).collect())
    }

    pub(crate) async fn cleanup_v3_docs(&self) -> LbResult<()> {
        let tx = self.ro_tx().await;
        let db = tx.db();
        let mut base = (&db.base_metadata).to_lazy();
        for id in self.held_v3_docs()? {
            let discard = match base.maybe_find(&id) {
                Some(_) => base.calculate_deleted(&id)?,
                None => db.local_metadata.maybe_find(&id).is_none(),
            };
            if !discard {
                continue;
            }
            if let Err(err) = fs::remove_dir_all(self.doc_dir(id)) {
                warn!("could not remove v3 document {id}: {err:?}");
            }
            let summaries = &self.thread_cache.log_summaries.0;
            summaries.lock().unwrap().remove(&id);
        }
        Ok(())
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn catch_up_docs(&self) -> LbResult<()> {
        stream::iter(self.held_v3_docs()?)
            .for_each_concurrent(CONCURRENT_REQUESTS, |id| self.pull_if_behind(id, u64::MAX))
            .await;
        Ok(())
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn pull_if_behind(&self, id: Uuid, head: u64) {
        if !self.is_v3(id).await.unwrap_or(false)
            || self.base_head(id).is_ok_and(|base| base >= head)
        {
            return;
        }
        if let Err(err) = self.pull_doc_v3(id).await {
            debug!("v3 pull of {id} failed: {err:?}");
        }
    }
}
