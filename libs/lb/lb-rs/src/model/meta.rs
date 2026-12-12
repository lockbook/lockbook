use crate::model::pubkey::PublicKey;
use serde::{Deserialize, Serialize};
use std::mem;
use uuid::Uuid;

use crate::model::errors::LbErrKind;
use crate::LbResult;
use crate::service::keychain::Keychain;

use super::access_info::{EncryptedKey, UserAccessInfo, UserAccessMode};
use super::account::Account;
use super::clock::get_time;
use super::crypto::AESKey;
use super::entropy::Entropy;
use super::file_like::FileLike;
use super::file_metadata::{DocumentHmac, FileType, Owner};
use super::secret_filename::SecretFileName;
use super::signed_meta::SignedMeta;
use super::{pubkey, symkey};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Meta {
    V1 {
        id: Uuid,
        file_type: FileType,
        parent: Uuid,
        name: SecretFileName,
        owner: Owner,
        is_deleted: bool,
        doc_size: Option<usize>,
        doc_hmac: Option<DocumentHmac>,
        user_access_keys: Vec<UserAccessInfo>,
        folder_access_key: EncryptedKey,
    },
    /// Adds optional attachment info that marks this file as an attachment of another. A single
    /// attachment folder per note is created when the first image is added or the note is
    /// write-shared for the first time. This folder is moved, deleted, and shared alongside the
    /// target note. Links resolve into it under relaxed conditions. This folder is hidden from
    /// files, recents, shared with me, and search, but shown by `lockbook list` and files
    /// integrations.
    V2 {
        id: Uuid,
        file_type: FileType,
        parent: Uuid,
        name: SecretFileName,
        owner: Owner,
        is_deleted: bool,
        doc_size: Option<usize>,
        doc_hmac: Option<DocumentHmac>,
        user_access_keys: Vec<UserAccessInfo>,
        folder_access_key: EncryptedKey,
        attachment_of: Option<AttachmentAccessInfo>,
    },
    V3 {
        id: Uuid,
        file_type: FileType,
        parent: Uuid,
        name: SecretFileName,
        owner: Owner,
        is_deleted: bool,
        user_access_keys: Vec<UserAccessInfo>,
        folder_access_key: EncryptedKey,
        attachment_of: Option<AttachmentAccessInfo>,
        color: Option<FileColor>,
        is_archived: bool,
    },
}

/// The information required for this folder to follow the target note's lifecycle. The server
/// considers it part of the same tree as the target, so it hands it out to the same users from
/// `/get-updates`, and its key is encrypted with that of the target so it is readable to anyone
/// who can read the target.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AttachmentAccessInfo {
    pub id: Uuid,
    pub key: EncryptedKey,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileColor {
    Mono,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
}

