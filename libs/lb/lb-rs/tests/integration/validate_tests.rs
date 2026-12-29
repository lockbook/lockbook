use lb_rs::model::access_info::{UserAccessInfo, UserAccessMode};
use lb_rs::model::errors::LbErrKind;
use lb_rs::model::file::ShareMode;
use lb_rs::model::file_like::FileLike;
use lb_rs::model::file_metadata::{FileType, Owner};
use lb_rs::model::tree_like::TreeLike;
use lb_rs::model::{ValidationFailure, symkey};
use test_utils::*;
use uuid::Uuid;

#[tokio::test]
async fn create_two_files_with_same_path() {
    let core = test_core_with_account().await;
    let account = core.get_account().unwrap();
    let root = core.root().await.unwrap();

    let mut tx = core.begin_tx().await;
    let db = tx.db();

    let tree = db.base_metadata.stage(&mut db.local_metadata).to_lazy();
    let mut tree = tree.stage(Vec::new());
    tree.create_unvalidated(
        Uuid::new_v4(),
        symkey::generate_key(),
        &root.id,
        "document",
        FileType::Document,
        None,
        false,
        &core.keychain,
    )
    .unwrap();
    tree.create_unvalidated(
        Uuid::new_v4(),
        symkey::generate_key(),
        &root.id,
        "document",
        FileType::Document,
        None,
        false,
        &core.keychain,
    )
    .unwrap();
    let result = tree.validate(Owner(account.public_key()));
    assert_matches!(
        result.unwrap_err().kind,
        LbErrKind::Validation(ValidationFailure::PathConflict(_))
    );
}

#[tokio::test]
async fn directly_shared_link() {
    let cores = [test_core_with_account().await, test_core_with_account().await];
    let accounts = cores
        .iter()
        .map(|core| core.get_account().unwrap())
        .collect::<Vec<_>>();

    let shared_doc = cores[0].create_at_path("/shared-doc").await.unwrap();
    cores[0]
        .share_file(shared_doc.id, &accounts[1].username, ShareMode::Write)
        .await
        .unwrap();
    cores[0].sync().await.unwrap();

    cores[1].sync().await.unwrap();
    let link = cores[1]
        .create_link_at_path("/link", shared_doc.id)
        .await
        .unwrap();

    // probably for the best that this is how ugly the code has to get to produce this situation
    let mut tx = cores[1].begin_tx().await;
    let mut link = tx
        .db()
        .local_metadata
        .get(&link.id)
        .unwrap()
        .timestamped_value
        .value
        .clone();
    link.user_access_keys_mut().push(
        UserAccessInfo::encrypt(
            accounts[1],
            &accounts[1].public_key(),
            &accounts[0].public_key(),
            &symkey::generate_key(),
            UserAccessMode::Write,
        )
        .unwrap(),
    );
    tx.db()
        .local_metadata
        .insert(*link.id(), link.sign(&cores[1].keychain).unwrap())
        .unwrap();

    let db = tx.db();
    let mut tree = db.base_metadata.stage(&mut db.local_metadata).to_lazy();
    let result = tree.validate(Owner(accounts[1].public_key()));
    assert_matches!(
        result.unwrap_err().kind,
        LbErrKind::Validation(ValidationFailure::SharedLink { .. })
    );
}

#[tokio::test]
async fn read_sharee_cannot_stage_write_key_for_self() {
    let a = test_core_with_account().await;
    let b = test_core_with_account().await;
    let acct_b = b.get_account().unwrap().clone();

    let doc = a.create_at_path("/doc").await.unwrap();
    a.share_file(doc.id, &acct_b.username, ShareMode::Read)
        .await
        .unwrap();
    a.sync().await.unwrap();
    b.sync().await.unwrap();

    // b raises its own key to write and re-signs the record
    let mut tx = b.begin_tx().await;
    let db = tx.db();
    let mut meta = db
        .base_metadata
        .get(&doc.id)
        .unwrap()
        .timestamped_value
        .value
        .clone();
    for key in meta.user_access_keys_mut() {
        if key.encrypted_for == acct_b.public_key() {
            key.mode = UserAccessMode::Write;
        }
    }
    db.local_metadata
        .insert(doc.id, meta.sign(&b.keychain).unwrap())
        .unwrap();

    let mut tree = db.base_metadata.stage(&mut db.local_metadata).to_lazy();
    let result = tree.validate(Owner(acct_b.public_key()));
    assert_matches!(result.unwrap_err().kind, LbErrKind::InsufficientPermission);
}
