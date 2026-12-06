//! The server as a library inside a client's process. It trusts its caller: requests carry no
//! signature, and the account's public key stands in for the one a signature would prove.

use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use db_rs::View;
use futures::{Stream, stream};
use lb_rs::io::copy::copy_db;
use lb_rs::io::network::ApiError;
use lb_rs::io::server::{ApiResult, MaybeSend, Server};
use lb_rs::model::account::Account;
use lb_rs::model::api::*;
use lb_rs::model::crypto::EncryptedDocument;
use lb_rs::model::file_metadata::{DocumentHmac, Owner};
use uuid::Uuid;

use crate::billing::Nop;
use crate::billing::app_store_client::AppStoreClient;
use crate::billing::google_play_client::GooglePlayClient;
use crate::billing::stripe_client::StripeClient;
use crate::config::{
    AdminConfig, AppleConfig, BillingConfig, Config, Environment, FeatureFlags, FilesConfig,
    GoogleConfig, IndexDbConf, MetricsConfig, ServerConfig, StripeConfig,
};
use crate::doc_log_service::{check_entries, entries_after};
use crate::document_service::DocumentService;
use crate::schema::ServerDb;
use crate::utils::get_build_info;
use crate::{RequestContext, ServerError, ServerState};
use lb_rs::io::docs::DocumentStore;
use lb_rs::io::documents::doc_log::{DocEntry, DocOp, DocView};
use lb_rs::model::errors::LbResult;

/// A server whose index and documents live in memory, with no billing.
pub type InMemoryServer = ServerState<Nop, Nop, Nop, InMemDocuments>;

impl InMemoryServer {
    /// An empty server that accepts new accounts and has no admins.
    pub fn in_memory() -> Self {
        ServerState::with_documents(InMemDocuments::default())
    }
}

impl<D: DocumentService> ServerState<Nop, Nop, Nop, D> {
    /// [`InMemoryServer::in_memory`] with `documents` as its document store.
    pub fn with_documents(documents: D) -> Self {
        let config = in_process_config();
        let index_db = ServerDb::init(&db_rs::config::Config::in_memory())
            .expect("an in-memory database initializes");
        Self {
            config,
            index_db: Arc::new(tokio::sync::Mutex::new(index_db)),
            stripe_client: Nop {},
            google_play_client: Nop {},
            app_store_client: Nop {},
            document_service: documents,
            discord_client: Default::default(),
            recent_new_account_ips: Default::default(),
            clock: Default::default(),
            doc_events: Default::default(),
        }
    }
}

impl<D: DocumentService> ServerState<Nop, Nop, Nop, D> {
    /// A server holding this one's index, its settings and `documents`, sharing nothing with it.
    pub async fn copy_with<E: DocumentService>(
        &self, documents: E,
    ) -> ServerState<Nop, Nop, Nop, E> {
        let index_db =
            copy_db(&mut *self.index_db.lock().await).expect("an in-memory database copies");
        let ips = self.recent_new_account_ips.lock().await.clone();
        ServerState {
            config: self.config.clone(),
            index_db: Arc::new(tokio::sync::Mutex::new(index_db)),
            stripe_client: Nop {},
            google_play_client: Nop {},
            app_store_client: Nop {},
            document_service: documents,
            discord_client: self.discord_client.clone(),
            recent_new_account_ips: Arc::new(tokio::sync::Mutex::new(ips)),
            clock: Arc::new((*self.clock).clone()),
            doc_events: Default::default(),
        }
    }
}

