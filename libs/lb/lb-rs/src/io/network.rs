use web_time::{Duration, Instant};

#[cfg(not(target_family = "wasm"))]
use bytes::Bytes;
#[cfg(not(target_family = "wasm"))]
use futures::stream;
use futures::{Stream, StreamExt};
use reqwest::{Body, Client, Response};
use serde::de::DeserializeOwned;

use crate::get_code_version;
use crate::io::server::{ApiResult, MaybeSend, Server};
use crate::model::account::Account;
use crate::model::api::*;
use crate::model::clock::{Timestamp, get_time};
use crate::model::core_config::ClientType;
use crate::model::errors::LbErr;
use crate::model::pubkey;
use crate::model::wire::{CLIENT_HEADER, OS_HEADER, WIRE_FORMAT_HEADER, WireFormat};

const STREAM_CHUNK_BYTES: usize = 4 * 1024 * 1024;

const STREAM_BODY_THRESHOLD: usize = 1024 * 1024 * 1024;

impl<E> From<ErrorWrapper<E>> for ApiError<E> {
    fn from(err: ErrorWrapper<E>) -> Self {
        match err {
            ErrorWrapper::Endpoint(e) => ApiError::Endpoint(e),
            ErrorWrapper::ClientUpdateRequired => ApiError::ClientUpdateRequired,
            ErrorWrapper::InvalidAuth => ApiError::InvalidAuth,
            ErrorWrapper::ExpiredAuth => ApiError::ExpiredAuth,
            ErrorWrapper::InternalError => ApiError::InternalError,
            ErrorWrapper::BadRequest => ApiError::BadRequest,
        }
    }
}

// #[derive(Debug, PartialEq, Eq)]
#[derive(Debug)]
pub enum ApiError<E> {
    Endpoint(E),
    ClientUpdateRequired,
    InvalidAuth,
    ExpiredAuth,
    InternalError,
    BadRequest,
    Sign(LbErr),
    Serialize(String),
    SendFailed(String),
    ReceiveFailed(String),
    Deserialize(String),
}

#[derive(Debug, Clone)]
#[repr(C)]
pub struct Network {
    pub client: Client,
    pub get_code_version: fn() -> &'static str,
    pub get_time: fn() -> Timestamp,
    pub client_type: ClientType,
}

pub fn client_builder() -> reqwest::ClientBuilder {
    let builder = Client::builder();
    #[cfg(target_os = "android")]
    let builder = builder.tls_certs_only(
        webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .filter_map(|cert| reqwest::Certificate::from_der(cert).ok()),
    );
    builder
}

impl Default for Network {
    fn default() -> Self {
        Self {
            client: client_builder().build().unwrap_or_default(),
            get_code_version,
            get_time,
            client_type: ClientType::Unknown,
        }
    }
}

impl Network {
    #[instrument(level = "debug", skip(self, account, request), fields(route=T::ROUTE), err(Debug))]
    pub async fn request<T: Request>(
        &self, account: &Account, request: T,
    ) -> Result<T::Response, ApiError<T::Error>> {
        let received = self.send(account, request).await?.bytes().await;
        let bytes = received.map_err(|err| ApiError::ReceiveFailed(err.to_string()))?;
        let response: Result<T::Response, ErrorWrapper<T::Error>> = WireFormat::CLIENT_DEFAULT
            .deserialize(&bytes)
            .map_err(|err| ApiError::Deserialize(err.to_string()))?;
        response.map_err(ApiError::from)
    }

    async fn server_sent<Req: Request, T: DeserializeOwned>(
        &self, account: &Account, request: Req,
    ) -> Result<impl Stream<Item = T> + MaybeSend, ApiError<Req::Error>> {
        let sent = self.send(account, request).await?;
        if !sent.status().is_success() {
            return Err(ApiError::ReceiveFailed(sent.status().to_string()));
        }
        let state = (Box::pin(sent.bytes_stream()), Vec::new());
        Ok(futures::stream::unfold(state, |(mut bytes, mut buffer)| async move {
            loop {
                let Some(end) = buffer.iter().position(|byte| *byte == b'\n') else {
                    let next = bytes.next();
                    #[cfg(not(target_family = "wasm"))]
                    let next = tokio::time::timeout(Duration::from_secs(45), next)
                        .await
                        .ok()?;
                    #[cfg(target_family = "wasm")]
                    let next = next.await;
                    buffer.extend_from_slice(&next?.ok()?);
                    continue;
                };
                let line: Vec<u8> = buffer.drain(..=end).collect();
                let data = line.strip_prefix(b"data:");
                if let Some(event) = data.and_then(|data| serde_json::from_slice(data).ok()) {
                    return Some((event, (bytes, buffer)));
                }
            }
        }))
    }

