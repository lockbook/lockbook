use crate::ServerError::ClientError;
use crate::billing::app_store_client::AppStoreClient;
use crate::billing::billing_model::BillingPlatform;
use crate::billing::google_play_client::GooglePlayClient;
use crate::billing::stripe_client::StripeClient;
use crate::document_service::{DocumentService, stored};
use crate::guard::ServerTx;
use crate::schema::{Account, ServerV6};
use crate::utils::username_is_valid;
use crate::{RequestContext, ServerError, ServerState};
use lb_rs::model::account::Username;
use lb_rs::model::api::NewAccountError::{FileIdTaken, PublicKeyTaken, UsernameTaken};
use lb_rs::model::api::{
    AccountFilter, AccountIdentifier, AccountInfo, AdminDisappearAccountError,
    AdminDisappearAccountRequest, AdminGetAccountInfoError, AdminGetAccountInfoRequest,
    AdminGetAccountInfoResponse, AdminListUsersError, AdminListUsersRequest,
    AdminListUsersResponse, DeleteAccountError, DeleteAccountRequest, FileUsage, GetPublicKeyError,
    GetPublicKeyRequest, GetPublicKeyResponse, GetUsageError, GetUsageRequest, GetUsageResponse,
    GetUsernameError, GetUsernameRequest, GetUsernameResponse, METADATA_FEE, NewAccountError,
    NewAccountRequestV2, NewAccountResponse, PaymentPlatformV2,
};
use lb_rs::model::file_like::FileLike;
use lb_rs::model::file_metadata::Owner;
use lb_rs::model::server_meta::IntoServerMeta;
use lb_rs::model::server_tree::ServerTree;
use lb_rs::model::tree_like::TreeLike;
use lb_rs::model::usage::bytes_to_human;
use libsecp256k1::PublicKey;
use std::collections::HashSet;
use std::fmt::Debug;
use tracing::warn;

