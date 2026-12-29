use lb_rs::Lb;
use lb_rs::service::events::{Actor, Event};
use test_utils::http::{test_core, test_core_with_account};
use test_utils::{random_name, url};

#[tokio::test]
async fn catch_up_emits_an_ipc_event_for_document_changes() {
    if test_utils::without_server() {
        return;
    }
    let writer = test_core_with_account().await;
    let id = writer.create_at_path("doc.md").await.unwrap().id;
    let reader = Lb::init(writer.config.clone()).await.unwrap();
    let mut events = reader.subscribe();

    writer.write_document(id, b"new").await.unwrap();
    reader.begin_tx().await.end();

    let mut catch_ups = 0;
    while let Ok(event) = events.try_recv() {
        catch_ups += matches!(event, Event::IpcChangesApplied(_)) as usize;
    }
    assert_eq!(catch_ups, 1);
    assert_eq!(reader.read_document(id).await.unwrap(), b"new");

    reader.begin_tx().await.end();
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(
            event,
            Event::IpcChangesApplied(_) | Event::MetadataChanged(..) | Event::PendingSharesChanged
        ));
    }
}

#[tokio::test]
async fn catch_up_populates_the_account_keychain_before_returning() {
    if test_utils::without_server() {
        return;
    }
    let reader = test_core().await;
    let writer = Lb::init(reader.config.clone()).await.unwrap();
    let mut events = reader.subscribe();
    let account = writer
        .create_account(&random_name(), &url(), false)
        .await
        .unwrap();

    let tx = reader.begin_tx().await;
    assert_eq!(reader.get_account().unwrap(), &account);
    assert_eq!(reader.keychain.get_pk().unwrap(), account.public_key());
    tx.end();
    assert!(matches!(events.try_recv().unwrap(), Event::UserSignedIn));
}

#[tokio::test]
async fn reading_in_another_instance_does_not_trigger_reload_notifications() {
    if test_utils::without_server() {
        return;
    }
    let writer = test_core_with_account().await;
    let id = writer.create_at_path("doc.md").await.unwrap().id;
    writer.write_document(id, b"content").await.unwrap();
    let reader = Lb::init(writer.config.clone()).await.unwrap();
    let mut events = reader.subscribe();

    writer.read_document(id).await.unwrap();
    reader.begin_tx().await.end();

    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, Event::IpcChangesApplied(_)));
    }
}

#[tokio::test]
async fn local_writes_keep_their_existing_notifications() {
    if test_utils::without_server() {
        return;
    }
    let core = test_core_with_account().await;
    let mut events = core.subscribe();

    core.create_at_path("doc.md").await.unwrap();

    assert!(matches!(events.try_recv().unwrap(), Event::MetadataChanged(Actor::User(None), _)));
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, Event::IpcChangesApplied(_)));
    }
}
