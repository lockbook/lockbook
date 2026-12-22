use std::ffi::{CString, c_char};

use lb_rs::Uuid;
use lb_rs::search::{ContentSearcher, PathSearcher};

use crate::ffi_utils::rvec;
use crate::lb_c_err::LbFfiErr;
use crate::lb_file::LbFile;
use crate::{
    LbAccountRes, LbContentSearcherResults, LbContentSearcherSnippet, LbCreateSubAccountRes,
    LbDocRes, LbExportAccountQRRes, LbExportAccountRes, LbFileListRes, LbFileRes,
    LbGetFileLinkUrlRes, LbIdListRes, LbInitRes, LbLastSyncedHuman, LbLastSyncedi64, LbNextNameRes,
    LbPathRes, LbPathSearcherResults, LbPathsRes, LbStatus, LbStripeUrlRes, LbSubAccountsRes,
    LbSubscriptionInfoRes, LbUsageBreakdownRes, LbUsageMetrics, LbUsageMetricsRes, LbUsernamesRes,
};

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_str(str: *mut c_char) {
    unsafe { drop(CString::from_raw(str)) };
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_err(err: *mut LbFfiErr) {
    if err.is_null() {
        return;
    }

    unsafe {
        let err = *Box::from_raw(err);

        if !err.msg.is_null() {
            drop(CString::from_raw(err.msg));
        }

        if !err.trace.is_null() {
            drop(CString::from_raw(err.trace));
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_init(init: LbInitRes) {
    if !init.err.is_null() {
        lb_free_err(init.err);
    }

    if !init.lb.is_null() {
        unsafe { drop(Box::from_raw(init.lb)) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_account(acc: LbAccountRes) {
    if !acc.err.is_null() {
        lb_free_err(acc.err);
    }

    if !acc.username.is_null() {
        unsafe { drop(CString::from_raw(acc.username)) }
    }

    if !acc.api_url.is_null() {
        unsafe { drop(CString::from_raw(acc.api_url)) }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_export_account(acc: LbExportAccountRes) {
    if !acc.err.is_null() {
        lb_free_err(acc.err);
    }

    if !acc.account_string.is_null() {
        unsafe { drop(CString::from_raw(acc.account_string)) }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_export_account_qr(acc: LbExportAccountQRRes) {
    if !acc.err.is_null() {
        lb_free_err(acc.err);
    }

    if !acc.qr.is_null() {
        drop(rvec(acc.qr, acc.qr_len));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_create_sub_account_res(res: LbCreateSubAccountRes) {
    if !res.err.is_null() {
        lb_free_err(res.err);
    }

    if !res.username.is_null() {
        unsafe { drop(CString::from_raw(res.username)) }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_sub_accounts_res(res: LbSubAccountsRes) {
    if !res.err.is_null() {
        lb_free_err(res.err);
    }

    if !res.sub_accounts.is_null() {
        let sub_accounts = rvec(res.sub_accounts, res.len);
        for sub_account in &sub_accounts {
            unsafe { drop(CString::from_raw(sub_account.username)) };
        }

        drop(sub_accounts);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_path_res(path: LbPathRes) {
    if !path.err.is_null() {
        lb_free_err(path.err);
    }

    if !path.path.is_null() {
        unsafe { drop(CString::from_raw(path.path)) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_get_file_link_url_res(res: LbGetFileLinkUrlRes) {
    if !res.err.is_null() {
        lb_free_err(res.err);
    }

    if !res.link_url.is_null() {
        unsafe { drop(CString::from_raw(res.link_url)) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_next_name_res(res: LbNextNameRes) {
    if !res.err.is_null() {
        lb_free_err(res.err);
    }

    if !res.name.is_null() {
        unsafe { drop(CString::from_raw(res.name)) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_paths_res(paths: LbPathsRes) {
    if !paths.err.is_null() {
        lb_free_err(paths.err);
    }

    if !paths.paths.is_null() {
        let paths = rvec(paths.paths, paths.len);
        for path in &paths {
            unsafe { drop(CString::from_raw(*path)) };
        }

        drop(paths);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_usernames_res(res: LbUsernamesRes) {
    if !res.err.is_null() {
        lb_free_err(res.err);
    }

    if !res.usernames.is_null() {
        let usernames = rvec(res.usernames, res.len);
        for username in &usernames {
            unsafe { drop(CString::from_raw(*username)) };
        }

        drop(usernames);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_file(file: LbFile) {
    unsafe {
        drop(CString::from_raw(file.name));
        drop(CString::from_raw(file.lastmod_by));
        drop(CString::from_raw(file.owner));
        let shares = rvec(file.shares.list, file.shares.count);
        for share in shares {
            drop(CString::from_raw(share.by));
            drop(CString::from_raw(share.with));
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_file_res(file_res: LbFileRes) {
    if !file_res.err.is_null() {
        lb_free_err(file_res.err);
    }

    if !Uuid::from(file_res.file.id).is_nil() {
        lb_free_file(file_res.file);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_file_list_res(files: LbFileListRes) {
    if !files.err.is_null() {
        lb_free_err(files.err);
    }

    if !files.list.list.is_null() {
        let files = rvec(files.list.list, files.list.count);
        for file in files {
            lb_free_file(file);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_doc_res(doc: LbDocRes) {
    if !doc.err.is_null() {
        lb_free_err(doc.err);
    }

    if !doc.doc.is_null() {
        drop(rvec(doc.doc, doc.len));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_last_synced_i64(last: LbLastSyncedi64) {
    if !last.err.is_null() {
        lb_free_err(last.err);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_last_synced_human(last: LbLastSyncedHuman) {
    if !last.err.is_null() {
        lb_free_err(last.err);
    }

    if !last.last.is_null() {
        unsafe { drop(CString::from_raw(last.last)) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_id_list_res(ids: LbIdListRes) {
    if !ids.err.is_null() {
        lb_free_err(ids.err);
    }

    if !ids.ids.is_null() {
        drop(rvec(ids.ids, ids.len));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_usage_metrics(usage: LbUsageMetricsRes) {
    if !usage.err.is_null() {
        lb_free_err(usage.err);
    }

    free_usage(usage.usages);
}

fn free_usage(usage: LbUsageMetrics) {
    for item in [usage.synced, usage.local, usage.added, usage.freed, usage.data_cap] {
        if !item.human.is_null() {
            unsafe { drop(CString::from_raw(item.human)) }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_usage_breakdown(breakdown: LbUsageBreakdownRes) {
    if !breakdown.err.is_null() {
        lb_free_err(breakdown.err);
    }

    if !breakdown.entries.is_null() {
        drop(rvec(breakdown.entries, breakdown.len));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_path_searcher(searcher: *mut PathSearcher) {
    if searcher.is_null() {
        return;
    }
    unsafe { drop(Box::from_raw(searcher)) };
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_path_search_results(results: LbPathSearcherResults) {
    if results.results.is_null() {
        return;
    }

    let results = rvec(results.results, results.results_len);
    for result in results {
        unsafe {
            drop(CString::from_raw(result.filename));
            drop(CString::from_raw(result.parent_path));
        }
        drop(rvec(result.matched_indices, result.matched_indices_len));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_content_searcher(searcher: *mut ContentSearcher) {
    if searcher.is_null() {
        return;
    }
    unsafe { drop(Box::from_raw(searcher)) };
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_content_search_results(results: LbContentSearcherResults) {
    if results.results.is_null() {
        return;
    }

    let results = rvec(results.results, results.results_len);
    for result in results {
        unsafe {
            drop(CString::from_raw(result.filename));
            drop(CString::from_raw(result.parent_path));
        }
        if !result.matches.is_null() {
            drop(rvec(result.matches, result.matches_len));
        }
        if !result.path_matches.is_null() {
            drop(rvec(result.path_matches, result.path_matches_len));
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_content_searcher_snippet(snippet: LbContentSearcherSnippet) {
    unsafe {
        if !snippet.prefix.is_null() {
            drop(CString::from_raw(snippet.prefix));
        }
        if !snippet.matched.is_null() {
            drop(CString::from_raw(snippet.matched));
        }
        if !snippet.suffix.is_null() {
            drop(CString::from_raw(snippet.suffix));
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_stripe_url_res(res: LbStripeUrlRes) {
    lb_free_err(res.err);
    if !res.url.is_null() {
        lb_free_str(res.url);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_sub_info(sub_info: LbSubscriptionInfoRes) {
    if !sub_info.err.is_null() {
        lb_free_err(sub_info.err);
    }

    if !sub_info.info.is_null() {
        let sub_info = unsafe { Box::from_raw(sub_info.info) };

        if !sub_info.stripe.is_null() {
            let stripe = unsafe { Box::from_raw(sub_info.stripe) };

            unsafe { drop(CString::from_raw(stripe.card_last_4_digits)) }
        }

        if !sub_info.app_store.is_null() {
            unsafe { drop(Box::from_raw(sub_info.app_store)) };
        }

        if !sub_info.google_play.is_null() {
            unsafe { drop(Box::from_raw(sub_info.google_play)) };
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lb_free_status(status: LbStatus) {
    free_usage(status.usage);

    if !status.pushing_files.ids.is_null() {
        drop(rvec(status.pushing_files.ids, status.pushing_files.len));
    }

    if !status.pulling_files.ids.is_null() {
        drop(rvec(status.pulling_files.ids, status.pulling_files.len));
    }

    if !status.dirty_locally.ids.is_null() {
        drop(rvec(status.dirty_locally.ids, status.dirty_locally.len));
    }

    unsafe {
        if !status.msg.is_null() {
            drop(CString::from_raw(status.msg));
        }

        if !status.unexpected_sync_problem.is_null() {
            drop(CString::from_raw(status.unexpected_sync_problem));
        }
    }
}
