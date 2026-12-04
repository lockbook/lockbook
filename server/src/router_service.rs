use crate::billing::app_store_client::AppStoreClient;
use crate::billing::billing_service::*;
use crate::billing::google_play_client::GooglePlayClient;
use crate::billing::stripe_client::StripeClient;
use crate::config::Config;
use crate::document_service::DocumentService;
use crate::guard::ServerTx;
use crate::schema::{Client, ServerDb};
use crate::utils::get_build_info;
use crate::{ServerError, ServerState, handle_version_header, router_service, verify_auth};
use lazy_static::lazy_static;
use lb_rs::model::api::{ErrorWrapper, Request, RequestWrapper, *};
use lb_rs::model::errors::{LbErrKind, SignError};
use lb_rs::model::file_metadata::Owner;
use lb_rs::model::wire::WireFormat;
use prometheus::{
    CounterVec, HistogramVec, TextEncoder, register_counter_vec, register_histogram_vec,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::sync::Arc;
use tracing::*;
use warp::http::{HeaderValue, Method, StatusCode};
use warp::hyper::body::Bytes;
use warp::{Filter, Rejection, reject};

lazy_static! {
    pub static ref HTTP_REQUEST_DURATION_HISTOGRAM: HistogramVec = register_histogram_vec!(
        "lockbook_server_request_duration_seconds",
        "Lockbook server's HTTP request duration in seconds",
        &["request"]
    )
    .unwrap();
    pub static ref CORE_VERSION_COUNTER: CounterVec = register_counter_vec!(
        "lockbook_server_core_version",
        "Core version request attempts",
        &["request"]
    )
    .unwrap();
    pub static ref CLIENT_OS_COUNTER: CounterVec = register_counter_vec!(
        "lockbook_server_client_os",
        "Client operating system request attempts",
        &["os"]
    )
    .unwrap();
    pub static ref CLIENT_TYPE_COUNTER: CounterVec = register_counter_vec!(
        "lockbook_server_client_type",
        "Client type request attempts",
        &["client_type"]
    )
    .unwrap();
}

pub fn normalize_os(os: Option<&str>) -> &'static str {
    match os {
        Some("windows") => "windows",
        Some("linux") => "linux",
        Some("macOS") => "macOS",
        Some("iOS") => "iOS",
        Some("android") => "android",
        Some("unknown") => "unknown",
        None => "not-present",
        Some(_) => "other",
    }
}

pub fn record_client(
    db: &mut ServerDb, owner: Owner, os: &str, client_type: &str, core_version: &str,
) {
    let seen = db.schema.last_client.get(&owner);
    if seen.is_some_and(|client| {
        client.os_and_client_type.split_once('/') == Some((os, client_type))
            && client.core_version == core_version
    }) {
        return;
    }
    let client = Client {
        os_and_client_type: format!("{os}/{client_type}"),
        core_version: core_version.to_string(),
    };
    let result = ServerTx::begin(db).and_then(|mut tx| {
        tx.last_client.insert(owner, client)?;
        tx.end()
    });
    if let Err(err) = result {
        error!(?err, "could not record client");
    }
}

pub fn normalize_client_type(client_type: Option<&str>) -> &'static str {
    match client_type {
        Some("cli") => "cli",
        Some("ui") => "ui",
        Some("unknown") => "unknown",
        None => "not-present",
        Some(_) => "other",
    }
}

