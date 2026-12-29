use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use db_rs::View;
use db_rs::config::Config;
use rayon::prelude::*;
use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::server::Server;
use crate::model::clock::get_time;
use crate::model::crypto::{AESKey, DecryptedDocument, ECSigned};
use crate::model::doc_entry::{Change, DocEntry, check, from_last_snapshot, head, latest};
use crate::model::errors::{LbErrKind, LbResult};
use crate::model::file_metadata::DocumentHmac;
use crate::model::filename::DocumentType;
use crate::model::{compression_service, pubkey, symkey};
use crate::service::documents::{compress_encrypt_document, document_hmac};
use crate::service::events::Actor;

use super::diff::DiffOp;
use super::doc_log::{DocLog, LogOp};
use super::gap::Gap;
use super::snapshot::{CHUNK_SIZE, Chunk};
use super::store::{chunk_path, read_chunk, write_chunk};
use super::timer::Timer;
use super::version::Version;

impl DocLog {
    pub fn read_base(&self, key: &AESKey) -> LbResult<DecryptedDocument> {
        self.replay(key, &self.base, vec![])
    }

    pub fn read(&self, key: &AESKey) -> LbResult<DecryptedDocument> {
        let snapshot = self.local.first().is_some_and(DocEntry::is_snapshot);
        self.replay(key, &self.local, if snapshot { vec![] } else { self.read_base(key)? })
    }

