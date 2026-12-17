import SwiftUI
import SwiftWorkspace

struct UpgradeAccountView: View {
    @Environment(BillingState.self) private var billingState

    let settingsModel: SettingsModel

    #if LOCKBOOK_DIRECT
    @Environment(\.dismiss) private var dismiss
    @State private var stage: Stage = .review

    private enum Stage {
        case review, opening, failed, waiting, timedOut, done
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text(stage == .done ? "You’re on Premium" : "Upgrade to Premium")
                .font(.title2.bold())

            switch stage {
            case .review, .opening, .failed:
                let usage = settingsModel.usage ?? AppState.lb.events.status.usage
                if let cap = usage.dataCap, usage.overCap {
                    Text("Your files take up **\(usage.local.human)** and Free has room for **\(cap.human)**.")
                }
                Text("Premium has room for **30 GB** of notes and files.")
                GroupBox {
                    VStack(spacing: 12) {
                        HStack {
                            Text("Price")
                            Spacer()
                            Text("$2.99 / month").foregroundStyle(.secondary)
                        }
                        Divider()
                        HStack {
                            Text("Storage")
                            Spacer()
                            Text("30 GB").foregroundStyle(.secondary)
                        }
                    }
                    .padding(8)
                }
                Text("You pay on Stripe’s page in your browser. Cancel anytime.")
                    .foregroundStyle(.secondary)
                if stage == .failed {
                    Text("Couldn’t open Stripe Checkout. Please try again.").foregroundStyle(.red)
                }
                Text("[Terms of Service](https://lockbook.net/tos) · [Privacy Policy](https://lockbook.net/privacy-policy)")
                    .font(.caption)
            case .waiting:
                HStack {
                    ProgressView().controlSize(.small)
                    Text("Finish paying in your browser.")
                }
            case .timedOut:
                Text("We haven’t confirmed your upgrade yet. If you paid, check again before starting another checkout.")
            case .done:
                Text("You have room for **30 GB** of notes and files.")
            }

            HStack {
                if stage != .done {
                    Button("Back") {
                        if stage == .waiting || stage == .timedOut {
                            stage = .review
                        } else {
                            dismiss()
                        }
                    }
                    .keyboardShortcut(.cancelAction)
                }
                Spacer()
                switch stage {
                case .opening:
                    ProgressView().controlSize(.small)
                case .review, .failed, .waiting:
                    Button(stage == .waiting ? "Open the page again" : "Continue in browser") {
                        stage = .opening
                    }
                    .disabled(billingState.openingStripe)
                    .keyboardShortcut(.return, modifiers: .command)
                    .buttonStyle(.borderedProminent)
                case .timedOut:
                    Button("Check again") { stage = .waiting }
                case .done:
                    Button("Done") { dismiss() }.keyboardShortcut(.defaultAction)
                }
            }
        }
        .padding(24)
        .frame(width: 460)
        .fixedSize(horizontal: false, vertical: true)
        .task(id: stage) {
            switch stage {
            case .opening: await openCheckout()
            case .waiting:
                if let paid = try? await billingState.waitForPremium(), !Task.isCancelled {
                    stage = paid ? .done : .timedOut
                }
            default: break
            }
        }
    }

    private func openCheckout() async {
        do {
            try await billingState.open(.checkout)
            stage = .waiting
        } catch let err as LbError where err.code == .alreadyPremium {
            stage = .waiting
        } catch {
            if !Task.isCancelled { stage = .failed }
        }
    }
    #else
    var body: some View {
        VStack(alignment: .leading) {
            Text("Expand your storage to **30GB** for **\(billingState.subProduct?.displayPrice ?? "$2.99")** a month.")
                .padding(.bottom, 30)

            if let usage = settingsModel.usage, let cap = usage.dataCap {
                VStack(alignment: .leading, spacing: 15) {
                    Text("Current Usage:")

                    ProgressView(value: Double(min(usage.local.exact, cap.exact)), total: Double(cap.exact))
                }
                .padding(.vertical, 15)

                VStack(alignment: .leading, spacing: 15) {
                    Text("If you upgraded, your usage would be:")

                    ProgressView(value: Double(usage.local.exact), total: BillingState.PREMIUM_DATA_CAP)
                }
                .padding(.vertical, 15)
            } else {
                ProgressView()
            }

            Spacer()

            Button(action: {
                billingState.launchPurchasePremium()
            }, label: {
                Text("Subscribe")
                    .fontWeight(.semibold)
                    .frame(maxWidth: .infinity)
                    .frame(height: 30)
            })
            .buttonStyle(.borderedProminent)
            .padding(.bottom, 10)

            switch billingState.purchaseState {
            case .failure:
                Text("Failed to purchase. Please try again later.")
                    .foregroundStyle(.red)
                    .fontWeight(.bold)
                    .frame(maxWidth: .infinity, alignment: .center)

            default:
                HStack {
                    Spacer()

                    ProgressView()
                        .opacity(billingState.purchaseState == .processing || billingState.purchaseState == .pending ? 1 : 0)

                    Spacer()
                }
            }

            Text("Please review our [Terms of Service](https://lockbook.net/tos) and our [Privacy Policy](https://lockbook.net/privacy-policy).")
                .foregroundColor(.gray)
                .font(.caption)
                .padding(.top, 5)
                .frame(maxWidth: .infinity, alignment: .center)
        }
        .navigationTitle("Upgrade Account")
        .largeNavigationTitle()
        .padding(.vertical, 10)
        .padding(.horizontal, 20)
        .onAppear {
            if settingsModel.usage == nil {
                settingsModel.load()
            }
        }
    }
    #endif
}

#Preview {
    NavigationStack {
        UpgradeAccountView(settingsModel: .preview)
    }
    .environment(BillingState.preview)
}