#[macro_export]
macro_rules! core_req {
    ($Req: ty, $handler: path, $state: ident) => {{
        use lb_rs::model::api::{ErrorWrapper, Request};
        use lb_rs::model::file_metadata::Owner;
        use lb_rs::model::wire::{CLIENT_HEADER, OS_HEADER, WIRE_FORMAT_HEADER, WireFormat};
        use std::net::SocketAddr;
        use tracing::*;
        use $crate::router_service::{self, build_response, deserialize_and_check, method};
        use $crate::{RequestContext, ServerError};

        let cloned_state = $state.clone();

        method(<$Req>::METHOD)
            .and(warp::path(&<$Req>::ROUTE[1..]))
            .and(warp::any().map(move || cloned_state.clone()))
            .and(warp::any().map(|| lb_rs::model::clock::get_time())) // Capture time before body
            .and(warp::body::bytes())
            .and(warp::header::optional::<String>("Accept-Version"))
            .and(warp::header::optional::<String>(WIRE_FORMAT_HEADER))
            .and(warp::header::optional::<String>(OS_HEADER))
            .and(warp::header::optional::<String>(CLIENT_HEADER))
            .and(warp::filters::addr::remote())
            .then(
                |state: Arc<ServerState<S, A, G, D>>,
                 request_time: lb_rs::model::clock::Timestamp,
                 request: Bytes,
                 version: Option<String>,
                 wire_format_header: Option<String>,
                 os: Option<String>,
                 client_type: Option<String>,
                 ip: Option<SocketAddr>| {
                    if ip.is_none() {
                        tracing::error!("ip not present in request");
                    }
                    let wire_format = WireFormat::from_header(wire_format_header.as_deref());
                    let os_label = router_service::normalize_os(os.as_deref());
                    router_service::CLIENT_OS_COUNTER
                        .with_label_values(&[os_label])
                        .inc();
                    let client_label =
                        router_service::normalize_client_type(client_type.as_deref());
                    router_service::CLIENT_TYPE_COUNTER
                        .with_label_values(&[client_label])
                        .inc();
                    let span1 = span!(
                        Level::INFO,
                        "matched_request",
                        http.method = &<$Req>::METHOD.as_str(),
                        http.url = &<$Req>::ROUTE,
                        http.remote_ip = ip
                            .map(|ip| ip.to_string())
                            .unwrap_or_else(|| String::from("unsupported")),
                        core_version = version
                            .clone()
                            .unwrap_or_else(|| String::from("not-present")),
                        wire_format = wire_format.as_str(),
                        os = os.unwrap_or_else(|| String::from("not-present")),
                        client_type = client_type.unwrap_or_else(|| String::from("not-present")),
                    );

                    async move {
                        let state = state.as_ref();
                        let timer = router_service::HTTP_REQUEST_DURATION_HISTOGRAM
                            .with_label_values(&[<$Req>::ROUTE])
                            .start_timer();

                        let request: RequestWrapper<$Req> = match deserialize_and_check(
                            &state.config,
                            request,
                            &version,
                            wire_format,
                            request_time,
                        ) {
                            Ok(req) => req,
                            Err(err) => {
                                warn!("request failed to parse: {:?}", err);
                                let (body, status) = match wire_format.serialize::<Result<
                                    RequestWrapper<$Req>,
                                    _,
                                >>(
                                    &Err(err)
                                ) {
                                    Ok(body) => (body, warp::http::StatusCode::BAD_REQUEST),
                                    Err(e) => {
                                        error!(
                                            "parse-error response serialize failed in {:?}: {e}",
                                            wire_format
                                        );
                                        let fallback = wire_format
                                            .serialize::<Result<(), ErrorWrapper<()>>>(&Err(
                                                ErrorWrapper::InternalError,
                                            ))
                                            .unwrap_or_default();
                                        (fallback, warp::http::StatusCode::INTERNAL_SERVER_ERROR)
                                    }
                                };
                                return build_response(body, status);
                            }
                        };

                        let req_pk = request.signed_request.public_key;
                        let username = {
                            let mut db = state.index_db.lock().await;
                            match db
                                .schema
                                .accounts
                                .get(&Owner(req_pk))
                                .map(|account| account.username.clone())
                            {
                                Some(username) => {
                                    router_service::record_client(
                                        &mut db,
                                        Owner(req_pk),
                                        os_label,
                                        client_label,
                                        version.as_deref().unwrap_or_default(),
                                    );
                                    username
                                }
                                None => "~unknown~".to_string(),
                            }
                        };
                        let req_pk = base64::encode(req_pk.serialize_compressed());

                        let span2 = span!(
                            Level::INFO,
                            "verified_request_signature",
                            username = username.as_str(),
                            public_key = req_pk.as_str()
                        );
                        if ip.is_none() {
                            tracing::error!("ip not present in request");
                        }
                        let rc: RequestContext<$Req> = RequestContext {
                            request: request.signed_request.timestamped_value.value,
                            public_key: request.signed_request.public_key,
                            ip,
                        };

                        async move {
                            let mut status;
                            let mut level = tracing::Level::INFO;
                            let to_serialize = match $handler(state, rc).await {
                                Ok(response) => {
                                    status = warp::http::StatusCode::OK;
                                    Ok(response)
                                }
                                Err(ServerError::ClientError(e)) => {
                                    status = warp::http::StatusCode::BAD_REQUEST;
                                    level = tracing::Level::WARN;
                                    Err(ErrorWrapper::Endpoint(e))
                                }
                                Err(ServerError::InternalError(e)) => {
                                    status = warp::http::StatusCode::INTERNAL_SERVER_ERROR;
                                    level = tracing::Level::ERROR;
                                    tracing::error!("internal: {e}");
                                    Err(ErrorWrapper::InternalError)
                                }
                            };
                            let body = match wire_format.serialize(&to_serialize) {
                                Ok(body) => body,
                                Err(e) => {
                                    error!("response serialize failed in {:?}: {e}", wire_format);
                                    status = warp::http::StatusCode::INTERNAL_SERVER_ERROR;
                                    level = tracing::Level::ERROR;
                                    wire_format
                                        .serialize::<Result<(), ErrorWrapper<()>>>(&Err(
                                            ErrorWrapper::InternalError,
                                        ))
                                        .unwrap_or_default()
                                }
                            };
                            let response = build_response(body, status);
                            let log = format!("{status} {} {username}", &<$Req>::ROUTE);
                            let latency = timer.stop_and_record();
                            match level {
                                tracing::Level::INFO => {
                                    tracing::info!(
                                        http.latency = latency,
                                        http.status = status.as_u16(),
                                        "{log}"
                                    );
                                }
                                tracing::Level::WARN => {
                                    tracing::warn!(
                                        http.latency = latency,
                                        http.status = status.as_u16(),
                                        "{log}"
                                    );
                                }
                                tracing::Level::ERROR => {
                                    tracing::error!(
                                        http.latency = latency,
                                        http.status = status.as_u16(),
                                        "{log}"
                                    );
                                }
                                _ => {
                                    tracing::debug!(
                                        http.latency = latency,
                                        http.status = status.as_u16(),
                                        "{log}"
                                    );
                                }
                            }

                            response
                        }
                        .instrument(span2)
                        .await
                    }
                    .instrument(span1)
                },
            )
            .boxed()
    }};
}