    fn replay(
        &self, key: &AESKey, entries: &[DocEntry], mut content: DecryptedDocument,
    ) -> LbResult<DecryptedDocument> {
        let mut gap = None;
        for entry in entries {
            match &entry.change {
                Change::Snapshot(chunks) => content = read_chunks(&self.dir, key, chunks)?,
                Change::Diff { ops, .. } => gap
                    .get_or_insert_with(|| Gap::new(std::mem::take(&mut content)))
                    .apply(&symkey::decrypt(key, ops)?)?,
            }
        }
        Ok(gap.map_or(content, Gap::finish))
    }
}

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub(crate) fn doc_dir(&self, id: Uuid) -> PathBuf {
        let docs = Path::new(&self.config.writeable_path).join("documents_v3");
        docs.join(id.to_string())
    }

    pub(crate) fn open_doc(&self, id: Uuid, create: bool) -> LbResult<DocLog> {
        DocLog::init(self.doc_dir(id), Config::default().no_flush(), create)
    }

    pub(crate) fn read_v3(
        &self, id: Uuid, key: &AESKey,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        let mut timer = Timer::start();
        let doc = self.open_doc(id, false)?;
        let open_us = timer.lap();
        let content = doc.read(key)?;
        let replay_us = timer.lap();
        let (entries, bytes) = (doc.base.len() + doc.local.len(), content.len());
        debug!(%id, entries, bytes, open_us, replay_us, "v3 read");
        Ok((doc.latest(), content))
    }

    pub(crate) fn write_v3(
        &self, id: Uuid, key: &AESKey, expected: Option<Option<DocumentHmac>>, content: &[u8],
        snapshot: bool, origin: Option<Uuid>,
    ) -> LbResult<DocumentHmac> {
        let mut timer = Timer::start();
        let mut doc = self.open_doc(id, true)?;
        let tx = doc.write_tx()?;
        let open_us = timer.lap();
        let entries = doc.base.len() + doc.local.len();
        if expected.is_some_and(|expected| expected != doc.latest()) {
            debug!(%id, entries, open_us, "v3 write found a newer version");
            return Err(LbErrKind::ReReadRequired.into());
        }
        let mut replay_us = 0;
        let entry = if snapshot {
            let chunk = |plaintext: &[u8]| {
                let (hmac, encrypted) = compress_encrypt_document(key, plaintext)?;
                if !fs::exists(chunk_path(&doc.dir, &hmac))? {
                    write_chunk(&doc.dir, &hmac, &encrypted)?;
                }
                Ok(Chunk { hmac, len: plaintext.len() })
            };
            let parts = content.par_chunks(CHUNK_SIZE);
            let chunks = || parts.map(chunk).collect::<LbResult<_>>();
            let (hmac, chunks) = rayon::join(|| document_hmac(key, content), chunks);
            let version = self.sign_version(latest(&doc.base), hmac?)?;
            DocEntry { seq: head(&doc.base) + 1, version, change: Change::Snapshot(chunks?) }
        } else {
            let seq = head(&doc.base).max(head(&doc.local)) + 1;
            let old = doc.read(key)?;
            replay_us = timer.lap();
            self.diff_entry(id, key, seq, doc.latest(), &old, content)?
        };
        let change_us = timer.lap();
        let (hmac, seq) = (entry.hmac(), entry.seq);
        let snapshot = entry.is_snapshot();
        doc.push([LogOp::Local(entry)]);
        tx.end_tx(&mut doc)?;
        let commit_us = timer.lap();
        let bytes = content.len();
        debug!(
            %id, seq, entries, bytes, snapshot, open_us, replay_us, change_us, commit_us,
            "v3 write"
        );
        self.events.doc_written(id, Actor::User(origin));
        Ok(hmac)
    }

    fn diff_entry(
        &self, id: Uuid, key: &AESKey, seq: u64, base: Option<DocumentHmac>, old: &[u8], new: &[u8],
    ) -> LbResult<DocEntry> {
        let version = self.sign_version(base, document_hmac(key, new)?)?;
        let ops = symkey::encrypt(key, &DiffOp::diff(old, new))?;
        Ok(DocEntry { seq, version, change: Change::Diff { doc_id: id, ops } })
    }

    fn sign_version(
        &self, base: Option<DocumentHmac>, hmac: DocumentHmac,
    ) -> LbResult<ECSigned<Version>> {
        let account = self.keychain.get_account()?;
        pubkey::sign(&account.private_key, &account.public_key(), Version { base, hmac }, get_time)
    }

    pub(crate) fn apply_to_base(
        &self, id: Uuid, key: &AESKey, mut entries: Vec<DocEntry>, merge: Option<DocumentType>,
    ) -> LbResult<()> {
        let mut doc = self.open_doc(id, true)?;
        let tx = doc.write_tx()?;
        let old_head = head(&doc.base);
        entries.retain(|entry| entry.seq > old_head);
        let read = from_last_snapshot(&entries)
            .iter()
            .flat_map(DocEntry::chunks);
        let read: HashSet<DocumentHmac> = read.map(|chunk| chunk.hmac).collect();
        let has_chunk =
            |hmac: &DocumentHmac| !read.contains(hmac) || chunk_path(&doc.dir, hmac).exists();
        check(&doc.base, id, &entries, has_chunk)
            .map_err(|err| LbErrKind::Unexpected(format!("entries out of place: {err:?}")))?;

        let through = head(&entries).max(old_head);
        let theirs = |seq| hmac_at(&entries, seq).or_else(|| hmac_at(&doc.base, seq));
        let overtaken = || doc.local.iter().filter(|entry| entry.seq <= through);
        let trim = overtaken().next().is_some();
        let conflict = overtaken().any(|entry| theirs(entry.seq) != Some(entry.hmac()));
        let rebase = if conflict { Some((doc.read_base(key)?, doc.read(key)?)) } else { None };

        doc.push(entries.into_iter().map(LogOp::Base));
        match rebase {
            None if trim => doc.push([LogOp::Trim { through }]),
            None => {}
            Some((ancestor, ours)) => {
                let theirs = doc.read_base(key)?;
                let merged = merge.and_then(|kind| kind.merge(&ancestor, &ours, &theirs));
                let merged = merged.unwrap_or(ours);
                doc.push([LogOp::Trim { through: u64::MAX }]);
                if merged != theirs {
                    let (seq, base) = (head(&doc.base) + 1, latest(&doc.base));
                    let entry = self.diff_entry(id, key, seq, base, &theirs, &merged)?;
                    doc.push([LogOp::Local(entry)]);
                }
            }
        }
        tx.end_tx(&mut doc)?;
        Ok(())
    }

    pub(crate) fn base_head(&self, id: Uuid) -> LbResult<u64> {
        Ok(head(&self.open_doc(id, false)?.base))
    }
}

pub fn read_chunks(dir: &Path, key: &AESKey, chunks: &[Chunk]) -> LbResult<DecryptedDocument> {
    let mut content = vec![0; chunks.iter().map(|chunk| chunk.len).sum()];
    let mut rest = content.as_mut_slice();
    let mut parts = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let (part, after) = rest.split_at_mut(chunk.len);
        parts.push((chunk, part));
        rest = after;
    }
    parts.into_par_iter().try_for_each(|(chunk, part)| {
        let compressed = symkey::decrypt(key, &read_chunk(dir, &chunk.hmac)?)?;
        compression_service::decompress_into(&compressed, part)
    })?;
    Ok(content)
}

fn hmac_at(entries: &[DocEntry], seq: u64) -> Option<DocumentHmac> {
    let at = entries.binary_search_by_key(&seq, |entry| entry.seq).ok()?;
    Some(entries[at].hmac())
}
