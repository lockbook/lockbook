use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

use rayon::prelude::*;
use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::server::Server;
use crate::model::clock::get_time;
use crate::model::crypto::{AESKey, DecryptedDocument, EncryptedDocument};
use crate::model::errors::{LbErrKind, LbResult, Unexpected};
use crate::model::file_metadata::DocumentHmac;
use crate::model::{compression_service, pubkey, symkey};
use crate::service::documents::{compress_encrypt_document, document_hmac};

use db_rs::View;
use db_rs::config::Config;
use db_rs::errors::{Error, Result as DbResult};
use db_rs::log::Log;
use serde::{Deserialize, Serialize};

use super::diff::{Diff, DiffOp, Gap};
use super::doc_log::{DocEntry, DocOp, DocState, decode};
use super::snapshot::{CHUNK_SIZE, Chunk, Snapshot};
use super::store::{chunk_name, write_file};
use super::version::{SignedVersion, Version};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Base,
    Local,
}

#[derive(Default)]
struct Doc {
    dir: PathBuf,
    base: DocState,
    local: DocState,
    pending: Vec<(Side, DocOp)>,
    log: Option<Log>,
    last_modified: u64,
}

impl Doc {
    fn open(dir: PathBuf) -> LbResult<Self> {
        fs::create_dir_all(dir.join("chunks"))?;
        let log = dir.join("log");
        fs::create_dir_all(&log)?;
        let mut doc = Doc::init(&Config::default().no_flush().log_location(log))?;
        doc.dir = dir;
        Ok(doc)
    }

    fn push_base(&mut self, op: DocOp) {
        self.base.apply(&op);
        self.pending.push((Side::Base, op));
    }

    fn push_local(&mut self, op: DocOp) {
        self.local.apply(&op);
        self.pending.push((Side::Local, op));
    }

    fn latest(&self) -> Option<DocumentHmac> {
        self.local.latest.or(self.base.latest)
    }

    fn next_seq(&self) -> u64 {
        self.base.head.max(self.local.head) + 1
    }
}

impl View for Doc {
    fn log(&self) -> &Log {
        self.log.as_ref().expect("view has no initialized log")
    }

    fn log_mut(&mut self) -> &mut Log {
        self.log.as_mut().expect("view has no initialized log")
    }

    fn set_log(&mut self, log: Log) {
        self.log = Some(log);
    }

    fn last_modified(&self) -> u64 {
        self.last_modified
    }

    fn handle_events(&mut self, seq_no: u64, events: &[u8]) -> DbResult<()> {
        let ops: Vec<(Side, DocOp)> = decode(events)?;
        for (side, op) in &ops {
            match side {
                Side::Base => self.base.apply(op),
                Side::Local => self.local.apply(op),
            }
        }
        self.last_modified = seq_no;
        Ok(())
    }