impl Meta {
    pub fn create_root(account: &Account, entropy: &Entropy) -> LbResult<Self> {
        let id = entropy.id();
        let key = entropy.key();
        let pub_key = account.public_key();

        Ok(Meta::V1 {
            id,
            file_type: FileType::Folder,
            parent: id,
            name: SecretFileName::from_str(&account.username, &key, &key)?,
            owner: Owner(pub_key),
            is_deleted: false,
            doc_hmac: None,
            doc_size: None,
            user_access_keys: vec![UserAccessInfo::encrypt(
                account,
                &pub_key,
                &pub_key,
                &key,
                UserAccessMode::Write,
            )?],
            folder_access_key: symkey::encrypt(&key, &key)?,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create(
        id: Uuid, key: AESKey, owner: &PublicKey, parent: Uuid, parent_key: &AESKey, name: &str,
        file_type: FileType, attachment_of: Option<AttachmentAccessInfo>, v3: bool,
    ) -> LbResult<Self> {
        let name = SecretFileName::from_str(name, &key, parent_key)?;
        let owner = Owner(*owner);
        let folder_access_key = symkey::encrypt(parent_key, &key)?;
        if v3 {
            return Ok(Meta::V3 {
                id,
                file_type,
                parent,
                name,
                owner,
                is_deleted: false,
                user_access_keys: Default::default(),
                folder_access_key,
                attachment_of,
                color: None,
                is_archived: false,
            });
        }
        Ok(match attachment_of {
            None => Meta::V1 {
                id,
                file_type,
                parent,
                name,
                owner,
                is_deleted: false,
                doc_hmac: None,
                doc_size: None,
                user_access_keys: Default::default(),
                folder_access_key,
            },
            Some(_) => Meta::V2 {
                id,
                file_type,
                parent,
                name,
                owner,
                is_deleted: false,
                doc_hmac: None,
                doc_size: None,
                user_access_keys: Default::default(),
                folder_access_key,
                attachment_of,
            },
        })
    }

    pub fn set_parent(&mut self, new_parent: Uuid) {
        match self {
            Meta::V1 { parent, .. } | Meta::V2 { parent, .. } => *parent = new_parent,
            Meta::V3 { parent, .. } => *parent = new_parent,
        }
    }

    pub fn set_name(&mut self, new_name: SecretFileName) {
        match self {
            Meta::V1 { name, .. } | Meta::V2 { name, .. } => *name = new_name,
            Meta::V3 { name, .. } => *name = new_name,
        }
    }

    pub fn set_owner(&mut self, new_owner: Owner) {
        match self {
            Meta::V1 { owner, .. } | Meta::V2 { owner, .. } => *owner = new_owner,
            Meta::V3 { owner, .. } => *owner = new_owner,
        }
    }

    pub fn set_deleted(&mut self, new_is_deleted: bool) {
        match self {
            Meta::V1 { is_deleted, .. } | Meta::V2 { is_deleted, .. } => {
                *is_deleted = new_is_deleted
            }
            Meta::V3 { is_deleted, .. } => *is_deleted = new_is_deleted,
        }
    }

    pub fn set_folder_access_keys(&mut self, new_keys: EncryptedKey) {
        match self {
            Meta::V1 { folder_access_key, .. } | Meta::V2 { folder_access_key, .. } => {
                *folder_access_key = new_keys
            }
            Meta::V3 { folder_access_key, .. } => *folder_access_key = new_keys,
        }
    }

    pub fn user_access_keys_mut(&mut self) -> &mut Vec<UserAccessInfo> {
        match self {
            Meta::V1 { user_access_keys, .. } | Meta::V2 { user_access_keys, .. } => {
                user_access_keys
            }
            Meta::V3 { user_access_keys, .. } => user_access_keys,
        }
    }

    pub fn set_hmac_and_size(&mut self, new_hmac: Option<DocumentHmac>, new_size: Option<usize>) {
        match self {
            Meta::V1 { doc_hmac, doc_size, .. } | Meta::V2 { doc_hmac, doc_size, .. } => {
                *doc_hmac = new_hmac;
                *doc_size = new_size;
            }
            Meta::V3 { .. } => {}
        }
    }

    pub fn set_type(&mut self, new_type: FileType) {
        match self {
            Meta::V1 { file_type, .. } | Meta::V2 { file_type, .. } => *file_type = new_type,
            Meta::V3 { file_type, .. } => *file_type = new_type,
        }
    }

    pub fn set_id(&mut self, new_id: Uuid) {
        match self {
            Meta::V1 { id, .. } | Meta::V2 { id, .. } => *id = new_id,
            Meta::V3 { id, .. } => *id = new_id,
        }
    }

    pub fn set_color(&mut self, new_color: Option<FileColor>) -> LbResult<()> {
        match self {
            Meta::V1 { .. } | Meta::V2 { .. } => {
                Err(LbErrKind::Unexpected("color requires v3 metadata".into()).into())
            }
            Meta::V3 { color, .. } => {
                *color = new_color;
                Ok(())
            }
        }
    }

    pub fn set_archived(&mut self, new_is_archived: bool) -> LbResult<()> {
        match self {
            Meta::V1 { .. } | Meta::V2 { .. } => {
                Err(LbErrKind::Unexpected("is_archived requires v3 metadata".into()).into())
            }
            Meta::V3 { is_archived, .. } => {
                *is_archived = new_is_archived;
                Ok(())
            }
        }
    }

    // todo move to FileLike when possible
    pub fn doc_size(&self) -> &Option<usize> {
        match self {
            Meta::V1 { doc_size, .. } | Meta::V2 { doc_size, .. } => doc_size,
            Meta::V3 { .. } => &None,
        }
    }

    pub fn sign(self, keychain: &Keychain) -> LbResult<SignedMeta> {
        pubkey::sign(&keychain.get_account()?.private_key, &keychain.get_pk()?, self, get_time)
    }

    pub fn sign_with(self, account: &Account) -> LbResult<SignedMeta> {
        pubkey::sign(&account.private_key, &account.public_key(), self, get_time)
    }
}

// This is impl'd to avoid comparing encrypted values
impl PartialEq for Meta {
    fn eq(&self, other: &Self) -> bool {
        // todo: verify that ignoring folder_access_key is intentional
        mem::discriminant(self) == mem::discriminant(other)
            && self.id() == other.id()
            && self.file_type() == other.file_type()
            && self.parent() == other.parent()
            && self.secret_name() == other.secret_name()
            && self.owner() == other.owner()
            && self.explicitly_deleted() == other.explicitly_deleted()
            && self.document_hmac() == other.document_hmac()
            && self.user_access_keys() == other.user_access_keys()
            && self.doc_size() == other.doc_size()
            && self.attachment_of() == other.attachment_of()
            && self.color() == other.color()
            && self.is_archived() == other.is_archived()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_v3() -> Meta {
        let id = Uuid::new_v4();
        let parent = Uuid::new_v4();
        let key = symkey::generate_key();
        let parent_key = symkey::generate_key();
        let sk = pubkey::generate_key();
        let pk = PublicKey::from_secret_key(&sk);
        Meta::V3 {
            id,
            file_type: FileType::Folder,
            parent,
            name: SecretFileName::from_str("notes", &key, &parent_key).unwrap(),
            owner: Owner(pk),
            is_deleted: false,
            user_access_keys: vec![],
            folder_access_key: symkey::encrypt(&parent_key, &key).unwrap(),
            attachment_of: None,
            color: None,
            is_archived: false,
        }
    }

    #[test]
    fn v3_color_and_archived_roundtrip() {
        let mut meta = sample_v3();
        assert_eq!(meta.color(), None);
        assert!(!meta.is_archived());

        for c in [
            FileColor::Mono,
            FileColor::Red,
            FileColor::Green,
            FileColor::Yellow,
            FileColor::Blue,
            FileColor::Magenta,
            FileColor::Cyan,
        ] {
            meta.set_color(Some(c)).unwrap();
            assert_eq!(meta.color(), Some(c));
        }

        meta.set_color(None).unwrap();
        assert_eq!(meta.color(), None);

        let before = meta.clone();
        meta.set_archived(true).unwrap();
        assert!(meta.is_archived());
        assert_ne!(meta, before);

        meta.set_archived(false).unwrap();
        assert!(!meta.is_archived());
        assert_eq!(meta, before);
    }

    #[test]
    fn v1_rejects_v3_field_mutations() {
        let id = Uuid::new_v4();
        let parent = Uuid::new_v4();
        let key = symkey::generate_key();
        let parent_key = symkey::generate_key();
        let sk = pubkey::generate_key();
        let pk = PublicKey::from_secret_key(&sk);
        let mut meta = Meta::create(
            id,
            key,
            &pk,
            parent,
            &parent_key,
            "notes",
            FileType::Folder,
            None,
            false,
        )
        .unwrap();

        assert_eq!(meta.color(), None);
        assert!(!meta.is_archived());
        assert!(meta.set_color(Some(FileColor::Mono)).is_err());
        assert!(meta.set_archived(true).is_err());
    }
}
