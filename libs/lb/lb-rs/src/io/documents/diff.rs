use libsecp256k1::PublicKey;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::file_metadata::DocumentHmac;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Diff {
    pub doc_id: Uuid,
    pub base: Option<DocumentHmac>,
    pub hmac: DocumentHmac,
    pub seq: u64,
    pub author: PublicKey,
    pub ops: Vec<DiffOp>,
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

impl DiffOp {
    pub fn from_similar(ops: &[similar::DiffOp], new: &[u8]) -> Vec<Self> {
        ops.iter()
            .filter_map(|op| match *op {
                similar::DiffOp::Equal { .. } => None,
                similar::DiffOp::Delete { old_len, new_index, .. } => {
                    Some(Self::Delete { at: new_index, len: old_len })
                }
                similar::DiffOp::Insert { new_index, new_len, .. } => Some(Self::Insert {
                    at: new_index,
                    bytes: new[new_index..new_index + new_len].to_vec(),
                }),
                similar::DiffOp::Replace { old_len, new_index, new_len, .. } => {
                    Some(Self::Replace {
                        at: new_index,
                        len: old_len,
                        bytes: new[new_index..new_index + new_len].to_vec(),
                    })
                }
            })
            .collect()
    }

    pub fn apply(ops: &[Self], doc: &mut Vec<u8>) {
        for op in ops {
            match op {
                Self::Delete { at, len } => {
                    doc.drain(*at..at + len);
                }
                Self::Insert { at, bytes } => {
                    doc.splice(*at..*at, bytes.iter().copied());
                }
                Self::Replace { at, len, bytes } => {
                    doc.splice(*at..at + len, bytes.iter().copied());
                }
            }
        }
    }
}