    async fn send<T: Request>(
        &self, account: &Account, request: T,
    ) -> Result<Response, ApiError<T::Error>> {
        let signed_request =
            pubkey::sign(&account.private_key, &account.public_key(), request, self.get_time)
                .map_err(ApiError::Sign)?;

        let client_version = String::from((self.get_code_version)());

        let wire_format = WireFormat::CLIENT_DEFAULT;
        let serialized_request = wire_format
            .serialize(&RequestWrapper { signed_request, client_version: client_version.clone() })
            .map_err(|err| ApiError::Serialize(err.to_string()))?;

        if serialized_request.len() > 10 * 1024 * 1024 {
            warn!(
                "making network request with {} bytes ({:?})",
                serialized_request.len(),
                wire_format
            );
        }

        let url = &account.api_url;
        let start = Instant::now();
        let body = body_for(serialized_request);
        let sent = self
            .client
            .request(
                reqwest::Method::from_bytes(T::METHOD.as_str().as_bytes()).unwrap_or_default(),
                format!("{}{}", url, T::ROUTE).as_str(),
            )
            .body(body)
            .header("Accept-Version", client_version)
            .header(WIRE_FORMAT_HEADER, wire_format.as_str())
            .header(OS_HEADER, client_os())
            .header(CLIENT_HEADER, self.client_type.as_str())
            .send()
            .await
            .map_err(|e| {
                warn!("send failed: {e:?}");
                ApiError::SendFailed(e.to_string())
            })?;
        if start.elapsed() > Duration::from_millis(1000) {
            warn!("network request took {:?}", start.elapsed());
        }
        Ok(sent)
    }
}

fn client_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

#[cfg(not(target_family = "wasm"))]
fn body_for(serialized_request: Vec<u8>) -> Body {
    if serialized_request.len() < STREAM_BODY_THRESHOLD {
        return Body::from(serialized_request);
    }
    let mut buf = Bytes::from(serialized_request);
    let mut chunks: Vec<Result<Bytes, std::io::Error>> =
        Vec::with_capacity(buf.len().div_ceil(STREAM_CHUNK_BYTES));
    while !buf.is_empty() {
        let n = buf.len().min(STREAM_CHUNK_BYTES);
        chunks.push(Ok(buf.split_to(n)));
    }
    Body::wrap_stream(stream::iter(chunks))
}

#[cfg(target_family = "wasm")]
fn body_for(serialized_request: Vec<u8>) -> Body {
    Body::from(serialized_request)
}

impl Server for Network {
    async fn new_account_v2(
        &self, account: &Account, request: NewAccountRequestV2,
    ) -> ApiResult<NewAccountRequestV2> {
        self.request(account, request).await
    }

    async fn new_sub_account(
        &self, account: &Account, request: NewSubAccountRequest,
    ) -> ApiResult<NewSubAccountRequest> {
        self.request(account, request).await
    }

    async fn list_sub_accounts(
        &self, account: &Account, request: ListSubAccountsRequest,
    ) -> ApiResult<ListSubAccountsRequest> {
        self.request(account, request).await
    }

    async fn delete_sub_account(
        &self, account: &Account, request: DeleteSubAccountRequest,
    ) -> ApiResult<DeleteSubAccountRequest> {
        self.request(account, request).await
    }

    async fn change_doc_v2(
        &self, account: &Account, request: ChangeDocRequestV2,
    ) -> ApiResult<ChangeDocRequestV2> {
        self.request(account, request).await
    }

    async fn upsert_file_metadata_v2(
        &self, account: &Account, request: UpsertRequestV2,
    ) -> ApiResult<UpsertRequestV2> {
        self.request(account, request).await
    }

    async fn get_document(
        &self, account: &Account, request: GetDocRequest,
    ) -> ApiResult<GetDocRequest> {
        self.request(account, request).await
    }

    async fn put_doc_chunk(
        &self, account: &Account, request: PutChunkRequest,
    ) -> ApiResult<PutChunkRequest> {
        self.request(account, request).await
    }

    async fn get_doc_chunk(
        &self, account: &Account, request: GetChunkRequest,
    ) -> ApiResult<GetChunkRequest> {
        self.request(account, request).await
    }

    async fn push_doc_entry(
        &self, account: &Account, request: PushDocRequest,
    ) -> ApiResult<PushDocRequest> {
        self.request(account, request).await
    }

    async fn get_doc_log(
        &self, account: &Account, request: GetDocLogRequest,
    ) -> ApiResult<GetDocLogRequest> {
        self.request(account, request).await
    }

    async fn doc_events(
        &self, account: &Account,
    ) -> Result<impl Stream<Item = DocEvent> + MaybeSend, ApiError<DocLogError>> {
        self.server_sent(account, DocEventsRequest {}).await
    }

    async fn doc_live(
        &self, account: &Account, request: DocLiveRequest,
    ) -> Result<impl Stream<Item = LiveMessage> + MaybeSend, ApiError<DocLogError>> {
        self.server_sent(account, request).await
    }

    async fn doc_signal(
        &self, account: &Account, request: DocSignalRequest,
    ) -> ApiResult<DocSignalRequest> {
        self.request(account, request).await
    }

