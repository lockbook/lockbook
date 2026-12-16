use crate::billing::app_store_client::AppStoreClient;
use crate::billing::billing_service::*;
use crate::billing::google_play_client::GooglePlayClient;
use crate::billing::stripe_client::StripeClient;
use crate::config::Config;
use crate::document_service::DocumentService;
use crate::guard::ServerTx;
use crate::schema::{Client, ServerDb};
use crate::utils::get_build_info;
use crate::{
    RequestContext, ServerError, ServerState, handle_version_header, router_service, verify_auth,
};
use futures::StreamExt;
use lazy_static::lazy_static;
use lb_rs::model::api::{ErrorWrapper, Request, RequestWrapper, *};
use lb_rs::model::clock::{Timestamp, get_time};
use lb_rs::model::errors::{LbErrKind, SignError};
use lb_rs::model::file_metadata::Owner;
use lb_rs::model::wire::{CLIENT_HEADER, OS_HEADER, WIRE_FORMAT_HEADER, WireFormat};
use prometheus::{
    CounterVec, HistogramVec, TextEncoder, register_counter_vec, register_histogram_vec,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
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

const LIVE_KEEP_ALIVE: Duration = Duration::from_secs(2);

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

trait Handler<'a, State: 'a, Req: Request> {
    type Future: Future<Output = Result<Req::Response, ServerError<Req::Error>>> + Send + 'a;

    fn call(&self, state: &'a State, context: RequestContext<Req>) -> Self::Future;
}

impl<'a, State: 'a, Req: Request, F, Fut> Handler<'a, State, Req> for F
where
    F: Fn(&'a State, RequestContext<Req>) -> Fut,
    Fut: Future<Output = Result<Req::Response, ServerError<Req::Error>>> + Send + 'a,
{
    type Future = Fut;

    fn call(&self, state: &'a State, context: RequestContext<Req>) -> Fut {
        self(state, context)
    }
}

fn core_req<Req, H, S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>, handler: H,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)>
where
    Req: Request + DeserializeOwned + Send,
    Req::Response: Serialize,
    Req::Error: Serialize,
    H: for<'a> Handler<'a, ServerState<S, A, G, D>, Req> + Copy + Send + Sync + 'static,
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    let state = server_state.clone();

    method(Req::METHOD)
        .and(warp::path(&Req::ROUTE[1..]))
        .and(warp::any().map(lb_rs::model::clock::get_time)) // Capture time before body
        .and(warp::body::bytes())
        .and(warp::header::optional::<String>("Accept-Version"))
        .and(warp::header::optional::<String>(WIRE_FORMAT_HEADER))
        .and(warp::header::optional::<String>(OS_HEADER))
        .and(warp::header::optional::<String>(CLIENT_HEADER))
        .and(warp::filters::addr::remote())
        .then(
            move |request_time: lb_rs::model::clock::Timestamp,
                  body: Bytes,
                  version: Option<String>,
                  wire_format: Option<String>,
                  os: Option<String>,
                  client_type: Option<String>,
                  ip: Option<SocketAddr>| {
                let state = state.clone();
                let wire_format = WireFormat::from_header(wire_format.as_deref());
                let os_label = normalize_os(os.as_deref());
                let client_label = normalize_client_type(client_type.as_deref());
                CLIENT_OS_COUNTER.with_label_values(&[os_label]).inc();
                CLIENT_TYPE_COUNTER.with_label_values(&[client_label]).inc();
                let matched_span = span!(
                    Level::INFO,
                    "matched_request",
                    http.method = Req::METHOD.as_str(),
                    http.url = Req::ROUTE,
                    http.remote_ip = ip
                        .map(|ip| ip.to_string())
                        .unwrap_or_else(|| String::from("unsupported")),
                    core_version = version.as_deref().unwrap_or("not-present"),
                    wire_format = wire_format.as_str(),
                    os = os.as_deref().unwrap_or("not-present"),
                    client_type = client_type.as_deref().unwrap_or("not-present"),
                );

                async move {
                    if ip.is_none() {
                        error!("ip not present in request");
                    }
                    let timer = HTTP_REQUEST_DURATION_HISTOGRAM
                        .with_label_values(&[Req::ROUTE])
                        .start_timer();

                    let request: RequestWrapper<Req> = match deserialize_and_check(
                        &state.config,
                        body,
                        &version,
                        wire_format,
                        request_time,
                    ) {
                        Ok(request) => request,
                        Err(err) => {
                            warn!("request failed to parse: {:?}", err);
                            return respond::<Req::Response, _>(
                                wire_format,
                                &Err(err),
                                StatusCode::BAD_REQUEST,
                            );
                        }
                    };

                    let public_key = request.signed_request.public_key;
                    let username = {
                        let mut db = state.index_db.lock().await;
                        match db
                            .schema
                            .accounts
                            .get(&Owner(public_key))
                            .map(|account| account.username.clone())
                        {
                            Some(username) => {
                                record_client(
                                    &mut db,
                                    Owner(public_key),
                                    os_label,
                                    client_label,
                                    version.as_deref().unwrap_or_default(),
                                );
                                username
                            }
                            None => "~unknown~".to_string(),
                        }
                    };

                    let verified_span = span!(
                        Level::INFO,
                        "verified_request_signature",
                        username = username.as_str(),
                        public_key = base64::encode(public_key.serialize_compressed()).as_str()
                    );
                    let context = RequestContext {
                        request: request.signed_request.timestamped_value.value,
                        public_key,
                        ip,
                    };

                    async move {
                        let (result, status) = match handler.call(&state, context).await {
                            Ok(response) => (Ok(response), StatusCode::OK),
                            Err(ServerError::ClientError(e)) => {
                                (Err(ErrorWrapper::Endpoint(e)), StatusCode::BAD_REQUEST)
                            }
                            Err(ServerError::InternalError(e)) => {
                                error!("internal: {e}");
                                (
                                    Err(ErrorWrapper::InternalError),
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                )
                            }
                        };
                        let response = respond(wire_format, &result, status);
                        let status = response.status();
                        let log = format!("{status} {} {username}", Req::ROUTE);
                        log_response(status, timer.stop_and_record(), &log);
                        response
                    }
                    .instrument(verified_span)
                    .await
                }
                .instrument(matched_span)
            },
        )
        .boxed()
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

fn respond<T: Serialize, E: Serialize>(
    wire_format: WireFormat, result: &Result<T, ErrorWrapper<E>>, status: StatusCode,
) -> warp::reply::Response {
    match wire_format.serialize(result) {
        Ok(body) => build_response(body, status),
        Err(e) => {
            error!("response serialize failed in {:?}: {e}", wire_format);
            let body = wire_format
                .serialize::<Result<(), ErrorWrapper<()>>>(&Err(ErrorWrapper::InternalError))
                .unwrap_or_default();
            build_response(body, StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

fn log_response(status: StatusCode, latency: f64, log: &str) {
    match status {
        StatusCode::OK => info!(http.latency = latency, http.status = status.as_u16(), "{log}"),
        StatusCode::BAD_REQUEST => {
            warn!(http.latency = latency, http.status = status.as_u16(), "{log}")
        }
        _ => error!(http.latency = latency, http.status = status.as_u16(), "{log}"),
    }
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
    account_routes(server_state)
        .or(file_routes(server_state))
        .or(doc_routes(server_state))
        .or(billing_routes(server_state))
        .or(admin_routes(server_state))
        .map(warp::Reply::into_response)
        .boxed()
}

fn account_routes<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    core_req(server_state, ServerState::new_account_v2)
        .or(core_req(server_state, ServerState::new_sub_account))
        .or(core_req(server_state, ServerState::list_sub_accounts))
        .or(core_req(server_state, ServerState::delete_sub_account))
        .or(core_req(server_state, ServerState::delete_account))
        .or(core_req(server_state, ServerState::get_public_key))
        .or(core_req(server_state, ServerState::get_username))
        .or(core_req(server_state, ServerState::get_usage))
        .or(core_req(server_state, ServerState::upsert_debug_info))
        .map(warp::Reply::into_response)
        .boxed()
}

fn file_routes<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    core_req(server_state, ServerState::upsert_file_metadata_v2)
        .or(core_req(server_state, ServerState::change_doc_v2))
        .or(core_req(server_state, ServerState::get_document))
        .or(core_req(server_state, ServerState::get_file_ids))
        .or(core_req(server_state, ServerState::get_updates_v2))
        .map(warp::Reply::into_response)
        .boxed()
}

fn doc_routes<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    core_req(server_state, ServerState::put_doc_chunk)
        .or(core_req(server_state, ServerState::get_doc_chunk))
        .or(core_req(server_state, ServerState::push_doc_entry))
        .or(core_req(server_state, ServerState::get_doc_log))
        .or(core_req(server_state, ServerState::doc_signal))
        .or(doc_events(server_state))
        .or(doc_live(server_state))
        .map(warp::Reply::into_response)
        .boxed()
}

fn billing_routes<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    core_req(server_state, ServerState::upgrade_account_google_play)
        .or(core_req(server_state, ServerState::upgrade_account_app_store))
        .or(core_req(server_state, ServerState::stripe_checkout))
        .or(core_req(server_state, ServerState::stripe_billing_portal))
        .or(core_req(server_state, ServerState::cancel_subscription))
        .or(core_req(server_state, ServerState::get_subscription_info))
        .or(core_req(server_state, ServerState::get_subscription_info_v2))
        .map(warp::Reply::into_response)
        .boxed()
}

fn admin_routes<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    core_req(server_state, ServerState::admin_disappear_account)
        .or(core_req(server_state, ServerState::admin_disappear_file))
        .or(core_req(server_state, ServerState::admin_list_users))
        .or(core_req(server_state, ServerState::admin_get_account_info))
        .or(core_req(server_state, ServerState::admin_validate_account))
        .or(core_req(server_state, ServerState::admin_validate_server))
        .or(core_req(server_state, ServerState::admin_file_info))
        .or(core_req(server_state, ServerState::admin_rebuild_index))
        .or(core_req(server_state, ServerState::admin_set_user_tier))
        .or(core_req(server_state, ServerState::admin_sync_stripe))
        .map(warp::Reply::into_response)
        .boxed()
}

fn doc_events<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    let state = server_state.clone();
    method(DocEventsRequest::METHOD)
        .and(warp::path(&DocEventsRequest::ROUTE[1..]))
        .and(warp::any().map(get_time))
        .and(warp::body::bytes())
        .and(warp::header::optional::<String>("Accept-Version"))
        .and(warp::header::optional::<String>(WIRE_FORMAT_HEADER))
        .then(move |time: Timestamp, body: Bytes, version: Option<String>, wire: Option<String>| {
            let state = state.clone();
            async move {
                let wire = WireFormat::from_header(wire.as_deref());
                let request = match deserialize_and_check::<DocEventsRequest>(
                    &state.config,
                    body,
                    &version,
                    wire,
                    time,
                ) {
                    Ok(request) => request,
                    Err(err) => {
                        warn!("doc events request rejected: {:?}", err);
                        return respond::<(), _>(wire, &Err(err), StatusCode::BAD_REQUEST);
                    }
                };
                let pk = request.signed_request.public_key;
                match state.may_use_v3(&pk).await {
                    Ok(()) => {}
                    Err(ServerError::ClientError(e)) => {
                        let err = ErrorWrapper::Endpoint(e);
                        return respond::<(), _>(wire, &Err(err), StatusCode::BAD_REQUEST);
                    }
                    Err(ServerError::InternalError(e)) => {
                        error!("internal: {e}");
                        let err = ErrorWrapper::<DocLogError>::InternalError;
                        return respond::<(), _>(
                            wire,
                            &Err(err),
                            StatusCode::INTERNAL_SERVER_ERROR,
                        );
                    }
                }
                let events = state.doc_events.subscribe(Owner(pk));
                let events = events.map(|event| warp::sse::Event::default().json_data(event));
                let reply = warp::sse::reply(warp::sse::keep_alive().stream(events));
                warp::Reply::into_response(reply)
            }
        })
        .boxed()
}

