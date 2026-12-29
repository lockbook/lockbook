use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hmac::{KeyInit, Mac};
use rayon::prelude::*;
use uuid::Uuid;

use crate::Lb;
use crate::io::docs::LocalDocuments;
use crate::io::documents::doc_journal::DocJournal;
use crate::io::documents::timer::Timer;
use crate::io::documents::version::Version;
use crate::io::server::Server;
use crate::model::crypto::{AESKey, DecryptedDocument, ECSigned};
use crate::model::doc_entry::{Change, DocEntry, head};
use crate::model::errors::{LbErrKind, LbResult};
use crate::model::file_like::FileLike;
use crate::model::file_metadata::DocumentHmac;
use crate::model::lazy::LazyTree;
use crate::model::secret_filename::HmacSha256;
use crate::model::signed_meta::SignedMeta;
use crate::model::thread::{Buffer, Line};
use crate::model::tree_like::TreeLike;
use crate::model::{pubkey, symkey};
use crate::service::documents_v3::LastEdits;
use crate::service::keychain::Keychain;

#[derive(Default)]
pub(crate) struct ThreadCache {
    signatures: Signatures,
    pub(crate) last_edits: LastEdits,
}

#[derive(Default)]
struct Signatures(Mutex<HashMap<Uuid, Arc<[ECSigned<Version>]>>>);

impl Signatures {
    fn verify(&self, id: Uuid, entries: &[DocEntry]) -> LbResult<()> {
        let checked = self.0.lock().unwrap().get(&id).cloned().unwrap_or_default();
        let known = checked
            .iter()
            .zip(entries)
            .take_while(|(old, entry)| {
                let new = &entry.version;
                old.public_key == new.public_key
                    && old.timestamped_value == new.timestamped_value
                    && old.signature == new.signature
            })
            .count();
        if known < entries.len() {
            entries[known..]
                .par_iter()
                .try_for_each(|entry| pubkey::verify_signature(&entry.version))?;
            let checked = entries.iter().map(|e| e.version.clone()).collect();
            self.0.lock().unwrap().insert(id, checked);
        }
        Ok(())
    }
}

fn is_own_v3_thread<T: TreeLike<F = SignedMeta>>(
    tree: &mut LazyTree<T>, id: Uuid, keychain: &Keychain,
) -> LbResult<bool> {
    let file = tree.find(&id)?;
    Ok(file.timestamped_value.value.is_v3_document()
        && file.owner().0 == keychain.get_pk()?
        && tree.name(&id, keychain)?.ends_with(".thread"))
}

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    pub async fn is_own_v3_thread(&self, id: Uuid) -> LbResult<bool> {
        let tx = self.ro_tx().await;
        let db = tx.db();
        let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
        is_own_v3_thread(&mut tree, id, &self.keychain)
    }

    pub async fn verified_thread(&self, id: Uuid) -> LbResult<Buffer> {
        let (_, bytes) = self.verified_thread_with_hmac(id).await?;
        Ok(Buffer::new(&bytes))
    }

    pub async fn read_thread(
        &self, id: Uuid,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        match self.is_own_v3_thread(id).await? {
            true => self.verified_thread_with_hmac(id).await,
            false => self.read_document_with_hmac(id).await,
        }
    }

    pub async fn append_to_thread(&self, id: Uuid, lines: &[Line]) -> LbResult<()> {
        if !self.is_v3(id).await? {
            let base = self.read_document(id).await?;
            let mut buffer = Buffer::new(&base);
            for line in lines {
                buffer.push(line.clone());
            }
            self.write_from_base(id, &base, buffer.serialize(), None)
                .await?;
            return Ok(());
        }
        let mut added = Buffer::default();
        for line in lines {
            added.push(line.clone());
        }
        let added = added.serialize();
        loop {
            let (hmac, mut content) = self.read_document_with_hmac(id).await?;
            if !content.is_empty() && !content.ends_with(b"\n") {
                let cut = "The thread ends with an incomplete line.";
                return Err(LbErrKind::Unexpected(cut.into()).into());
            }
            content.extend_from_slice(&added);
            match self.safe_write_diff(id, hmac, &content, None).await {
                Err(err) if err.kind == LbErrKind::ReReadRequired => continue,
                written => return written.map(drop),
            }
        }
    }

    async fn verified_thread_with_hmac(
        &self, id: Uuid,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        let me = self.keychain.get_pk()?;
        let key = {
            let tx = self.ro_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
            if !is_own_v3_thread(&mut tree, id, &self.keychain)? || tree.is_invisible_id(id)? {
                return Err(LbErrKind::InsufficientPermission.into());
            }
            tree.decrypt_key(&id, &self.keychain)?
        };
        self.start_live_if_enabled();
        let mut timer = Timer::start();
        let doc = self.open_doc(id, false)?;
        let open_us = timer.lap();
        let hmac = doc.latest();
        let bytes = doc.read(&key)?;
        let replay_us = timer.lap();
        let mut entries = doc.base;
        if entries.first().is_some_and(|e| e.seq > 1) {
            let through = head(&entries);
            entries = DocJournal::open(&doc.dir)?.pushed();
            entries.retain(|e| e.seq <= through);
        }
        entries.extend(doc.local);
        let history_us = timer.lap();
        self.thread_cache.signatures.verify(id, &entries)?;
        let signatures_us = timer.lap();
        let verified = verified_appends(id, &key, &me, &bytes, &entries)?;
        let appends_us = timer.lap();
        let (entries, bytes) = (entries.len(), bytes.len());
        debug!(
            %id, entries, bytes, open_us, replay_us, history_us, signatures_us, appends_us,
            "v3 thread read"
        );
        Ok((hmac, verified))
    }
}

