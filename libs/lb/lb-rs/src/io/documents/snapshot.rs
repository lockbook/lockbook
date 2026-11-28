use serde::{Deserialize, Serialize};

use crate::model::file_metadata::DocumentHmac;

use super::version::SignedVersion;

pub const CHUNK_SIZE: usize = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Snapshot {
    pub seq: u64,
    pub version: SignedVersion,
    pub chunks: Vec<Chunk>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Chunk {
    pub hmac: DocumentHmac,
    pub len: usize,
}
