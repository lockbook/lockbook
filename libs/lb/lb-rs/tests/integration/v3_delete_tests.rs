use std::path::{Path, PathBuf};

use super::v3_presence_tests::create_v3_document;
use lb_rs::Uuid;
use lb_rs::model::file::ShareMode;
use test_utils::lockbook_server_lib::document_service::{DocumentService, OnDiskDocuments};
use test_utils::lockbook_server_lib::in_process::InMemoryServer;
use test_utils::*;

fn held(lb: &Lb, id: Uuid) -> bool {
    Path::new(&lb.config.writeable_path)
        .join("documents_v3")
        .join(id.to_string())
        .exists()
}

fn on_server(lb: &Lb, id: Uuid) -> bool {
    let logs = lb.client.document_service.logs().unwrap();
    logs.contains(&id)
}

async fn sweep(lb: &Lb) {
    lb.client.delete_logs_of_deleted_docs().await.unwrap();
}

async fn written(lb: &Lb) -> Uuid {
    let id = create_v3_document(lb).await;
    lb.write_snapshot_v3(id, b"some words".to_vec())
        .await
        .unwrap();
    lb.sync().await.unwrap();
    id
}

#[tokio::test]
async fn a_deleted_document_leaves_the_server_and_every_device() {
    let first = test_core_with_account().await;
    let second = test_core_from(&first).await;
    let (id, kept) = (written(&first).await, written(&first).await);
    second.sync().await.unwrap();
    assert!(held(&first, id) && held(&second, id));

    first.delete(&id).await.unwrap();
    assert!(held(&first, id));
    first.sync().await.unwrap();
    second.sync().await.unwrap();
    assert!(!held(&first, id) && !held(&second, id));
    assert!(held(&first, kept) && held(&second, kept));

    assert!(on_server(&first, id));
    sweep(&first).await;
    assert!(!on_server(&first, id) && on_server(&first, kept));
}

#[tokio::test]
async fn deleting_a_folder_discards_the_documents_in_it() {
    let lb = test_core_with_account().await;
    let id = written(&lb).await;
    let folder = lb.create_at_path("folder/").await.unwrap().id;
    lb.move_file(&id, &folder).await.unwrap();
    lb.sync().await.unwrap();

    lb.delete(&folder).await.unwrap();
    lb.sync().await.unwrap();
    sweep(&lb).await;
    assert!(!held(&lb, id) && !on_server(&lb, id));
}

#[tokio::test]
async fn a_document_moved_out_before_its_folder_is_deleted_is_kept() {
    let first = test_core_with_account().await;
    let second = test_core_from(&first).await;
    let id = written(&first).await;
    let root = first.root().await.unwrap().id;
    let folder = first.create_at_path("folder/").await.unwrap().id;
    first.move_file(&id, &folder).await.unwrap();
    first.sync().await.unwrap();
    second.sync().await.unwrap();

    second.move_file(&id, &root).await.unwrap();
    second.sync().await.unwrap();
    first.delete(&folder).await.unwrap();
    assert!(first.get_file_by_id(id).await.is_err());
    first.sync().await.unwrap();
    sweep(&first).await;

    assert!(held(&first, id) && on_server(&first, id));
    assert_eq!(first.read_doc_v3(id).await.unwrap().1, b"some words");
}

#[tokio::test]
async fn an_edit_to_a_deleted_document_is_discarded() {
    let first = test_core_with_account().await;
    let second = test_core_from(&first).await;
    let id = written(&first).await;
    second.sync().await.unwrap();
    second
        .write_snapshot_v3(id, b"never pushed".to_vec())
        .await
        .unwrap();

    first.delete(&id).await.unwrap();
    first.sync().await.unwrap();
    sweep(&first).await;
    assert!(second.push_doc_v3(id).await.is_err());
    second.sync().await.unwrap();
    assert!(!held(&second, id) && !on_server(&second, id));
}

#[tokio::test]
async fn losing_access_discards_only_that_devices_copy() {
    let owner = test_core_with_account().await;
    let sharee = test_core_with_account().await;
    let id = written(&owner).await;
    let name = sharee.get_account().unwrap().username.clone();
    owner.share_file(id, &name, ShareMode::Read).await.unwrap();
    owner.sync().await.unwrap();
    sharee.sync().await.unwrap();
    sharee.pull_doc_v3(id).await.unwrap();
    assert!(held(&sharee, id));

    owner.unshare_file(id, &name).await.unwrap();
    owner.sync().await.unwrap();
    sharee.sync().await.unwrap();
    sweep(&owner).await;
    assert!(!held(&sharee, id));
    assert!(held(&owner, id) && on_server(&owner, id));
}

#[tokio::test]
async fn deleting_an_account_discards_its_documents() {
    let lb = test_core_with_account().await;
    let (live, deleted) = (written(&lb).await, written(&lb).await);
    lb.delete(&deleted).await.unwrap();
    lb.sync().await.unwrap();
    let client = lb.client.clone();
    lb.delete_account().await.unwrap();
    let logs = client.document_service.logs().unwrap();
    assert!(!logs.contains(&live) && !logs.contains(&deleted));
}

#[test]
fn a_log_on_disk_is_removed_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = InMemoryServer::in_memory().config;
    config.files.path = PathBuf::from(dir.path());
    let documents = OnDiskDocuments::from(&config);
    assert!(documents.logs().unwrap().is_empty());

    let (gone, kept) = (Uuid::new_v4(), Uuid::new_v4());
    documents.push_entries(gone, vec![]).unwrap();
    documents.push_entries(kept, vec![]).unwrap();
    documents.delete_log(gone).unwrap();
    documents.delete_log(gone).unwrap();
    assert_eq!(documents.logs().unwrap(), [kept]);
}