fn verified_appends(
    id: Uuid, key: &AESKey, me: &pubkey::PublicKey, bytes: &[u8], entries: &[DocEntry],
) -> LbResult<DecryptedDocument> {
    let invalid = || LbErrKind::Unexpected("Could not verify this thread's history".into());
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| invalid())?;
    let mut mine = Vec::new();
    let (mut len, mut base) = (0, None);
    for (i, entry) in entries.iter().enumerate() {
        if entry.seq != i as u64 + 1 || entry.version.timestamped_value.value.base != base {
            return Err(invalid().into());
        }
        let end = match &entry.change {
            Change::Snapshot(chunks) => chunks.iter().try_fold(0usize, |n, c| n.checked_add(c.len)),
            Change::Diff { doc_id, ops } if *doc_id == id => {
                symkey::decrypt(key, ops)?.iter().try_fold(len, |n, op| {
                    let (at, deleted, inserted) = op.parts();
                    if at != n || deleted != 0 {
                        return None;
                    }
                    n.checked_add(inserted.len())
                })
            }
            _ => None,
        }
        .ok_or_else(invalid)?;
        let added = bytes.get(len..end).ok_or_else(invalid)?;
        if !added.is_empty() && !added.ends_with(b"\n") {
            return Err(invalid().into());
        }
        mac.update(added);
        mac.clone()
            .verify_slice(&entry.hmac())
            .map_err(|_| invalid())?;
        if entry.version.public_key == *me {
            mine.extend_from_slice(added);
        }
        len = end;
        base = Some(entry.hmac());
    }
    if len != bytes.len() {
        return Err(invalid().into());
    }
    Ok(mine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_signatures_are_bound_to_the_signer_value_and_signature() {
        let secret = pubkey::generate_key();
        let signer = pubkey::PublicKey::from_secret_key(&secret);
        let version = Version { base: None, hmac: [1; 32] };
        let signed =
            pubkey::sign(&secret, &signer, version, crate::model::clock::get_time).unwrap();
        let entry = DocEntry { seq: 1, version: signed, change: Change::Snapshot(Vec::new()) };
        let (cache, id) = (Signatures::default(), Uuid::new_v4());
        cache.verify(id, std::slice::from_ref(&entry)).unwrap();
        let mut changed = entry.clone();
        changed.version.signature.clear();
        assert!(cache.verify(id, &[changed]).is_err());
        let mut changed = entry.clone();
        changed.version.public_key = pubkey::PublicKey::from_secret_key(&pubkey::generate_key());
        assert!(cache.verify(id, &[changed]).is_err());
        let mut changed = entry.clone();
        changed.version.timestamped_value.value.hmac = [2; 32];
        assert!(cache.verify(id, &[changed]).is_err());
        cache.verify(id, &[entry]).unwrap();
    }
}
