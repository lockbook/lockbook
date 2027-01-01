use crate::ServerError;
use crate::ServerError::ClientError;
use crate::config::Config;
use crate::doc_log_service::DocResult;
use db_rs::View;
use lb_rs::io::docs::DocumentStore;
use lb_rs::io::documents::doc_journal::DocJournal;
use lb_rs::io::documents::doc_log::{DocLog, LogOp};
use lb_rs::io::documents::store::{chunk_bytes, chunk_path, read_chunk, write_chunk};
use lb_rs::model::api::DocLogError;
use lb_rs::model::crypto::EncryptedDocument;
use lb_rs::model::doc_entry::{DocEntry, check, stored_bytes, totals_match};
use lb_rs::model::errors::{LbErr, LbErrKind, LbResult};
use lb_rs::model::file_metadata::DocumentHmac;
use std::collections::HashMap;
use std::fmt::Debug;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::fs::{File, remove_file};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::warn;
use uuid::Uuid;

/// The server's [DocumentStore], whose documents have paths the garbage worker reports.
pub trait DocumentService: DocumentStore {
    fn get_path(&self, id: Uuid, hmac: DocumentHmac) -> PathBuf;

    fn put_chunk(&self, id: Uuid, hmac: DocumentHmac, chunk: EncryptedDocument) -> DocResult<()>;

    fn get_chunk(&self, id: Uuid, hmac: DocumentHmac) -> DocResult<Option<EncryptedDocument>>;

    fn push_entries(&self, id: Uuid, entries: Vec<DocEntry>) -> DocResult<()>;

    fn entries(&self, id: Uuid) -> DocResult<Vec<DocEntry>>;

    fn stored_bytes(&self, id: Uuid) -> u64;

    fn logs(&self) -> LbResult<Vec<Uuid>>;

    fn delete_log(&self, id: Uuid) -> LbResult<()>;
}

/// A store failure as an endpoint's internal error.
pub fn stored<T: Debug>(err: LbErr) -> ServerError<T> {
    internal!("document store: {:?}", err)
}

#[derive(Clone)]
pub struct OnDiskDocuments {
    config: Config,
    sizes: Arc<Mutex<HashMap<Uuid, u64>>>,
}

impl From<&Config> for OnDiskDocuments {
    fn from(value: &Config) -> Self {
        Self { config: value.clone(), sizes: Default::default() }
    }
}

impl OnDiskDocuments {
    fn v3_dir(&self, id: Uuid) -> PathBuf {
        self.config.files.path.join("v3").join(id.to_string())
    }
}

fn unexpected(err: impl Debug) -> LbErr {
    LbErrKind::Unexpected(format!("{err:?}")).into()
}

impl DocumentStore for OnDiskDocuments {
    async fn insert(
        &self, id: Uuid, hmac: DocumentHmac, content: &EncryptedDocument,
    ) -> LbResult<()> {
        let content = bincode::serialize(content).map_err(unexpected)?;
        let path = self.get_path(id, hmac);
        let mut file = File::create(path).await.map_err(unexpected)?;
        file.write_all(&content).await.map_err(unexpected)?;
        file.flush().await.map_err(unexpected)?;
        Ok(())
    }

    async fn maybe_get(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<Option<EncryptedDocument>> {
        let path = self.get_path(id, hmac);
        if !path.exists() {
            return Ok(None);
        }
        let mut file = File::open(path).await.map_err(unexpected)?;
        let mut content = vec![];
        file.read_to_end(&mut content).await.map_err(unexpected)?;
        Ok(Some(bincode::deserialize(&content).map_err(unexpected)?))
    }

    async fn delete(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<()> {
        let path = self.get_path(id, hmac);
        // I'm not sure this check should exist, the two situations it gets utilized is when we re-delete
        // an already deleted file and when we move a file from version 0 -> N. Maybe it would be more
        // efficient for the caller to look at the metadata and make a more informed decision about
        // whether this needs to be called or not. Perhaps an async version should be used if we do keep
        // the check.
        if path.exists() {
            remove_file(path).await.map_err(unexpected)?;
        }
        Ok(())
    }

    fn exists(&self, id: Uuid, hmac: DocumentHmac) -> bool {
        self.get_path(id, hmac).exists()
    }
}

impl DocumentService for OnDiskDocuments {
    fn get_path(&self, id: Uuid, hmac: DocumentHmac) -> PathBuf {
        let mut path = self.config.files.path.clone();
        // we may need to truncate this
        let hmac = base64::encode_config(hmac, base64::URL_SAFE);
        path.push(format!("{id}-{hmac}"));
        path
    }

    fn put_chunk(&self, id: Uuid, hmac: DocumentHmac, chunk: EncryptedDocument) -> DocResult<()> {
        let dir = self.v3_dir(id);
        if !fs::exists(chunk_path(&dir, &hmac))? {
            write_chunk(&dir, &hmac, &chunk)?;
        }
        Ok(())
    }

    fn get_chunk(&self, id: Uuid, hmac: DocumentHmac) -> DocResult<Option<EncryptedDocument>> {
        let dir = self.v3_dir(id);
        let exists = fs::exists(chunk_path(&dir, &hmac))?;
        Ok(exists.then(|| read_chunk(&dir, &hmac)).transpose()?)
    }

    fn push_entries(&self, id: Uuid, entries: Vec<DocEntry>) -> DocResult<()> {
        let mut log = DocLog::init(self.v3_dir(id), Default::default(), true)?;
        let tx = log.write_tx()?;
        let has_chunk = |hmac: &DocumentHmac| chunk_path(&log.dir, hmac).exists();
        check(&log.base, id, &entries, has_chunk).map_err(ClientError)?;
        if !totals_match(&log.base, &entries, |hmac| chunk_bytes(&log.dir, hmac))? {
            return Err(ClientError(DocLogError::WrongTotal));
        }
        log.push(entries.into_iter().map(LogOp::Base));
        tx.end_tx(&mut log)?;
        self.sizes.lock().unwrap().remove(&id);
        Ok(())
    }

    fn entries(&self, id: Uuid) -> DocResult<Vec<DocEntry>> {
        Ok(DocJournal::open(&self.v3_dir(id))?.pushed())
    }

    fn stored_bytes(&self, id: Uuid) -> u64 {
        let measure = || {
            let log = DocLog::init(self.v3_dir(id), Default::default(), false);
            log.and_then(|log| stored_bytes(&log.base))
                .unwrap_or_else(|err| {
                    warn!("could not measure v3 document {id}: {err:?}");
                    0
                })
        };
        *self.sizes.lock().unwrap().entry(id).or_insert_with(measure)
    }

    fn logs(&self) -> LbResult<Vec<Uuid>> {
        let dir = self.config.files.path.join("v3");
        if !fs::exists(&dir)? {
            return Ok(vec![]);
        }
        let files = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
        let id = |file: fs::DirEntry| file.file_name().to_str()?.parse().ok();
        Ok(files.into_iter().filter_map(id).collect())
    }

    fn delete_log(&self, id: Uuid) -> LbResult<()> {
        let dir = self.v3_dir(id);
        if fs::exists(&dir)? {
            fs::remove_dir_all(dir)?;
        }
        self.sizes.lock().unwrap().remove(&id);
        Ok(())
    }
}
