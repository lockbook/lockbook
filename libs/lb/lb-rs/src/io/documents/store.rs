use std::fs;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::model::crypto::EncryptedDocument;
use crate::model::errors::{LbResult, Unexpected};
use crate::model::file_metadata::DocumentHmac;

pub fn chunk_path(dir: &Path, hmac: &DocumentHmac) -> PathBuf {
    let name = base64::encode_config(hmac, base64::URL_SAFE);
    dir.join("chunks").join(name)
}

pub fn read_chunk(dir: &Path, hmac: &DocumentHmac) -> LbResult<EncryptedDocument> {
    bincode::deserialize(&fs::read(chunk_path(dir, hmac))?).map_unexpected()
}

pub fn chunk_bytes(dir: &Path, hmac: &DocumentHmac) -> LbResult<u64> {
    Ok(fs::metadata(chunk_path(dir, hmac))?.len())
}

pub fn write_chunk(dir: &Path, hmac: &DocumentHmac, chunk: &EncryptedDocument) -> LbResult<()> {
    fs::create_dir_all(dir.join("chunks"))?;
    let path = chunk_path(dir, hmac);
    let pending = path.with_extension(format!("{}.pending", Uuid::new_v4()));
    fs::write(&pending, bincode::serialize(chunk).map_unexpected()?)?;
    Ok(fs::rename(pending, path)?)
}