/// Every setting a handler reads, chosen for tests: accounts open, no rate limit, no admins.
/// Settings the in-process path never reads are empty.
fn in_process_config() -> Config {
    let none = String::new;
    Config {
        server: ServerConfig {
            env: Environment::Local,
            port: 0,
            max_auth_delay: 0,
            log_path: none(),
            pd_api_key: None,
            discord_webhook_url: None,
            ssl_cert_location: None,
            ssl_private_key_location: None,
            min_core_version: semver::VersionReq::STAR,
        },
        index_db: IndexDbConf { db_location: none(), time_between_compacts: Duration::ZERO },
        files: FilesConfig { path: PathBuf::new() },
        metrics: MetricsConfig {
            addr: ([127, 0, 0, 1], 0).into(),
            time_between_metrics_refresh: Duration::ZERO,
            time_between_metrics: Duration::ZERO,
        },
        billing: BillingConfig {
            millis_between_user_payment_flows: 0,
            time_between_lock_attempts: Duration::ZERO,
            google: GoogleConfig {
                service_account_key: None,
                premium_subscription_product_id: none(),
                premium_subscription_offer_id: none(),
                pubsub_token: none(),
            },
            stripe: StripeConfig {
                stripe_secret: none(),
                signing_secret: none(),
                premium_price_id: none(),
            },
            apple: AppleConfig {
                iap_key: none(),
                iap_key_id: none(),
                asc_public_key: none(),
                issuer_id: none(),
                subscription_product_id: none(),
                asc_shared_secret: none(),
                apple_root_cert: vec![],
                monthly_sub_group_id: none(),
            },
        },
        admin: AdminConfig { admins: HashSet::new() },
        features: FeatureFlags {
            new_accounts: true,
            new_account_rate_limit: false,
            bandwidth_controls: true,
            meta_v2: true,
        },
    }
}

/// Documents held in memory.
#[derive(Clone, Default)]
pub struct InMemDocuments {
    docs: Arc<Mutex<HashMap<(Uuid, DocumentHmac), EncryptedDocument>>>,
    v3: Arc<Mutex<HashMap<Uuid, MemDoc>>>,
}

struct MemDoc {
    view: DocView,
    chunks: HashMap<DocumentHmac, EncryptedDocument>,
}

impl MemDoc {
    fn new(ops: Vec<DocOp>) -> LbResult<Self> {
        let mut view = DocView::init(&db_rs::config::Config::in_memory())?;
        let tx = view.write_tx()?;
        for op in ops {
            view.push(op);
        }
        tx.end_tx(&mut view)?;
        Ok(Self { view, chunks: HashMap::new() })
    }
}

impl InMemDocuments {
    /// A store holding these documents, sharing nothing with this one.
    pub fn copy(&self) -> Self {
        let v3 = self
            .v3
            .lock()
            .unwrap()
            .iter()
            .map(|(id, doc)| {
                let mut copy = MemDoc::new(doc.view.state.ops()).expect("an in-memory log copies");
                copy.chunks = doc.chunks.clone();
                (*id, copy)
            })
            .collect();
        Self {
            docs: Arc::new(Mutex::new(self.docs.lock().unwrap().clone())),
            v3: Arc::new(Mutex::new(v3)),
        }
    }
}

impl DocumentStore for InMemDocuments {
    async fn insert(
        &self, id: Uuid, hmac: DocumentHmac, content: &EncryptedDocument,
    ) -> LbResult<()> {
        self.docs
            .lock()
            .unwrap()
            .insert((id, hmac), content.clone());
        Ok(())
    }

