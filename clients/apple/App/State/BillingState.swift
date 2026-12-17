#if !LOCKBOOK_DIRECT
import StoreKit
#endif
import SwiftUI
import SwiftWorkspace

@Observable class BillingState {
    static let PREMIUM_DATA_CAP: Double = 30_000_000_000

    #if LOCKBOOK_DIRECT
    enum StripePage {
        case checkout, portal

        func url(_ address: String) -> URL? {
            let host = self == .checkout ? "checkout.stripe.com" : "billing.stripe.com"
            guard let url = URL(string: address), url.scheme == "https", url.host() == host,
                  url.user() == nil, url.password() == nil, url.port == nil || url.port == 443 else {
                return nil
            }
            return url
        }
    }

    private(set) var openingStripe = false

    @MainActor func open(_ page: StripePage) async throws {
        try Task.checkCancellation()
        guard !openingStripe else { throw CancellationError() }
        openingStripe = true
        defer { openingStripe = false }

        let result = await Task.detached(priority: .userInitiated) {
            switch page {
            case .checkout: AppState.lb.stripeCheckoutURL()
            case .portal: AppState.lb.stripeBillingPortalURL()
            }
        }.value
        try Task.checkCancellation()
        guard let url = page.url(try result.get()), NSWorkspace.shared.open(url) else {
            throw URLError(.badURL)
        }
    }

    // A canceled Stripe account can still have a subscription record. Only
    // the server's refreshed cap confirms that the upgrade has taken effect.
    @concurrent func waitForPremium() async throws -> Bool {
        let deadline = ContinuousClock.now + .seconds(15 * 60)
        while ContinuousClock.now < deadline {
            try Task.checkCancellation()
            if let usage = try? AppState.lb.refreshUsage().get(), usage.hasPremium == true {
                try Task.checkCancellation()
                Task.detached { _ = AppState.lb.sync() }
                return true
            }
            try await Task.sleep(for: .seconds(3))
        }
        return false
    }
    #else
    static let MONTHLY_SUBSCRIPTION_PRODUCT_ID = "basic.premium"

    var subProduct: Product?
    var purchaseState: PurchaseState = .uninitiated

    init() {
        Task.detached { [self] in
            await listenToTransactions()
        }
    }

    func requestProducts() async {
        guard
            let storeProducts = try? await Product.products(for: [
                BillingState.MONTHLY_SUBSCRIPTION_PRODUCT_ID,
            ])
        else {
            return
        }

        if storeProducts.count == 1 {
            subProduct = storeProducts[0]
        }
    }

    func listenToTransactions() async {
        if subProduct == nil {
            await requestProducts()
        }

        if subProduct == nil {
            return
        }

        for await verificationRes in Transaction.updates {
            await processTransactionUpdate(verificationRes: verificationRes)
        }
    }

    func processTransactionUpdate(verificationRes: VerificationResult<StoreKit.Transaction>) async {
        guard case let .verified(transaction) = verificationRes else {
            return
        }

        if case let .success(.some(info)) = AppState.lb.getSubscriptionInfo(),
           info.isPremium() == true
        {
            return
        }

        let originalID = String(transaction.originalID)
        guard let appAccountToken = transaction.appAccountToken else {
            return
        }

        let res = AppState.lb.upgradeAccountAppStore(
            originalTransactionId: originalID,
            appAccountToken: appAccountToken.uuidString.lowercased()
        )

        switch res {
        case .success:
            await transaction.finish()
        case let .failure(err):
            if err.code == .appStoreAccountAlreadyLinked {
                await transaction.finish()
            }
        }
    }

    func launchPurchasePremium() {
        Task {
            await purchasePremium()
        }
    }

    func purchasePremium() async {
        await MainActor.run { purchaseState = .processing }

        if subProduct == nil {
            await requestProducts()
        }

        guard let subProduct else {
            await MainActor.run { purchaseState = .failure }
            return
        }

        guard
            let res = try? await subProduct.purchase(options: [
                Product.PurchaseOption.appAccountToken(UUID()),
            ])
        else {
            await MainActor.run { purchaseState = .failure }
            return
        }

        switch res {
        case let .success(verificationRes):
            await MainActor.run { purchaseState = .success }
            await processTransactionUpdate(verificationRes: verificationRes)
        case .pending:
            await MainActor.run { purchaseState = .pending }
        case .userCancelled:
            await MainActor.run { purchaseState = .uninitiated }
        default:
            await MainActor.run { purchaseState = .failure }
        }
    }
    #endif
}

#if LOCKBOOK_DIRECT
extension UsageMetrics {
    var hasPremium: Bool? {
        dataCap.map { Double($0.exact) >= BillingState.PREMIUM_DATA_CAP }
    }
}
#else
enum PurchaseState {
    case uninitiated
    case processing
    case pending
    case success
    case failure
}
#endif

extension BillingState {
    static var preview: BillingState {
        BillingState()
    }
}