impl<S, A, G, D> ServerState<S, A, G, D>
where
    S: StripeClient,
    A: AppStoreClient,
    G: GooglePlayClient,
    D: DocumentService,
{
    pub async fn record_os(&self, owner: Owner, os: &str) {
        let mut db = self.index_db.lock().await;
        if !db.schema.accounts.contains_key(&owner)
            || db
                .schema
                .user_os
                .get(&owner)
                .is_some_and(|seen| seen.contains(os))
        {
            return;
        }
        let result = ServerTx::begin(&mut db).and_then(|mut tx| {
            tx.user_os.insert(owner, os.to_string())?;
            tx.end()
        });
        if let Err(err) = result {
            tracing::error!(?err, "could not record client os");
        }
    }

    /// Create a new account given a username, public_key, and root folder.
    /// Checks that username is valid, and that username, public_key and root_folder are new.
    /// Inserts all of these values into their respective keys along with the default free account tier size
    pub async fn new_account_v2(
        &self, mut context: RequestContext<NewAccountRequestV2>,
    ) -> Result<NewAccountResponse, ServerError<NewAccountError>> {
        context.request.username = context.request.username.to_lowercase();
        let request = &context.request;

        tracing::info!("new-account attempt username: {}", request.username);

        if !username_is_valid(&request.username) {
            return Err(ClientError(NewAccountError::InvalidUsername));
        }

        if !&self.config.features.new_accounts {
            return Err(ClientError(NewAccountError::Disabled));
        }

        if self.config.features.refuses(&request.root_folder) {
            return Err(internal!("new account root is V2 metadata"));
        }

        let mut guard = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut guard)?;
        let db = &mut *tx;
        let root = request
            .root_folder
            .clone()
            .add_time(self.clock.now().0 as u64);
        if let Some(ip) = context.ip {
            if !self.can_create_account(ip.ip()).await {
                return Err(ClientError(NewAccountError::RateLimited));
            }
        }

        if db.accounts.contains_key(&Owner(request.public_key)) {
            return Err(ClientError(PublicKeyTaken));
        }

        if db.usernames.contains_key(&request.username) {
            return Err(ClientError(UsernameTaken));
        }

        if db.metas.contains_key(root.id()) {
            return Err(ClientError(FileIdTaken));
        }

        if self.config.features.new_account_rate_limit {
            if let Some(ip) = context.ip {
                self.did_create_account(ip.ip()).await;
            }
        }

        let username = &request.username;
        let account = Account { username: username.clone(), billing_info: Default::default() };

        let owner = Owner(request.public_key);

        let mut owned_files = HashSet::new();
        owned_files.insert(*root.id());

        db.accounts.insert(owner, account)?;
        db.usernames.insert(username.clone(), owner)?;
        db.owned_files.insert(owner, *root.id())?;
        db.shared_files.create_key(owner)?;
        db.file_children.create_key(*root.id())?;
        db.metas.insert(*root.id(), root.clone())?;

        tx.end()?;

        Ok(NewAccountResponse { last_synced: root.version })
    }

    pub async fn get_public_key(
        &self, context: RequestContext<GetPublicKeyRequest>,
    ) -> Result<GetPublicKeyResponse, ServerError<GetPublicKeyError>> {
        let request = &context.request;
        self.public_key_from_username(&request.username).await
    }

    pub async fn public_key_from_username(
        &self, username: &str,
    ) -> Result<GetPublicKeyResponse, ServerError<GetPublicKeyError>> {
        self.index_db
            .lock()
            .await
            .schema
            .usernames
            .get(username)
            .map(|owner| Ok(GetPublicKeyResponse { key: owner.0 }))
            .unwrap_or(Err(ClientError(GetPublicKeyError::UserNotFound)))
    }

    pub async fn get_username(
        &self, context: RequestContext<GetUsernameRequest>,
    ) -> Result<GetUsernameResponse, ServerError<GetUsernameError>> {
        self.username_from_public_key(context.request.key).await
    }

    pub async fn username_from_public_key(
        &self, key: PublicKey,
    ) -> Result<GetUsernameResponse, ServerError<GetUsernameError>> {
        self.index_db
            .lock()
            .await
            .schema
            .accounts
            .get(&Owner(key))
            .map(|account| Ok(GetUsernameResponse { username: account.username.clone() }))
            .unwrap_or(Err(ClientError(GetUsernameError::UserNotFound)))
    }

    pub async fn get_usage(
        &self, context: RequestContext<GetUsageRequest>,
    ) -> Result<GetUsageResponse, ServerError<GetUsageError>> {
        let mut lock = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut lock)?;
        let db = &mut *tx;

        let cap = Self::get_cap(db, &context.public_key)?;
        let owner = Owner(context.public_key);

        let mut tree = ServerTree::new(
            owner,
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();

        let usages = tree
            .ids()
            .into_iter()
            .filter_map(|file_id| {
                if tree.calculate_deleted(&file_id).unwrap_or(true) {
                    return None;
                }
                let file = tree.find(&file_id).ok()?;
                if file.owner() != owner {
                    return None;
                }
                let file_size = file.doc_size().unwrap_or(0) as u64;
                Some(FileUsage { file_id, size_bytes: file_size + METADATA_FEE })
            })
            .collect();

        Ok(GetUsageResponse { usages, cap })
    }

    pub fn get_cap(
        db: &ServerV6, public_key: &PublicKey,
    ) -> Result<u64, ServerError<GetUsageHelperError>> {
        Ok(db
            .accounts
            .get(&Self::billed_owner(db, Owner(*public_key)))
            .ok_or(ServerError::ClientError(GetUsageHelperError::UserNotFound))?
            .billing_info
            .data_cap())
    }

    pub async fn delete_account(
        &self, context: RequestContext<DeleteAccountRequest>,
    ) -> Result<(), ServerError<DeleteAccountError>> {
        self.delete_account_helper(&context.public_key, false)
            .await?;

        Ok(())
    }

    pub async fn admin_disappear_account(
        &self, context: RequestContext<AdminDisappearAccountRequest>,
    ) -> Result<(), ServerError<AdminDisappearAccountError>> {
        let owner = {
            let db = &self.index_db.lock().await.schema;

            if !Self::is_admin::<AdminDisappearAccountError>(
                db,
                &context.public_key,
                &self.config.admin.admins,
            )? {
                return Err(ClientError(AdminDisappearAccountError::NotPermissioned));
            }

            let admin_username = db
                .accounts
                .get(&Owner(context.public_key))
                .cloned()
                .map(|account| account.username)
                .unwrap_or_else(|| "~unknown~".to_string());

            warn!("admin {} is disappearing account {}", admin_username, context.request.username);

            *db.usernames
                .get(&context.request.username)
                .ok_or(ClientError(AdminDisappearAccountError::UserNotFound))?
        };

        self.delete_account_helper(&owner.0, true).await?;

        Ok(())
    }

    pub async fn admin_list_users(
        &self, context: RequestContext<AdminListUsersRequest>,
    ) -> Result<AdminListUsersResponse, ServerError<AdminListUsersError>> {
        let (db, request) = (&self.index_db.lock().await.schema, &context.request);

        if !Self::is_admin::<AdminListUsersError>(
            db,
            &context.public_key,
            &self.config.admin.admins,
        )? {
            return Err(ClientError(AdminListUsersError::NotPermissioned));
        }

        let mut users: Vec<String> = vec![];

        for account in db.accounts.iter().map(|(_, value)| value) {
            match &request.filter {
                Some(filter) => match filter {
                    AccountFilter::Premium => {
                        if account.billing_info.is_premium() {
                            users.push(account.username.clone());
                        }
                    }
                    AccountFilter::AppStorePremium => match account.billing_info.billing_platform {
                        Some(BillingPlatform::AppStore(_)) if account.billing_info.is_premium() => {
                            users.push(account.username.clone());
                        }
                        _ => {}
                    },
                    AccountFilter::StripePremium => match account.billing_info.billing_platform {
                        Some(BillingPlatform::Stripe(_)) if account.billing_info.is_premium() => {
                            users.push(account.username.clone());
                        }
                        _ => {}
                    },
                    AccountFilter::GooglePlayPremium => match account.billing_info.billing_platform
                    {
                        Some(BillingPlatform::GooglePlay(_))
                            if account.billing_info.is_premium() =>
                        {
                            users.push(account.username.clone());
                        }
                        _ => {}
                    },
                },
                None => users.push(account.username.clone()),
            }
        }

        Ok(AdminListUsersResponse { users })
    }

    pub async fn admin_get_account_info(
        &self, context: RequestContext<AdminGetAccountInfoRequest>,
    ) -> Result<AdminGetAccountInfoResponse, ServerError<AdminGetAccountInfoError>> {
        let (mut lock, request) = (self.index_db.lock().await, &context.request);
        let mut tx = ServerTx::begin(&mut lock)?;
        let db = &mut *tx;

        if !Self::is_admin::<AdminGetAccountInfoError>(
            db,
            &context.public_key,
            &self.config.admin.admins,
        )? {
            return Err(ClientError(AdminGetAccountInfoError::NotPermissioned));
        }

        let owner = match &request.identifier {
            AccountIdentifier::PublicKey(public_key) => Owner(*public_key),
            AccountIdentifier::Username(user) => *db
                .usernames
                .get(user)
                .ok_or(ClientError(AdminGetAccountInfoError::UserNotFound))?,
        };

        let account = db
            .accounts
            .get(&owner)
            .ok_or(ClientError(AdminGetAccountInfoError::UserNotFound))?
            .clone();

        let mut maybe_root = None;
        let deleted = db
            .owned_files
            .get(&owner)
            .is_none_or(|owned_ids| owned_ids.is_empty());
        if let Some(owned_ids) = db.owned_files.get(&owner) {
            for id in owned_ids {
                if let Some(meta) = db.metas.get(id) {
                    if meta.is_root() {
                        maybe_root = Some(meta.clone());
                    }
                } else {
                    return Err(internal!(
                        "Nonexistent file indexed as owned, id: {}, owner: {:?}",
                        id,
                        owner
                    ));
                }
            }
        }
        if !deleted && maybe_root.is_none() {
            return Err(internal!("User root not found, owner: {:?}", owner));
        }

        let payment_platform = account
            .billing_info
            .billing_platform
            .map(|billing_platform| match billing_platform {
                BillingPlatform::Stripe(user_info) => {
                    PaymentPlatformV2::Stripe { card_last_4_digits: user_info.last_4 }
                }
                BillingPlatform::GooglePlay(user_info) => {
                    PaymentPlatformV2::GooglePlay { account_state: user_info.account_state }
                }
                BillingPlatform::AppStore(user_info) => {
                    PaymentPlatformV2::AppStore { account_state: user_info.account_state }
                }
            });

        let usage = if deleted {
            0
        } else {
            ServerTree::new(
                owner,
                &mut db.owned_files,
                &mut db.shared_files,
                &mut db.file_children,
                &mut db.file_attachments,
                &mut db.metas,
            )?
            .to_lazy()
            .calculate_usage(owner)?
        };

        Ok(AdminGetAccountInfoResponse {
            account: AccountInfo {
                username: account.username,
                root: maybe_root.as_ref().map(|root| *root.id()),
                payment_platform,
                usage: bytes_to_human(usage),
                created: maybe_root.map(|root| root.file.timestamped_value.timestamp as u64),
                last_seen: db.last_seen.get(&owner).copied(),
                deleted,
            },
        })
    }

    pub async fn delete_account_helper(
        &self, public_key: &PublicKey, free_username: bool,
    ) -> Result<(), ServerError<DeleteAccountHelperError>> {
        let mut docs_to_delete = Vec::new();
        let mut stripe_customer_to_cancel = None;
        let mut stripe_subscription_to_cancel = None;

        {
            let mut lock = self.index_db.lock().await;
            let mut tx = ServerTx::begin(&mut lock)?;
            let db = &mut *tx;

            let owner = Owner(*public_key);
            if !db.sub_accounts.contains_key(&owner) {
                if let Some(account) = db.accounts.get(&owner) {
                    if let Some(BillingPlatform::Stripe(info)) =
                        &account.billing_info.billing_platform
                    {
                        if !info.customer_id.is_empty() {
                            stripe_customer_to_cancel = Some(info.customer_id.clone());
                        }
                        if !info.subscription_id.is_empty() {
                            stripe_subscription_to_cancel = Some(info.subscription_id.clone());
                        }
                    }
                }
                if stripe_customer_to_cancel.is_none() {
                    stripe_customer_to_cancel = db
                        .stripe_ids
                        .iter()
                        .find(|(_, o)| **o == owner)
                        .map(|(cus_id, _)| cus_id.clone());
                }
            }

            let mut owners = vec![Owner(*public_key)];
            owners.extend(Self::live_sub_accounts(db, Owner(*public_key)));

            for Owner(public_key) in &owners {
                let mut tree = ServerTree::new(
                    Owner(*public_key),
                    &mut db.owned_files,
                    &mut db.shared_files,
                    &mut db.file_children,
                    &mut db.file_attachments,
                    &mut db.metas,
                )?
                .to_lazy();
                let metas_to_delete = tree.ids();

                for id in metas_to_delete.clone() {
                    if !tree.calculate_deleted(&id)? {
                        let meta = tree.find(&id)?;
                        if meta.is_document() && &(meta.owner().0) == public_key {
                            if let Some(hmac) = meta.document_hmac() {
                                docs_to_delete.push((*meta.id(), *hmac));
                            }
                        }
                    }
                }
                db.owned_files.clear_key(&Owner(*public_key))?;
                db.shared_files.clear_key(&Owner(*public_key))?;
                db.last_seen.remove(&Owner(*public_key))?;

                for id in metas_to_delete {
                    if let Some(meta) = db.metas.get(&id) {
                        if &(meta.owner().0) == public_key {
                            for user_access_key in meta.user_access_keys() {
                                let sharee = Owner(user_access_key.encrypted_for);
                                db.shared_files.remove(&sharee, meta.id())?;
                            }
                            db.metas.remove(&id)?;
                            db.file_children.clear_key(&id)?;
                            db.file_attachments.clear_key(&id)?;
                        }
                    }
                }

                if free_username {
                    let username = db
                        .accounts
                        .remove(&Owner(*public_key))?
                        .ok_or(ClientError(DeleteAccountHelperError::UserNotFound))?
                        .username;
                    db.usernames.remove(&username)?;
                    db.user_os.clear_key(&Owner(*public_key))?;
                }

                if let Some(mut sub_account) = db.sub_accounts.get(&Owner(*public_key)).cloned() {
                    sub_account.deleted = true;
                    db.sub_accounts.insert(Owner(*public_key), sub_account)?;
                }
                if free_username {
                    let sub_accounts = db.sub_accounts_by_parent.get(&Owner(*public_key));
                    for sub_account in sub_accounts.cloned().unwrap_or_default() {
                        db.sub_accounts.remove(&sub_account)?;
                    }
                    db.sub_accounts_by_parent.clear_key(&Owner(*public_key))?;
                }
            }

            tx.end()?;
            drop(lock);
        }

        if stripe_customer_to_cancel.is_some() || stripe_subscription_to_cancel.is_some() {
            self.cancel_stripe_on_account_delete(
                stripe_customer_to_cancel.as_deref(),
                stripe_subscription_to_cancel.as_deref(),
            )
            .await;
        }

        for (id, version) in docs_to_delete {
            self.document_service
                .delete(id, version)
                .await
                .map_err(stored)?;
        }
        Ok(())
    }

    pub fn is_admin<E: Debug>(
        db: &ServerV6, public_key: &PublicKey, admins: &HashSet<Username>,
    ) -> Result<bool, ServerError<E>> {
        let is_admin = match db.accounts.get(&Owner(*public_key)) {
            None => false,
            Some(account) => admins.contains(&account.username),
        };

        Ok(is_admin)
    }
}

#[derive(Debug)]
pub enum GetUsageHelperError {
    UserNotFound,
}

#[derive(Debug)]
pub enum DeleteAccountHelperError {
    UserNotFound,
}