    fn take_pending(&mut self, seq_no: u64) -> Vec<u8> {
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            return vec![];
        }
        self.last_modified = seq_no;
        bincode::serialize(&pending).expect("encoding doc ops cannot fail")
    }

    fn generate_snapshot(&mut self) -> DbResult<Vec<u8>> {
        let ops: Vec<(Side, DocOp)> = self
            .base
            .ops()
            .into_iter()
            .map(|op| (Side::Base, op))
            .chain(self.local.ops().into_iter().map(|op| (Side::Local, op)))
            .collect();
        bincode::serialize(&ops)
            .map_err(|err| Error::Io(io::Error::new(io::ErrorKind::InvalidData, err)))
    }
}

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub fn write_snapshot(&self, id: Uuid, key: AESKey, content: &[u8]) -> LbResult<Snapshot> {
        self.write_snapshot_if(id, key, content, None)
    }

    pub fn safe_write_snapshot(
        &self, id: Uuid, key: AESKey, old_hmac: Option<DocumentHmac>, content: &[u8],
    ) -> LbResult<Snapshot> {
        self.write_snapshot_if(id, key, content, Some(old_hmac))
    }

    fn write_snapshot_if(
        &self, id: Uuid, key: AESKey, content: &[u8], expected: Option<Option<DocumentHmac>>,
    ) -> LbResult<Snapshot> {
        let mut doc = Doc::open(self.doc_dir(id))?;
        let tx = doc.write_tx()?;
        if let Some(expected) = expected {
            if doc.latest() != expected {
                return Err(LbErrKind::ReReadRequired.into());
            }
        }

        let dir = doc.dir.join("chunks");
        let (hmac, chunks) = rayon::join(
            || document_hmac(&key, content),
            || {
                content
                    .par_chunks(CHUNK_SIZE)
                    .map(|plaintext| {
                        let (hmac, encrypted) = compress_encrypt_document(&key, plaintext)?;
                        let name = chunk_name(&hmac);
                        if !fs::exists(dir.join(&name))? {
                            let bytes = bincode::serialize(&encrypted).map_unexpected()?;
                            write_file(&dir, &name, &bytes)?;
                        }
                        Ok(Chunk { hmac, len: plaintext.len() })
                    })
                    .collect::<LbResult<Vec<_>>>()
            },
        );

        let version = self.sign_version(doc.base.latest, hmac?)?;
        let snapshot = Snapshot { seq: doc.base.head + 1, version, chunks: chunks? };
        doc.push_local(DocOp::SnapshotWritten(snapshot.clone()));
        tx.end_tx(&mut doc)?;

        Ok(snapshot)
    }

    pub fn read_doc(
        &self, id: Uuid, key: AESKey,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        let dir = self.doc_dir(id);
        if !fs::exists(&dir)? {
            return Ok((None, vec![]));
        }
        let doc = Doc::open(dir)?;
        let content = read_latest(&key, &doc)?;
        Ok((doc.latest(), content))
    }

    pub fn write_diff(
        &self, id: Uuid, key: AESKey, old_hmac: Option<DocumentHmac>, content: &[u8],
    ) -> LbResult<DocumentHmac> {
        let mut doc = Doc::open(self.doc_dir(id))?;
        let tx = doc.write_tx()?;
        if doc.latest() != old_hmac {
            return Err(LbErrKind::ReReadRequired.into());
        }

        let old = read_latest(&key, &doc)?;
        let diff = self.make_diff(id, &key, doc.next_seq(), old_hmac, &old, content)?;
        let hmac = diff.version.timestamped_value.value.hmac;
        doc.push_local(DocOp::DiffWritten(diff));
        tx.end_tx(&mut doc)?;

        Ok(hmac)
    }

    fn make_diff(
        &self, id: Uuid, key: &AESKey, seq: u64, base: Option<DocumentHmac>, old: &[u8], new: &[u8],
    ) -> LbResult<Diff> {
        Ok(Diff {
            doc_id: id,
            seq,
            version: self.sign_version(base, document_hmac(key, new)?)?,
            ops: symkey::encrypt(key, &DiffOp::diff(old, new))?,
        })
    }

    pub fn base_head(&self, id: Uuid) -> LbResult<u64> {
        let dir = self.doc_dir(id);
        if !fs::exists(&dir)? {
            return Ok(0);
        }
        Ok(Doc::open(dir)?.base.head)
    }

    pub fn local_entries(&self, id: Uuid) -> LbResult<Vec<DocEntry>> {
        let dir = self.doc_dir(id);
        if !fs::exists(&dir)? {
            return Ok(vec![]);
        }
        let doc = Doc::open(dir)?;
        let mut entries = vec![];
        if let Some(snapshot) = &doc.local.last_snapshot {
            if snapshot.seq > doc.base.head {
                entries.push(DocEntry::Snapshot(snapshot.clone()));
            }
        }
        for diff in &doc.local.diffs {
            if diff.seq > doc.base.head {
                entries.push(DocEntry::Diff(diff.clone()));
            }
        }
        Ok(entries)
    }

    pub fn has_chunk(&self, id: Uuid, hmac: &DocumentHmac) -> LbResult<bool> {
        Ok(fs::exists(self.doc_dir(id).join("chunks").join(chunk_name(hmac)))?)
    }

    pub fn read_chunk(&self, id: Uuid, hmac: &DocumentHmac) -> LbResult<EncryptedDocument> {
        let bytes = fs::read(self.doc_dir(id).join("chunks").join(chunk_name(hmac)))?;
        bincode::deserialize(&bytes).map_unexpected()
    }

    pub fn write_chunk(
        &self, id: Uuid, hmac: &DocumentHmac, chunk: &EncryptedDocument,
    ) -> LbResult<()> {
        let dir = self.doc_dir(id).join("chunks");
        write_file(&dir, &chunk_name(hmac), &bincode::serialize(chunk).map_unexpected()?)
    }

    pub fn apply_to_base(
        &self, id: Uuid, key: AESKey, entries: Vec<DocEntry>,
        merge: impl FnOnce(&[u8], &[u8], &[u8]) -> Option<Vec<u8>>,
    ) -> LbResult<()> {
        let mut doc = Doc::open(self.doc_dir(id))?;
        let tx = doc.write_tx()?;

        let mut head = doc.base.head;
        let mut latest = doc.base.latest;
        let mut seen = HashMap::new();
        let mut fresh = vec![];
        for entry in entries {
            let seq = entry.seq();
            if seq <= head {
                continue;
            }
            let version = entry.version().timestamped_value.value.clone();
            match &entry {
                DocEntry::Diff(diff) => {
                    if seq != head + 1 || diff.doc_id != id || version.base != latest {
                        return Err(LbErrKind::Unexpected("diff out of place".into()).into());
                    }
                }
                DocEntry::Snapshot(snapshot) => {
                    for chunk in &snapshot.chunks {
                        if !fs::exists(doc.dir.join("chunks").join(chunk_name(&chunk.hmac)))? {
                            return Err(
                                LbErrKind::Unexpected("snapshot chunk missing".into()).into()
                            );
                        }
                    }
                }
            }
            head = seq;
            latest = Some(version.hmac);
            seen.insert(seq, version.hmac);
            fresh.push(entry);
        }

        let local_seqs = doc
            .local
            .last_snapshot
            .iter()
            .map(|s| s.seq)
            .chain(doc.local.diffs.iter().map(|diff| diff.seq))
            .filter(|seq| *seq <= head);
        let mut trim = false;
        let mut conflict = false;
        for seq in local_seqs {
            let server = seen.get(&seq).copied().or(doc.base.hmac_at(seq));
            if server.is_none() || server != doc.local.hmac_at(seq) {
                conflict = true;
            }
            trim = true;
        }

        let rebase =
            if conflict { Some((read_base(&key, &doc)?, read_latest(&key, &doc)?)) } else { None };

        for entry in fresh {
            doc.push_base(entry.op());
        }

        match rebase {
            None if trim => doc.push_local(DocOp::Trimmed { through: head }),
            None => {}
            Some((ancestor, ours)) => {
                let theirs = read_base(&key, &doc)?;
                let merged = merge(&ancestor, &ours, &theirs).unwrap_or(ours);
                doc.push_local(DocOp::Trimmed { through: u64::MAX });
                if merged != theirs {
                    let seq = doc.base.head + 1;
                    let diff = self.make_diff(id, &key, seq, doc.base.latest, &theirs, &merged)?;
                    doc.push_local(DocOp::DiffWritten(diff));
                }
            }
        }
        tx.end_tx(&mut doc)?;
        Ok(())
    }

    fn sign_version(
        &self, base: Option<DocumentHmac>, hmac: DocumentHmac,
    ) -> LbResult<SignedVersion> {
        let account = self.keychain.get_account()?;
        pubkey::sign(&account.private_key, &account.public_key(), Version { base, hmac }, get_time)
    }

    pub fn v3_docs(&self) -> LbResult<Vec<Uuid>> {
        let dir = Path::new(&self.config.writeable_path).join("documents_v3");
        if !fs::exists(&dir)? {
            return Ok(vec![]);
        }
        let mut ids = vec![];
        for entry in fs::read_dir(dir)? {
            if let Some(id) = entry?
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    pub(crate) fn doc_dir(&self, id: Uuid) -> PathBuf {
        Path::new(&self.config.writeable_path)
            .join("documents_v3")
            .join(id.to_string())
    }
}

fn read_base(key: &AESKey, doc: &Doc) -> LbResult<DecryptedDocument> {
    let content = match &doc.base.last_snapshot {
        Some(snapshot) => read_snapshot(&doc.dir.join("chunks"), key, snapshot)?,
        None => vec![],
    };
    apply_diffs(key, &doc.base, content)
}

fn read_latest(key: &AESKey, doc: &Doc) -> LbResult<DecryptedDocument> {
    let content = match &doc.local.last_snapshot {
        Some(snapshot) => read_snapshot(&doc.dir.join("chunks"), key, snapshot)?,
        None => read_base(key, doc)?,
    };
    apply_diffs(key, &doc.local, content)
}

fn apply_diffs(key: &AESKey, state: &DocState, content: Vec<u8>) -> LbResult<DecryptedDocument> {
    if state.diffs.is_empty() {
        return Ok(content);
    }
    let mut gap = Gap::new(content);
    for diff in &state.diffs {
        gap.apply(&symkey::decrypt(key, &diff.ops)?)?;
    }
    Ok(gap.finish())
}

pub(super) fn read_snapshot(
    dir: &Path, key: &AESKey, snapshot: &Snapshot,
) -> LbResult<DecryptedDocument> {
    let len = snapshot.chunks.iter().map(|chunk| chunk.len).sum();
    let mut content = vec![0; len];
    let mut rest = content.as_mut_slice();
    let mut parts = Vec::with_capacity(snapshot.chunks.len());
    for chunk in &snapshot.chunks {
        let (part, after) = rest.split_at_mut(chunk.len);
        parts.push((chunk, part));
        rest = after;
    }
    parts.into_par_iter().try_for_each(|(chunk, part)| {
        let bytes = fs::read(dir.join(chunk_name(&chunk.hmac)))?;
        let encrypted: EncryptedDocument = bincode::deserialize(&bytes).map_unexpected()?;
        let compressed = symkey::decrypt(key, &encrypted)?;
        compression_service::decompress_into(&compressed, part)
    })?;
    Ok(content)
}
