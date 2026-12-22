use std::ffi::{c_char, c_uchar, c_void};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::{fs, process};

use ffi_utils::{
    carray, cstring, cstring_array, lb_err, r_opt_str, r_paths, rcontent_searcher, rlb,
    rpath_searcher, rstr, rstring, rvec,
};
use lb_c_err::LbFfiErr;
use lb_file::{LbFile, LbFileList, LbFileType};
pub use lb_rs::blocking::Lb;
use lb_rs::model::core_config::host_os_version;
pub use lb_rs::model::core_config::{ClientType, Config};
use lb_rs::model::file::ShareMode;
use lb_rs::model::filename::NameComponents;
use lb_rs::service::debug::DebugInfoDisplay;
use lb_rs::service::events::Event;
pub use lb_rs::*;
use model::api::{AppStoreAccountState, GooglePlayAccountState, PaymentPlatform, UnixTimeMillis};
use search::{ContentSearcher, PathSearcher};
use service::import_export::ImportStatus;

use std::sync::Arc;
use std::sync::atomic::AtomicPtr;

#[repr(C)]
pub struct LbInitRes {
    err: *mut LbFfiErr,
    lb: *mut Lb,
}

/// Initializes a regular core instance with configurable background work.
/// `client_name` partitions log files; pass null to use `lockbook.log`.
/// `build_info` optionally identifies the caller's build in the startup log.
/// Release the result with `lb_free_init`.
#[unsafe(no_mangle)]
/// `list_attachments` makes listings include attachments folders, as the CLI's do: the Files
/// app shows them, since it has no other way to reach a note's images.
pub extern "C" fn lb_init(
    writeable_path: *const c_char, client_name: *const c_char, build_info: *const c_char,
    logs: bool, background_work: bool, list_attachments: bool,
) -> LbInitRes {
    let config = Config {
        client_name: r_opt_str(client_name).unwrap_or_default().to_owned(),
        build_info: r_opt_str(build_info).map(str::to_owned),
        os_version: host_os_version(),
        writeable_path: rstring(writeable_path),
        background_work,
        logs,
        stdout_logs: true,
        colored_logs: false,
        client_type: ClientType::Ui,
        list_attachments,
        ..Default::default()
    };

    init_res(config)
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_init_read_only(
    writeable_path: *const c_char, client_name: *const c_char, build_info: *const c_char,
    logs: bool,
) -> LbInitRes {
    let config = Config {
        client_name: r_opt_str(client_name).unwrap_or_default().to_owned(),
        build_info: r_opt_str(build_info).map(str::to_owned),
        os_version: host_os_version(),
        writeable_path: rstring(writeable_path),
        logs,
        stdout_logs: true,
        colored_logs: false,
        client_type: ClientType::Ui,
        read_only: true,
        ..Default::default()
    };

    init_res(config)
}

fn init_res(config: Config) -> LbInitRes {
    match Lb::init(config) {
        Ok(lb) => {
            let lb = Box::into_raw(Box::new(lb));
            LbInitRes { lb, err: null_mut() }
        }
        Err(err) => {
            let err = lb_err(err);
            LbInitRes { lb: null_mut(), err }
        }
    }
}

/// Apply other processes' commits to this core's in-memory database.
#[unsafe(no_mangle)]
pub extern "C" fn lb_refresh(lb: *mut Lb) {
    rlb(lb).refresh();
}

#[repr(C)]
pub struct LbAccountRes {
    err: *mut LbFfiErr,
    username: *mut c_char,
    api_url: *mut c_char,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_create_account(
    lb: *mut Lb, username: *const c_char, api_url: *const c_char, welcome_doc: bool,
) -> LbAccountRes {
    let lb = rlb(lb);
    let username = rstr(username);
    let api_url = rstr(api_url);

    match lb.create_account(username, api_url, welcome_doc) {
        Ok(account) => {
            let username = cstring(account.username);
            let api_url = cstring(account.api_url);
            LbAccountRes { username, api_url, err: null_mut() }
        }
        Err(err) => {
            let err = lb_err(err);
            LbAccountRes { username: null_mut(), api_url: null_mut(), err }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_import_account(
    lb: *mut Lb, key: *const c_char, api_url: *const c_char,
) -> LbAccountRes {
    let lb = rlb(lb);
    let key = rstr(key);
    let api_url = r_opt_str(api_url);

    match lb.import_account(key, api_url) {
        Ok(account) => {
            let username = cstring(account.username);
            let api_url = cstring(account.api_url);
            LbAccountRes { username, api_url, err: null_mut() }
        }
        Err(err) => {
            let err = lb_err(err);
            LbAccountRes { username: null_mut(), api_url: null_mut(), err }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_is_beta(lb: *mut Lb) -> bool {
    rlb(lb).get_account().is_ok_and(|account| account.is_beta())
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_account(lb: *mut Lb) -> LbAccountRes {
    let lb = rlb(lb);

    match lb.get_account() {
        Ok(account) => {
            let username = cstring(account.username.clone());
            let api_url = cstring(account.api_url.clone());
            LbAccountRes { username, api_url, err: null_mut() }
        }
        Err(err) => {
            let err = lb_err(err);
            LbAccountRes { username: null_mut(), api_url: null_mut(), err }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_delete_account(lb: *mut Lb) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.delete_account() {
        Ok(_) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_logout_and_exit(lb: *mut Lb) {
    let lb = rlb(lb);
    fs::remove_dir_all(lb.get_config().writeable_path).unwrap(); // todo: deduplicate
    process::exit(0);
}

#[repr(C)]
pub struct LbExportAccountRes {
    err: *mut LbFfiErr,
    account_string: *mut c_char,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_export_account_private_key(lb: *mut Lb) -> LbExportAccountRes {
    let lb = rlb(lb);

    match lb.export_account_private_key() {
        Ok(account_key) => {
            let account_string = cstring(account_key);
            LbExportAccountRes { account_string, err: null_mut() }
        }
        Err(err) => {
            let err = lb_err(err);
            LbExportAccountRes { account_string: null_mut(), err }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_export_account_phrase(lb: *mut Lb) -> LbExportAccountRes {
    let lb = rlb(lb);

    match lb.export_account_phrase() {
        Ok(account_phrase) => {
            let account_string = cstring(account_phrase);
            LbExportAccountRes { account_string, err: null_mut() }
        }
        Err(err) => {
            let err = lb_err(err);
            LbExportAccountRes { account_string: null_mut(), err }
        }
    }
}

#[repr(C)]
pub struct LbExportAccountQRRes {
    err: *mut LbFfiErr,
    qr: *mut c_uchar,
    qr_len: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_export_account_qr(lb: *mut Lb) -> LbExportAccountQRRes {
    let lb = rlb(lb);

    match lb.export_account_qr() {
        Ok(account_qr) => {
            let (qr, qr_len) = carray(account_qr);
            LbExportAccountQRRes { qr, qr_len, err: null_mut() }
        }
        Err(err) => {
            let err = lb_err(err);
            LbExportAccountQRRes { qr: null_mut(), qr_len: 0, err }
        }
    }
}

#[repr(C)]
pub struct LbCreateSubAccountRes {
    err: *mut LbFfiErr,
    username: *mut c_char,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_create_sub_account(
    lb: *mut Lb, label: *const c_char,
) -> LbCreateSubAccountRes {
    let lb = rlb(lb);
    let label = rstr(label);

    match lb.create_sub_account(label) {
        Ok(username) => LbCreateSubAccountRes { err: null_mut(), username: cstring(username) },
        Err(err) => LbCreateSubAccountRes { err: lb_err(err), username: null_mut() },
    }
}

#[repr(C)]
pub struct LbSubAccount {
    username: *mut c_char,
    usage: u64,
}

#[repr(C)]
pub struct LbSubAccountsRes {
    err: *mut LbFfiErr,
    sub_accounts: *mut LbSubAccount,
    len: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_list_sub_accounts(lb: *mut Lb) -> LbSubAccountsRes {
    let lb = rlb(lb);

    match lb.list_sub_accounts() {
        Ok(sub_accounts) => {
            let (sub_accounts, len) = carray(
                sub_accounts
                    .into_iter()
                    .map(|sub_account| LbSubAccount {
                        username: cstring(sub_account.username),
                        usage: sub_account.usage,
                    })
                    .collect(),
            );

            LbSubAccountsRes { err: null_mut(), sub_accounts, len }
        }
        Err(err) => LbSubAccountsRes { err: lb_err(err), sub_accounts: null_mut(), len: 0 },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_delete_sub_account(lb: *mut Lb, username: *const c_char) -> *mut LbFfiErr {
    let lb = rlb(lb);
    let username = rstr(username);

    match lb.delete_sub_account(username) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_export_sub_account_private_key(
    lb: *mut Lb, username: *const c_char,
) -> LbExportAccountRes {
    let lb = rlb(lb);
    let username = rstr(username);

    match lb.export_sub_account_private_key(username) {
        Ok(account_key) => {
            LbExportAccountRes { account_string: cstring(account_key), err: null_mut() }
        }
        Err(err) => LbExportAccountRes { account_string: null_mut(), err: lb_err(err) },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_export_sub_account_phrase(
    lb: *mut Lb, username: *const c_char,
) -> LbExportAccountRes {
    let lb = rlb(lb);
    let username = rstr(username);

    match lb.export_sub_account_phrase(username) {
        Ok(account_phrase) => {
            LbExportAccountRes { account_string: cstring(account_phrase), err: null_mut() }
        }
        Err(err) => LbExportAccountRes { account_string: null_mut(), err: lb_err(err) },
    }
}

#[repr(C)]
pub struct LbFileRes {
    err: *mut LbFfiErr,
    file: LbFile,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct LbUuid {
    bytes: [u8; 16],
}

impl From<Uuid> for LbUuid {
    fn from(uuid: Uuid) -> Self {
        LbUuid { bytes: *uuid.as_bytes() }
    }
}

impl From<LbUuid> for Uuid {
    fn from(c_uuid: LbUuid) -> Self {
        Uuid::from_slice(&c_uuid.bytes).unwrap()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_create_file(
    lb: *mut Lb, name: *const c_char, parent: LbUuid, file_type: LbFileType,
) -> LbFileRes {
    let lb = rlb(lb);
    let name = rstr(name);
    let file_type = file_type.into();

    match lb.create_file(name, &parent.into(), file_type) {
        Ok(f) => LbFileRes { err: null_mut(), file: f.into() },
        Err(err) => {
            let err = lb_err(err);
            LbFileRes { err, file: LbFile::default() }
        }
    }
}

#[repr(C)]
pub struct LbNextNameRes {
    err: *mut LbFfiErr,
    name: *mut c_char,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_next_name(
    lb: *mut Lb, parent: LbUuid, desired: *const c_char,
) -> LbNextNameRes {
    let lb = rlb(lb);

    match lb.get_children(&parent.into()) {
        Ok(children) => {
            let name = NameComponents::from(rstr(desired)).free_number_in(&children);
            LbNextNameRes { err: null_mut(), name: cstring(name) }
        }
        Err(err) => LbNextNameRes { err: lb_err(err), name: null_mut() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_write_document(
    lb: *mut Lb, id: LbUuid, ptr: *mut u8, len: usize,
) -> *mut LbFfiErr {
    let lb = rlb(lb);
    let data = rvec(ptr, len);
    match lb.write_document(id.into(), &data) {
        Ok(()) => null_mut(),
        Err(e) => lb_err(e),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_root(lb: *mut Lb) -> LbFileRes {
    let lb = rlb(lb);

    match lb.get_root() {
        Ok(f) => LbFileRes { err: null_mut(), file: f.into() },
        Err(err) => {
            let err = lb_err(err);
            LbFileRes { err, file: Default::default() }
        }
    }
}

#[repr(C)]
pub struct LbFileListRes {
    err: *mut LbFfiErr,
    list: LbFileList,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_children(lb: *mut Lb, id: LbUuid) -> LbFileListRes {
    let lb = rlb(lb);
    match lb.get_children(&id.into()) {
        Ok(children) => {
            let list = children.into();
            LbFileListRes { err: null_mut(), list }
        }
        Err(e) => LbFileListRes { err: lb_err(e), list: Default::default() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_and_get_children_recursively(lb: *mut Lb, id: LbUuid) -> LbFileListRes {
    let lb = rlb(lb);
    match lb.get_and_get_children_recursively(&id.into()) {
        Ok(children) => {
            let list = children.into();
            LbFileListRes { err: null_mut(), list }
        }
        Err(e) => LbFileListRes { err: lb_err(e), list: Default::default() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_app_foregrounded(lb: *mut Lb) {
    let lb = rlb(lb);
    lb.app_foregrounded();
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_file(lb: *mut Lb, id: LbUuid) -> LbFileRes {
    let lb = rlb(lb);

    match lb.get_file_by_id(id.into()) {
        Ok(f) => LbFileRes { err: null_mut(), file: f.into() },
        Err(err) => {
            let err = lb_err(err);
            LbFileRes { err, file: Default::default() }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_delete_file(lb: *mut Lb, id: LbUuid) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.delete_file(&id.into()) {
        Ok(_) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_duplicate_file(lb: *mut Lb, id: LbUuid) -> LbFileRes {
    let lb = rlb(lb);

    match lb.duplicate_file(&id.into()) {
        Ok(f) => LbFileRes { err: null_mut(), file: f.into() },
        Err(err) => {
            let err = lb_err(err);
            LbFileRes { err, file: Default::default() }
        }
    }
}

#[repr(C)]
pub struct LbDocRes {
    err: *mut LbFfiErr,
    doc: *mut u8,
    len: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_read_doc(lb: *mut Lb, id: LbUuid) -> LbDocRes {
    let lb = rlb(lb);

    // todo: expose activity field when desired
    match lb.read_document(id.into()) {
        Ok(doc) => {
            let (doc, len) = carray(doc);
            LbDocRes { err: null_mut(), doc, len }
        }
        Err(err) => {
            let err = lb_err(err);
            LbDocRes { err, doc: null_mut(), len: 0 }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_list_metadatas(lb: *mut Lb) -> LbFileListRes {
    let lb = rlb(lb);

    match lb.list_metadatas() {
        Ok(children) => {
            let list = children.into();
            LbFileListRes { err: null_mut(), list }
        }
        Err(e) => LbFileListRes { err: lb_err(e), list: Default::default() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_rename_file(
    lb: *mut Lb, id: LbUuid, new_name: *const c_char,
) -> *mut LbFfiErr {
    let lb = rlb(lb);
    let new_name = rstr(new_name);

    match lb.rename_file(&id.into(), new_name) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_move_file(lb: *mut Lb, id: LbUuid, new_parent: LbUuid) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.move_file(&id.into(), &new_parent.into()) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_share_file(
    lb: *mut Lb, id: LbUuid, username: *const c_char, mode: ShareMode,
) -> *mut LbFfiErr {
    let lb = rlb(lb);
    let username = rstr(username);

    match lb.share_file(id.into(), username, mode) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_unshare_file(
    lb: *mut Lb, id: LbUuid, username: *const c_char,
) -> *mut LbFfiErr {
    let lb = rlb(lb);
    let username = rstr(username);

    match lb.unshare_file(id.into(), username) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[repr(C)]
pub struct LbUsernamesRes {
    err: *mut LbFfiErr,
    usernames: *mut *mut c_char,
    len: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_known_usernames(lb: *mut Lb) -> LbUsernamesRes {
    let lb = rlb(lb);

    match lb.known_usernames() {
        Ok(usernames) => {
            let (usernames, len) = cstring_array(usernames);

            LbUsernamesRes { err: null_mut(), usernames, len }
        }
        Err(err) => LbUsernamesRes { err: lb_err(err), usernames: null_mut(), len: 0 },
    }
}

#[repr(C)]
pub struct LbAttachmentsOfRes {
    err: *mut LbFfiErr,
    /// Whether the file is an attachments folder; `document` is meaningful only when it is.
    is_attachments: bool,
    document: LbUuid,
}

/// The document `id` is the attachments folder of, if it is one.
#[unsafe(no_mangle)]
pub extern "C" fn lb_attachments_of(lb: *mut Lb, id: LbUuid) -> LbAttachmentsOfRes {
    let lb = rlb(lb);

    match lb.attachments_of(&id.into()) {
        Ok(Some(document)) => {
            LbAttachmentsOfRes { err: null_mut(), is_attachments: true, document: document.into() }
        }
        Ok(None) => LbAttachmentsOfRes {
            err: null_mut(),
            is_attachments: false,
            document: Default::default(),
        },
        Err(err) => LbAttachmentsOfRes {
            err: lb_err(err),
            is_attachments: false,
            document: Default::default(),
        },
    }
}

#[repr(C)]
pub struct LbUsernameExistsRes {
    err: *mut LbFfiErr,
    exists: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_username_exists(lb: *mut Lb, username: *const c_char) -> LbUsernameExistsRes {
    let lb = rlb(lb);
    let username = rstr(username);

    match lb.username_exists(username) {
        Ok(exists) => LbUsernameExistsRes { err: null_mut(), exists },
        Err(err) => LbUsernameExistsRes { err: lb_err(err), exists: false },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_pending_shares(lb: *mut Lb) -> LbFileListRes {
    let lb = rlb(lb);

    match lb.get_pending_shares() {
        Ok(shares) => LbFileListRes { err: null_mut(), list: shares.into() },
        Err(err) => {
            let err = lb_err(err);
            LbFileListRes { err, list: LbFileList::default() }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_pending_share_files(lb: *mut Lb) -> LbFileListRes {
    let lb = rlb(lb);

    match lb.get_pending_share_files() {
        Ok(shares) => LbFileListRes { err: null_mut(), list: shares.into() },
        Err(err) => {
            let err = lb_err(err);
            LbFileListRes { err, list: LbFileList::default() }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_delete_pending_share(lb: *mut Lb, id: LbUuid) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.delete_pending_share(&id.into()) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_create_link_at_path(
    lb: *mut Lb, path_and_name: *const c_char, target_id: LbUuid,
) -> LbFileRes {
    let lb = rlb(lb);
    let path_and_name = rstr(path_and_name);

    match lb.create_link_at_path(path_and_name, target_id.into()) {
        Ok(f) => LbFileRes { err: null_mut(), file: f.into() },
        Err(err) => LbFileRes { err: lb_err(err), file: Default::default() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_create_at_path(lb: *mut Lb, path_and_name: *const c_char) -> LbFileRes {
    let lb = rlb(lb);
    let path_and_name = rstr(path_and_name);

    match lb.create_at_path(path_and_name) {
        Ok(f) => LbFileRes { err: null_mut(), file: f.into() },
        Err(err) => LbFileRes { err: lb_err(err), file: Default::default() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_by_path(lb: *mut Lb, path: *const c_char) -> LbFileRes {
    let lb = rlb(lb);
    let path = rstr(path);

    match lb.get_by_path(path) {
        Ok(f) => LbFileRes { err: null_mut(), file: f.into() },
        Err(err) => LbFileRes { err: lb_err(err), file: Default::default() },
    }
}

#[repr(C)]
pub struct LbPathRes {
    err: *mut LbFfiErr,
    path: *mut c_char,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_path_by_id(lb: *mut Lb, id: LbUuid) -> LbPathRes {
    let lb = rlb(lb);

    match lb.get_path_by_id(id.into()) {
        Ok(p) => LbPathRes { err: null_mut(), path: cstring(p) },
        Err(err) => LbPathRes { err: lb_err(err), path: null_mut() },
    }
}

#[repr(C)]
pub struct LbPathsRes {
    err: *mut LbFfiErr,
    paths: *mut *mut c_char,
    len: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_list_folder_paths(lb: *mut Lb) -> LbPathsRes {
    let lb = rlb(lb);

    match lb.list_paths(Some(model::path_ops::Filter::FoldersOnly)) {
        Ok(paths) => {
            let (paths, len) = cstring_array(paths);

            LbPathsRes { err: null_mut(), paths, len }
        }
        Err(err) => LbPathsRes { err: lb_err(err), paths: null_mut(), len: 0 },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_local_changes(lb: *mut Lb) -> LbIdListRes {
    let lb = rlb(lb);

    match lb.get_local_changes() {
        Ok(ids) => {
            let (ids, len) = carray(ids.into_iter().map(LbUuid::from).collect());
            LbIdListRes { err: null_mut(), ids, len }
        }
        Err(err) => LbIdListRes { err: lb_err(err), ids: null_mut(), len: 0 },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_write_panic_to_file(
    lb: *mut Lb, error_header: *const c_char, backtrace: *const c_char,
) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.write_panic_to_file(rstring(error_header), rstring(backtrace)) {
        Ok(_) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_debug_info(lb: *mut Lb) -> *mut c_char {
    let lb = rlb(lb);

    cstring(lb.debug_info().to_string())
}

pub type UpdateSyncStatus = extern "C" fn(*const c_void, usize, usize, LbUuid, *const c_char);

#[unsafe(no_mangle)]
#[allow(clippy::missing_safety_doc)]
pub unsafe extern "C" fn lb_sync(lb: *mut Lb) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.sync() {
        Ok(_) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[repr(C)]
pub struct LbLastSyncedi64 {
    err: *mut LbFfiErr,
    last: i64,
}

#[repr(C)]
pub struct LbLastSyncedHuman {
    err: *mut LbFfiErr,
    last: *mut c_char,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_last_synced(lb: *mut Lb) -> LbLastSyncedi64 {
    let lb = rlb(lb);

    match lb.get_last_synced() {
        Ok(last) => LbLastSyncedi64 { err: null_mut(), last },
        Err(err) => LbLastSyncedi64 { err: lb_err(err), last: 0 },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_last_synced_human_string(lb: *mut Lb) -> LbLastSyncedHuman {
    let lb = rlb(lb);

    match lb.get_last_synced_human_string() {
        Ok(last) => {
            let last = cstring(last);
            LbLastSyncedHuman { err: null_mut(), last }
        }
        Err(err) => LbLastSyncedHuman { err: lb_err(err), last: null_mut() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_timestamp_human_string(lb: *mut Lb, timestamp: i64) -> *mut c_char {
    let lb = rlb(lb);

    cstring(lb.get_timestamp_human_string(timestamp))
}

#[repr(C)]
pub struct LbIdListRes {
    err: *mut LbFfiErr,
    ids: *mut LbUuid,
    len: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_search_accepted(lb: *mut Lb, id: LbUuid) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.search_accepted(id.into()) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_pin_file(lb: *mut Lb, id: LbUuid) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.pin_file(id.into()) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_unpin_file(lb: *mut Lb, id: LbUuid) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.unpin_file(id.into()) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_list_pinned(lb: *mut Lb) -> LbIdListRes {
    let lb = rlb(lb);

    match lb.list_pinned() {
        Ok(ids) => {
            let (ids, len) = carray(ids.into_iter().map(LbUuid::from).collect());
            LbIdListRes { err: null_mut(), ids, len }
        }
        Err(err) => LbIdListRes { err: lb_err(err), ids: null_mut(), len: 0 },
    }
}

#[repr(C)]
pub struct LbUsageMetricsRes {
    err: *mut LbFfiErr,
    usages: LbUsageMetrics,
}

#[repr(C)]
pub struct LbUsageItem {
    exact: u64,
    human: *mut c_char,
}

#[repr(C)]
pub struct LbUsageMetrics {
    synced: LbUsageItem,
    local: LbUsageItem,
    added: LbUsageItem,
    freed: LbUsageItem,
    has_data_cap: bool,
    data_cap: LbUsageItem,
}

impl LbUsageItem {
    fn empty() -> Self {
        Self { exact: 0, human: null_mut() }
    }
}

impl From<service::usage::UsageItemMetric> for LbUsageItem {
    fn from(metric: service::usage::UsageItemMetric) -> Self {
        Self { exact: metric.exact, human: cstring(metric.readable) }
    }
}

impl LbUsageMetrics {
    fn empty() -> Self {
        Self {
            synced: LbUsageItem::empty(),
            local: LbUsageItem::empty(),
            added: LbUsageItem::empty(),
            freed: LbUsageItem::empty(),
            has_data_cap: false,
            data_cap: LbUsageItem::empty(),
        }
    }
}

impl From<service::usage::UsageMetrics> for LbUsageMetrics {
    fn from(usage: service::usage::UsageMetrics) -> Self {
        Self {
            synced: usage.synced.into(),
            local: usage.local.into(),
            added: usage.added.into(),
            freed: usage.freed.into(),
            has_data_cap: usage.data_cap.is_some(),
            data_cap: usage
                .data_cap
                .map(LbUsageItem::from)
                .unwrap_or_else(LbUsageItem::empty),
        }
    }
}

fn usage_res(res: model::errors::LbResult<service::usage::UsageMetrics>) -> LbUsageMetricsRes {
    match res {
        Ok(usage) => LbUsageMetricsRes { err: null_mut(), usages: usage.into() },
        Err(err) => LbUsageMetricsRes { err: lb_err(err), usages: LbUsageMetrics::empty() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_usage(lb: *mut Lb) -> LbUsageMetricsRes {
    usage_res(rlb(lb).get_usage())
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_refresh_usage(lb: *mut Lb) -> LbUsageMetricsRes {
    usage_res(rlb(lb).refresh_usage())
}

#[repr(C)]
pub struct LbUsageEntry {
    id: LbUuid,
    synced: u64,
    local: u64,
}

#[repr(C)]
pub struct LbUsageBreakdownRes {
    err: *mut LbFfiErr,
    entries: *mut LbUsageEntry,
    len: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_usage_breakdown(lb: *mut Lb) -> LbUsageBreakdownRes {
    match rlb(lb).get_usage_breakdown() {
        Ok(entries) => {
            let (entries, len) = carray(
                entries
                    .into_iter()
                    .map(|entry| LbUsageEntry {
                        id: entry.id.into(),
                        synced: entry.synced,
                        local: entry.local,
                    })
                    .collect(),
            );
            LbUsageBreakdownRes { err: null_mut(), entries, len }
        }
        Err(err) => LbUsageBreakdownRes { err: lb_err(err), entries: null_mut(), len: 0 },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_bytes_to_human(bytes: u64) -> *mut c_char {
    cstring(model::usage::bytes_to_human(bytes))
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_import_files(
    lb: *mut Lb, sources: *const *const c_char, sources_len: usize, dest: LbUuid,
) -> *mut LbFfiErr {
    let lb = rlb(lb);

    let sources = r_paths(sources, sources_len);

    match lb.import_files(&sources, dest.into(), &|_status: ImportStatus| {}) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_export_file(
    lb: *mut Lb, source_id: LbUuid, dest: *const c_char, edit: bool,
) -> *mut LbFfiErr {
    let lb = rlb(lb);

    let dest = PathBuf::from(rstr(dest));

    match lb.export_files(source_id.into(), dest, edit, &None) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[repr(C)]
pub struct LbGetFileLinkUrlRes {
    err: *mut LbFfiErr,
    link_url: *mut c_char,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_file_link_url(lb: *mut Lb, id: LbUuid) -> LbGetFileLinkUrlRes {
    let lb = rlb(lb);

    match lb.get_file_link_url(id.into()) {
        Ok(link_url) => LbGetFileLinkUrlRes { err: null_mut(), link_url: cstring(link_url) },
        Err(err) => LbGetFileLinkUrlRes { err: lb_err(err), link_url: null_mut() },
    }
}

#[repr(C)]
pub struct LbPathSearcherResult {
    id: LbUuid,
    filename: *mut c_char,
    parent_path: *mut c_char,
    matched_indices: *mut u32,
    matched_indices_len: usize,
}

#[repr(C)]
pub struct LbPathSearcherResults {
    results: *mut LbPathSearcherResult,
    results_len: usize,
}

/// Build a `PathSearcher` over the current file tree. The returned handle is owned by the
/// caller and must be released with `lb_free_path_searcher`. Repeated calls rebuild the index.
#[unsafe(no_mangle)]
pub extern "C" fn lb_path_searcher_new(lb: *mut Lb) -> *mut PathSearcher {
    let lb = rlb(lb);
    Box::into_raw(Box::new(lb.path_searcher()))
}

/// Update the query and return the current top results. The returned buffer must be released
/// with `lb_free_path_search_results`. The searcher handle remains owned by the caller.
#[unsafe(no_mangle)]
pub extern "C" fn lb_path_searcher_query(
    searcher: *mut PathSearcher, input: *const c_char,
) -> LbPathSearcherResults {
    let searcher = rpath_searcher(searcher);
    let input = rstr(input);

    searcher.query(input);

    let results: Vec<LbPathSearcherResult> = searcher
        .results()
        .iter()
        .map(|r| {
            let (matched_indices, matched_indices_len) = carray(r.path_indices.clone());
            LbPathSearcherResult {
                id: r.id.into(),
                filename: cstring(r.filename.as_str()),
                parent_path: cstring(r.parent_path.as_str()),
                matched_indices,
                matched_indices_len,
            }
        })
        .collect();

    if results.is_empty() {
        LbPathSearcherResults { results: null_mut(), results_len: 0 }
    } else {
        let (results, results_len) = carray(results);
        LbPathSearcherResults { results, results_len }
    }
}

#[repr(C)]
pub struct LbContentSearcherMatch {
    range_start: usize,
    range_end: usize,
    exact: bool,
}

#[repr(C)]
pub struct LbContentSearcherResult {
    id: LbUuid,
    filename: *mut c_char,
    parent_path: *mut c_char,
    matches: *mut LbContentSearcherMatch,
    matches_len: usize,
    path_matches: *mut LbContentSearcherMatch,
    path_matches_len: usize,
}

#[repr(C)]
pub struct LbContentSearcherResults {
    results: *mut LbContentSearcherResult,
    results_len: usize,
}

#[repr(C)]
pub struct LbContentSearcherSnippet {
    prefix: *mut c_char,
    matched: *mut c_char,
    suffix: *mut c_char,
}

/// Build a `ContentSearcher` over the current document set. The returned handle is owned by the
/// caller and must be released with `lb_free_content_searcher`.
#[unsafe(no_mangle)]
pub extern "C" fn lb_content_searcher_new(lb: *mut Lb) -> *mut ContentSearcher {
    let lb = rlb(lb);
    Box::into_raw(Box::new(lb.content_searcher()))
}

/// Update the query and return the current results. Each match is a byte range into the
/// document's lowercased content; render it via `lb_content_searcher_snippet`. The returned
/// buffer must be released with `lb_free_content_search_results`; the searcher handle remains
/// owned by the caller.
#[unsafe(no_mangle)]
pub extern "C" fn lb_content_searcher_query(
    searcher: *mut ContentSearcher, input: *const c_char,
) -> LbContentSearcherResults {
    let searcher = rcontent_searcher(searcher);
    let input = rstr(input);

    searcher.query(input);

    let results: Vec<LbContentSearcherResult> = searcher
        .results()
        .iter()
        .map(|r| {
            let to_ffi = |m: &lb_rs::search::ContentMatch| LbContentSearcherMatch {
                range_start: m.range.start,
                range_end: m.range.end,
                exact: m.exact,
            };

            let matches: Vec<LbContentSearcherMatch> =
                r.content_matches.iter().map(to_ffi).collect();
            let (matches, matches_len) =
                if matches.is_empty() { (null_mut(), 0) } else { carray(matches) };

            let path_matches: Vec<LbContentSearcherMatch> =
                r.path_matches.iter().map(to_ffi).collect();
            let (path_matches, path_matches_len) =
                if path_matches.is_empty() { (null_mut(), 0) } else { carray(path_matches) };

            LbContentSearcherResult {
                id: r.id.into(),
                filename: cstring(r.filename.as_str()),
                parent_path: cstring(r.parent_path.as_str()),
                matches,
                matches_len,
                path_matches,
                path_matches_len,
            }
        })
        .collect();

    if results.is_empty() {
        LbContentSearcherResults { results: null_mut(), results_len: 0 }
    } else {
        let (results, results_len) = carray(results);
        LbContentSearcherResults { results, results_len }
    }
}

/// Render a single match as a `(prefix, matched, suffix)` snippet triple with `context_chars`
/// of context on each side. Returns all-null fields if the document or range is unknown. The
/// returned snippet must be released with `lb_free_content_searcher_snippet`.
#[unsafe(no_mangle)]
pub extern "C" fn lb_content_searcher_snippet(
    searcher: *mut ContentSearcher, id: LbUuid, range_start: usize, range_end: usize,
    context_chars: usize,
) -> LbContentSearcherSnippet {
    let searcher = rcontent_searcher(searcher);
    let id: Uuid = id.into();
    match searcher.snippet(id, &(range_start..range_end), context_chars) {
        Some((prefix, matched, suffix)) => LbContentSearcherSnippet {
            prefix: cstring(prefix),
            matched: cstring(matched),
            suffix: cstring(suffix),
        },
        None => {
            LbContentSearcherSnippet { prefix: null_mut(), matched: null_mut(), suffix: null_mut() }
        }
    }
}

#[repr(C)]
pub struct LbStripeUrlRes {
    err: *mut LbFfiErr,
    url: *mut c_char,
}

fn stripe_url_res(res: model::errors::LbResult<String>) -> LbStripeUrlRes {
    match res {
        Ok(url) => LbStripeUrlRes { err: null_mut(), url: cstring(url) },
        Err(err) => LbStripeUrlRes { err: lb_err(err), url: null_mut() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_stripe_checkout_url(lb: *mut Lb) -> LbStripeUrlRes {
    stripe_url_res(rlb(lb).stripe_checkout_url())
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_stripe_billing_portal_url(lb: *mut Lb) -> LbStripeUrlRes {
    stripe_url_res(rlb(lb).stripe_billing_portal_url())
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_upgrade_account_app_store(
    lb: *mut Lb, original_transaction_id: *const c_char, app_account_token: *const c_char,
) -> *mut LbFfiErr {
    let lb = rlb(lb);

    let original_transaction_id = rstring(original_transaction_id);
    let app_account_token = rstring(app_account_token);

    match lb.upgrade_account_app_store(original_transaction_id, app_account_token) {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_cancel_subscription(lb: *mut Lb) -> *mut LbFfiErr {
    let lb = rlb(lb);

    match lb.cancel_subscription() {
        Ok(()) => null_mut(),
        Err(err) => lb_err(err),
    }
}

#[repr(C)]
pub struct LbSubscriptionInfoRes {
    err: *mut LbFfiErr,
    info: *mut LbSubscriptionInfo,
}

#[repr(C)]
pub struct LbSubscriptionInfo {
    period_end: UnixTimeMillis,
    stripe: *mut LbStripeSubscriptionInfo,
    app_store: *mut LbAppStoreSubscriptionInfo,
    google_play: *mut LbGooglePlaySubscriptionInfo,
}

#[repr(C)]
pub struct LbStripeSubscriptionInfo {
    card_last_4_digits: *mut c_char,
}

#[repr(C)]
pub struct LbGooglePlaySubscriptionInfo {
    is_state_ok: bool,
    is_state_canceled: bool,
    is_state_grace_period: bool,
    is_state_on_hold: bool,
}

#[repr(C)]
pub struct LbAppStoreSubscriptionInfo {
    is_state_ok: bool,
    is_state_grace_period: bool,
    is_state_failed_to_renew: bool,
    is_state_expired: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_subscription_info(lb: *mut Lb) -> LbSubscriptionInfoRes {
    let lb = rlb(lb);

    match lb.get_subscription_info() {
        Ok(info) => match info {
            Some(info) => {
                let (stripe, app_store, google_play) = match info.payment_platform {
                    PaymentPlatform::AppStore { account_state } => (
                        null_mut(),
                        Box::into_raw(Box::new(LbAppStoreSubscriptionInfo {
                            is_state_ok: account_state == AppStoreAccountState::Ok,
                            is_state_grace_period: account_state
                                == AppStoreAccountState::GracePeriod,
                            is_state_failed_to_renew: account_state
                                == AppStoreAccountState::FailedToRenew,
                            is_state_expired: account_state == AppStoreAccountState::Expired,
                        })),
                        null_mut(),
                    ),
                    PaymentPlatform::Stripe { card_last_4_digits } => (
                        Box::into_raw(Box::new(LbStripeSubscriptionInfo {
                            card_last_4_digits: cstring(card_last_4_digits),
                        })),
                        null_mut(),
                        null_mut(),
                    ),
                    PaymentPlatform::GooglePlay { account_state } => (
                        null_mut(),
                        null_mut(),
                        Box::into_raw(Box::new(LbGooglePlaySubscriptionInfo {
                            is_state_ok: account_state == GooglePlayAccountState::Ok,
                            is_state_canceled: account_state == GooglePlayAccountState::Canceled,
                            is_state_grace_period: account_state
                                == GooglePlayAccountState::GracePeriod,
                            is_state_on_hold: account_state == GooglePlayAccountState::OnHold,
                        })),
                    ),
                };

                let c_info = LbSubscriptionInfo {
                    period_end: info.period_end,
                    stripe,
                    app_store,
                    google_play,
                };

                LbSubscriptionInfoRes { err: null_mut(), info: Box::into_raw(Box::new(c_info)) }
            }
            None => LbSubscriptionInfoRes { err: null_mut(), info: null_mut() },
        },
        Err(err) => LbSubscriptionInfoRes { err: lb_err(err), info: null_mut() },
    }
}

#[repr(C)]
pub struct LbIds {
    ids: *mut LbUuid,
    len: usize,
}

#[repr(C)]
pub struct LbStatus {
    pub offline: bool,
    pub syncing: bool,
    pub out_of_space: bool,
    pub pending_shares: bool,
    pub update_required: bool,
    pub pushing_files: LbIds,
    pub dirty_locally: LbIds,
    pub pulling_files: LbIds,
    pub usage: LbUsageMetrics,
    pub msg: *mut c_char,
    pub unexpected_sync_problem: *mut c_char,
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_get_status(lb: *mut Lb) -> LbStatus {
    let lb = rlb(lb);
    let status = lb.status();

    let msg = match status.msg() {
        Some(msg) => cstring(msg),
        None => null_mut(),
    };

    let unexpected_sync_problem = match status.unexpected_sync_problem {
        Some(err) => cstring(err),
        None => null_mut(),
    };

    let pushing_files = carray(status.pushing_files.into_iter().map(LbUuid::from).collect());
    let pushing_files = LbIds { ids: pushing_files.0, len: pushing_files.1 };

    let dirty_locally = carray(status.dirty_locally.into_iter().map(LbUuid::from).collect());
    let dirty_locally = LbIds { ids: dirty_locally.0, len: dirty_locally.1 };

    let pulling_files = carray(status.pulling_files.into_iter().map(LbUuid::from).collect());
    let pulling_files = LbIds { ids: pulling_files.0, len: pulling_files.1 };

    let usage = status.usage.into();

    LbStatus {
        offline: status.offline,
        syncing: status.syncing,
        out_of_space: status.out_of_space,
        pending_shares: status.pending_shares,
        update_required: status.update_required,
        pushing_files,
        dirty_locally,
        pulling_files,
        usage,
        msg,
        unexpected_sync_problem,
    }
}

#[derive(Default)]
#[repr(C)]
pub struct LbEvent {
    pub status_updated: bool,
    pub metadata_updated: bool,
    pub pending_shares_changed: bool,
    pub doc_written: bool,
    pub doc_written_id: LbUuid,
    pub ipc_changes_applied: bool,
}

pub type LbNotify = extern "C" fn(*const c_void, LbEvent);

#[unsafe(no_mangle)]
#[allow(clippy::missing_safety_doc)]
pub unsafe extern "C" fn lb_subscribe(lb: *mut Lb, notify_obj: *const c_void, notify: LbNotify) {
    let lb = rlb(lb);

    let mut rx = lb.subscribe();
    let notify_obj = Arc::new(AtomicPtr::new(notify_obj as *mut c_void));

    spawn!({
        loop {
            if let Ok(event) = rx.blocking_recv() {
                let event = match event {
                    Event::StatusUpdated => LbEvent { status_updated: true, ..Default::default() },
                    Event::MetadataChanged(..) => {
                        LbEvent { metadata_updated: true, ..Default::default() }
                    }
                    Event::PendingSharesChanged => {
                        LbEvent { pending_shares_changed: true, ..Default::default() }
                    }
                    Event::DocumentWritten(id, ..) => LbEvent {
                        doc_written: true,
                        doc_written_id: id.into(),
                        ..Default::default()
                    },
                    Event::IpcChangesApplied(_) => {
                        LbEvent { ipc_changes_applied: true, ..Default::default() }
                    }
                    _ => continue,
                };

                notify(
                    notify_obj.load(std::sync::atomic::Ordering::Relaxed) as *const c_void,
                    event,
                );
            }
        }
    });
}

mod document_version;
mod ffi_utils;
mod lb_c_err;
mod lb_file;
mod mem_cleanup;