const RESPONSE_STREAM_CHUNK_BYTES: usize = 4 * 1024 * 1024;

const RESPONSE_STREAM_THRESHOLD: usize = 1024 * 1024 * 1024;

pub fn build_response(
    body: Vec<u8>, status: StatusCode,
) -> warp::http::Response<warp::hyper::Body> {
    let response_body = if body.len() < RESPONSE_STREAM_THRESHOLD {
        warp::hyper::Body::from(body)
    } else {
        let mut buf = Bytes::from(body);
        let mut chunks: Vec<Result<Bytes, std::io::Error>> =
            Vec::with_capacity(buf.len().div_ceil(RESPONSE_STREAM_CHUNK_BYTES));
        while !buf.is_empty() {
            let n = buf.len().min(RESPONSE_STREAM_CHUNK_BYTES);
            chunks.push(Ok(buf.split_to(n)));
        }
        warp::hyper::Body::wrap_stream(futures::stream::iter(chunks))
    };
    let mut response = warp::http::Response::new(response_body);
    *response.status_mut() = status;
    response
}

pub fn core_routes<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    core_req!(NewAccountRequestV2, ServerState::new_account_v2, server_state)
        .or(core_req!(NewSubAccountRequest, ServerState::new_sub_account, server_state))
        .or(core_req!(ListSubAccountsRequest, ServerState::list_sub_accounts, server_state))
        .or(core_req!(DeleteSubAccountRequest, ServerState::delete_sub_account, server_state))
        .or(core_req!(ChangeDocRequestV2, ServerState::change_doc_v2, server_state))
        .or(core_req!(UpsertRequestV2, ServerState::upsert_file_metadata_v2, server_state))
        .or(core_req!(GetDocRequest, ServerState::get_document, server_state))
        .or(core_req!(GetPublicKeyRequest, ServerState::get_public_key, server_state))
        .or(core_req!(GetUsernameRequest, ServerState::get_username, server_state))
        .or(core_req!(GetUsageRequest, ServerState::get_usage, server_state))
        .or(core_req!(GetFileIdsRequest, ServerState::get_file_ids, server_state))
        .or(core_req!(GetUpdatesRequestV2, ServerState::get_updates_v2, server_state))
        .or(core_req!(
            UpgradeAccountGooglePlayRequest,
            ServerState::upgrade_account_google_play,
            server_state
        ))
        .or(core_req!(StripeCheckoutRequest, ServerState::stripe_checkout, server_state))
        .or(core_req!(StripeBillingPortalRequest, ServerState::stripe_billing_portal, server_state))
        .or(core_req!(
            UpgradeAccountAppStoreRequest,
            ServerState::upgrade_account_app_store,
            server_state
        ))
        .or(core_req!(CancelSubscriptionRequest, ServerState::cancel_subscription, server_state))
        .or(core_req!(GetSubscriptionInfoRequest, ServerState::get_subscription_info, server_state))
        .or(core_req!(
            GetSubscriptionInfoRequestV2,
            ServerState::get_subscription_info_v2,
            server_state
        ))
        .or(core_req!(DeleteAccountRequest, ServerState::delete_account, server_state))
        .or(core_req!(UpsertDebugInfoRequest, ServerState::upsert_debug_info, server_state))
        .or(core_req!(
            AdminDisappearAccountRequest,
            ServerState::admin_disappear_account,
            server_state
        ))
        .or(core_req!(AdminDisappearFileRequest, ServerState::admin_disappear_file, server_state))
        .or(core_req!(AdminListUsersRequest, ServerState::admin_list_users, server_state))
        .or(core_req!(
            AdminGetAccountInfoRequest,
            ServerState::admin_get_account_info,
            server_state
        ))
        .or(core_req!(
            AdminValidateAccountRequest,
            ServerState::admin_validate_account,
            server_state
        ))
        .or(core_req!(AdminValidateServerRequest, ServerState::admin_validate_server, server_state))
        .or(core_req!(AdminFileInfoRequest, ServerState::admin_file_info, server_state))
        .or(core_req!(AdminRebuildIndexRequest, ServerState::admin_rebuild_index, server_state))
        .or(core_req!(AdminSetUserTierRequest, ServerState::admin_set_user_tier, server_state))
        .or(core_req!(AdminSyncStripeRequest, ServerState::admin_sync_stripe, server_state))
        .map(warp::Reply::into_response)
        .boxed()
}

