import Bridge
import Foundation
import SwiftUI

public protocol LbAPI {
    var lbUnsafeRawPtr: UnsafeMutableRawPointer? { get set }
    var events: Events { get }

    func createAccount(username: String, apiUrl: String?, welcomeDoc: Bool) -> Result<Account, LbError>
    func importAccount(key: String, apiUrl: String?) -> Result<Account, LbError>
    var isBeta: Bool { get }
    func getAccount() -> Result<Account, LbError>
    func deleteAccount() -> Result<Void, LbError>
    func logoutAndExit()
    func exportAccountPrivateKey() -> Result<String, LbError>
    func exportAccountPhrase() -> Result<String, LbError>
    func createSubAccount(label: String) -> Result<String, LbError>
    func listSubAccounts() -> Result<[SubAccount], LbError>
    func deleteSubAccount(username: String) -> Result<Void, LbError>
    func exportSubAccountPrivateKey(username: String) -> Result<String, LbError>
    func exportSubAccountPhrase(username: String) -> Result<String, LbError>
    func createFile(name: String, parent: UUID, fileType: FileType) -> Result<File, LbError>
    func createLink(name: String, parent: UUID, target: UUID) -> Result<File, LbError>
    func nextName(parent: UUID, desired: String) -> Result<String, LbError>
    func getFile(id: UUID) -> Result<File, LbError>
    func deleteFile(id: UUID) -> Result<Void, LbError>
    func duplicateFile(id: UUID) -> Result<File, LbError>
    func readDoc(id: UUID) -> Result<[UInt8], LbError>
    func listMetadatas() -> Result<[File], LbError>
    func renameFile(id: UUID, newName: String) -> Result<Void, LbError>
    func moveFile(id: UUID, newParent: UUID) -> Result<Void, LbError>
    func shareFile(id: UUID, username: String, mode: ShareMode) -> Result<Void, LbError>
    func unshareFile(id: UUID, username: String) -> Result<Void, LbError>
    func knownUsernames() -> Result<[String], LbError>
    func usernameExists(username: String) -> Result<Bool, LbError>
    func getPendingShares() -> Result<[File], LbError>
    func getPendingShareFiles() -> Result<[File], LbError>
    func deletePendingShare(id: UUID) -> Result<Void, LbError>
    func debugInfo() -> String
    func writePanicToFile(info: String, backtrace: String) -> Result<Void, LbError>
    func sync() -> Result<Void, LbError>
    func appForegrounded()
    func pinFile(id: UUID) -> Result<Void, LbError>
    func unpinFile(id: UUID) -> Result<Void, LbError>
    func listPinned() -> Result<[UUID], LbError>
    func getUsage() -> Result<UsageMetrics, LbError>
    func refreshUsage() -> Result<UsageMetrics, LbError>
    func getUsageBreakdown() -> Result<[UsageEntry], LbError>
    func importFiles(sources: [String], dest: UUID) -> Result<Void, LbError>
    func exportFile(sourceId: UUID, dest: String, edit: Bool) -> Result<Void, LbError>
    func getFileLinkUrl(id: UUID) -> Result<String, LbError>
    func pathSearcher() -> PathSearching
    func searchAccepted(id: UUID) -> Result<Void, LbError>
    func contentSearcher() -> ContentSearching
    func stripeCheckoutURL() -> Result<String, LbError>
    func stripeBillingPortalURL() -> Result<String, LbError>
    func upgradeAccountAppStore(originalTransactionId: String, appAccountToken: String) -> Result<Void, LbError>
    func cancelSubscription() -> Result<Void, LbError>
    func getSubscriptionInfo() -> Result<SubscriptionInfo?, LbError>
}

public class Lb: LbAPI {
    public var lb: OpaquePointer?
    public var lbUnsafeRawPtr: UnsafeMutableRawPointer?
    public var events: Events = .init()

    public init(writablePath: String, clientName: String, buildInfo: String, logs: Bool) {
        _ = start(writablePath: writablePath, clientName: clientName, buildInfo: buildInfo, logs: logs)

        subscribe(notify: { event in
            DispatchQueue.main.async {
                if event.status_updated {
                    self.events.status = self.getStatus()
                } else if event.metadata_updated || event.pending_shares_changed || event.ipc_changes_applied {
                    self.events.metadataVersion += 1
                } else if event.doc_written {
                    self.events.docWritten = DocWritten(
                        id: event.doc_written_id.toUUID(),
                        seq: (self.events.docWritten?.seq ?? 0) + 1
                    )
                }
            }
        })
    }

