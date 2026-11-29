use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::server::Server;
use crate::model::clock::get_time;
use crate::model::crypto::{AESKey, DecryptedDocument, EncryptedDocument};
use crate::model::errors::{LbErrKind, LbResult, Unexpected};
use crate::model::file_metadata::DocumentHmac;
use crate::model::secret_filename::HmacSha256;
use crate::model::{pubkey, symkey};
use crate::service::documents::{
    compress_encrypt_document, decrypt_decompress_document, document_hmac,
};
use hmac::{Mac, NewMac};

use db_rs::View;

use super::diff::{Diff, DiffOp};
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
        let mut whole = HmacSha256::new_from_slice(&key)
            .map_err(|err| LbErrKind::Unexpected(format!("hmac creation error: {err:?}")))?;
        let mut chunks = vec![];
        for plaintext in content.chunks(CHUNK_SIZE) {
            whole.update(plaintext);
            let (hmac, encrypted) = compress_encrypt_document(&key, plaintext)?;
            let name = chunk_name(&hmac);
            if !fs::exists(dir.join(&name))? {
                write_file(&dir, &name, &bincode::serialize(&encrypted).map_unexpected()?)?;
            }
            chunks.push(Chunk { hmac, len: plaintext.len() });
        }

        let hmac = whole.finalize().into_bytes().into();
        let version = self.sign_version(doc.base.latest, hmac)?;
        let snapshot = Snapshot { seq: doc.base.head + 1, version, chunks };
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
        let content = read_latest(id, &key, &doc)?;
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

        let old = read_latest(id, &key, &doc)?;
        let diff = self.make_diff(id, &key, doc.next_seq(), old_hmac, &old, content)?;
        let hmac = diff.version.timestamped_value.value.hmac;
        write_diff_file(&doc.dir.join("local"), &diff)?;
        doc.local.push(DocOp::DiffWritten { seq: diff.seq, hmac });
        local_tx.end_tx(&mut doc.local)?;
        base_tx.end_tx(&mut doc.base)?;

        Ok(hmac)
    }

    fn make_diff(
        &self, id: Uuid, key: &AESKey, seq: u64, base: Option<DocumentHmac>, old: &[u8], new: &[u8],
    ) -> LbResult<Diff> {
        let ops = similar::capture_diff_slices(similar::Algorithm::Myers, old, new);
        Ok(Diff {
            doc_id: id,
            seq,
            version: self.sign_version(base, document_hmac(key, new)?)?,
            ops: symkey::encrypt(key, &DiffOp::from_similar(&ops, new))?,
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
        for (seq, hmac) in &doc.local.diffs {
            if *seq > doc.base.head {
                entries.push(DocEntry::Diff(read_diff(&doc.dir.join("local"), *seq, hmac)?));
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
        let mut seen = HashMap::new();
        let mut fresh = vec![];
        for entry in entries {
            let seq = entry.seq();
            if seq <= head {
                continue;
            }
            match &entry {
                DocEntry::Diff(diff) => {
                    if seq != head + 1 || diff.doc_id != id {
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
            seen.insert(seq, entry.version().timestamped_value.value.hmac);
            fresh.push(entry);
        }

        let local_seqs = doc
            .local
            .last_snapshot
            .iter()
            .map(|s| s.seq)
            .chain(doc.local.diffs.iter().map(|(seq, _)| *seq))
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

        let rebase = if conflict {
            Some((read_base(id, &key, &doc)?, read_latest(id, &key, &doc)?))
        } else {
            None
        };

        for entry in fresh {
            if let DocEntry::Diff(diff) = &entry {
                write_diff_file(&doc.dir.join("base"), diff)?;
            }
            doc.base.push(entry.op());
        }

        match rebase {
            None if trim => doc.local.push(DocOp::Trimmed { through: head }),
            None => {}
            Some((ancestor, ours)) => {
                let theirs = read_base(id, &key, &doc)?;
                let merged = merge(&ancestor, &ours, &theirs).unwrap_or(ours);
                doc.local.push(DocOp::Trimmed { through: u64::MAX });
                if merged != theirs {
                    let seq = doc.base.head + 1;
                    let diff = self.make_diff(id, &key, seq, doc.base.latest, &theirs, &merged)?;
                    write_diff_file(&doc.dir.join("local"), &diff)?;
                    doc.local.push(DocOp::DiffWritten {
                        seq,
                        hmac: diff.version.timestamped_value.value.hmac,
                    });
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

fn diff_name(seq: u64, hmac: &DocumentHmac) -> String {
    format!("{seq}.{}", chunk_name(hmac))
}

fn write_diff_file(side: &Path, diff: &Diff) -> LbResult<()> {
    let name = diff_name(diff.seq, &diff.version.timestamped_value.value.hmac);
    write_file(&side.join("diffs"), &name, &bincode::serialize(diff).map_unexpected()?)
}

fn read_diff(side: &Path, seq: u64, hmac: &DocumentHmac) -> LbResult<Diff> {
    let bytes = fs::read(side.join("diffs").join(diff_name(seq, hmac)))?;
    bincode::deserialize(&bytes).map_unexpected()
}

fn read_base(id: Uuid, key: &AESKey, doc: &Doc) -> LbResult<DecryptedDocument> {
    let mut content = match &doc.base.last_snapshot {
        Some(snapshot) => read_snapshot(&doc.dir.join("chunks"), key, snapshot)?,
        None => vec![],
    };
    let mut current = doc.base.last_snapshot.as_ref().map(hmac_of);
    apply_diffs(id, key, &doc.dir.join("base"), &doc.base, &mut content, &mut current)?;
    if current != doc.base.latest {
        return Err(LbErrKind::Unexpected("base does not match its log".into()).into());
    }
    Ok(content)
}

fn read_latest(id: Uuid, key: &AESKey, doc: &Doc) -> LbResult<DecryptedDocument> {
    let (mut content, mut current) = match &doc.local.last_snapshot {
        Some(snapshot) => {
            (read_snapshot(&doc.dir.join("chunks"), key, snapshot)?, Some(hmac_of(snapshot)))
        }
        None => (read_base(id, key, doc)?, doc.base.latest),
    };
    apply_diffs(id, key, &doc.dir.join("local"), &doc.local, &mut content, &mut current)?;

    if let Some(latest) = doc.latest() {
        if document_hmac(key, &content)? != latest {
            return Err(LbErrKind::Unexpected("document does not match its hmac".into()).into());
        }
    }

    Ok(content)
}

fn hmac_of(snapshot: &Snapshot) -> DocumentHmac {
    snapshot.version.timestamped_value.value.hmac
}

fn apply_diffs(
    id: Uuid, key: &AESKey, side: &Path, view: &DocView, content: &mut Vec<u8>,
    current: &mut Option<DocumentHmac>,
) -> LbResult<()> {
    for (seq, hmac) in &view.diffs {
        let diff = read_diff(side, *seq, hmac)?;
        let version = &diff.version.timestamped_value.value;
        if diff.doc_id != id
            || version.base != *current
            || diff.seq != *seq
            || version.hmac != *hmac
        {
            return Err(LbErrKind::Unexpected("diff does not match the log".into()).into());
        }
        DiffOp::apply(&symkey::decrypt(key, &diff.ops)?, content);
        *current = Some(version.hmac);
    }
    Ok(())
}

fn read_snapshot(dir: &Path, key: &AESKey, snapshot: &Snapshot) -> LbResult<DecryptedDocument> {
    let mut whole = HmacSha256::new_from_slice(key)
        .map_err(|err| LbErrKind::Unexpected(format!("hmac creation error: {err:?}")))?;
    let mut content = Vec::with_capacity(snapshot.chunks.iter().map(|c| c.len).sum());
    for chunk in &snapshot.chunks {
        let bytes = fs::read(dir.join(chunk_name(&chunk.hmac)))?;
        let encrypted: EncryptedDocument = bincode::deserialize(&bytes).map_unexpected()?;
        let plaintext = decrypt_decompress_document(key, &encrypted)?;
        if plaintext.len() != chunk.len || document_hmac(key, &plaintext)? != chunk.hmac {
            return Err(LbErrKind::Unexpected("chunk does not match its hmac".into()).into());
        }
        whole.update(&plaintext);
        content.extend_from_slice(&plaintext);
    }

    let hmac: [u8; 32] = whole.finalize().into_bytes().into();
    if hmac != hmac_of(snapshot) {
        return Err(LbErrKind::Unexpected("snapshot does not match its hmac".into()).into());
    }

    Ok(content)
}