fn doc_live<S, A, G, D>(
    server_state: &Arc<ServerState<S, A, G, D>>,
) -> warp::filters::BoxedFilter<(warp::reply::Response,)>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    let state = server_state.clone();
    method(DocLiveRequest::METHOD)
        .and(warp::path(&DocLiveRequest::ROUTE[1..]))
        .and(warp::any().map(get_time))
        .and(warp::body::bytes())
        .and(warp::header::optional::<String>("Accept-Version"))
        .and(warp::header::optional::<String>(WIRE_FORMAT_HEADER))
        .then(move |time: Timestamp, body: Bytes, version: Option<String>, wire: Option<String>| {
            let state = state.clone();
            async move {
                let wire = WireFormat::from_header(wire.as_deref());
                let request = deserialize_and_check::<DocLiveRequest>(
                    &state.config,
                    body,
                    &version,
                    wire,
                    time,
                );
                let joined = match request {
                    Ok(request) => {
                        let context = RequestContext {
                            public_key: request.signed_request.public_key,
                            request: request.signed_request.timestamped_value.value,
                            ip: None,
                        };
                        let joined = state.doc_live(context).await;
                        joined.map_err(|err| format!("{err:?}"))
                    }
                    Err(err) => Err(format!("{err:?}")),
                };
                match joined {
                    Ok(messages) => {
                        let messages =
                            messages.map(|message| warp::sse::Event::default().json_data(message));
                        let keep_alive = warp::sse::keep_alive().interval(LIVE_KEEP_ALIVE);
                        warp::Reply::into_response(warp::sse::reply(keep_alive.stream(messages)))
                    }
                    Err(err) => {
                        warn!("doc live request rejected: {err}");
                        build_response(vec![], StatusCode::BAD_REQUEST)
                    }
                }
            }
        })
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