    public func start(writablePath: String, clientName: String, buildInfo: String, logs: Bool) -> Result<Void, LbError> {
        let res = lb_init(writablePath, clientName, buildInfo, logs, true, false)
        defer {
            lb_free_err(res.err)
        }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        lb = res.lb
        lbUnsafeRawPtr = UnsafeMutableRawPointer(lb!)

        return .success(())
    }

    public func createAccount(username: String, apiUrl: String?, welcomeDoc: Bool) -> Result<Account, LbError> {
        let res = lb_create_account(lb, username, apiUrl, welcomeDoc)
        defer { lb_free_account(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(Account(res))
    }

    public func importAccount(key: String, apiUrl: String?) -> Result<Account, LbError> {
        let res = lb_import_account(lb, key, apiUrl)
        defer { lb_free_account(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(Account(res))
    }

    public var isBeta: Bool {
        lb_is_beta(lb)
    }

    public func getAccount() -> Result<Account, LbError> {
        let res = lb_get_account(lb)
        defer { lb_free_account(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(Account(res))
    }

    public func deleteAccount() -> Result<Void, LbError> {
        let err = lb_delete_account(lb)

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func logoutAndExit() {
        lb_logout_and_exit(lb)
    }

    public func exportAccountPrivateKey() -> Result<String, LbError> {
        let res = lb_export_account_private_key(lb)
        defer { lb_free_export_account(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(String(cString: res.account_string))
    }

    public func exportAccountPhrase() -> Result<String, LbError> {
        let res = lb_export_account_phrase(lb)
        defer { lb_free_export_account(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(String(cString: res.account_string))
    }

    public func createSubAccount(label: String) -> Result<String, LbError> {
        let res = lb_create_sub_account(lb, label)
        defer { lb_free_create_sub_account_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(String(cString: res.username))
    }

    public func listSubAccounts() -> Result<[SubAccount], LbError> {
        let res = lb_list_sub_accounts(lb)
        defer { lb_free_sub_accounts_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(UnsafeBufferPointer(start: res.sub_accounts, count: Int(res.len)).map { SubAccount($0) })
    }

    public func deleteSubAccount(username: String) -> Result<Void, LbError> {
        let err = lb_delete_sub_account(lb, username)

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func exportSubAccountPrivateKey(username: String) -> Result<String, LbError> {
        let res = lb_export_sub_account_private_key(lb, username)
        defer { lb_free_export_account(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(String(cString: res.account_string))
    }

    public func exportSubAccountPhrase(username: String) -> Result<String, LbError> {
        let res = lb_export_sub_account_phrase(lb, username)
        defer { lb_free_export_account(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(String(cString: res.account_string))
    }

    public func createFile(name: String, parent: UUID, fileType: FileType) -> Result<File, LbError> {
        let res = lb_create_file(lb, name, parent.toLbUuid(), fileType.toLbFileType())
        defer { lb_free_file_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(File(res.file))
    }

    public func createLink(name: String, parent: UUID, target: UUID) -> Result<File, LbError> {
        let res = lb_create_file(lb, name, parent.toLbUuid(), LbFileType(tag: LbFileTypeTag(2), link_target: target.toLbUuid()))
        defer { lb_free_file_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(File(res.file))
    }

    public func nextName(parent: UUID, desired: String) -> Result<String, LbError> {
        let res = lb_next_name(lb, parent.toLbUuid(), desired)
        defer { lb_free_next_name_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(String(cString: res.name))
    }

    public func getFile(id: UUID) -> Result<File, LbError> {
        let res = lb_get_file(lb, id.toLbUuid())
        defer { lb_free_file_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(File(res.file))
    }

    public func deleteFile(id: UUID) -> Result<Void, LbError> {
        let err = lb_delete_file(lb, id.toLbUuid())

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func duplicateFile(id: UUID) -> Result<File, LbError> {
        let res = lb_duplicate_file(lb, id.toLbUuid())
        defer { lb_free_file_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(File(res.file))
    }

    public func readDoc(id: UUID) -> Result<[UInt8], LbError> {
        let res = lb_read_doc(lb, id.toLbUuid())
        defer { lb_free_doc_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(Array(UnsafeBufferPointer(start: res.doc, count: Int(res.len))))
    }

    public func listMetadatas() -> Result<[File], LbError> {
        let res = lb_list_metadatas(lb)
        defer { lb_free_file_list_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success([LbFile](UnsafeBufferPointer(start: res.list.list, count: Int(res.list.count))).toFiles())
    }

    public func renameFile(id: UUID, newName: String) -> Result<Void, LbError> {
        let err = lb_rename_file(lb, id.toLbUuid(), newName)

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func moveFile(id: UUID, newParent: UUID) -> Result<Void, LbError> {
        let err = lb_move_file(lb, id.toLbUuid(), newParent.toLbUuid())

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func shareFile(id: UUID, username: String, mode: ShareMode) -> Result<Void, LbError> {
        let err = lb_share_file(lb, id.toLbUuid(), username, mode.toLbShareMode())

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func unshareFile(id: UUID, username: String) -> Result<Void, LbError> {
        let err = lb_unshare_file(lb, id.toLbUuid(), username)

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func knownUsernames() -> Result<[String], LbError> {
        let res = lb_known_usernames(lb)
        defer { lb_free_usernames_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(UnsafeBufferPointer(start: res.usernames, count: Int(res.len)).compactMap { $0.map { String(cString: $0) } })
    }

    public func usernameExists(username: String) -> Result<Bool, LbError> {
        let res = lb_username_exists(lb, username)
        defer { lb_free_err(res.err) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(res.exists)
    }

    public func getPendingShares() -> Result<[File], LbError> {
        let res = lb_get_pending_shares(lb)
        defer { lb_free_file_list_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success([LbFile](UnsafeBufferPointer(start: res.list.list, count: Int(res.list.count))).toFiles())
    }

    public func getPendingShareFiles() -> Result<[File], LbError> {
        let res = lb_get_pending_share_files(lb)
        defer { lb_free_file_list_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success([LbFile](UnsafeBufferPointer(start: res.list.list, count: Int(res.list.count))).toFiles())
    }

    public func deletePendingShare(id: UUID) -> Result<Void, LbError> {
        let err = lb_delete_pending_share(lb, id.toLbUuid())

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func debugInfo() -> String {
        let debugInfo = lb_debug_info(lb)
        defer { lb_free_str(debugInfo) }

        return String(cString: debugInfo!)
    }

    public func writePanicToFile(info: String, backtrace: String) -> Result<Void, LbError> {
        let err = lb_write_panic_to_file(lb, info, backtrace)

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    class UpdateSyncStatus {
        let closure: ((UInt, UInt, UUID, String) -> Void)?

        init(_ closure: ((UInt, UInt, UUID, String) -> Void)?) {
            self.closure = closure
        }

        func toPointer() -> UnsafeRawPointer {
            UnsafeRawPointer(Unmanaged.passRetained(self).toOpaque())
        }

        static func fromPtr(_ pointer: UnsafeRawPointer) -> UpdateSyncStatus {
            Unmanaged<UpdateSyncStatus>.fromOpaque(pointer).takeUnretainedValue()
        }
    }
            
    public func sync() -> Result<Void, LbError> {
        
        let err = lb_sync(lb)
        
        if let err = err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func appForegrounded() {
        lb_app_foregrounded(lb)
    }

    public func pinFile(id: UUID) -> Result<Void, LbError> {
        let err = lb_pin_file(lb, id.toLbUuid())

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func unpinFile(id: UUID) -> Result<Void, LbError> {
        let err = lb_unpin_file(lb, id.toLbUuid())

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func listPinned() -> Result<[UUID], LbError> {
        let res = lb_list_pinned(lb)
        defer { lb_free_id_list_res(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(Array(UnsafeBufferPointer(start: res.ids, count: Int(res.len))).toUUIDs())
    }

    public func getUsage() -> Result<UsageMetrics, LbError> {
        let res = lb_get_usage(lb)
        defer { lb_free_usage_metrics(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(UsageMetrics(res.usages))
    }

    public func refreshUsage() -> Result<UsageMetrics, LbError> {
        let res = lb_refresh_usage(lb)
        defer { lb_free_usage_metrics(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(UsageMetrics(res.usages))
    }

    public func getUsageBreakdown() -> Result<[UsageEntry], LbError> {
        let res = lb_get_usage_breakdown(lb)
        defer { lb_free_usage_breakdown(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        return .success(Array(UnsafeBufferPointer(start: res.entries, count: Int(res.len))).map {
            UsageEntry(id: $0.id.toUUID(), synced: $0.synced, local: $0.local)
        })
    }

    public func importFiles(sources: [String], dest: UUID) -> Result<Void, LbError> {
        let sourcesLen = UInt(sources.count)
        let sources = sources.map { strdup($0) }
        let sourcesPtr = sources.withUnsafeBufferPointer {
            $0.baseAddress?.withMemoryRebound(to: UnsafePointer<CChar>?.self, capacity: sources.count) { $0 }
        }

        let err = lb_import_files(lb, sourcesPtr, sourcesLen, dest.toLbUuid())
        defer {
            lb_free_err(err)
            sources.forEach { free($0) }
        }

        if let err {
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func exportFile(sourceId: UUID, dest: String, edit: Bool) -> Result<Void, LbError> {
        let err = lb_export_file(lb, sourceId.toLbUuid(), dest, edit)

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }
    
    public func getFileLinkUrl(id: UUID) -> Result<String, LbError> {
        let res = lb_get_file_link_url(lb, id.toLbUuid())
        defer { lb_free_get_file_link_url_res(res) }

        return .success(String(cString: res.link_url))
    }

    public func pathSearcher() -> PathSearching {
        LbPathSearcher(lb: lb)
    }

    public func searchAccepted(id: UUID) -> Result<Void, LbError> {
        let err = lb_search_accepted(lb, id.toLbUuid())

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func contentSearcher() -> ContentSearching {
        LbContentSearcher(lb: lb)
    }

    public func stripeCheckoutURL() -> Result<String, LbError> {
        stripeURL(lb_stripe_checkout_url(lb))
    }

    public func stripeBillingPortalURL() -> Result<String, LbError> {
        stripeURL(lb_stripe_billing_portal_url(lb))
    }

    private func stripeURL(_ res: LbStripeUrlRes) -> Result<String, LbError> {
        defer { lb_free_stripe_url_res(res) }
        if let err = res.err {
            return .failure(LbError(err.pointee))
        }
        return .success(String(cString: res.url))
    }

    public func upgradeAccountAppStore(originalTransactionId: String, appAccountToken: String) -> Result<Void, LbError> {
        let err = lb_upgrade_account_app_store(lb, originalTransactionId, appAccountToken)

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func cancelSubscription() -> Result<Void, LbError> {
        let err = lb_cancel_subscription(lb)

        if let err {
            defer { lb_free_err(err) }
            return .failure(LbError(err.pointee))
        }

        return .success(())
    }

    public func getSubscriptionInfo() -> Result<SubscriptionInfo?, LbError> {
        let res = lb_get_subscription_info(lb)
        defer { lb_free_sub_info(res) }

        guard res.err == nil else {
            return .failure(LbError(res.err.pointee))
        }

        if res.info != nil {
            return .success(SubscriptionInfo(res.info.pointee))
        } else {
            return .success(nil)
        }
    }

    public func getStatus() -> Status {
        let res = lb_get_status(lb)
        defer { lb_free_status(res) }

        return Status(res)
    }

    class Notify {
        let closure: ((LbEvent) -> Void)?

        init(_ closure: ((LbEvent) -> Void)?) {
            self.closure = closure
        }

        func toPointer() -> UnsafeRawPointer {
            UnsafeRawPointer(Unmanaged.passRetained(self).toOpaque())
        }

        static func fromPtr(_ pointer: UnsafeRawPointer) -> Notify {
            Unmanaged<Notify>.fromOpaque(pointer).takeUnretainedValue()
        }
    }

    public func subscribe(notify: ((LbEvent) -> Void)?) {
        let notifyObj = Notify(notify).toPointer()
        let lbNotifyFunc: LbNotify = { (obj: UnsafeRawPointer?, event: LbEvent) in
            Notify.fromPtr(obj!).closure!(event)
        }

        lb_subscribe(lb, notifyObj, lbNotifyFunc)
    }
}

public class MockLb: LbAPI {
    static let usage = UsageMetrics(
        synced: UsageItem(exact: 100, human: "100 B"),
        local: UsageItem(exact: 100, human: "100 B"),
        added: .zero,
        freed: .zero,
        dataCap: UsageItem(exact: 1000, human: "1 KB")
    )

    public var lbUnsafeRawPtr: UnsafeMutableRawPointer?
    public var events: Events = .init()

    public let account = Account(username: "smail", apiUrl: "https://app.lockbook.net")
    public let accountPK = "BQAAAAAAAAB0ZXN0MQkAAAAAAAAAdGVzdDEuY29tIAAAAAAAAAATIlUEJFM0ejFr3ywfEAKgZGfBAEMPuIUhb1uPiejwKg"
    public let accountPhrase = "turkey, era, velvet, detail, prison, income, dose, royal, fever, truly, unique, couple, party, example, piece, art, leaf, follow, rose, access, vacant, gather, wasp, audit"

    public let rootId: UUID
    public let file0: File
    public var file1: File
    public let file2: File
    public let file3: File
    public let file4: File
    public let file5: File

    public init() {
        rootId = UUID()

        file0 = File(id: rootId, parent: rootId, name: "smail", type: .folder, lastModifiedBy: "smail", lastModified: 1_735_857_212, owner: "smail", shares: [])
        file1 = File(id: UUID(), parent: rootId, name: "welcome.md", type: .document, lastModifiedBy: "smail", lastModified: 1_735_857_212, owner: "smail", shares: [Share(by: "smail", with: "parth", mode: .write), Share(by: "smail", with: "adam", mode: .write), Share(by: "smail", with: "travis", mode: .write), Share(by: "smail", with: "rando", mode: .read)])
        file2 = File(id: UUID(), parent: rootId, name: "about.md", type: .document, lastModifiedBy: "smail", lastModified: 1_735_857_215, owner: "smail", shares: [])
        file3 = File(id: UUID(), parent: rootId, name: "projects.md", type: .document, lastModifiedBy: "smail", lastModified: 1_735_857_220, owner: "smail", shares: [])
        file4 = File(id: UUID(), parent: rootId, name: "contact.md", type: .document, lastModifiedBy: "smail", lastModified: 1_735_857_225, owner: "smail", shares: [])
        file5 = File(id: UUID(), parent: rootId, name: "notes.md", type: .document, lastModifiedBy: "smail", lastModified: 1_735_857_230, owner: "smail", shares: [])
    }

    public func createAccount(username _: String, apiUrl _: String?, welcomeDoc _: Bool) -> Result<Account, LbError> {
        .success(account)
    }

    public func importAccount(key _: String, apiUrl _: String?) -> Result<Account, LbError> {
        .success(account)
    }

    public var isBeta = false

    public func getAccount() -> Result<Account, LbError> {
        .success(account)
    }

    public func deleteAccount() -> Result<Void, LbError> {
        .success(())
    }

    public func logoutAndExit() {}
    public func exportAccountPrivateKey() -> Result<String, LbError> { .success(accountPK) }
    public func exportAccountPhrase() -> Result<String, LbError> { .success(accountPhrase) }
    public func createSubAccount(label: String) -> Result<String, LbError> { .success("smail+\(label.lowercased())") }
    public func listSubAccounts() -> Result<[SubAccount], LbError> {
        .success([
            SubAccount(username: "smail+bot", usage: UsageItem(exact: 2048, human: "2 KB")),
            SubAccount(username: "smail+site", usage: UsageItem(exact: 100, human: "100 B")),
        ])
    }
    public func deleteSubAccount(username: String) -> Result<Void, LbError> { .success(()) }
    public func exportSubAccountPrivateKey(username: String) -> Result<String, LbError> { .success(accountPK) }
    public func exportSubAccountPhrase(username: String) -> Result<String, LbError> { .success(accountPhrase) }
    public func createFile(name: String, parent: UUID, fileType: FileType) -> Result<File, LbError> { .success(file1) }
    public func createLink(name: String, parent: UUID, target: UUID) -> Result<File, LbError> { .success(File(id: UUID(), parent: UUID(), name: "about-link.md", type: .link(file2.id), lastModifiedBy: "smail", lastModified: 1735857215, owner: "smail", shares: [])) }
    public func nextName(parent: UUID, desired: String) -> Result<String, LbError> { .success(desired) }
    public func getFile(id: UUID) -> Result<File, LbError> { .success(file1) }
    public func deleteFile(id: UUID) -> Result<Void, LbError> { .success(()) }
    public func duplicateFile(id: UUID) -> Result<File, LbError> { .success(file1) }
    public func readDoc(id: UUID) -> Result<[UInt8], LbError> { .success([]) }
    public func listMetadatas() -> Result<[File], LbError> { .success([file0, file1, file2, file3, file4, file5]) }
    public func renameFile(id: UUID, newName: String) -> Result<Void, LbError> { .success(()) }
    public func moveFile(id: UUID, newParent: UUID) -> Result<Void, LbError> { .success(()) }
    public func shareFile(id: UUID, username: String, mode: ShareMode) -> Result<Void, LbError> { .success(()) }
    public func unshareFile(id: UUID, username: String) -> Result<Void, LbError> {
        if file1.id == id {
            file1.shares.removeAll { $0.with == username }
        }
        return .success(())
    }
    public func knownUsernames() -> Result<[String], LbError> { .success(["smail", "parth", "adam", "travis", "rando"]) }
    public func usernameExists(username: String) -> Result<Bool, LbError> { .success(["smail", "parth", "adam", "travis", "rando"].contains(username.lowercased())) }
    public func getPendingShares() -> Result<[File], LbError> { .success([file1, file1, file1, file1, file1]) }
    public func getPendingShareFiles() -> Result<[File], LbError> { .success([file1, file1, file1, file1, file1]) }
    public func deletePendingShare(id: UUID) -> Result<Void, LbError> { .success(()) }
    public func debugInfo() -> String { "No debug info. This is a preview." }
    public func writePanicToFile(info: String, backtrace: String) -> Result<Void, LbError> { .success(()) }
    public func sync() -> Result<Void, LbError> { .success(()) }
    public func appForegrounded() {}
    public func pinFile(id: UUID) -> Result<Void, LbError> { .success(()) }
    public func searchAccepted(id _: UUID) -> Result<Void, LbError> { .success(()) }
    public func unpinFile(id: UUID) -> Result<Void, LbError> { .success(()) }
    public func listPinned() -> Result<[UUID], LbError> { .success([file1.id]) }
    public func getUsage() -> Result<UsageMetrics, LbError> { .success(MockLb.usage) }
    public func refreshUsage() -> Result<UsageMetrics, LbError> { .success(MockLb.usage) }
    public func getUsageBreakdown() -> Result<[UsageEntry], LbError> { .success([UsageEntry(id: file1.id, synced: 100, local: 100)]) }
    public func importFiles(sources: [String], dest: UUID) -> Result<Void, LbError> { .success(()) }
    public func exportFile(sourceId: UUID, dest: String, edit: Bool) -> Result<Void, LbError> { .success(()) }
    public func getFileLinkUrl(id: UUID) -> Result<String, LbError> {
        .success("https://app.lockbook.net/open/a6743b18-c7ef-4960-9825-8022e2fa5672")
    }
    public func pathSearcher() -> PathSearching { MockPathSearcher() }
    public func contentSearcher() -> ContentSearching { MockContentSearcher() }
    public func stripeCheckoutURL() -> Result<String, LbError> { .success("https://checkout.stripe.com/") }
    public func stripeBillingPortalURL() -> Result<String, LbError> { .success("https://billing.stripe.com/") }
    public func upgradeAccountAppStore(originalTransactionId: String, appAccountToken: String) -> Result<Void, LbError> { .success(()) }
    public func cancelSubscription() -> Result<Void, LbError> { .success(()) }
    public func getSubscriptionInfo() -> Result<SubscriptionInfo?, LbError> { .success(nil) }
}
