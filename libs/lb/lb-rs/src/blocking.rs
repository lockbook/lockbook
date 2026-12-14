use std::{future::Future, path::PathBuf};

use tokio::sync::broadcast::Receiver;
use uuid::Uuid;

use crate::io::documents::history::DocHistory;
use crate::io::network::Network;
use crate::model::account::{Account, Username};
use crate::model::api::{
    AccountFilter, AccountIdentifier, AccountInfo, AdminFileInfoResponse, AdminSetUserTierInfo,
    AdminStripeAccountCheck, AdminValidateAccount, AdminValidateServer, ServerIndex,
    SubAccountInfo, SubscriptionInfo,
};
use crate::model::core_config::Config;
use crate::model::crypto::DecryptedDocument;
use crate::model::errors::{LbResult, Warning};
use crate::model::file::{File, FileColor, ShareMode};
use crate::model::file_metadata::{DocumentHmac, FileType};
use crate::model::path_ops::Filter;

use crate::service::cache::Files;
use crate::service::events::Event;
use crate::service::import_export::{Existing, ExportFileInfo, ImportPlan, ImportStatus};
use crate::service::live_doc::{LiveDoc, Wake};
use crate::service::usage::{UsageEntry, UsageMetrics};
use crate::subscribers::status::Status;

use std::sync::Arc;
#[cfg(not(target_family = "wasm"))]
use tokio::runtime::Runtime;

#[cfg(not(target_family = "wasm"))]
use crate::service::debug::DebugInfo;

#[derive(Clone)]
pub struct Lb {
    lb: crate::Lb,
    #[cfg(not(target_family = "wasm"))]
    rt: Arc<Runtime>,
}

impl Lb {
    #[cfg(target_family = "wasm")]
    pub fn init(config: Config) -> LbResult<Self> {
        let lb = crate::Lb::init_dummy(config)?;
        Ok(Self { lb })
    }

