use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::server::Server;
use crate::model::clock::get_time;
use crate::model::crypto::{AESKey, DecryptedDocument, EncryptedDocument};
use crate::model::errors::{LbErrKind, LbResult, Unexpected};
use crate::model::file_metadata::DocumentHmac;
use crate::model::{pubkey, symkey};
use crate::service::documents::{
    compress_encrypt_document, decrypt_decompress_document, document_hmac,
};

use db_rs::View;

use super::diff::{Diff, DiffOp, Gap};
use super::doc_log::{DocEntry, DocOp, DocView};
use super::snapshot::{CHUNK_SIZE, Chunk, Snapshot};
use super::store::{chunk_name, open_view, write_file};
use super::version::{SignedVersion, Version};

struct Doc {
    dir: PathBuf,
    base: DocView,
    local: DocView,
}

impl Doc {
    fn open(dir: PathBuf) -> LbResult<Self> {
        fs::create_dir_all(dir.join("chunks"))?;
        let base = open_view(&dir.join("base").join("log"))?;
        let local = open_view(&dir.join("local").join("log"))?;
        Ok(Self { dir, base, local })
    }

    fn latest(&self) -> Option<DocumentHmac> {
        self.local.latest.or(self.base.latest)
    }

    fn next_seq(&self) -> u64 {
        self.base.head.max(self.local.head) + 1
    }
}

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub fn write_snapshot(&self, id: Uuid, key: AESKey, content: Vec<u8>) -> LbResult<Snapshot> {
        self.write_snapshot_if(id, key, content, None)
    }

    pub fn safe_write_snapshot(
        &self, id: Uuid, key: AESKey, old_hmac: Option<DocumentHmac>, content: Vec<u8>,
    ) -> LbResult<Snapshot> {
        self.write_snapshot_if(id, key, content, Some(old_hmac))
    }

    fn write_snapshot_if(
        &self, id: Uuid, key: AESKey, content: Vec<u8>, expected: Option<Option<DocumentHmac>>,
    ) -> LbResult<Snapshot> {
        let mut doc = Doc::open(self.doc_dir(id))?;
        let base_tx = doc.base.write_tx()?;
        let local_tx = doc.local.write_tx()?;
        if let Some(expected) = expected {
            if doc.latest() != expected {
                return Err(LbErrKind::ReReadRequired.into());
            }
        }

        let dir = doc.dir.join("chunks");
        let (hmac, chunks) = rayon::join(
            || document_hmac(&key, &content),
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
        doc.local.push(DocOp::SnapshotWritten(snapshot.clone()));
        local_tx.end_tx(&mut doc.local)?;
        base_tx.end_tx(&mut doc.base)?;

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
        let base_tx = doc.base.write_tx()?;
        let local_tx = doc.local.write_tx()?;
        if doc.latest() != old_hmac {
            return Err(LbErrKind::ReReadRequired.into());
        }

        let old = read_latest(&key, &doc)?;
        let diff = self.make_diff(id, &key, doc.next_seq(), old_hmac, &old, content)?;
        let hmac = diff.version.timestamped_value.value.hmac;
        doc.local.push(DocOp::DiffWritten(diff));
        local_tx.end_tx(&mut doc.local)?;
        base_tx.end_tx(&mut doc.base)?;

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
        let base_tx = doc.base.write_tx()?;
        let local_tx = doc.local.write_tx()?;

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
            doc.base.push(entry.op());
        }

        match rebase {
            None if trim => doc.local.push(DocOp::Trimmed { through: head }),
            None => {}
            Some((ancestor, ours)) => {
                let theirs = read_base(&key, &doc)?;
                let merged = merge(&ancestor, &ours, &theirs).unwrap_or(ours);
                doc.local.push(DocOp::Trimmed { through: u64::MAX });
                if merged != theirs {
                    let seq = doc.base.head + 1;
                    let diff = self.make_diff(id, &key, seq, doc.base.latest, &theirs, &merged)?;
                    doc.local.push(DocOp::DiffWritten(diff));
                }
            }
        }
        base_tx.end_tx(&mut doc.base)?;
        local_tx.end_tx(&mut doc.local)?;
        Ok(())
    }

    fn sign_version(
        &self, base: Option<DocumentHmac>, hmac: DocumentHmac,
    ) -> LbResult<SignedVersion> {
        let account = self.keychain.get_account()?;
        pubkey::sign(&account.private_key, &account.public_key(), Version { base, hmac }, get_time)
    }

    fn doc_dir(&self, id: Uuid) -> PathBuf {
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

fn apply_diffs(key: &AESKey, view: &DocView, content: Vec<u8>) -> LbResult<DecryptedDocument> {
    if view.diffs.is_empty() {
        return Ok(content);
    }
    let mut gap = Gap::new(content);
    for diff in &view.diffs {
        gap.apply(&symkey::decrypt(key, &diff.ops)?)?;
    }
    Ok(gap.finish())
}

fn read_snapshot(dir: &Path, key: &AESKey, snapshot: &Snapshot) -> LbResult<DecryptedDocument> {
    let chunks = snapshot
        .chunks
        .par_iter()
        .map(|chunk| {
            let bytes = fs::read(dir.join(chunk_name(&chunk.hmac)))?;
            let encrypted: EncryptedDocument = bincode::deserialize(&bytes).map_unexpected()?;
            decrypt_decompress_document(key, &encrypted)
        })
        .collect::<LbResult<Vec<_>>>()?;
    Ok(chunks.concat())
}
