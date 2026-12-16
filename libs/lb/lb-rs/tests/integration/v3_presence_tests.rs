use std::sync::Arc;
use std::time::Duration;

use lb_rs::Uuid;
use lb_rs::io::server::Server;
use lb_rs::model::file::ShareMode;
use lb_rs::model::file_metadata::FileType;
use lb_rs::service::presence::{Presence, Room};
use test_utils::*;
use tokio::time::sleep;

async fn open<S: Server>(lb: &lb_rs::Lb<S>, id: Uuid) -> Presence {
    lb.open_presence(id, Arc::new(|| {})).await.unwrap()
}

async fn comes_to(presence: &Presence, done: impl Fn(&Room) -> bool) -> bool {
    for _ in 0..500 {
        if done(&presence.room()) {
            return true;
        }
        sleep(Duration::from_millis(10)).await;
    }
    false
}

fn names(room: &Room) -> Vec<&str> {
    room.peers.iter().map(|peer| peer.name.as_str()).collect()
}

fn signalled(signal: &'static [u8]) -> impl Fn(&Room) -> bool {
    move |room| room.peers.first().and_then(|peer| peer.signal.as_deref()) == Some(signal)
}

async fn new_doc<S: Server>(lb: &lb_rs::Lb<S>) -> Uuid {
    let root = lb.root().await.unwrap();
    let name = format!("{}.md", random_name());
    let id = lb
        .create_file(&name, &root.id, FileType::Document)
        .await
        .unwrap()
        .id;
    lb.sync().await.unwrap();
    id
}

#[tokio::test]
async fn only_consenting_devices_are_shown() {
    let dev = test_core().await;
    dev.create_account("parth", &url(), false).await.unwrap();
    let other = test_core_with_account().await;
    let id = new_doc(&dev).await;
    let other_name = other.get_account().unwrap().username.clone();
    dev.share_file(id, &other_name, ShareMode::Write)
        .await
        .unwrap();
    dev.sync().await.unwrap();
    other.sync().await.unwrap();

    let ours = open(&dev, id).await;
    let theirs = open(&other, id).await;
    assert!(comes_to(&theirs, |room| names(room) == ["parth"]).await);
    ours.signal(b"caret at 4".to_vec());
    assert!(comes_to(&theirs, signalled(b"caret at 4")).await);

    theirs.signal(b"hidden".to_vec());
    sleep(Duration::from_millis(200)).await;
    assert!(ours.room().connected);
    assert!(ours.room().peers.is_empty());

    drop(ours);
    assert!(comes_to(&theirs, |room| room.peers.is_empty()).await);
}

#[tokio::test]
async fn the_network_client_hides_devices_without_consent() {
    if without_server() {
        return;
    }
    let lb = http::test_core_with_account().await;
    let id = new_doc(&lb).await;
    let first = open(&lb, id).await;
    let second = open(&lb, id).await;

    assert!(comes_to(&first, |room| room.connected).await);
    assert!(comes_to(&second, |room| room.connected).await);
    second.signal(b"caret".to_vec());
    sleep(Duration::from_millis(200)).await;
    assert!(first.room().peers.is_empty());
}
