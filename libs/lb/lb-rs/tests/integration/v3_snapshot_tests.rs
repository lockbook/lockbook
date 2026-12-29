use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use db_rs::config::Config as DbConfig;
use lb_rs::Uuid;
use lb_rs::io::docs::AsyncDocs;
use lb_rs::io::documents::doc_journal::DocJournal;
use lb_rs::io::documents::doc_log::DocLog;
use lb_rs::io::server::Server;
use lb_rs::model::api::PushDocRequest;
use lb_rs::model::errors::LbErrKind;
use test_utils::gate::{Gate, GatedServer, Point};
use test_utils::lockbook_server_lib::ServerState;
use test_utils::lockbook_server_lib::document_service::OnDiskDocuments;
use test_utils::lockbook_server_lib::in_process::InMemoryServer;
use test_utils::*;

use super::v3_presence_tests::{create_v3_document, create_v3_named};

const CHUNK: usize = 256 * 1024;

#[derive(Clone, Default)]
struct Uploads(Arc<AtomicUsize>);

#[async_trait]
impl Gate for Uploads {
    async fn pass(&self, point: Point) {
        if matches!(point, Point::Sent { endpoint: "put_doc_chunk" }) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn disk_server(files: &Path) -> impl Server + use<> {
    let mut config = InMemoryServer::in_memory().config;
    config.files.path = files.into();
    ServerState::with_documents(OnDiskDocuments::from(&config))
}

async fn device<S: Server>(server: &S) -> lb_rs::Lb<S> {
    lb_rs::Lb::in_memory(test_config(), server.clone(), AsyncDocs::in_memory())
        .await
        .unwrap()
}

async fn first_device<S: Server>(server: &S) -> lb_rs::Lb<S> {
    let lb = device(server).await;
    lb.create_account(&random_name(), &url(), false)
        .await
        .unwrap();
    lb
}

async fn another_device<S: Server>(lb: &lb_rs::Lb<S>) -> lb_rs::Lb<S> {
    let other = device(&lb.client).await;
    let key = lb.export_account_private_key().unwrap();
    other.import_account(&key, Some(&url())).await.unwrap();
    other.sync().await.unwrap();
    other
}

async fn append<S: Server>(lb: &lb_rs::Lb<S>, id: Uuid, line: &str) {
    let (hmac, mut content) = lb.read_doc_v3(id).await.unwrap();
    content.extend_from_slice(line.as_bytes());
    lb.safe_write(id, hmac, &content, None).await.unwrap();
}

async fn append_lines<S: Server>(lb: &lb_rs::Lb<S>, id: Uuid, lines: std::ops::Range<usize>) {
    for line in lines {
        append(lb, id, &format!("line {line}\n")).await;
    }
}

async fn content<S: Server>(lb: &lb_rs::Lb<S>, id: Uuid) -> String {
    String::from_utf8(lb.read_document(id).await.unwrap()).unwrap()
}

fn lines(range: std::ops::Range<usize>) -> String {
    range.map(|line| format!("line {line}\n")).collect()
}

fn doc_dir<S: Server>(lb: &lb_rs::Lb<S>, id: Uuid) -> PathBuf {
    let docs = Path::new(&lb.config.writeable_path).join("documents_v3");
    docs.join(id.to_string())
}

fn log(dir: &Path) -> DocLog {
    DocLog::init(dir.into(), DbConfig::default(), false).unwrap()
}

fn history(dir: &Path) -> Vec<u64> {
    let entries = DocJournal::open(dir).unwrap().pushed();
    entries.iter().map(|entry| entry.seq).collect()
}

#[tokio::test]
async fn long_logs_are_snapshotted_and_compacted_without_losing_history() {
    let files = tempfile::tempdir().unwrap();
    let first = first_device(&disk_server(files.path())).await;
    let id = create_v3_document(&first).await;
    let stored = files.path().join("v3").join(id.to_string());

    for batch in 0..6 {
        append_lines(&first, id, batch * 100..(batch + 1) * 100).await;
        first.sync_doc_v3(id).await.unwrap();
    }

    for dir in [&stored, &doc_dir(&first, id)] {
        let current = log(dir).base;
        assert!(current[0].is_snapshot());
        assert!(current[0].seq > 256);
        assert_eq!(current.last().unwrap().seq, 600);
        assert_eq!(history(dir), (1..=600).collect::<Vec<_>>());
    }

    let second = another_device(&first).await;
    assert_eq!(content(&second, id).await, lines(0..600));
    assert_eq!(history(&doc_dir(&second, id))[0], log(&stored).base[0].seq);

    append(&second, id, "line 600\n").await;
    second.sync_doc_v3(id).await.unwrap();
    first.pull_doc_v3(id).await.unwrap();
    assert_eq!(content(&first, id).await, lines(0..601));
}

#[tokio::test]
async fn a_new_device_gets_a_threads_whole_history() {
    let files = tempfile::tempdir().unwrap();
    let first = first_device(&disk_server(files.path())).await;
    let id = create_v3_named(&first, &format!("{}.thread", random_name())).await;
    append_lines(&first, id, 0..300).await;
    first.sync_doc_v3(id).await.unwrap();

    let second = another_device(&first).await;

    assert_eq!(history(&doc_dir(&second, id)), (1..=300).collect::<Vec<_>>());
    assert_eq!(content(&second, id).await, lines(0..300));
}

#[tokio::test]
async fn an_unpushed_edit_merges_once_when_snapshots_were_missed() {
    for landed in [false, true] {
        let files = tempfile::tempdir().unwrap();
        let first = first_device(&disk_server(files.path())).await;
        let id = create_v3_document(&first).await;
        append_lines(&first, id, 0..1).await;
        first.sync_doc_v3(id).await.unwrap();
        let second = another_device(&first).await;

        append(&second, id, "from second\n").await;
        if landed {
            let entries = log(&doc_dir(&second, id)).local;
            let request = PushDocRequest { id, entries };
            let account = second.get_account().unwrap();
            let pushed = second.client.push_doc_entry(account, request).await;
            assert!(pushed.is_ok());
        }
        first.pull_doc_v3(id).await.unwrap();
        append_lines(&first, id, 1..300).await;
        first.sync_doc_v3(id).await.unwrap();

        second.sync_doc_v3(id).await.unwrap();
        first.pull_doc_v3(id).await.unwrap();

        let merged = content(&second, id).await;
        assert_eq!(merged.matches("from second\n").count(), 1);
        assert_eq!(merged.replace("from second\n", ""), lines(0..300));
        assert_eq!(content(&first, id).await, merged);
    }
}

#[tokio::test]
async fn a_push_uploads_only_the_chunks_the_server_lacks() {
    let uploads = Uploads::default();
    let server = GatedServer::new(InMemoryServer::in_memory(), uploads.clone());
    let lb = first_device(&server).await;
    let id = create_v3_document(&lb).await;
    let mut bytes: Vec<u8> = (0..CHUNK * 3).map(|_| rand::random()).collect();

    lb.write_snapshot_v3(id, bytes.clone()).await.unwrap();
    lb.sync_doc_v3(id).await.unwrap();
    assert_eq!(uploads.0.swap(0, Ordering::SeqCst), 3);

    bytes.extend_from_slice(b"more");
    lb.write_snapshot_v3(id, bytes.clone()).await.unwrap();
    lb.sync_doc_v3(id).await.unwrap();
    assert_eq!(uploads.0.load(Ordering::SeqCst), 1);
    assert_eq!(another_device(&lb).await.read_document(id).await.unwrap(), bytes);
}

#[tokio::test]
async fn a_large_rewrite_is_a_snapshot() {
    let lb = first_device(&InMemoryServer::in_memory()).await;
    let id = create_v3_document(&lb).await;
    for _ in 0..2 {
        let bytes: Vec<u8> = (0..CHUNK * 4).map(|_| rand::random()).collect();
        lb.write_document(id, &bytes).await.unwrap();
        assert!(log(&doc_dir(&lb, id)).local.last().unwrap().is_snapshot());
        assert_eq!(lb.read_document(id).await.unwrap(), bytes);
    }
}

#[tokio::test]
async fn opening_a_document_this_device_lacks_fetches_it() {
    let first = first_device(&InMemoryServer::in_memory()).await;
    let id = create_v3_document(&first).await;
    append_lines(&first, id, 0..2).await;
    first.sync_doc_v3(id).await.unwrap();
    let mut second = another_device(&first).await;
    fs::remove_dir_all(doc_dir(&second, id)).unwrap();

    second.client.config.features.v3_admins_only = true;
    let refused = second.read_document(id).await.unwrap_err().kind;
    assert_eq!(refused, LbErrKind::InsufficientPermission);

    second.client.config.features.v3_admins_only = false;
    assert_eq!(content(&second, id).await, lines(0..2));
}
