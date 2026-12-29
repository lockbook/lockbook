use std::time::Duration;

use futures::FutureExt;
use lb_rs::Uuid;
use lb_rs::io::docs::AsyncDocs;
use lb_rs::io::server::{LiveConnection, Server};
use lb_rs::model::api::{
    ChangeDocRequestV2, ClientMessage, DocumentActivity, LIVE_LEASE, LiveSignal, MAX_SIGNAL_BYTES,
    ServerMessage, UpsertRequestV2,
};
use lb_rs::model::file::ShareMode;
use lb_rs::model::file_like::FileLike;
use lb_rs::model::file_metadata::{FileDiff, FileType, Owner};
use lb_rs::model::meta::Meta;
use lb_rs::model::signed_meta::SignedMeta;
use lb_rs::model::symkey;
use test_utils::lockbook_server_lib::in_process::InMemoryServer;
use test_utils::*;
use tokio::time::{sleep, timeout};

pub(super) async fn create_v3_document<S: Server>(lb: &lb_rs::Lb<S>) -> Uuid {
    create_v3_named(lb, &format!("{}.md", random_name())).await
}

pub(super) async fn create_v3_named<S: Server>(lb: &lb_rs::Lb<S>, name: &str) -> Uuid {
    use lb_rs::model::secret_filename::SecretFileName;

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
        name: SecretFileName::from_str(name, &key, &parent_key).unwrap(),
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

fn as_v2(old: &SignedMeta) -> Meta {
    Meta::V2 {
        id: *old.id(),
        parent: *old.parent(),
        owner: old.owner(),
        file_type: old.file_type(),
        name: old.secret_name().clone(),
        folder_access_key: old.folder_access_key().clone(),
        user_access_keys: old.user_access_keys().clone(),
        is_deleted: false,
        doc_size: None,
        doc_hmac: None,
        attachment_of: None,
    }
}

async fn isolated_client() -> Lb {
    client_on(InMemoryServer::in_memory()).await
}

async fn client_on(server: InMemoryServer) -> Lb {
    let lb = Lb::in_memory(test_config(), server, AsyncDocs::in_memory())
        .await
        .unwrap();
    lb.create_account(&random_name(), &url(), false)
        .await
        .unwrap();
    lb
}

fn owner<S: Server>(lb: &lb_rs::Lb<S>) -> Owner {
    Owner(lb.get_account().unwrap().public_key())
}

async fn connect(lb: &Lb) -> impl LiveConnection + '_ {
    let mut socket = lb.client.live(lb.get_account().unwrap()).await.unwrap();
    assert_eq!(next(&mut socket).await, ServerMessage::ActivitySnapshot(vec![]));
    socket
}