/// Card payments moved to Stripe's checkout page; apps that still send card numbers are told
/// to update.
pub fn retired_card_upgrade()
-> impl Filter<Extract = (impl warp::Reply,), Error = Rejection> + Clone {
    method(Method::POST)
        .and(warp::path("upgrade-account-stripe"))
        .and(warp::path::end())
        .and(warp::header::optional::<String>(lb_rs::model::wire::WIRE_FORMAT_HEADER))
        .map(|wire_format: Option<String>| {
            let body = WireFormat::from_header(wire_format.as_deref())
                .serialize::<Result<(), ErrorWrapper<()>>>(&Err(ErrorWrapper::ClientUpdateRequired))
                .unwrap_or_default();
            build_response(body, StatusCode::BAD_REQUEST)
        })
}

pub fn build_info() -> impl Filter<Extract = (impl warp::Reply,), Error = warp::Rejection> + Clone {
    warp::get()
        .and(warp::path(&GetBuildInfoRequest::ROUTE[1..]))
        .map(|| {
            let span = span!(
                Level::INFO,
                "matched_request",
                method = &GetBuildInfoRequest::METHOD.as_str(),
                route = &GetBuildInfoRequest::ROUTE,
            );
            let _enter = span.enter();
            let timer = router_service::HTTP_REQUEST_DURATION_HISTOGRAM
                .with_label_values(&[GetBuildInfoRequest::ROUTE])
                .start_timer();
            let resp = get_build_info();
            info!("request processed successfully");
            let resp = warp::reply::json(&resp);
            timer.observe_duration();
            resp
        })
}

