//! Where the `.thread` lines live. A line is only ever added, and a sync
//! landing between the read and the write is merged with.
//!
//! Also holds local device-only file helpers (never synced to the vault) for
//! private credentials such as ChatGPT OAuth tokens.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::thread::{Buffer, Line};
use tokio::runtime::Runtime;
use tokio::sync::Notify;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `bytes` to `path` with owner-only (`0600`) permissions on
/// Unix. Creates parent directories if missing and renames a sibling temporary
/// file into place so readers never observe a partial write.
pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
    }
    let tmp = sibling_tmp_path(path);
    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write {}: {err}", path.display()));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename {} -> {}: {err}", tmp.display(), path.display()));
    }
    Ok(())
}

fn sibling_tmp_path(path: &Path) -> PathBuf {
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    path.with_file_name(format!(".{name}.tmp.{pid}.{seq}"))
}

pub trait Store {
    fn load(&self) -> Result<Buffer, String>;
    fn append(&self, line: &Line) -> Result<(), String>;
}

pub struct LbStore {
    lb: Lb,
    id: Uuid,
    wrote: Arc<Notify>,
}

impl LbStore {
    pub fn new(lb: Lb, id: Uuid, rt: &Runtime) -> Self {
        let wrote = Arc::new(Notify::new());
        let (written, core) = (wrote.clone(), lb.async_lb().clone());
        rt.spawn(async move {
            loop {
                written.notified().await;
                let _ = core.sync().await;
            }
        });
        Self { lb, id, wrote }
    }
}

impl Store for LbStore {
    fn load(&self) -> Result<Buffer, String> {
        let bytes = self.lb.read_document(self.id).map_err(|e| e.to_string())?;
        Ok(Buffer::new(&bytes))
    }

    fn append(&self, line: &Line) -> Result<(), String> {
        let base = self.lb.read_document(self.id).map_err(|e| e.to_string())?;
        let mut buffer = Buffer::new(&base);
        buffer.push(line.clone());
        self.lb
            .write_from_base(self.id, &base, buffer.serialize(), None)
            .map_err(|e| e.to_string())?;
        self.wrote.notify_one();
        Ok(())
    }
}