    async fn maybe_get(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<Option<EncryptedDocument>> {
        Ok(self.docs.lock().unwrap().get(&(id, hmac)).cloned())
    }

    async fn delete(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<()> {
        self.docs.lock().unwrap().remove(&(id, hmac));
        Ok(())
    }

    fn exists(&self, id: Uuid, hmac: DocumentHmac) -> bool {
        self.docs.lock().unwrap().contains_key(&(id, hmac))
    }
}

impl DocumentService for InMemDocuments {
    fn get_path(&self, id: Uuid, hmac: DocumentHmac) -> PathBuf {
        let hmac = base64::encode_config(hmac, base64::URL_SAFE);
        PathBuf::from(format!("memory/{id}-{hmac}"))
    }

    fn put_chunk(&self, id: Uuid, hmac: DocumentHmac, chunk: &EncryptedDocument) -> LbResult<()> {
        let mut v3 = self.v3.lock().unwrap();
        let doc = match v3.entry(id) {
            std::collections::hash_map::Entry::Occupied(doc) => doc.into_mut(),
            std::collections::hash_map::Entry::Vacant(slot) => slot.insert(MemDoc::new(vec![])?),
        };
        doc.chunks.insert(hmac, chunk.clone());
        Ok(())
    }

    fn get_chunk(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<Option<EncryptedDocument>> {
        Ok(self
            .v3
            .lock()
            .unwrap()
            .get(&id)
            .and_then(|doc| doc.chunks.get(&hmac).cloned()))
    }

    fn push_entries(&self, id: Uuid, entries: Vec<DocEntry>) -> LbResult<Result<u64, DocLogError>> {
        let mut v3 = self.v3.lock().unwrap();
        let doc = match v3.entry(id) {
            std::collections::hash_map::Entry::Occupied(doc) => doc.into_mut(),
            std::collections::hash_map::Entry::Vacant(slot) => slot.insert(MemDoc::new(vec![])?),
        };
        let tx = doc.view.write_tx()?;
        if let Err(err) =
            check_entries(&doc.view.state, id, &entries, |hmac| doc.chunks.contains_key(hmac))
        {
            return Ok(Err(err));
        }
        for entry in &entries {
            doc.view.push(entry.op());
        }
        tx.end_tx(&mut doc.view)?;
        Ok(Ok(doc.view.state.head))
    }

    fn get_log(&self, id: Uuid, after: u64) -> LbResult<(u64, Vec<DocEntry>)> {
        let v3 = self.v3.lock().unwrap();
        let Some(doc) = v3.get(&id) else {
            return Ok((0, vec![]));
        };
        Ok((doc.view.state.head, entries_after(&doc.view.state, after)))
    }
}

fn context<T>(account: &Account, request: T) -> RequestContext<T> {
    RequestContext { request, public_key: account.public_key(), ip: None }
}

fn api_error<E: Debug>(err: ServerError<E>) -> ApiError<E> {
    match err {
        ServerError::ClientError(e) => ApiError::Endpoint(e),
        ServerError::InternalError(e) => {
            tracing::error!("internal: {e}");
            ApiError::InternalError
        }
    }
}

impl<S, A, G, D> Server for ServerState<S, A, G, D>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    async fn new_account_v2(
        &self, account: &Account, request: NewAccountRequestV2,
    ) -> ApiResult<NewAccountRequestV2> {
        ServerState::new_account_v2(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn new_sub_account(
        &self, account: &Account, request: NewSubAccountRequest,
    ) -> ApiResult<NewSubAccountRequest> {
        ServerState::new_sub_account(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn list_sub_accounts(
        &self, account: &Account, request: ListSubAccountsRequest,
    ) -> ApiResult<ListSubAccountsRequest> {
        ServerState::list_sub_accounts(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn delete_sub_account(
        &self, account: &Account, request: DeleteSubAccountRequest,
    ) -> ApiResult<DeleteSubAccountRequest> {
        ServerState::delete_sub_account(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn change_doc_v2(
        &self, account: &Account, request: ChangeDocRequestV2,
    ) -> ApiResult<ChangeDocRequestV2> {
        ServerState::change_doc_v2(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn upsert_file_metadata_v2(
        &self, account: &Account, request: UpsertRequestV2,
    ) -> ApiResult<UpsertRequestV2> {
        ServerState::upsert_file_metadata_v2(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_document(
        &self, account: &Account, request: GetDocRequest,
    ) -> ApiResult<GetDocRequest> {
        ServerState::get_document(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn put_doc_chunk(
        &self, account: &Account, request: PutChunkRequest,
    ) -> ApiResult<PutChunkRequest> {
        ServerState::put_doc_chunk(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_doc_chunk(
        &self, account: &Account, request: GetChunkRequest,
    ) -> ApiResult<GetChunkRequest> {
        ServerState::get_doc_chunk(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn push_doc_entry(
        &self, account: &Account, request: PushDocRequest,
    ) -> ApiResult<PushDocRequest> {
        ServerState::push_doc_entry(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_doc_log(
        &self, account: &Account, request: GetDocLogRequest,
    ) -> ApiResult<GetDocLogRequest> {
        ServerState::get_doc_log(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn doc_events(
        &self, account: &Account,
    ) -> Result<impl Stream<Item = DocEvent> + MaybeSend, ApiError<()>> {
        let mut events = self.doc_events.subscribe(Owner(account.public_key()));
        Ok(stream::poll_fn(move |cx| events.poll_recv(cx)))
    }

    async fn get_public_key(
        &self, account: &Account, request: GetPublicKeyRequest,
    ) -> ApiResult<GetPublicKeyRequest> {
        ServerState::get_public_key(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_username(
        &self, account: &Account, request: GetUsernameRequest,
    ) -> ApiResult<GetUsernameRequest> {
        ServerState::get_username(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_usage(
        &self, account: &Account, request: GetUsageRequest,
    ) -> ApiResult<GetUsageRequest> {
        ServerState::get_usage(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_file_ids(
        &self, account: &Account, request: GetFileIdsRequest,
    ) -> ApiResult<GetFileIdsRequest> {
        ServerState::get_file_ids(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_updates_v2(
        &self, account: &Account, request: GetUpdatesRequestV2,
    ) -> ApiResult<GetUpdatesRequestV2> {
        ServerState::get_updates_v2(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_build_info(
        &self, _: &Account, _: GetBuildInfoRequest,
    ) -> ApiResult<GetBuildInfoRequest> {
        get_build_info().map_err(api_error)
    }

    async fn delete_account(
        &self, account: &Account, request: DeleteAccountRequest,
    ) -> ApiResult<DeleteAccountRequest> {
        ServerState::delete_account(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn stripe_checkout(
        &self, account: &Account, request: StripeCheckoutRequest,
    ) -> ApiResult<StripeCheckoutRequest> {
        ServerState::stripe_checkout(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn stripe_billing_portal(
        &self, account: &Account, request: StripeBillingPortalRequest,
    ) -> ApiResult<StripeBillingPortalRequest> {
        ServerState::stripe_billing_portal(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn upgrade_account_google_play(
        &self, account: &Account, request: UpgradeAccountGooglePlayRequest,
    ) -> ApiResult<UpgradeAccountGooglePlayRequest> {
        ServerState::upgrade_account_google_play(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn upgrade_account_app_store(
        &self, account: &Account, request: UpgradeAccountAppStoreRequest,
    ) -> ApiResult<UpgradeAccountAppStoreRequest> {
        ServerState::upgrade_account_app_store(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn cancel_subscription(
        &self, account: &Account, request: CancelSubscriptionRequest,
    ) -> ApiResult<CancelSubscriptionRequest> {
        ServerState::cancel_subscription(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_subscription_info(
        &self, account: &Account, request: GetSubscriptionInfoRequest,
    ) -> ApiResult<GetSubscriptionInfoRequest> {
        ServerState::get_subscription_info(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_subscription_info_v2(
        &self, account: &Account, request: GetSubscriptionInfoRequestV2,
    ) -> ApiResult<GetSubscriptionInfoRequestV2> {
        ServerState::get_subscription_info_v2(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn upsert_debug_info(
        &self, account: &Account, request: UpsertDebugInfoRequest,
    ) -> ApiResult<UpsertDebugInfoRequest> {
        ServerState::upsert_debug_info(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_disappear_account(
        &self, account: &Account, request: AdminDisappearAccountRequest,
    ) -> ApiResult<AdminDisappearAccountRequest> {
        ServerState::admin_disappear_account(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_disappear_file(
        &self, account: &Account, request: AdminDisappearFileRequest,
    ) -> ApiResult<AdminDisappearFileRequest> {
        ServerState::admin_disappear_file(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_validate_account(
        &self, account: &Account, request: AdminValidateAccountRequest,
    ) -> ApiResult<AdminValidateAccountRequest> {
        ServerState::admin_validate_account(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_validate_server(
        &self, account: &Account, request: AdminValidateServerRequest,
    ) -> ApiResult<AdminValidateServerRequest> {
        ServerState::admin_validate_server(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_list_users(
        &self, account: &Account, request: AdminListUsersRequest,
    ) -> ApiResult<AdminListUsersRequest> {
        ServerState::admin_list_users(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_get_account_info(
        &self, account: &Account, request: AdminGetAccountInfoRequest,
    ) -> ApiResult<AdminGetAccountInfoRequest> {
        ServerState::admin_get_account_info(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_file_info(
        &self, account: &Account, request: AdminFileInfoRequest,
    ) -> ApiResult<AdminFileInfoRequest> {
        ServerState::admin_file_info(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_set_user_tier(
        &self, account: &Account, request: AdminSetUserTierRequest,
    ) -> ApiResult<AdminSetUserTierRequest> {
        ServerState::admin_set_user_tier(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_sync_stripe(
        &self, account: &Account, request: AdminSyncStripeRequest,
    ) -> ApiResult<AdminSyncStripeRequest> {
        ServerState::admin_sync_stripe(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn admin_rebuild_index(
        &self, account: &Account, request: AdminRebuildIndexRequest,
    ) -> ApiResult<AdminRebuildIndexRequest> {
        ServerState::admin_rebuild_index(self, context(account, request))
            .await
            .map_err(api_error)
    }
}
