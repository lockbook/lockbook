import Foundation
import SwiftWorkspace

@Observable class SettingsModel {
    var usage: UsageMetrics? = nil
    #if LOCKBOOK_DIRECT
    var paymentPlatform: PaymentPlatform?
    var isPremium: Bool? {
        guard AppState.shared.account?.isSubAccount == false else { return nil }
        return usage?.hasPremium
    }
    #else
    var isPremium: Bool? = nil
    #endif

    func load() {
        loadSubscriptionInfo()
        loadUsages()
    }

    func loadTier() {
        #if LOCKBOOK_DIRECT
        loadUsages()
        #else
        loadSubscriptionInfo()
        #endif
    }

    func loadSubscriptionInfo() {
        guard AppState.shared.account?.isSubAccount != true else {
            return
        }

        DispatchQueue.global(qos: .userInitiated).async {
            let res = AppState.lb.getSubscriptionInfo()

            DispatchQueue.main.async {
                switch res {
                case let .success(info):
                    #if LOCKBOOK_DIRECT
                    self.paymentPlatform = info?.platform
                    #else
                    self.isPremium = info?.isPremium() ?? false
                    #endif
                case let .failure(err):
                    self.report(err)
                }
            }
        }
    }

    func loadUsages() {
        DispatchQueue.global(qos: .userInitiated).async {
            let res = AppState.lb.refreshUsage()

            DispatchQueue.main.async {
                switch res {
                case let .success(usage):
                    self.usage = usage
                case let .failure(err):
                    self.report(err)
                }
            }
        }
    }

    func cancelSubscription() {
        DispatchQueue.global(qos: .userInitiated).async {
            let res = AppState.lb.cancelSubscription()

            DispatchQueue.main.async {
                switch res {
                case .success:
                    self.loadTier()
                case let .failure(err):
                    AppState.shared.error = .lb(error: err)
                }
            }
        }
    }

    func deleteAccountAndExit() {
        #if os(macOS)
        FinderIntegration.shared.setEnabled(false) { self.deleteAccount() }
        #else
        deleteAccount()
        #endif
    }

    private func deleteAccount() {
        switch AppState.lb.deleteAccount() {
        case .success:
            exit(0)
        case let .failure(err):
            AppState.shared.error = .lb(error: err)
        }
    }

    private func report(_ err: LbError) {
        if err.code != .serverUnreachable {
            AppState.shared.error = .lb(error: err)
        }
    }
}

extension SettingsModel {
    static var preview: SettingsModel {
        SettingsModel()
    }
}
