use serde::{Deserialize, Serialize};

use crate::model::file_metadata::DocumentHmac;

pub const CHUNK_SIZE: usize = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub hmac: DocumentHmac,
    pub chunks: Vec<Chunk>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Chunk {
    pub hmac: DocumentHmac,
    pub len: usize,
}
