use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version::SignedVersion;
use crate::model::crypto::AESEncrypted;

pub type EncryptedDiff = AESEncrypted<Vec<DiffOp>>;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Diff {
    pub doc_id: Uuid,
    pub seq: u64,
    pub version: SignedVersion,
    pub ops: EncryptedDiff,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum DiffOp {
    Delete {
        at: usize,
        len: usize,
    },
    Insert {
        at: usize,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    Replace {
        at: usize,
        len: usize,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
}