pub fn get_metrics() -> impl Filter<Extract = (impl warp::Reply,), Error = warp::Rejection> + Clone
{
    warp::get().and(warp::path("metrics")).map(|| {
        let span = span!(Level::INFO, "matched_request", method = "GET", route = "/metrics",);
        let _enter = span.enter();
        match TextEncoder::new().encode_to_string(prometheus::gather().as_slice()) {
            Ok(metrics) => {
                info!("request processed successfully");
                metrics
            }
            Err(err) => {
                error!("Error preparing response for prometheus: {:?}", err);
                String::new()
            }
        }
    })
}

static STRIPE_WEBHOOK_ROUTE: &str = "stripe-webhooks";

pub fn stripe_webhooks<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> impl Filter<Extract = (impl warp::Reply + use<S, A, G, D>,), Error = warp::Rejection>
+ Clone
+ use<S, A, G, D>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    let cloned_state = server_state.clone();

    warp::post()
        .and(warp::path(STRIPE_WEBHOOK_ROUTE))
        .and(warp::any().map(move || cloned_state.clone()))
        .and(warp::body::bytes())
        .and(warp::header::header("Stripe-Signature"))
        .then(
            |state: Arc<ServerState<S, A, G, D>>, request: Bytes, stripe_sig: HeaderValue| async move {
                let span = span!(
                    Level::INFO,
                    "matched_request",
                    method = "POST",
                    route = format!("/{STRIPE_WEBHOOK_ROUTE}").as_str()
                );
                let _enter = span.enter();
                info!("webhook routed");
                let response = span
                    .in_scope(|| ServerState::stripe_webhooks(&state, request, stripe_sig))
                    .await;

                match response {
                    Ok(_) => warp::reply::with_status("".to_string(), StatusCode::OK),
                    Err(e) => {
                        error!("{:?}", e);

                        let status_code = match e {
                            ServerError::ClientError(StripeWebhookError::InvalidBody(_))
                            | ServerError::ClientError(StripeWebhookError::InvalidHeader(_))
                            | ServerError::ClientError(StripeWebhookError::ParseError(_)) => {
                                StatusCode::BAD_REQUEST
                            }
                            ServerError::InternalError(_) => StatusCode::INTERNAL_SERVER_ERROR,
                        };

                        warp::reply::with_status("".to_string(), status_code)
                    }
                }
            },
        )
}

static PLAY_WEBHOOK_ROUTE: &str = "google_play_notification_webhook";