    #[cfg(target_family = "wasm")]
    pub(crate) fn block_on<F>(&self, future: F) -> F::Output
    where
        F: Future,
    {
        futures::executor::block_on(future)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn block_on<F>(&self, future: F) -> F::Output
    where
        F: Future,
    {
        self.rt.block_on(future)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn init(config: Config) -> LbResult<Self> {
        let rt = Arc::new(Runtime::new().unwrap());
        let lb = rt.block_on(crate::Lb::init(config))?;
        Ok(Self { rt, lb })
    }

    /// The blocking twin of [`crate::Lb::in_memory`].
    #[cfg(target_family = "wasm")]
    pub fn in_memory(config: Config, server: Network) -> LbResult<Self> {
        let lb = futures::executor::block_on(crate::Lb::in_memory(
            config,
            server,
            crate::io::docs::AsyncDocs::in_memory(),
        ))?;
        Ok(Self { lb })
    }

    /// The blocking twin of [`crate::Lb::in_memory`].
    #[cfg(not(target_family = "wasm"))]
    pub fn in_memory(config: Config, server: Network) -> LbResult<Self> {
        let rt = Arc::new(Runtime::new().unwrap());
        let lb = rt.block_on(crate::Lb::in_memory(
            config,
            server,
            crate::io::docs::AsyncDocs::in_memory(),
        ))?;
        Ok(Self { rt, lb })
    }

    /// The underlying async [`crate::Lb`], for callers that run their own
    /// runtime (the blocking methods `block_on` this wrapper's runtime, which
    /// panics when called from inside another).
    pub fn async_lb(&self) -> &crate::Lb {
        &self.lb
    }

    /// Apply other processes' commits before reading from a core without background work.
    pub fn refresh(&self) {
        self.block_on(async { self.lb.begin_tx().await.end() });
    }

    pub fn create_account(
        &self, username: &str, api_url: &str, welcome_doc: bool,
    ) -> LbResult<Account> {
        self.block_on(self.lb.create_account(username, api_url, welcome_doc))
    }

    pub fn import_account(&self, key: &str, api_url: Option<&str>) -> LbResult<Account> {
        self.block_on(self.lb.import_account(key, api_url))
    }

    pub fn export_account_private_key(&self) -> LbResult<String> {
        self.lb.export_account_private_key()
    }

    pub fn export_account_phrase(&self) -> LbResult<String> {
        self.lb.export_account_phrase()
    }

    pub fn export_account_qr(&self) -> LbResult<Vec<u8>> {
        self.lb.export_account_qr()
    }

    pub fn get_account(&self) -> LbResult<&Account> {
        self.lb.get_account()
    }

    pub fn get_config(&self) -> Config {
        self.lb.config.clone()
    }

    pub fn create_file(&self, name: &str, parent: &Uuid, file_type: FileType) -> LbResult<File> {
        self.block_on(self.lb.create_file(name, parent, file_type))
    }

    pub fn safe_write(
        &self, id: Uuid, old_hmac: Option<DocumentHmac>, content: &[u8], origin: Option<Uuid>,
    ) -> LbResult<DocumentHmac> {
        self.block_on(self.lb.safe_write(id, old_hmac, content, origin))
    }

    pub fn write_from_base(
        &self, id: Uuid, base: &[u8], ours: Vec<u8>, origin: Option<Uuid>,
    ) -> LbResult<(Option<DocumentHmac>, bool)> {
        self.block_on(self.lb.write_from_base(id, base, ours, origin))
    }

    pub fn is_v3(&self, id: Uuid) -> LbResult<bool> {
        self.block_on(self.lb.is_v3(id))
    }

    pub fn open_live_doc(&self, id: Uuid, wake: Wake) -> LbResult<LiveDoc> {
        self.block_on(self.lb.open_live_doc(id, wake))
    }

    pub fn document_hmac(&self, id: Uuid) -> LbResult<Option<DocumentHmac>> {
        use crate::model::{file_like::FileLike, tree_like::TreeLike};
        self.block_on(async {
            let tx = self.lb.ro_tx().await;
            let db = tx.db();
            let tree = db.base_metadata.stage(&db.local_metadata);
            Ok(tree.find(&id)?.document_hmac().copied())
        })
    }

    /// Return the decrypted symmetric `AESKey` for a file (resolving links to their target).
    pub fn doc_key(&self, id: Uuid) -> LbResult<crate::model::crypto::AESKey> {
        use crate::model::{file_like::FileLike, tree_like::TreeLike};
        self.block_on(async {
            let tx = self.lb.ro_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
            let id = match tree.find(&id)?.file_type() {
                FileType::Document | FileType::Folder => id,
                FileType::Link { target } => target,
            };
            tree.decrypt_key(&id, &self.lb.keychain)
        })
    }

    pub fn write_document(&self, id: Uuid, content: &[u8]) -> LbResult<()> {
        self.block_on(self.lb.write_document(id, content))
    }

    pub fn get_root(&self) -> LbResult<File> {
        self.block_on(self.lb.root())
    }

    pub fn get_children(&self, id: &Uuid) -> LbResult<Vec<File>> {
        self.block_on(self.lb.get_children(id))
    }

    pub fn get_and_get_children_recursively(&self, id: &Uuid) -> LbResult<Vec<File>> {
        self.block_on(self.lb.get_and_get_children_recursively(id))
    }

    pub fn get_file_by_id(&self, id: Uuid) -> LbResult<File> {
        self.block_on(self.lb.get_file_by_id(id))
    }

    pub fn list_attachments(&self) -> LbResult<crate::service::file::Attachments> {
        self.block_on(self.lb.list_attachments())
    }

    pub fn attachments_of(&self, folder: &Uuid) -> LbResult<Option<Uuid>> {
        self.block_on(self.lb.attachments_of(folder))
    }

    pub fn get_attachments_folder(&self, document: &Uuid) -> LbResult<Option<File>> {
        self.block_on(self.lb.get_attachments_folder(document))
    }

    pub fn delete_file(&self, id: &Uuid) -> LbResult<()> {
        self.block_on(self.lb.delete(id))
    }

    pub fn set_file_color(&self, id: &Uuid, color: Option<FileColor>) -> LbResult<()> {
        self.block_on(self.lb.set_file_color(id, color))
    }

    pub fn set_file_archived(&self, id: &Uuid, archived: bool) -> LbResult<()> {
        self.block_on(self.lb.set_file_archived(id, archived))
    }

    pub fn doc_history(&self, id: Uuid) -> LbResult<DocHistory> {
        self.block_on(self.lb.doc_history(id))
    }

    pub fn duplicate_file(&self, id: &Uuid) -> LbResult<File> {
        self.block_on(self.lb.duplicate_file(id))
    }

    pub fn read_document(&self, id: Uuid) -> LbResult<DecryptedDocument> {
        self.block_on(self.lb.read_document(id))
    }

    pub fn read_document_with_hmac(
        &self, id: Uuid,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        self.block_on(self.lb.read_document_with_hmac(id))
    }

    pub fn list_metadatas(&self) -> LbResult<Vec<File>> {
        self.block_on(self.lb.list_metadatas())
    }

    pub fn files(&self) -> LbResult<Arc<Files>> {
        self.block_on(self.lb.files())
    }

    pub fn cached_files(&self) -> Option<Arc<Files>> {
        self.lb.cached_files()
    }

    pub fn rename_file(&self, id: &Uuid, new_name: &str) -> LbResult<()> {
        self.block_on(self.lb.rename_file(id, new_name))
    }

    pub fn move_file(&self, id: &Uuid, new_parent: &Uuid) -> LbResult<()> {
        self.block_on(self.lb.move_file(id, new_parent))
    }

    pub fn share_file(&self, id: Uuid, username: &str, mode: ShareMode) -> LbResult<()> {
        self.block_on(self.lb.share_file(id, username, mode))
    }

    pub fn unshare_file(&self, id: Uuid, username: &str) -> LbResult<()> {
        self.block_on(self.lb.unshare_file(id, username))
    }

    pub fn get_pending_shares(&self) -> LbResult<Vec<File>> {
        self.block_on(self.lb.get_pending_shares())
    }

    pub fn get_pending_share_files(&self) -> LbResult<Vec<File>> {
        self.block_on(self.lb.get_pending_share_files())
    }

    pub fn delete_pending_share(&self, id: &Uuid) -> LbResult<()> {
        self.block_on(async { self.lb.reject_share(id).await })
    }

    /// Usernames we've seen (pub key lookup cache) — suggestions + offline hits.
    pub fn known_usernames(&self) -> LbResult<Vec<String>> {
        self.block_on(self.lb.known_usernames())
    }

    pub fn get_sharing_contacts(&self) -> LbResult<Vec<crate::service::share::SharingContact>> {
        self.block_on(self.lb.get_sharing_contacts())
    }

    /// Whether `username` exists (cache + server). May hit the network.
    pub fn username_exists(&self, username: &str) -> LbResult<bool> {
        self.block_on(self.lb.username_exists(username))
    }

    pub fn create_link_at_path(&self, path_and_name: &str, target_id: Uuid) -> LbResult<File> {
        self.block_on(self.lb.create_link_at_path(path_and_name, target_id))
    }

    pub fn create_at_path(&self, path_and_name: &str) -> LbResult<File> {
        self.block_on(self.lb.create_at_path(path_and_name))
    }

    pub fn get_by_path(&self, path: &str) -> LbResult<File> {
        self.block_on(self.lb.get_by_path(path))
    }

    pub fn get_path_by_id(&self, id: Uuid) -> LbResult<String> {
        self.block_on(self.lb.get_path_by_id(id))
    }

    pub fn list_paths(&self, filter: Option<Filter>) -> LbResult<Vec<String>> {
        self.block_on(self.lb.list_paths(filter))
    }

    pub fn list_paths_with_ids(&self, filter: Option<Filter>) -> LbResult<Vec<(Uuid, String)>> {
        self.block_on(self.lb.list_paths_with_ids(filter))
    }

    pub fn get_local_changes(&self) -> LbResult<Vec<Uuid>> {
        Ok(self.block_on(self.lb.local_changes()))
    }

    pub fn sync(&self) -> LbResult<()> {
        self.block_on(self.lb.sync())
    }

    pub fn get_last_synced(&self) -> LbResult<i64> {
        self.block_on(self.lb.get_last_synced())
    }

    pub fn get_last_synced_human_string(&self) -> LbResult<String> {
        self.block_on(self.lb.get_last_synced_human())
    }

    pub fn get_timestamp_human_string(&self, timestamp: i64) -> String {
        self.lb.get_timestamp_human_string(timestamp)
    }

    pub fn pin_file(&self, id: Uuid) -> LbResult<()> {
        self.block_on(self.lb.pin_file(id))
    }

    pub fn unpin_file(&self, id: Uuid) -> LbResult<()> {
        self.block_on(self.lb.unpin_file(id))
    }

    pub fn list_pinned(&self) -> LbResult<Vec<Uuid>> {
        self.block_on(self.lb.list_pinned())
    }

    pub fn get_usage(&self) -> LbResult<UsageMetrics> {
        self.block_on(self.lb.get_usage())
    }

    pub fn get_usage_breakdown(&self) -> LbResult<Vec<UsageEntry>> {
        self.block_on(self.lb.get_usage_breakdown())
    }

    pub fn refresh_usage(&self) -> LbResult<UsageMetrics> {
        self.block_on(self.lb.refresh_usage())
    }

    pub fn import_files<F: Fn(ImportStatus)>(
        &self, sources: &[PathBuf], dest: Uuid, update_status: &F,
    ) -> LbResult<()> {
        self.block_on(self.lb.import_files(sources, dest, update_status))
    }

    pub fn plan_import(
        &self, sources: &[PathBuf], dest: Uuid, existing: Existing,
    ) -> LbResult<ImportPlan> {
        self.block_on(self.lb.plan_import(sources, dest, existing))
    }

    pub fn import_planned<F: Fn(ImportStatus)>(
        &self, plan: &ImportPlan, update_status: &F,
    ) -> LbResult<()> {
        self.block_on(self.lb.import_planned(plan, update_status))
    }

    pub fn export_files(
        &self, id: Uuid, dest: PathBuf, edit: bool,
        export_progress: &Option<Box<dyn Fn(ExportFileInfo)>>,
    ) -> LbResult<()> {
        self.block_on(self.lb.export_file(id, dest, edit, export_progress))
    }

    pub fn get_file_link_url(&self, id: Uuid) -> LbResult<String> {
        self.block_on(self.lb.get_file_link_url(id))
    }

    pub fn path_searcher(&self) -> crate::search::PathSearcher {
        self.block_on(self.lb.path_searcher())
    }

    pub fn search_accepted(&self, id: Uuid) -> LbResult<()> {
        self.block_on(self.lb.search_accepted(id))
    }

    pub fn content_searcher(&self) -> crate::search::ContentSearcher {
        crate::search::ContentSearcher::new(self)
    }

    pub fn validate(&self) -> LbResult<Vec<Warning>> {
        self.block_on(self.lb.test_repo_integrity(true))
    }

    pub fn stripe_checkout_url(&self) -> LbResult<String> {
        self.block_on(self.lb.stripe_checkout_url())
    }

    pub fn stripe_billing_portal_url(&self) -> LbResult<String> {
        self.block_on(self.lb.stripe_billing_portal_url())
    }

    pub fn upgrade_account_google_play(
        &self, purchase_token: &str, account_id: &str,
    ) -> LbResult<()> {
        self.block_on(
            self.lb
                .upgrade_account_google_play(purchase_token, account_id),
        )
    }

    pub fn upgrade_account_app_store(
        &self, original_transaction_id: String, app_account_token: String,
    ) -> LbResult<()> {
        self.block_on(
            self.lb
                .upgrade_account_app_store(original_transaction_id, app_account_token),
        )
    }

    pub fn cancel_subscription(&self) -> LbResult<()> {
        self.block_on(self.lb.cancel_subscription())
    }

    pub fn get_subscription_info(&self) -> LbResult<Option<SubscriptionInfo>> {
        self.block_on(self.lb.get_subscription_info())
    }

    pub fn delete_account(&self) -> LbResult<()> {
        self.block_on(self.lb.delete_account())
    }

    pub fn create_sub_account(&self, label: &str) -> LbResult<Username> {
        self.block_on(self.lb.create_sub_account(label))
    }

    pub fn list_sub_accounts(&self) -> LbResult<Vec<SubAccountInfo>> {
        self.block_on(self.lb.list_sub_accounts())
    }

    pub fn delete_sub_account(&self, username: &str) -> LbResult<()> {
        self.block_on(self.lb.delete_sub_account(username))
    }

    pub fn export_sub_account_private_key(&self, username: &str) -> LbResult<String> {
        self.block_on(self.lb.export_sub_account_private_key(username))
    }

    pub fn export_sub_account_phrase(&self, username: &str) -> LbResult<String> {
        self.block_on(self.lb.export_sub_account_phrase(username))
    }

    pub fn admin_disappear_account(&self, username: &str) -> LbResult<()> {
        self.block_on(self.lb.disappear_account(username))
    }

    pub fn admin_disappear_file(&self, id: Uuid) -> LbResult<()> {
        self.block_on(self.lb.disappear_file(id))
    }

    pub fn admin_list_users(&self, filter: Option<AccountFilter>) -> LbResult<Vec<Username>> {
        self.block_on(self.lb.list_users(filter))
    }

    pub fn admin_get_account_info(&self, identifier: AccountIdentifier) -> LbResult<AccountInfo> {
        self.block_on(self.lb.get_account_info(identifier))
    }

    pub fn admin_validate_account(&self, username: &str) -> LbResult<AdminValidateAccount> {
        self.block_on(self.lb.validate_account(username))
    }

    pub fn admin_validate_server(&self) -> LbResult<AdminValidateServer> {
        self.block_on(self.lb.validate_server())
    }

    pub fn admin_file_info(&self, id: Uuid) -> LbResult<AdminFileInfoResponse> {
        self.block_on(self.lb.file_info(id))
    }

    pub fn admin_rebuild_index(&self, index: ServerIndex) -> LbResult<()> {
        self.block_on(self.lb.rebuild_index(index))
    }

    pub fn admin_set_user_tier(&self, username: &str, info: AdminSetUserTierInfo) -> LbResult<()> {
        self.block_on(self.lb.set_user_tier(username, info))
    }

    pub fn admin_sync_stripe(
        &self, username: Option<String>, apply: bool,
    ) -> LbResult<Vec<AdminStripeAccountCheck>> {
        self.block_on(self.lb.sync_stripe(username, apply))
    }

    pub fn subscribe(&self) -> Receiver<Event> {
        self.lb.subscribe()
    }

    pub fn status(&self) -> Status {
        self.block_on(self.lb.status())
    }

    pub fn app_foregrounded(&self) {
        #[cfg(not(target_family = "wasm"))]
        {
            let _rt = self.rt.enter();
            self.lb.app_foregrounded();
        }
    }

    pub fn user_active(&self) -> bool {
        self.block_on(self.lb.user_active())
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn debug_info(&self) -> LbResult<DebugInfo> {
        self.rt.block_on(self.lb.debug_info(true))
    }

    pub fn recent_panic(&self) -> LbResult<Option<chrono::DateTime<chrono::Local>>> {
        #[cfg(not(target_family = "wasm"))]
        return self.block_on(self.lb.recent_panic());
        #[cfg(target_family = "wasm")]
        Ok(None)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn write_panic_to_file(&self, error_header: String, bt: String) -> LbResult<String> {
        self.block_on(self.lb.write_panic_to_file(error_header, bt))
    }
}
