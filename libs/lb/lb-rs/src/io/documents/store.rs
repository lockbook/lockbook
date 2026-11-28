use std::fs;
use std::io::Write;
use std::path::Path;

use db_rs::View;
use db_rs::config::Config;
use uuid::Uuid;

use crate::model::errors::LbResult;
use crate::model::file_metadata::DocumentHmac;

use super::doc_log::DocView;

pub fn chunk_name(hmac: &DocumentHmac) -> String {
    base64::encode_config(hmac, base64::URL_SAFE)
}

pub fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> LbResult<()> {
    fs::create_dir_all(dir)?;
    let pending = dir.join(format!("{name}.{}.pending", Uuid::new_v4()));
    let mut f = fs::File::create(&pending)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&pending, dir.join(name))?;
    Ok(())
}

pub fn open_view(log_dir: &Path) -> LbResult<DocView> {
    fs::create_dir_all(log_dir)?;
    Ok(DocView::init(&Config::default().log_location(log_dir))?)
}