pub fn google_play_notification_webhooks<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> impl Filter<Extract = (impl warp::Reply + use<S, A, G, D>,), Error = warp::Rejection>
+ Clone
+ use<S, A, G, D>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    let cloned_state = server_state.clone();

    warp::post()
        .and(warp::path(PLAY_WEBHOOK_ROUTE))
        .and(warp::any().map(move || cloned_state.clone()))
        .and(warp::body::bytes())
        .and(warp::query::query::<HashMap<String, String>>())
        .then(
            |state: Arc<ServerState<S, A, G, D>>,
             request: Bytes,
             query_parameters: HashMap<String, String>| async move {
                let span = span!(
                    Level::INFO,
                    "matched_request",
                    method = "POST",
                    route = format!("/{PLAY_WEBHOOK_ROUTE}").as_str()
                );
                let _enter = span.enter();
                info!("webhook routed");
                let response = span
                    .in_scope(|| state.google_play_notification_webhooks(request, query_parameters))
                    .await;
                match response {
                    Ok(_) => warp::reply::with_status("".to_string(), StatusCode::OK),
                    Err(e) => {
                        error!("{:?}", e);

                        let status_code = match e {
                            ServerError::ClientError(GooglePlayWebhookError::InvalidToken)
                            | ServerError::ClientError(
                                GooglePlayWebhookError::CannotRetrieveData,
                            )
                            | ServerError::ClientError(
                                GooglePlayWebhookError::CannotDecodePubSubData(_),
                            ) => StatusCode::BAD_REQUEST,
                            ServerError::ClientError(
                                GooglePlayWebhookError::CannotRetrieveUserInfo,
                            )
                            | ServerError::ClientError(
                                GooglePlayWebhookError::CannotRetrievePublicKey,
                            )
                            | ServerError::ClientError(GooglePlayWebhookError::CannotParseTime)
                            | ServerError::InternalError(_) => StatusCode::INTERNAL_SERVER_ERROR,
                        };

                        warp::reply::with_status("".to_string(), status_code)
                    }
                }
            },
        )
}

static APP_STORE_WEBHOOK_ROUTE: &str = "app_store_notification_webhook";
pub fn app_store_notification_webhooks<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> impl Filter<Extract = (impl warp::Reply + use<S, A, G, D>,), Error = warp::Rejection>
+ Clone
+ use<S, A, G, D>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    let cloned_state = server_state.clone();

    warp::post()
        .and(warp::path(APP_STORE_WEBHOOK_ROUTE))
        .and(warp::any().map(move || cloned_state.clone()))
        .and(warp::body::bytes())
        .then(|state: Arc<ServerState<S, A, G, D>>, body: Bytes| async move {
            let span = span!(
                Level::INFO,
                "matched_request",
                method = "POST",
                route = format!("/{APP_STORE_WEBHOOK_ROUTE}").as_str()
            );
            let _enter = span.enter();
            info!("webhook routed");
            let response = span
                .in_scope(|| state.app_store_notification_webhook(body))
                .await;

            match response {
                Ok(_) => warp::reply::with_status("".to_string(), StatusCode::OK),
                Err(e) => {
                    error!("{:?}", e);

                    let status_code = match e {
                        ServerError::ClientError(AppStoreNotificationError::InvalidJWS) => {
                            StatusCode::BAD_REQUEST
                        }
                        ServerError::InternalError(_) => StatusCode::INTERNAL_SERVER_ERROR,
                    };

                    warp::reply::with_status("".to_string(), status_code)
                }
            }
        })
}

pub fn method(name: Method) -> impl Filter<Extract = (), Error = Rejection> + Clone {
    warp::method()
        .and(warp::any().map(move || name.clone()))
        .and_then(|request: Method, intention: Method| async move {
            if request == intention { Ok(()) } else { Err(reject::not_found()) }
        })
        .untuple_one()
}

pub fn deserialize_and_check<Req>(
    config: &Config, request: Bytes, version: &Option<String>, wire_format: WireFormat,
    request_time: lb_rs::model::clock::Timestamp,
) -> Result<RequestWrapper<Req>, ErrorWrapper<Req::Error>>
where
    Req: Request + DeserializeOwned + Serialize,
{
    handle_version_header::<Req>(config, version)?;

    let request = wire_format.deserialize(request.as_ref()).map_err(|err| {
        warn!("Request parsing failure ({:?}): {}", wire_format, err);
        ErrorWrapper::<Req::Error>::BadRequest
    })?;

    verify_auth(config, &request, request_time).map_err(|err| match err.kind {
        LbErrKind::Sign(SignError::SignatureExpired(_))
        | LbErrKind::Sign(SignError::SignatureInTheFuture(_)) => {
            warn!("expired auth");
            ErrorWrapper::<Req::Error>::ExpiredAuth
        }
        _ => {
            warn!("invalid auth");
            ErrorWrapper::<Req::Error>::InvalidAuth
        }
    })?;

    Ok(request)
}
