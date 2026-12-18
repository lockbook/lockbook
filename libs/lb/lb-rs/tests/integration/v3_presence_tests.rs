use std::sync::Arc;
use std::time::Duration;

use futures::{FutureExt, StreamExt};
use lb_rs::Uuid;
use lb_rs::io::network::ApiError;
use lb_rs::io::server::Server;
use lb_rs::model::api::{
    DocLiveRequest, DocLogError, DocSignalRequest, LiveMessage, UpsertRequestV2,
};
use lb_rs::model::file::ShareMode;
use lb_rs::model::file_metadata::{FileDiff, FileType, Owner};
use lb_rs::model::meta::Meta;
use lb_rs::model::secret_filename::SecretFileName;
use lb_rs::model::symkey;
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
    let account = lb.get_account().unwrap();
    let parent = lb.root().await.unwrap().id;
    let parent_key = lb.keychain.get_aes_key(&parent).unwrap().unwrap();
    let key = symkey::generate_key();
    let id = Uuid::new_v4();
    let doc = Meta::V3 {
        id,
        parent,
        owner: Owner(account.public_key()),
        file_type: FileType::Document,
        name: SecretFileName::from_str("live.md", &key, &parent_key).unwrap(),
        folder_access_key: symkey::encrypt(&parent_key, &key).unwrap(),
        user_access_keys: vec![],
        is_deleted: false,
        attachment_of: None,
        color: None,
    };
    let updates = vec![FileDiff::new(doc.sign_with(account).unwrap())];
    lb.client
        .upsert_file_metadata_v2(account, UpsertRequestV2 { updates })
        .await
        .unwrap();
    lb.sync().await.unwrap();
    assert!(lb.is_v3(id).await.unwrap());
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
    assert!(comes_to(&theirs, |room| room.connected && room.peers.is_empty()).await);

    dev.unshare_file(id, &other_name).await.unwrap();
    dev.sync().await.unwrap();
    assert!(comes_to(&theirs, |room| !room.connected).await);
}

#[tokio::test]
async fn hidden_watchers_join_and_leave_silently() {
    let lb = test_core_with_account().await;
    let id = new_doc(&lb).await;
    let account = lb.get_account().unwrap();
    let join = |consent| {
        let request = DocLiveRequest { id, device: Uuid::new_v4(), consent };
        Server::doc_live(&lb.client, account, request)
    };
    let mut visible = join(true).await.unwrap().boxed();
    visible.next().await.unwrap();
    let mut hidden = join(false).await.unwrap().boxed();
    assert!(matches!(hidden.next().await, Some(LiveMessage::Peers(p)) if p.len() == 1));
    drop(hidden);
    assert!(visible.next().now_or_never().is_none());
}

#[tokio::test]
async fn invalid_nonce_is_rejected() {
    let lb = test_core_with_account().await;
    let id = new_doc(&lb).await;
    let key = symkey::generate_key();
    let mut signal = symkey::encrypt(&key, &vec![1u8]).unwrap();
    signal.nonce.pop();
    assert!(symkey::decrypt(&key, &signal).is_err());
    let request = DocSignalRequest { id, device: Uuid::new_v4(), signal };
    let result = Server::doc_signal(&lb.client, lb.get_account().unwrap(), request).await;
    assert!(matches!(result, Err(ApiError::Endpoint(DocLogError::InvalidSignal))));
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