    async fn get_public_key(
        &self, account: &Account, request: GetPublicKeyRequest,
    ) -> ApiResult<GetPublicKeyRequest> {
        self.request(account, request).await
    }

    async fn get_username(
        &self, account: &Account, request: GetUsernameRequest,
    ) -> ApiResult<GetUsernameRequest> {
        self.request(account, request).await
    }

    async fn get_usage(
        &self, account: &Account, request: GetUsageRequest,
    ) -> ApiResult<GetUsageRequest> {
        self.request(account, request).await
    }

    async fn get_file_ids(
        &self, account: &Account, request: GetFileIdsRequest,
    ) -> ApiResult<GetFileIdsRequest> {
        self.request(account, request).await
    }

    async fn get_updates_v2(
        &self, account: &Account, request: GetUpdatesRequestV2,
    ) -> ApiResult<GetUpdatesRequestV2> {
        self.request(account, request).await
    }

    async fn get_build_info(
        &self, account: &Account, request: GetBuildInfoRequest,
    ) -> ApiResult<GetBuildInfoRequest> {
        self.request(account, request).await
    }

    async fn delete_account(
        &self, account: &Account, request: DeleteAccountRequest,
    ) -> ApiResult<DeleteAccountRequest> {
        self.request(account, request).await
    }

    async fn stripe_checkout(
        &self, account: &Account, request: StripeCheckoutRequest,
    ) -> ApiResult<StripeCheckoutRequest> {
        self.request(account, request).await
    }

    async fn stripe_billing_portal(
        &self, account: &Account, request: StripeBillingPortalRequest,
    ) -> ApiResult<StripeBillingPortalRequest> {
        self.request(account, request).await
    }

    async fn upgrade_account_google_play(
        &self, account: &Account, request: UpgradeAccountGooglePlayRequest,
    ) -> ApiResult<UpgradeAccountGooglePlayRequest> {
        self.request(account, request).await
    }

    async fn upgrade_account_app_store(
        &self, account: &Account, request: UpgradeAccountAppStoreRequest,
    ) -> ApiResult<UpgradeAccountAppStoreRequest> {
        self.request(account, request).await
    }

    async fn cancel_subscription(
        &self, account: &Account, request: CancelSubscriptionRequest,
    ) -> ApiResult<CancelSubscriptionRequest> {
        self.request(account, request).await
    }

    async fn get_subscription_info(
        &self, account: &Account, request: GetSubscriptionInfoRequest,
    ) -> ApiResult<GetSubscriptionInfoRequest> {
        self.request(account, request).await
    }

    async fn get_subscription_info_v2(
        &self, account: &Account, request: GetSubscriptionInfoRequestV2,
    ) -> ApiResult<GetSubscriptionInfoRequestV2> {
        self.request(account, request).await
    }

    async fn upsert_debug_info(
        &self, account: &Account, request: UpsertDebugInfoRequest,
    ) -> ApiResult<UpsertDebugInfoRequest> {
        self.request(account, request).await
    }

    async fn admin_disappear_account(
        &self, account: &Account, request: AdminDisappearAccountRequest,
    ) -> ApiResult<AdminDisappearAccountRequest> {
        self.request(account, request).await
    }

    async fn admin_disappear_file(
        &self, account: &Account, request: AdminDisappearFileRequest,
    ) -> ApiResult<AdminDisappearFileRequest> {
        self.request(account, request).await
    }

    async fn admin_validate_account(
        &self, account: &Account, request: AdminValidateAccountRequest,
    ) -> ApiResult<AdminValidateAccountRequest> {
        self.request(account, request).await
    }

    async fn admin_validate_server(
        &self, account: &Account, request: AdminValidateServerRequest,
    ) -> ApiResult<AdminValidateServerRequest> {
        self.request(account, request).await
    }

    async fn admin_list_users(
        &self, account: &Account, request: AdminListUsersRequest,
    ) -> ApiResult<AdminListUsersRequest> {
        self.request(account, request).await
    }

    async fn admin_get_account_info(
        &self, account: &Account, request: AdminGetAccountInfoRequest,
    ) -> ApiResult<AdminGetAccountInfoRequest> {
        self.request(account, request).await
    }

    async fn admin_file_info(
        &self, account: &Account, request: AdminFileInfoRequest,
    ) -> ApiResult<AdminFileInfoRequest> {
        self.request(account, request).await
    }

    async fn admin_set_user_tier(
        &self, account: &Account, request: AdminSetUserTierRequest,
    ) -> ApiResult<AdminSetUserTierRequest> {
        self.request(account, request).await
    }

    async fn admin_sync_stripe(
        &self, account: &Account, request: AdminSyncStripeRequest,
    ) -> ApiResult<AdminSyncStripeRequest> {
        self.request(account, request).await
    }

    async fn admin_rebuild_index(
        &self, account: &Account, request: AdminRebuildIndexRequest,
    ) -> ApiResult<AdminRebuildIndexRequest> {
        self.request(account, request).await
    }
}
