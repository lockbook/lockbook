use std::time::Duration;

use lb_rs::Uuid;
use lb_rs::io::server::{LiveConnection, Server};
use lb_rs::model::api::ServerMessage;
use lb_rs::model::file::ShareMode;
use lb_rs::model::file_metadata::FileType;
use test_utils::*;
use tokio::task::yield_now;
use tokio::time::{sleep, timeout};

async fn pushed_doc<S: Server>(lb: &lb_rs::Lb<S>, content: &[u8]) -> Uuid {
    let root = lb.root().await.unwrap();
    let name = format!("{}.md", random_name());
    let file = lb.create_file(&name, &root.id, FileType::Document).await;
    let id = file.unwrap().id;
    lb.sync().await.unwrap();
    lb.safe_write_diff(id, None, content, None).await.unwrap();
    lb.sync_doc_v3(id).await.unwrap();
    id
}

async fn push_more(lb: &Lb, id: Uuid, more: &[u8]) -> Vec<u8> {
    let (hmac, mut content) = lb.read_doc_v3(id).await.unwrap();
    content.extend_from_slice(more);
    lb.safe_write_diff(id, hmac, &content, None).await.unwrap();
    lb.sync_doc_v3(id).await.unwrap();
    content
}

async fn comes_to_read(lb: &Lb, id: Uuid, expected: &[u8]) -> bool {
    for _ in 0..500 {
        if lb.read_doc_v3(id).await.unwrap().1 == expected {
            return true;
        }
        sleep(Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn a_push_reaches_a_following_device() {
    let first = test_core_with_account().await;
    let id = pushed_doc(&first, b"one").await;
    let second = test_core_from(&first).await;

    second.start_live();
    yield_now().await;
    let content = push_more(&first, id, b" two").await;

    assert!(comes_to_read(&second, id, &content).await);
}

#[tokio::test]
async fn a_device_catches_up_when_it_starts_following() {
    let first = test_core_with_account().await;
    let id = pushed_doc(&first, b"one").await;
    let second = test_core_from(&first).await;
    second.pull_doc_v3(id).await.unwrap();
    let content = push_more(&first, id, b" two").await;

    second.start_live();

    assert!(comes_to_read(&second, id, &content).await);
}

#[tokio::test]
async fn a_push_reaches_an_account_the_document_is_shared_with() {
    let owner = test_core_with_account().await;
    let sharee = test_core_with_account().await;
    let id = pushed_doc(&owner, b"one").await;
    let name = &sharee.get_account().unwrap().username;
    owner.share_file(id, name, ShareMode::Read).await.unwrap();
    owner.sync().await.unwrap();
    sharee.sync().await.unwrap();

    sharee.start_live();
    yield_now().await;
    let content = push_more(&owner, id, b" two").await;

    assert!(comes_to_read(&sharee, id, &content).await);
}

#[tokio::test]
async fn the_network_client_reads_events() {
    if without_server() {
        return;
    }
    let lb = http::test_core_with_account().await;
    let mut socket = lb.client.live(lb.get_account().unwrap()).await.unwrap();
    assert_eq!(socket.recv().await, Some(ServerMessage::ActivitySnapshot(vec![])));

    let id = pushed_doc(&lb, b"one").await;

    let event = timeout(Duration::from_secs(5), socket.recv()).await;
    assert_eq!(event.unwrap(), Some(ServerMessage::DocChanged { doc: id, head: 1 }));
}

#[tokio::test]
async fn pending_heads_coalesce_and_take_priority_over_activity() {
    let lb = test_core_with_account().await;
    let id = pushed_doc(&lb, b"one").await;
    let mut socket = lb.client.live(lb.get_account().unwrap()).await.unwrap();
    assert_eq!(socket.recv().await, Some(ServerMessage::ActivitySnapshot(vec![])));
    socket
        .send(lb_rs::model::api::ClientMessage::SetActiveDocument(Some(id)))
        .await
        .unwrap();
    push_more(&lb, id, b" two").await;
    push_more(&lb, id, b" three").await;
    assert_eq!(socket.recv().await, Some(ServerMessage::DocChanged { doc: id, head: 3 }));
    assert!(matches!(socket.recv().await, Some(ServerMessage::Activity(d)) if d.doc == id));
}
