use std::collections::{HashMap, HashSet};
use std::fs;
use std::future::Future;
#[cfg(not(target_family = "wasm"))]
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
use crate::io::documents::timer::Timer;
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

#[derive(Default)]
pub(crate) struct LastEdits(Mutex<HashMap<Uuid, (LogState, LastEdit)>>);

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

    pub(crate) fn date_v3_docs<T: TreeLike<F = SignedMeta>>(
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
            let edit = self.last_edit(file.id);
            if let Some((at, by)) = edit.filter(|(at, _)| *at > file.last_modified) {
                file.last_modified = at;
                file.last_modified_by = names.get(&by).cloned().unwrap_or("<unknown>".into());
            }
        }
        Ok(())
    }

    fn last_edit(&self, id: Uuid) -> LastEdit {
        let log = fs::read_dir(self.doc_dir(id).join("log")).ok()?;
        let mut state: LogState = log
            .filter_map(|file| file.ok()?.metadata().ok())
            .filter_map(|file| Some((file.modified().ok()?, file.len())))
            .collect();
        state.sort();
        let edits = &self.thread_cache.last_edits.0;
        let known = edits.lock().unwrap().get(&id).cloned();
        if let Some((_, edit)) = known.filter(|(seen, _)| *seen == state) {
            return edit;
        }
        let doc = self.open_doc(id, false).ok()?;
        let edit = doc.local.last().or(doc.base.last()).map(|entry| {
            let at = entry.version.timestamped_value.timestamp as u64;
            (at, Owner(entry.version.public_key))
        });
        edits.lock().unwrap().insert(id, (state, edit));
        edit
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
        let mut timer = Timer::start();
        for_chunks(&entries, |hmac| async move {
            let request = PutChunkRequest { id, hmac, chunk: read_chunk(dir, &hmac)? };
            Ok(self.client.put_doc_chunk(account, request).await?)
        })
        .await?;
        let chunks_us = timer.lap();
        let (seq, count) = (head(&entries), entries.len());
        let request = PushDocRequest { id, entries: entries.clone() };
        if let Err(err) = self.client.push_doc_entry(account, request).await {
            let push_us = timer.lap();
            debug!(%id, seq, entries = count, chunks_us, push_us, ?err, "v3 push failed");
            return Err(err.into());
        }
        let push_us = timer.lap();
        self.apply_to_base(id, &key, entries, None)?;
        let apply_us = timer.lap();
        debug!(%id, seq, entries = count, chunks_us, push_us, apply_us, "v3 push");
        Ok(())
    }

    pub async fn pull_doc_v3(&self, id: Uuid) -> LbResult<()> {
        let account = self.get_account()?;
        let (id, key, document_type) = self.v3_doc(id).await?;
        let after = self.base_head(id)?;
        let mut timer = Timer::start();
        let request = GetDocLogRequest { id, after };
        let entries = self.client.get_doc_log(account, request).await?;
        if entries.is_empty() {
            return Ok(());
        }
        let log_us = timer.lap();
        self.fetch_chunks(id, from_last_snapshot(&entries)).await?;
        let chunks_us = timer.lap();
        let (seq, count) = (head(&entries), entries.len());
        self.apply_to_base(id, &key, entries, Some(document_type))?;
        let apply_us = timer.lap();
        debug!(%id, after, seq, entries = count, log_us, chunks_us, apply_us, "v3 pull");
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

    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn catch_up_docs(&self) -> LbResult<()> {
        let docs = Path::new(&self.config.writeable_path).join("documents_v3");
        let docs = if fs::exists(&docs)? { fs::read_dir(docs)?.collect() } else { Ok(vec![]) };
        let id = |file: fs::DirEntry| file.file_name().to_str()?.parse::<Uuid>().ok();

        stream::iter(docs?.into_iter().filter_map(id))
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
