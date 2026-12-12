use crate::model::ValidationFailure;
use crate::model::account::{Account, Username};
use crate::model::crypto::*;
use crate::model::doc_entry::DocEntry;
use crate::model::file_metadata::{DocumentHmac, FileDiff, Owner};
use crate::model::pubkey::PublicKey;
use crate::model::signed_file::SignedFile;
use crate::service::debug::DebugInfo;
use http::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::str::FromStr;
use uuid::Uuid;

use super::server_meta::ServerMeta;
use super::signed_meta::SignedMeta;

pub const FREE_TIER_USAGE_SIZE: u64 = 25000000;
pub const PREMIUM_TIER_USAGE_SIZE: u64 = 30000000000;
/// a fee of 1000 bytes allows 1000 file creations under the free tier.
pub const METADATA_FEE: u64 = 1000;

pub trait Request: Serialize + 'static {
    type Response: Debug + DeserializeOwned + Clone;
    type Error: Debug + DeserializeOwned + Clone;
    const METHOD: Method;
    const ROUTE: &'static str;
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct RequestWrapper<T: Request> {
    pub signed_request: ECSigned<T>,
    pub client_version: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum ErrorWrapper<E> {
    Endpoint(E),
    ClientUpdateRequired,
    InvalidAuth,
    ExpiredAuth,
    InternalError,
    BadRequest,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct UpsertRequestV2 {
    pub updates: Vec<FileDiff<SignedMeta>>,
}

impl Request for UpsertRequestV2 {
    type Response = ();

    type Error = UpsertError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/upsert-file-metadata-v2";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum UpsertError {
    /// Arises during a call to upsert, when the caller does not have the correct old version of the
    /// File they're trying to modify
    OldVersionIncorrect,

    /// Arises during a call to upsert, when the old file is not known to the server
    OldFileNotFound,

    /// Arises during a call to upsert, when the caller suggests that a file is new, but the id already
    /// exists
    OldVersionRequired,

    /// Arises during a call to upsert, when the person making the request is not an owner of the file
    /// or has not signed the update
    NotPermissioned,

    /// Arises during a call to upsert, when a diff's new.id != old.id
    DiffMalformed,

    /// Metas in upsert cannot contain changes to digest
    HmacModificationInvalid,

    /// Metas in upsert cannot contain changes to doc size
    SizeModificationInvalid,

    RootModificationInvalid,

    /// Found update to a deleted file
    DeletedFileUpdated,

    /// Over the User's Tier Limit
    UsageIsOverDataCap,

    /// Other misc validation failures
    Validation(ValidationFailure),
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct ChangeDocRequestV2 {
    pub diff: FileDiff<SignedMeta>,
    pub new_content: EncryptedDocument,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum ChangeDocError {
    HmacMissing,
    NewSizeIncorrect,
    DocumentNotFound,
    DocumentDeleted,
    NotPermissioned,
    OldVersionIncorrect,
    DiffMalformed,
    UsageIsOverDataCap,
}

impl Request for ChangeDocRequestV2 {
    type Response = ();
    type Error = ChangeDocError;
    const METHOD: Method = Method::PUT;
    const ROUTE: &'static str = "/change-document-content-v2";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetDocRequest {
    pub id: Uuid,
    pub hmac: DocumentHmac,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetDocumentResponse {
    pub content: EncryptedDocument,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetDocumentError {
    DocumentNotFound,
    NotPermissioned,
    BandwidthExceeded,
}

impl Request for GetDocRequest {
    type Response = GetDocumentResponse;
    type Error = GetDocumentError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-document";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum DocLogError {
    DocumentNotFound,
    DocumentDeleted,
    NotPermissioned,
    Behind { head: u64 },
    BaseMismatch,
    WrongDocument,
    ChunksMissing(Vec<DocumentHmac>),
    ChunkNotFound,
    ChunkTooLarge,
    BadSignature,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PutChunkRequest {
    pub id: Uuid,
    pub hmac: DocumentHmac,
    pub chunk: EncryptedDocument,
}

impl Request for PutChunkRequest {
    type Response = ();
    type Error = DocLogError;
    const METHOD: Method = Method::PUT;
    const ROUTE: &'static str = "/put-doc-chunk";
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GetChunkRequest {
    pub id: Uuid,
    pub hmac: DocumentHmac,
}

impl Request for GetChunkRequest {
    type Response = EncryptedDocument;
    type Error = DocLogError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-doc-chunk";
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PushDocRequest {
    pub id: Uuid,
    pub entries: Vec<DocEntry>,
}

impl Request for PushDocRequest {
    type Response = ();
    type Error = DocLogError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/push-doc-entry";
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GetDocLogRequest {
    pub id: Uuid,
    pub after: u64,
}

impl Request for GetDocLogRequest {
    type Response = Vec<DocEntry>;
    type Error = DocLogError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-doc-log";
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct DocEventsRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
pub struct DocEvent {
    pub id: Uuid,
    pub head: u64,
}

impl Request for DocEventsRequest {
    type Response = ();
    type Error = DocLogError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/doc-events";
}

pub type LiveSignal = AESEncrypted<Vec<u8>>;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct DocLiveRequest {
    pub id: Uuid,
    pub device: Uuid,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct LivePeer {
    pub owner: Owner,
    pub device: Uuid,
    pub signal: Option<LiveSignal>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum LiveMessage {
    Head(u64),
    Peers(Vec<LivePeer>),
    Signal(LivePeer),
}

impl Request for DocLiveRequest {
    type Response = ();
    type Error = DocLogError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/doc-live";
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct DocSignalRequest {
    pub id: Uuid,
    pub device: Uuid,
    pub signal: LiveSignal,
}

impl Request for DocSignalRequest {
    type Response = ();
    type Error = DocLogError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/doc-signal";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
pub enum PresenceActivity {
    Viewing,
    Editing,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct PeerPresence {
    pub username: String,
    pub file_id: Uuid,
    pub activity: PresenceActivity,
    pub cursor_offset: Option<usize>,
    pub selection_end: Option<usize>,
    pub updated_at_ms: i64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct PresenceHeartbeatRequest {
    /// `None` clears the caller's presence (e.g. switched to a private file or closed tabs).
    pub file_id: Option<Uuid>,
    pub activity: PresenceActivity,
    pub cursor_offset: Option<usize>,
    pub selection_end: Option<usize>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Default)]
pub struct PresenceHeartbeatResponse {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum PresenceError {
    Unauthenticated,
}

impl Request for PresenceHeartbeatRequest {
    type Response = PresenceHeartbeatResponse;
    type Error = PresenceError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/presence-heartbeat";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Default)]
pub struct PresenceEventsRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum PresenceEvent {
    Snapshot(Vec<PeerPresence>),
    Updated(PeerPresence),
    Removed { username: String },
}

impl Request for PresenceEventsRequest {
    type Response = ();
    type Error = PresenceError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/presence-events";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetPublicKeyRequest {
    pub username: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetPublicKeyResponse {
    pub key: PublicKey,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetPublicKeyError {
    InvalidUsername,
    UserNotFound,
}

impl Request for GetPublicKeyRequest {
    type Response = GetPublicKeyResponse;
    type Error = GetPublicKeyError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-public-key";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUsernameRequest {
    pub key: PublicKey,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUsernameResponse {
    pub username: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetUsernameError {
    UserNotFound,
}

impl Request for GetUsernameRequest {
    type Response = GetUsernameResponse;
    type Error = GetUsernameError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-username";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUsageRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUsageResponse {
    pub usages: Vec<FileUsage>,
    pub cap: u64,
}

impl GetUsageResponse {
    pub fn sum_server_usage(&self) -> u64 {
        self.usages.iter().map(|usage| usage.size_bytes).sum()
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
pub struct FileUsage {
    pub file_id: Uuid,
    pub size_bytes: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetUsageError {
    UserNotFound,
}

impl Request for GetUsageRequest {
    type Response = GetUsageResponse;
    type Error = GetUsageError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-usage";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetFileIdsRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetFileIdsResponse {
    pub ids: HashSet<Uuid>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetFileIdsError {
    UserNotFound,
}

impl Request for GetFileIdsRequest {
    type Response = GetFileIdsResponse;
    type Error = GetFileIdsError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-file-ids";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUpdatesRequestV2 {
    pub since_metadata_version: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct GetUpdatesResponse {
    pub as_of_metadata_version: u64,
    pub file_metadata: Vec<SignedFile>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct GetUpdatesResponseV2 {
    pub as_of_metadata_version: u64,
    pub file_metadata: Vec<SignedMeta>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetUpdatesError {
    UserNotFound,
}

impl Request for GetUpdatesRequestV2 {
    type Response = GetUpdatesResponseV2;
    type Error = GetUpdatesError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-updates-v2";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct NewAccountRequestV2 {
    pub username: Username,
    pub public_key: PublicKey,
    pub root_folder: SignedMeta,
}

impl NewAccountRequestV2 {
    pub fn new(account: &Account, root_folder: &SignedMeta) -> Self {
        let root_folder = root_folder.clone();
        NewAccountRequestV2 {
            username: account.username.clone(),
            public_key: account.public_key(),
            root_folder,
        }
    }
}

impl Request for NewAccountRequestV2 {
    type Response = NewAccountResponse;
    type Error = NewAccountError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/new-account-v2";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct NewAccountResponse {
    pub last_synced: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum NewAccountError {
    UsernameTaken,
    PublicKeyTaken,
    InvalidUsername,
    FileIdTaken,
    Disabled,
    RateLimited,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct NewSubAccountRequest {
    pub username: Username,
    pub public_key: PublicKey,
    pub root_folder: SignedMeta,
    pub counter: u32,
}

impl Request for NewSubAccountRequest {
    type Response = ();
    type Error = NewSubAccountError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/new-sub-account";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum NewSubAccountError {
    UsernameTaken,
    PublicKeyTaken,
    InvalidUsername,
    FileIdTaken,
    Disabled,
    RateLimited,
    NotPremium,
    NotPermissioned,
    CounterIncorrect,
    RootInvalid,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct ListSubAccountsRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct ListSubAccountsResponse {
    pub sub_accounts: Vec<SubAccountInfo>,
    pub next_counter: u32,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct SubAccountInfo {
    pub username: Username,
    pub public_key: PublicKey,
    pub counter: u32,
    pub usage: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum ListSubAccountsError {
    UserNotFound,
}

impl Request for ListSubAccountsRequest {
    type Response = ListSubAccountsResponse;
    type Error = ListSubAccountsError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/list-sub-accounts";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct DeleteSubAccountRequest {
    pub username: Username,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum DeleteSubAccountError {
    UserNotFound,
}

impl Request for DeleteSubAccountRequest {
    type Response = ();
    type Error = DeleteSubAccountError;
    const METHOD: Method = Method::DELETE;
    const ROUTE: &'static str = "/delete-sub-account";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetBuildInfoRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetBuildInfoError {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetBuildInfoResponse {
    pub build_version: String,
    pub git_commit_hash: String,
}

impl Request for GetBuildInfoRequest {
    type Response = GetBuildInfoResponse;
    type Error = GetBuildInfoError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-build-info";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct DeleteAccountRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum DeleteAccountError {
    UserNotFound,
}

impl Request for DeleteAccountRequest {
    type Response = ();
    type Error = DeleteAccountError;
    const METHOD: Method = Method::DELETE;
    const ROUTE: &'static str = "/delete-account";
}

/// Asks for a Stripe Checkout page where this account pays for Premium.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct StripeCheckoutRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct StripeCheckoutResponse {
    pub url: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum StripeCheckoutError {
    AlreadyPremium,
    ExistingRequestPending,
    UserNotFound,
    NotPermissioned,
}

impl Request for StripeCheckoutRequest {
    type Response = StripeCheckoutResponse;
    type Error = StripeCheckoutError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/stripe-checkout";
}

/// Asks for a Stripe billing page where this account manages its subscription.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct StripeBillingPortalRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct StripeBillingPortalResponse {
    pub url: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum StripeBillingPortalError {
    NotStripeCustomer,
    UserNotFound,
    NotPermissioned,
}

impl Request for StripeBillingPortalRequest {
    type Response = StripeBillingPortalResponse;
    type Error = StripeBillingPortalError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/stripe-billing-portal";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct UpgradeAccountGooglePlayRequest {
    pub purchase_token: String,
    pub account_id: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct UpgradeAccountGooglePlayResponse {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum UpgradeAccountGooglePlayError {
    AlreadyPremium,
    InvalidPurchaseToken,
    ExistingRequestPending,
    UserNotFound,
    NotPermissioned,
}

impl Request for UpgradeAccountGooglePlayRequest {
    type Response = UpgradeAccountGooglePlayResponse;
    type Error = UpgradeAccountGooglePlayError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/upgrade-account-google-play";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct UpgradeAccountAppStoreRequest {
    pub original_transaction_id: String,
    pub app_account_token: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct UpgradeAccountAppStoreResponse {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum UpgradeAccountAppStoreError {
    AppStoreAccountAlreadyLinked,
    AlreadyPremium,
    InvalidAuthDetails,
    ExistingRequestPending,
    UserNotFound,
    NotPermissioned,
}

impl Request for UpgradeAccountAppStoreRequest {
    type Response = UpgradeAccountAppStoreResponse;
    type Error = UpgradeAccountAppStoreError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/upgrade-account-app-store";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct CancelSubscriptionRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct CancelSubscriptionResponse {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum CancelSubscriptionError {
    NotPremium,
    AlreadyCanceled,
    UsageIsOverFreeTierDataCap,
    UserNotFound,
    ExistingRequestPending,
    CannotCancelForAppStore,
    NotPermissioned,
}

impl Request for CancelSubscriptionRequest {
    type Response = CancelSubscriptionResponse;
    type Error = CancelSubscriptionError;
    const METHOD: Method = Method::DELETE;
    const ROUTE: &'static str = "/cancel-subscription";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetSubscriptionInfoRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct SubscriptionInfo {
    pub payment_platform: PaymentPlatform,
    pub period_end: UnixTimeMillis,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
#[serde(tag = "tag")]
pub enum PaymentPlatform {
    Stripe { card_last_4_digits: String },
    GooglePlay { account_state: GooglePlayAccountState },
    AppStore { account_state: AppStoreAccountState },
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetSubscriptionInfoResponse {
    pub subscription_info: Option<SubscriptionInfo>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetSubscriptionInfoError {
    UserNotFound,
    NotPermissioned,
}

impl Request for GetSubscriptionInfoRequest {
    type Response = GetSubscriptionInfoResponse;
    type Error = GetSubscriptionInfoError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-subscription-info";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetSubscriptionInfoRequestV2 {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct SubscriptionInfoV2 {
    pub payment_platform: PaymentPlatformV2,
    pub period_end: UnixTimeMillis,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum PaymentPlatformV2 {
    Stripe { card_last_4_digits: String },
    GooglePlay { account_state: GooglePlayAccountState },
    AppStore { account_state: AppStoreAccountState },
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetSubscriptionInfoResponseV2 {
    pub subscription_info: Option<SubscriptionInfoV2>,
}

impl Request for GetSubscriptionInfoRequestV2 {
    type Response = GetSubscriptionInfoResponseV2;
    type Error = GetSubscriptionInfoError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-subscription-info-v2";
}

impl From<PaymentPlatformV2> for PaymentPlatform {
    fn from(v: PaymentPlatformV2) -> Self {
        match v {
            PaymentPlatformV2::Stripe { card_last_4_digits } => {
                PaymentPlatform::Stripe { card_last_4_digits }
            }
            PaymentPlatformV2::GooglePlay { account_state } => {
                PaymentPlatform::GooglePlay { account_state }
            }
            PaymentPlatformV2::AppStore { account_state } => {
                PaymentPlatform::AppStore { account_state }
            }
        }
    }
}

impl From<SubscriptionInfoV2> for SubscriptionInfo {
    fn from(v: SubscriptionInfoV2) -> Self {
        SubscriptionInfo { payment_platform: v.payment_platform.into(), period_end: v.period_end }
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct UpsertDebugInfoRequest {
    pub debug_info: DebugInfo,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum UpsertDebugInfoError {
    NotPermissioned,
}

impl Request for UpsertDebugInfoRequest {
    type Response = ();
    type Error = UpsertDebugInfoError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/upsert-debug-info";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminDisappearAccountRequest {
    pub username: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminDisappearAccountError {
    NotPermissioned,
    UserNotFound,
}

impl Request for AdminDisappearAccountRequest {
    type Response = ();
    type Error = AdminDisappearAccountError;
    const METHOD: Method = Method::DELETE;
    const ROUTE: &'static str = "/admin-disappear-account";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminDisappearFileRequest {
    pub id: Uuid,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminDisappearFileError {
    NotPermissioned,
    FileNonexistent,
    RootModificationInvalid,
}

impl Request for AdminDisappearFileRequest {
    type Response = ();
    type Error = AdminDisappearFileError;
    const METHOD: Method = Method::DELETE;
    const ROUTE: &'static str = "/admin-disappear-file";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminValidateAccountRequest {
    pub username: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Default)]
pub struct AdminValidateAccount {
    pub tree_validation_failures: Vec<ValidationFailure>,
    pub documents_missing_size: Vec<Uuid>,
    pub documents_missing_content: Vec<Uuid>,
}

impl AdminValidateAccount {
    pub fn is_empty(&self) -> bool {
        self.tree_validation_failures.is_empty()
            && self.documents_missing_content.is_empty()
            && self.documents_missing_size.is_empty()
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminValidateAccountError {
    NotPermissioned,
    UserNotFound,
}

impl Request for AdminValidateAccountRequest {
    type Response = AdminValidateAccount;
    type Error = AdminValidateAccountError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/admin-validate-account";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminValidateServerRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Default)]
pub struct AdminValidateServer {
    // accounts
    pub users_with_validation_failures: HashMap<Username, AdminValidateAccount>,
    // index integrity
    pub usernames_mapped_to_wrong_accounts: HashMap<String, String>,
    // mapped username -> account username
    pub usernames_mapped_to_nonexistent_accounts: HashMap<String, Owner>,
    pub usernames_unmapped_to_accounts: HashSet<String>,
    pub owners_mapped_to_unowned_files: HashMap<Owner, HashSet<Uuid>>,
    pub owners_mapped_to_nonexistent_files: HashMap<Owner, HashSet<Uuid>>,
    pub owners_unmapped_to_owned_files: HashMap<Owner, HashSet<Uuid>>,
    pub owners_unmapped: HashSet<Owner>,
    pub sharees_mapped_to_unshared_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_mapped_to_nonexistent_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_mapped_for_owned_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_mapped_for_deleted_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_unmapped_to_shared_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_unmapped: HashSet<Owner>,
    pub files_mapped_as_parent_to_non_children: HashMap<Uuid, HashSet<Uuid>>,
    pub files_mapped_as_parent_to_nonexistent_children: HashMap<Uuid, HashSet<Uuid>>,
    pub files_mapped_as_parent_to_self: HashSet<Uuid>,
    pub files_unmapped_as_parent_to_children: HashMap<Uuid, HashSet<Uuid>>,
    pub files_unmapped_as_parent: HashSet<Uuid>,
    pub files_mapped_to_non_attachments: HashMap<Uuid, HashSet<Uuid>>,
    pub files_unmapped_to_attachments: HashMap<Uuid, HashSet<Uuid>>,
    pub sizes_mapped_for_files_without_hmac: HashSet<Uuid>,
    pub sizes_mapped_for_nonexistent_files: HashSet<Uuid>,
    pub sizes_unmapped_for_files_with_hmac: HashSet<Uuid>,
    // document presence
    pub files_with_hmacs_and_no_contents: HashSet<Uuid>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminValidateServerError {
    NotPermissioned,
}

impl Request for AdminValidateServerRequest {
    type Response = AdminValidateServer;
    type Error = AdminValidateServerError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/admin-validate-server";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminListUsersRequest {
    pub filter: Option<AccountFilter>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AccountFilter {
    Premium,
    AppStorePremium,
    StripePremium,
    GooglePlayPremium,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminListUsersResponse {
    pub users: Vec<Username>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminListUsersError {
    NotPermissioned,
}

impl Request for AdminListUsersRequest {
    type Response = AdminListUsersResponse;
    type Error = AdminListUsersError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/admin-list-users";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminGetAccountInfoRequest {
    pub identifier: AccountIdentifier,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AccountIdentifier {
    PublicKey(PublicKey),
    Username(Username),
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminGetAccountInfoResponse {
    pub account: AccountInfo,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AccountInfo {
    pub username: String,
    pub root: Option<Uuid>,
    pub payment_platform: Option<PaymentPlatformV2>,
    pub usage: String,
    pub created: Option<UnixTimeMillis>,
    pub last_seen: Option<UnixTimeMillis>,
    pub deleted: bool,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminGetAccountInfoError {
    UserNotFound,
    NotPermissioned,
}

impl Request for AdminGetAccountInfoRequest {
    type Response = AdminGetAccountInfoResponse;
    type Error = AdminGetAccountInfoError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/admin-get-account-info";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminFileInfoRequest {
    pub id: Uuid,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct AdminFileInfoResponse {
    pub file: ServerMeta,
    pub ancestors: Vec<ServerMeta>,
    pub descendants: Vec<ServerMeta>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminFileInfoError {
    NotPermissioned,
    FileNonexistent,
}

impl Request for AdminFileInfoRequest {
    type Response = AdminFileInfoResponse;
    type Error = AdminFileInfoError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/admin-file-info";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminSetUserTierInfo {
    Stripe {
        customer_id: String,
        customer_name: Uuid,
        payment_method_id: String,
        last_4: String,
        subscription_id: String,
        expiration_time: UnixTimeMillis,
        account_state: StripeAccountState,
    },

    GooglePlay {
        purchase_token: String,
        expiration_time: UnixTimeMillis,
        account_state: GooglePlayAccountState,
    },

    AppStore {
        account_token: String,
        original_transaction_id: String,
        expiration_time: UnixTimeMillis,
        account_state: AppStoreAccountState,
    },

    Free,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminSetUserTierRequest {
    pub username: String,
    pub info: AdminSetUserTierInfo,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct AdminSetUserTierResponse {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminSetUserTierError {
    UserNotFound,
    NotPermissioned,
    ExistingRequestPending,
}

impl Request for AdminSetUserTierRequest {
    type Response = AdminSetUserTierResponse;
    type Error = AdminSetUserTierError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/admin-set-user-tier";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminStripeSnapshot {
    pub subscription_id: String,
    pub last_4: String,
    pub expiration_time: UnixTimeMillis,
    pub account_state: StripeAccountState,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminStripeAccountStatus {
    /// Cached DB matches Stripe's live subscription state.
    InSync,
    /// Cached DB differs from Stripe; when `apply` is true, DB was updated to `stripe`.
    Drifted { cached: Option<AdminStripeSnapshot>, stripe: Option<AdminStripeSnapshot> },
    /// Account is currently Premium on App Store or Google Play; never overwritten.
    OtherPlatformPremium { stripe: Option<AdminStripeSnapshot> },
    /// Stripe lookup or billing lock failed for this customer.
    Error(String),
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminStripeAccountCheck {
    pub username: String,
    pub customer_id: String,
    pub status: AdminStripeAccountStatus,
}

/// Checks cached Stripe billing against live Stripe, and when `apply` is true, updates the DB.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminSyncStripeRequest {
    /// One account to check/sync, or `None` for every account with a Stripe customer ID.
    pub username: Option<String>,
    /// `false` = read-only diff; `true` = write drifted accounts from Stripe.
    pub apply: bool,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct AdminSyncStripeResponse {
    pub results: Vec<AdminStripeAccountCheck>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AdminSyncStripeError {
    NotPermissioned,
    UserNotFound,
    NotStripeCustomer,
}

impl Request for AdminSyncStripeRequest {
    type Response = AdminSyncStripeResponse;
    type Error = AdminSyncStripeError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/admin-sync-stripe";
}

// number of milliseconds that have elapsed since the unix epoch
pub type UnixTimeMillis = u64;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, Clone, Copy)]
pub enum ServerIndex {
    OwnedFiles,
    SharedFiles,
    FileChildren,
    FileAttachments,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct AdminRebuildIndexRequest {
    pub index: ServerIndex,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum AdminRebuildIndexError {
    NotPermissioned,
}

impl Request for AdminRebuildIndexRequest {
    type Response = ();
    type Error = AdminRebuildIndexError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/admin-rebuild-index";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum StripeAccountState {
    Ok,
    InvoiceFailed,
    Canceled,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GooglePlayAccountState {
    Ok,
    Canceled,
    GracePeriod,
    OnHold,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum AppStoreAccountState {
    Ok,
    GracePeriod,
    FailedToRenew,
    Expired,
}

impl FromStr for StripeAccountState {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "Ok" => Ok(StripeAccountState::Ok),
            "Canceled" => Ok(StripeAccountState::Canceled),
            "InvoiceFailed" => Ok(StripeAccountState::InvoiceFailed),
            _ => Err(()),
        }
    }
}

impl FromStr for GooglePlayAccountState {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "Ok" => Ok(GooglePlayAccountState::Ok),
            "Canceled" => Ok(GooglePlayAccountState::Canceled),
            "GracePeriod" => Ok(GooglePlayAccountState::GracePeriod),
            "OnHold" => Ok(GooglePlayAccountState::OnHold),
            _ => Err(()),
        }
    }
}

impl FromStr for AppStoreAccountState {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "Ok" => Ok(AppStoreAccountState::Ok),
            "Expired" => Ok(AppStoreAccountState::Expired),
            "GracePeriod" => Ok(AppStoreAccountState::GracePeriod),
            "FailedToRenew" => Ok(AppStoreAccountState::FailedToRenew),
            _ => Err(()),
        }
    }
}
