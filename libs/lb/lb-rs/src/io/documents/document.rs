use std::path::{Path, PathBuf};

use std::fs;
use std::io::Write;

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
use db_rs::config::Config;

use super::diff::{Diff, DiffOp};
use super::doc_log::{DocOp, DocView};
use super::snapshot::{CHUNK_SIZE, Chunk, Snapshot};
use super::version::{SignedVersion, Version};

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
        let doc_dir = doc_dir(Path::new(&self.config.writeable_path), id);
        let log_dir = doc_dir.join("log");
        let dir = doc_dir.join("chunks");
        fs::create_dir_all(&log_dir)?;
        fs::create_dir_all(&dir)?;

        let mut view = DocView::init(&Config::default().log_location(log_dir))?;
        let tx = view.write_tx()?;
        if let Some(expected) = expected {
            if view.latest != expected {
                drop(tx);
                return Err(LbErrKind::ReReadRequired.into());
            }
        }

        let mut whole = HmacSha256::new_from_slice(&key)
            .map_err(|err| LbErrKind::Unexpected(format!("hmac creation error: {err:?}")))?;
        let mut chunks = vec![];
        for plaintext in content.chunks(CHUNK_SIZE) {
            whole.update(plaintext);
            let (hmac, encrypted) = compress_encrypt_document(&key, plaintext)?;
            let name = base64::encode_config(hmac, base64::URL_SAFE);
            let path = dir.join(&name);
            if !fs::exists(&path)? {
                let pending = dir.join(format!("{name}.{}.pending", Uuid::new_v4()));
                let mut f = fs::File::create(&pending)?;
                f.write_all(&bincode::serialize(&encrypted).map_unexpected()?)?;
                f.sync_all()?;
                fs::rename(&pending, &path)?;
            }
            chunks.push(Chunk { hmac, len: plaintext.len() });
        }

        let hmac = whole.finalize().into_bytes().into();
        let version = self.sign_version(view.latest, hmac)?;
        let snapshot = Snapshot { seq: view.head + 1, version, chunks };
        view.push(DocOp::SnapshotWritten(snapshot.clone()));
        tx.end_tx(&mut view)?;

        Ok(snapshot)
    }

    pub fn read_doc(
        &self, id: Uuid, key: AESKey,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        let doc_dir = doc_dir(Path::new(&self.config.writeable_path), id);
        let log_dir = doc_dir.join("log");
        if !fs::exists(&log_dir)? {
            return Ok((None, vec![]));
        }
        let view = DocView::init(&Config::default().log_location(log_dir))?;
        let content = read_latest(id, &doc_dir, &key, &view)?;
        Ok((view.latest, content))
    }

    pub fn write_diff(
        &self, id: Uuid, key: AESKey, old_hmac: Option<DocumentHmac>, content: &[u8],
    ) -> LbResult<DocumentHmac> {
        let doc_dir = doc_dir(Path::new(&self.config.writeable_path), id);
        let log_dir = doc_dir.join("log");
        fs::create_dir_all(&log_dir)?;

        let mut view = DocView::init(&Config::default().log_location(log_dir))?;
        let tx = view.write_tx()?;
        if view.latest != old_hmac {
            drop(tx);
            return Err(LbErrKind::ReReadRequired.into());
        }

        let old = read_latest(id, &doc_dir, &key, &view)?;
        let ops = similar::capture_diff_slices(similar::Algorithm::Myers, &old, content);
        let hmac = document_hmac(&key, content)?;
        let diff = Diff {
            doc_id: id,
            seq: view.head + 1,
            version: self.sign_version(old_hmac, hmac)?,
            ops: symkey::encrypt(&key, &DiffOp::from_similar(&ops, content))?,
        };

        let dir = doc_dir.join("diffs");
        fs::create_dir_all(&dir)?;
        let path = dir.join(diff.seq.to_string());
        let pending = dir.join(format!("{}.{}.pending", diff.seq, Uuid::new_v4()));
        let mut f = fs::File::create(&pending)?;
        f.write_all(&bincode::serialize(&diff).map_unexpected()?)?;
        f.sync_all()?;
        fs::rename(&pending, &path)?;

        view.push(DocOp::DiffWritten { seq: diff.seq, hmac });
        tx.end_tx(&mut view)?;

        Ok(hmac)
    }

    fn sign_version(
        &self, base: Option<DocumentHmac>, hmac: DocumentHmac,
    ) -> LbResult<SignedVersion> {
        let account = self.keychain.get_account()?;
        pubkey::sign(&account.private_key, &account.public_key(), Version { base, hmac }, get_time)
    }
}

fn read_latest(
    id: Uuid, doc_dir: &Path, key: &AESKey, view: &DocView,
) -> LbResult<DecryptedDocument> {
    let mut content = match &view.last_snapshot {
        Some(snapshot) => read_snapshot(&doc_dir.join("chunks"), key, snapshot)?,
        None => vec![],
    };
    let mut current = view
        .last_snapshot
        .as_ref()
        .map(|s| s.version.timestamped_value.value.hmac);

    for (seq, hmac) in &view.diffs {
        let bytes = fs::read(doc_dir.join("diffs").join(seq.to_string()))?;
        let diff: Diff = bincode::deserialize(&bytes).map_unexpected()?;
        let version = &diff.version.timestamped_value.value;
        if diff.doc_id != id || version.base != current || diff.seq != *seq || version.hmac != *hmac
        {
            return Err(LbErrKind::Unexpected("diff does not match the log".into()).into());
        }
        DiffOp::apply(&symkey::decrypt(key, &diff.ops)?, &mut content);
        current = Some(version.hmac);
    }

    if let Some(latest) = view.latest {
        if document_hmac(key, &content)? != latest {
            return Err(LbErrKind::Unexpected("document does not match its hmac".into()).into());
        }
    }

    Ok(content)
}

fn read_snapshot(dir: &Path, key: &AESKey, snapshot: &Snapshot) -> LbResult<DecryptedDocument> {
    let mut whole = HmacSha256::new_from_slice(key)
        .map_err(|err| LbErrKind::Unexpected(format!("hmac creation error: {err:?}")))?;
    let mut content = Vec::with_capacity(snapshot.chunks.iter().map(|c| c.len).sum());
    for chunk in &snapshot.chunks {
        let name = base64::encode_config(chunk.hmac, base64::URL_SAFE);
        let bytes = fs::read(dir.join(name))?;
        let encrypted: EncryptedDocument = bincode::deserialize(&bytes).map_unexpected()?;
        let plaintext = decrypt_decompress_document(key, &encrypted)?;
        if plaintext.len() != chunk.len || document_hmac(key, &plaintext)? != chunk.hmac {
            return Err(LbErrKind::Unexpected("chunk does not match its hmac".into()).into());
        }
        whole.update(&plaintext);
        content.extend_from_slice(&plaintext);
    }

    let hmac: [u8; 32] = whole.finalize().into_bytes().into();
    if hmac != snapshot.version.timestamped_value.value.hmac {
        return Err(LbErrKind::Unexpected("snapshot does not match its hmac".into()).into());
    }

    Ok(content)
}

fn doc_dir(writeable_path: &Path, id: Uuid) -> PathBuf {
    writeable_path.join("documents_v3").join(id.to_string())
}