async fn next(socket: &mut impl LiveConnection) -> ServerMessage {
    timeout(Duration::from_secs(5), socket.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn focus(socket: &mut impl LiveConnection, doc: Option<Uuid>) {
    socket
        .send(ClientMessage::SetActiveDocument(doc))
        .await
        .unwrap();
}

async fn publish(socket: &mut impl LiveConnection, doc: Uuid, encrypted: LiveSignal) {
    socket
        .send(ClientMessage::Cursor { doc, encrypted })
        .await
        .unwrap();
}

fn activity(doc: Uuid, accounts: Vec<Owner>) -> ServerMessage {
    ServerMessage::Activity(DocumentActivity { doc, accounts })
}

#[tokio::test]
async fn v1_and_v2_documents_do_not_publish_activity_cursors_or_changes() {
    let mut lb = isolated_client().await;
    let root = lb.root().await.unwrap().id;
    let v1 = lb
        .create_file("old.md", &root, FileType::Document)
        .await
        .unwrap()
        .id;
    let v2 = create_v3_document(&lb).await;
    lb.config.background_work = true;
    let mut sender = connect(&lb).await;
    let mut observer = connect(&lb).await;

    focus(&mut sender, Some(v2)).await;
    assert_eq!(next(&mut observer).await, activity(v2, vec![owner(&lb)]));
    let account = lb.get_account().unwrap();
    let old = lb
        .ro_tx()
        .await
        .db()
        .base_metadata
        .get(&v2)
        .unwrap()
        .clone();
    let new = as_v2(&old).sign_with(account).unwrap();
    let updates = vec![FileDiff::edit(old, new)];
    Server::upsert_file_metadata_v2(&lb.client, account, UpsertRequestV2 { updates })
        .await
        .unwrap();
    lb.sync().await.unwrap();
    assert_eq!(next(&mut observer).await, ServerMessage::Revoked { doc: v2 });
    assert_eq!(next(&mut sender).await, ServerMessage::Revoked { doc: v2 });

    for doc in [v1, v2] {
        assert!(!lb.is_v3(doc).await.unwrap());
        lb.write_document(doc, b"legacy").await.unwrap();
        assert_eq!(lb.read_document(doc).await.unwrap(), b"legacy");
        lb.set_active_document(Some(doc)).await.unwrap();
        lb.publish_cursor(doc, vec![1]);
        focus(&mut sender, Some(doc)).await;
        focus(&mut observer, Some(doc)).await;
        publish(&mut sender, doc, LiveSignal::new(vec![1], vec![0; 12])).await;
        lb.safe_write_diff(doc, None, b"old", None).await.unwrap();
        lb.sync_doc_v3(doc).await.unwrap();
        assert!(observer.recv().now_or_never().is_none());
        assert!(sender.recv().now_or_never().is_none());
        tokio::task::yield_now().await;
        assert!(!lb.presence().connected);
        let _ = connect(&lb).await;
    }

    let v3 = create_v3_document(&lb).await;
    lb.set_active_document(Some(v3)).await.unwrap();
    assert_eq!(next(&mut observer).await, activity(v3, vec![owner(&lb)]));
    lb.set_active_document(Some(v2)).await.unwrap();
    assert_eq!(next(&mut observer).await, activity(v3, vec![]));
    assert!(lb.presence().active_doc.is_none());
}

#[tokio::test]
async fn replacing_a_v3_document_with_legacy_content_clears_queued_updates() {
    use lb_rs::model::crypto::EncryptedDocument;

    let lb = isolated_client().await;
    let doc = create_v3_document(&lb).await;
    let account = lb.get_account().unwrap();
    let mut sender = connect(&lb).await;
    let mut observer = connect(&lb).await;
    focus(&mut sender, Some(doc)).await;
    focus(&mut observer, Some(doc)).await;
    publish(&mut sender, doc, LiveSignal::new(vec![1], vec![0; 12])).await;

    let old = lb
        .ro_tx()
        .await
        .db()
        .base_metadata
        .get(&doc)
        .unwrap()
        .clone();
    let mut new = as_v2(&old);
    new.set_hmac_and_size(Some([0; 32]), Some(0));
    let diff = FileDiff::edit(old, new.sign_with(account).unwrap());
    let new_content = EncryptedDocument::new(vec![], vec![]);
    Server::change_doc_v2(&lb.client, account, ChangeDocRequestV2 { diff, new_content })
        .await
        .unwrap();

    assert_eq!(next(&mut observer).await, ServerMessage::Revoked { doc });
    assert!(observer.recv().now_or_never().is_none());
}

#[tokio::test]
async fn activity_follows_access_including_readers_with_the_document_closed() {
    let alice = test_core_with_account().await;
    let bob = test_core_with_account().await;
    let bob_name = &bob.get_account().unwrap().username;
    let doc = create_v3_document(&alice).await;
    let mut a = connect(&alice).await;
    let mut b = connect(&bob).await;
    focus(&mut a, Some(doc)).await;
    focus(&mut b, Some(doc)).await;
    assert_eq!(next(&mut a).await, activity(doc, vec![owner(&alice)]));
    assert!(b.recv().now_or_never().is_none());

    alice
        .share_file(doc, bob_name, ShareMode::Read)
        .await
        .unwrap();
    alice.sync().await.unwrap();
    assert_eq!(next(&mut b).await, activity(doc, vec![owner(&alice)]));
    let mut tablet = bob.client.live(bob.get_account().unwrap()).await.unwrap();
    assert_eq!(
        next(&mut tablet).await,
        ServerMessage::ActivitySnapshot(vec![DocumentActivity {
            doc,
            accounts: vec![owner(&alice)]
        },])
    );
    let encrypted = symkey::encrypt(&symkey::generate_key(), &vec![1u8]).unwrap();
    publish(&mut a, doc, encrypted.clone()).await;
    assert!(b.recv().now_or_never().is_none());
    focus(&mut b, Some(doc)).await;
    assert!(matches!(next(&mut b).await, ServerMessage::Activity(d) if d.accounts.len() == 2));
    assert_eq!(
        next(&mut b).await,
        ServerMessage::Cursor { doc, owner: owner(&alice), encrypted: Some(encrypted.clone()) }
    );
    publish(&mut a, doc, encrypted.clone()).await;
    alice
        .safe_write_diff(doc, None, b"queued", None)
        .await
        .unwrap();
    alice.sync_doc_v3(doc).await.unwrap();
    alice.unshare_file(doc, bob_name).await.unwrap();
    alice.sync().await.unwrap();
    assert_eq!(next(&mut b).await, ServerMessage::Revoked { doc });
    assert_eq!(next(&mut tablet).await, ServerMessage::Revoked { doc });
    publish(&mut b, doc, encrypted.clone()).await;
    publish(&mut a, doc, encrypted).await;
    assert!(b.recv().now_or_never().is_none());
    assert!(tablet.recv().now_or_never().is_none());
    assert_eq!(next(&mut a).await, ServerMessage::DocChanged { doc, head: 1 });
    assert_eq!(next(&mut a).await, activity(doc, vec![owner(&alice)]));
    assert!(a.recv().now_or_never().is_none());
}

#[tokio::test]
async fn latest_cursor_wins_across_devices_and_only_its_publisher_clears_it() {
    let lb = test_core_with_account().await;
    let doc = create_v3_document(&lb).await;
    let mut laptop = connect(&lb).await;
    let mut phone = connect(&lb).await;
    let mut observer = connect(&lb).await;
    for socket in [&mut laptop, &mut phone, &mut observer] {
        focus(socket, Some(doc)).await;
    }
    let owner = owner(&lb);
    assert_eq!(next(&mut observer).await, activity(doc, vec![owner]));
    let cursor = |value| LiveSignal::new(vec![value], vec![0; 12]);
    publish(&mut laptop, doc, cursor(1)).await;
    publish(&mut phone, doc, cursor(2)).await;
    drop(laptop);
    assert_eq!(
        next(&mut observer).await,
        ServerMessage::Cursor { doc, owner, encrypted: Some(cursor(2)) }
    );
    focus(&mut phone, None).await;
    assert_eq!(next(&mut observer).await, ServerMessage::Cursor { doc, owner, encrypted: None });
    assert!(observer.recv().now_or_never().is_none());
}

#[tokio::test]
async fn an_unreadable_target_and_invalid_or_stale_cursors_are_ignored() {
    let lb = test_core_with_account().await;
    let doc = create_v3_document(&lb).await;
    let other = create_v3_document(&lb).await;
    let mut a = connect(&lb).await;
    let mut b = connect(&lb).await;
    focus(&mut a, Some(doc)).await;
    focus(&mut b, Some(doc)).await;
    next(&mut b).await;
    focus(&mut a, Some(lb.root().await.unwrap().id)).await;
    let valid = LiveSignal::new(vec![0; MAX_SIGNAL_BYTES], vec![0; 12]);
    let mut invalid = valid.clone();
    invalid.nonce.pop();
    let mut oversized = valid.clone();
    oversized.value.push(0);

    publish(&mut a, doc, invalid).await;
    publish(&mut a, doc, oversized).await;
    assert!(b.recv().now_or_never().is_none());
    publish(&mut a, doc, valid.clone()).await;
    assert_eq!(
        next(&mut b).await,
        ServerMessage::Cursor { doc, owner: owner(&lb), encrypted: Some(valid.clone()) }
    );

    focus(&mut a, Some(other)).await;
    publish(&mut a, doc, valid.clone()).await;
    publish(&mut a, other, valid).await;
    assert_eq!(next(&mut b).await, activity(other, vec![owner(&lb)]));
    assert_eq!(
        next(&mut b).await,
        ServerMessage::Cursor { doc, owner: owner(&lb), encrypted: None }
    );
    assert!(b.recv().now_or_never().is_none());
}

#[tokio::test]
async fn focus_only_waits_for_the_index_when_the_document_is_inactive() {
    let lb = isolated_client().await;
    let doc = create_v3_document(&lb).await;
    let mut first = connect(&lb).await;
    let mut second = connect(&lb).await;
    focus(&mut first, Some(doc)).await;
    assert_eq!(next(&mut first).await, activity(doc, vec![owner(&lb)]));

    let index = lb.client.index_db.lock().await;
    assert!(focus(&mut first, Some(doc)).now_or_never().is_some());
    assert!(focus(&mut second, Some(doc)).now_or_never().is_some());
    assert!(focus(&mut first, None).now_or_never().is_some());
    assert!(first.recv().now_or_never().is_none());
    assert!(focus(&mut second, None).now_or_never().is_some());
    assert_eq!(next(&mut first).await, activity(doc, vec![]));
    assert!(focus(&mut first, Some(doc)).now_or_never().is_none());
    drop(index);

    focus(&mut first, Some(doc)).await;
    assert_eq!(next(&mut first).await, activity(doc, vec![owner(&lb)]));
}

#[tokio::test]
async fn a_hundred_accounts_exchange_only_the_latest_cursors_while_the_index_is_locked() {
    let mut clients = vec![isolated_client().await];
    let doc = create_v3_document(&clients[0]).await;
    for _ in 1..100 {
        let client = client_on(clients[0].client.clone()).await;
        let name = &client.get_account().unwrap().username;
        clients[0]
            .share_file(doc, name, ShareMode::Read)
            .await
            .unwrap();
        clients.push(client);
    }
    clients[0].sync().await.unwrap();
    let mut sockets = Vec::new();
    for client in &clients {
        sockets.push(connect(client).await);
    }
    for socket in &mut sockets {
        focus(socket, Some(doc)).await;
    }
    for socket in &mut sockets {
        assert!(
            matches!(next(socket).await, ServerMessage::Activity(d) if d.doc == doc && d.accounts.len() == 100)
        );
    }

    let signal = |seq| LiveSignal::new(vec![seq; MAX_SIGNAL_BYTES], vec![0; 12]);
    let _index = clients[0].client.index_db.lock().await;
    timeout(Duration::from_secs(10), async {
        for seq in 1..=3 {
            for socket in &mut sockets {
                publish(socket, doc, signal(seq)).await;
            }
        }
        let latest = signal(3);
        for (client, socket) in clients.iter().zip(&mut sockets) {
            let mut expected: std::collections::HashSet<_> = clients.iter().map(owner).collect();
            expected.remove(&owner(client));
            while !expected.is_empty() {
                let ServerMessage::Cursor { doc: id, owner, encrypted } = next(socket).await else {
                    panic!("expected a cursor");
                };
                assert_eq!(id, doc);
                assert!(expected.remove(&owner));
                assert_eq!(encrypted.as_ref(), Some(&latest));
            }
            assert!(socket.recv().now_or_never().is_none());
        }
    })
    .await
    .expect("cursor delivery waited for the index");
}

async fn eventually(condition: impl Fn() -> bool) {
    timeout(Duration::from_secs(5), async {
        while !condition() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn live_clients<S: Server>(alice: lb_rs::Lb<S>, mut bob: lb_rs::Lb<S>) {
    bob.config.background_work = true;
    let doc = create_v3_document(&alice).await;
    let name = &bob.get_account().unwrap().username;
    alice.share_file(doc, name, ShareMode::Read).await.unwrap();
    alice.sync().await.unwrap();
    bob.sync().await.unwrap();
    let link = bob.create_link_at_path("/shared.md", doc).await.unwrap().id;
    bob.sync().await.unwrap();
    assert!(bob.is_v3(link).await.unwrap());

    alice.set_active_document(Some(doc)).await.unwrap();
    eventually(|| bob.presence().activity.get(&doc) == Some(&vec![owner(&alice)])).await;
    alice.publish_cursor(doc, b"position 4".to_vec());
    bob.set_active_document(Some(link)).await.unwrap();
    eventually(|| {
        bob.presence()
            .cursors
            .get(&owner(&alice))
            .map(Vec::as_slice)
            == Some(b"position 4")
    })
    .await;
    bob.publish_cursor(link, b"position 2".to_vec());
    eventually(|| {
        alice
            .presence()
            .cursors
            .get(&owner(&bob))
            .map(Vec::as_slice)
            == Some(b"position 2")
    })
    .await;

    alice.set_active_document(None).await.unwrap();
    eventually(|| {
        bob.presence().cursors.is_empty()
            && bob.presence().activity.get(&doc) == Some(&vec![owner(&bob)])
    })
    .await;
    alice.unshare_file(doc, name).await.unwrap();
    alice.sync().await.unwrap();
    eventually(|| {
        let view = bob.presence();
        view.connected && view.active_doc.is_none() && view.activity.is_empty()
    })
    .await;
}

#[tokio::test]
async fn encrypted_cursors_and_activity_use_one_connection() {
    live_clients(test_core_with_account().await, test_core_with_account().await).await;
}

#[tokio::test]
async fn network_clients_exchange_encrypted_cursors_and_activity() {
    if without_server() {
        return;
    }
    live_clients(http::test_core_with_account().await, http::test_core_with_account().await).await;
}

#[tokio::test]
async fn a_lost_lease_clears_activity_even_on_an_open_connection() {
    let lb = isolated_client().await;
    let doc = create_v3_document(&lb).await;
    let mut socket = connect(&lb).await;
    let mut observer = connect(&lb).await;
    tokio::time::pause();
    focus(&mut socket, Some(doc)).await;
    assert_eq!(next(&mut observer).await, activity(doc, vec![owner(&lb)]));
    tokio::time::advance(LIVE_LEASE / 2).await;
    focus(&mut socket, Some(doc)).await;
    tokio::time::advance(LIVE_LEASE / 2).await;
    assert_eq!(next(&mut socket).await, activity(doc, vec![owner(&lb)]));
    assert!(observer.recv().now_or_never().is_none());
    tokio::time::advance(LIVE_LEASE / 2).await;
    assert_eq!(next(&mut socket).await, activity(doc, vec![]));
    assert_eq!(next(&mut observer).await, activity(doc, vec![]));
    focus(&mut socket, Some(doc)).await;
    assert_eq!(next(&mut observer).await, activity(doc, vec![owner(&lb)]));
    drop(socket);
    assert_eq!(next(&mut observer).await, activity(doc, vec![]));
}

#[tokio::test]
async fn idling_clears_presence_and_input_restores_only_the_foreground_document() {
    let lb = isolated_client().await;
    let doc = create_v3_document(&lb).await;
    let mut observer = connect(&lb).await;
    lb.set_active_document(Some(doc)).await.unwrap();
    assert_eq!(next(&mut observer).await, activity(doc, vec![owner(&lb)]));
    tokio::time::pause();
    for _ in 0..3 {
        tokio::time::advance(Duration::from_secs(25)).await;
        lb.app_foregrounded();
        tokio::task::yield_now().await;
        assert!(observer.recv().now_or_never().is_none());
    }
    tokio::time::advance(Duration::from_secs(61)).await;
    assert_eq!(next(&mut observer).await, activity(doc, vec![]));
    assert!(lb.presence().active_doc.is_none());
    lb.app_foregrounded();
    assert_eq!(next(&mut observer).await, activity(doc, vec![owner(&lb)]));
    lb.set_active_document(None).await.unwrap();
    assert_eq!(next(&mut observer).await, activity(doc, vec![]));
    lb.app_foregrounded();
    tokio::task::yield_now().await;
    assert!(observer.recv().now_or_never().is_none());
}

#[tokio::test]
async fn moving_a_document_out_of_a_shared_folder_revokes_its_readers() {
    let alice = test_core_with_account().await;
    let bob = test_core_with_account().await;
    let doc = create_v3_document(&alice).await;
    let root = alice.root().await.unwrap().id;
    let folder = alice
        .create_file("team", &root, FileType::Folder)
        .await
        .unwrap()
        .id;
    alice.move_file(&doc, &folder).await.unwrap();
    alice
        .share_file(folder, &bob.get_account().unwrap().username, ShareMode::Read)
        .await
        .unwrap();
    alice.sync().await.unwrap();
    let mut a = connect(&alice).await;
    let mut b = connect(&bob).await;
    focus(&mut b, Some(doc)).await;
    assert_eq!(next(&mut a).await, activity(doc, vec![owner(&bob)]));
    alice.move_file(&doc, &root).await.unwrap();
    alice.sync().await.unwrap();
    assert_eq!(next(&mut b).await, ServerMessage::Revoked { doc });
    assert_eq!(next(&mut a).await, activity(doc, vec![]));
    focus(&mut b, Some(doc)).await;
    assert!(a.recv().now_or_never().is_none());
}

#[tokio::test]
async fn the_upgrade_checks_the_signed_time_version_and_account() {
    use lb_rs::model::account::Account;
    use lb_rs::model::clock::{Timestamp, get_time};
    if without_server() {
        return;
    }

    let lb = http::test_core_with_account().await;
    let account = lb.get_account().unwrap();
    let mut client = lb.client.clone();
    client.get_time = || Timestamp(get_time().0 - 86_400_000);
    assert!(client.live(account).await.is_err());
    client.get_time = || Timestamp(get_time().0 + 86_400_000);
    assert!(client.live(account).await.is_err());
    client.get_time = get_time;
    client.get_code_version = || "invalid";
    assert!(client.live(account).await.is_err());
    let unknown = Account::new(random_name(), account.api_url.clone());
    assert!(lb.client.live(&unknown).await.is_err());
    assert!(lb.client.live(account).await.is_ok());
}

#[tokio::test]
async fn the_upgrade_rejects_invalid_signatures_and_a_different_signed_route() {
    use lb_rs::model::api::{LiveRequest, Request, RequestWrapper};
    use lb_rs::model::{clock, pubkey};
    use tokio_tungstenite::tungstenite::{Error, client::IntoClientRequest};
    if without_server() {
        return;
    }

    let lb = http::test_core_with_account().await;
    let account = lb.get_account().unwrap();
    for route in [LiveRequest::ROUTE, "/wrong-route"] {
        let mut signed_request = pubkey::sign(
            &account.private_key,
            &account.public_key(),
            LiveRequest { route: route.into() },
            clock::get_time,
        )
        .unwrap();
        if route == LiveRequest::ROUTE {
            signed_request.signature[0] ^= 1;
        }
        let client_version = lb_rs::get_code_version();
        let bytes = bincode::serialize(&RequestWrapper {
            signed_request,
            client_version: client_version.to_owned(),
        })
        .unwrap();
        let auth = format!("Lockbook {}", base64::encode(bytes));
        let url = format!("{}{}", account.api_url.replacen("http", "ws", 1), LiveRequest::ROUTE);
        let mut request = url.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("Authorization", auth.parse().unwrap());
        request
            .headers_mut()
            .insert("Accept-Version", client_version.parse().unwrap());
        let result = tokio_tungstenite::connect_async(request).await;
        assert!(matches!(result, Err(Error::Http(response)) if response.status() == 401));
    }
}

#[tokio::test]
async fn live_requires_the_same_v3_eligibility_as_the_document_log() {
    let mut lb = isolated_client().await;
    lb.client.config.features.v3_admins_only = true;
    assert!(lb.client.live(lb.get_account().unwrap()).await.is_err());
    let name = lb.get_account().unwrap().username.clone();
    lb.client.config.admin.admins.insert(name);
    assert!(lb.client.live(lb.get_account().unwrap()).await.is_ok());
}

#[tokio::test]
async fn reconnect_restores_focus_and_cursor_and_pulls_missed_changes() {
    let lb = isolated_client().await;
    let doc = create_v3_document(&lb).await;
    lb.safe_write_diff(doc, None, b"one", None).await.unwrap();
    lb.sync_doc_v3(doc).await.unwrap();
    let other = Lb::in_memory(test_config(), lb.client.clone(), AsyncDocs::in_memory())
        .await
        .unwrap();
    other
        .import_account(&lb.export_account_private_key().unwrap(), Some(&url()))
        .await
        .unwrap();
    other.sync().await.unwrap();
    let (hmac, _) = other.read_doc_v3(doc).await.unwrap();

    lb.set_active_document(Some(doc)).await.unwrap();
    eventually(|| lb.presence().activity.contains_key(&doc)).await;
    *lb.client.live.lock().unwrap() = Default::default();
    lb.publish_cursor(doc, b"cursor".to_vec());
    eventually(|| !lb.presence().connected).await;
    other
        .safe_write_diff(doc, hmac, b"two", None)
        .await
        .unwrap();
    other.sync_doc_v3(doc).await.unwrap();
    let mut observer = connect(&other).await;
    focus(&mut observer, Some(doc)).await;
    assert_eq!(next(&mut observer).await, activity(doc, vec![owner(&other)]));
    let ServerMessage::Cursor { owner: who, encrypted: Some(cursor), .. } =
        next(&mut observer).await
    else {
        panic!("missing restored cursor");
    };
    assert_eq!(who, owner(&lb));
    let key = lb.keychain.get_aes_key(&doc).unwrap().unwrap();
    assert_eq!(symkey::decrypt(&key, &cursor).unwrap(), b"cursor");
    eventually(|| {
        let view = lb.presence();
        view.connected && view.active_doc == Some(doc) && view.activity.contains_key(&doc)
    })
    .await;
    timeout(Duration::from_secs(5), async {
        while lb.read_doc_v3(doc).await.unwrap().1 != b"two" {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
