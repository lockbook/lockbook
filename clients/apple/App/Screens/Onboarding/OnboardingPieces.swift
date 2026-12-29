import SwiftUI

enum OnboardingLogoPlacement {
    case above
    case beside
}

struct OnboardingPitch: View {
    let logo: OnboardingLogoPlacement

    private var iconWidth: CGFloat {
        logo == .beside ? 48 : 32
    }

    private var roomy: Bool {
        logo == .beside
    }

    var body: some View {
        VStack(alignment: .leading, spacing: roomy ? 32 : 28) {
            header

            VStack(alignment: .leading, spacing: roomy ? 24 : 20) {
                feature(
                    "lock.shield", "Private by design",
                    "Everything is end-to-end encrypted. Only you, and people you share with, can read it."
                )
                feature(
                    "square.and.pencil", "Notes, drawings and files",
                    "Write in Markdown, sketch, and keep PDFs and photos in real folders."
                )
                feature(
                    "person.2", "Share by username",
                    "Invite someone to one note or a whole folder. No email needed."
                )
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private var header: some View {
        switch logo {
        case .above:
            VStack(alignment: .leading, spacing: 8) {
                OnboardingLogo(width: 60)
                    .padding(.bottom, 8)
                titles
            }
        case .beside:
            HStack(alignment: .top, spacing: 16) {
                OnboardingLogo(width: iconWidth)
                titles
            }
        }
    }

    private var titles: some View {
        VStack(alignment: .leading, spacing: logo == .beside ? 4 : 8) {
            Text("Lockbook")
                .font(.largeTitle)
                .fontWeight(.bold)
                .accessibilityAddTraits(.isHeader)

            Text("A private home for your notes, drawings and files.")
                .font(.title3)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func feature(_ icon: String, _ title: String, _ detail: String) -> some View {
        HStack(alignment: .top, spacing: 16) {
            Image(systemName: icon)
                .font(.title2)
                .foregroundStyle(Color.accentColor)
                .frame(width: iconWidth)
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.headline)

                Text(detail)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

struct OnboardingLogo: View {
    let width: CGFloat

    var body: some View {
        Image("logo")
            .resizable()
            .scaledToFit()
            .frame(width: width)
            .accessibilityHidden(true)
    }
}

struct OnboardingLegal: View {
    var body: some View {
        Text("By continuing you accept the [Terms of Service](https://lockbook.net/tos) and [Privacy Policy](https://lockbook.net/privacy-policy).")
            .font(.caption)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity)
    }
}

struct OnboardingHeading: View {
    @Environment(\.onboardingCentered) private var centered

    let title: String
    let detail: LocalizedStringKey?

    init(_ title: String, _ detail: LocalizedStringKey? = nil) {
        self.title = title
        self.detail = detail
    }

    var body: some View {
        VStack(alignment: centered ? .center : .leading, spacing: 6) {
            Text(title)
                .font(.title)
                .fontWeight(.semibold)
                .accessibilityAddTraits(.isHeader)

            if let detail {
                Text(detail)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .multilineTextAlignment(centered ? .center : .leading)
        .frame(maxWidth: .infinity, alignment: centered ? .center : .leading)
    }
}

struct OnboardingError: View {
    let message: String?

    var body: some View {
        if let message {
            Label(message, systemImage: "exclamationmark.circle")
                .font(.callout)
                .foregroundStyle(.red)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

struct OnboardingButtonLabel: View {
    let title: String
    let working: Bool

    init(_ title: String, working: Bool = false) {
        self.title = title
        self.working = working
    }

    var body: some View {
        Text(title)
            .fontWeight(.semibold)
            .opacity(working ? 0 : 1)
            .overlay {
                if working {
                    ProgressView()
                        .controlSize(.small)
                }
            }
            .frame(maxWidth: .infinity)
        #if os(iOS)
            .frame(minHeight: 30)
        #endif
    }
}

struct OnboardingAdvancedButton: View {
    @Environment(OnboardingModel.self) private var model
    @State private var showSheet = false

    var body: some View {
        @Bindable var model = model

        Button {
            showSheet = true
        } label: {
            Text("Advanced")
                .foregroundStyle(.secondary)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(model.working)
        .sheet(isPresented: $showSheet) {
            SetAPIURLView(apiURL: $model.apiURL, unsavedAPIURL: model.apiURL)
                .frame(minWidth: 320)
                .presentationSizing(.fitted)
        }
    }
}

struct OnboardingSidebarBackground: View {
    var body: some View {
        #if os(macOS)
            TranslucentMaterial()
        #else
            Color(uiColor: .secondarySystemBackground)
        #endif
    }
}

#if os(macOS)
    private struct TranslucentMaterial: NSViewRepresentable {
        func makeNSView(context _: Context) -> NSVisualEffectView {
            let view = NSVisualEffectView()
            view.blendingMode = .behindWindow
            view.material = .hudWindow
            view.state = .active
            return view
        }

        func updateNSView(_: NSVisualEffectView, context _: Context) {}
    }
#endif

extension EnvironmentValues {
    @Entry var onboardingCentered = false
}

extension View {
    @ViewBuilder func onboardingButton(prominent: Bool = true) -> some View {
        if prominent {
            buttonStyle(.borderedProminent)
                .buttonBorderShape(.capsule)
                .controlSize(.large)
        } else {
            buttonStyle(.bordered)
                .buttonBorderShape(.capsule)
                .controlSize(.large)
        }
    }

    func onboardingField() -> some View {
        autocorrectionDisabled()
            .autocapitalizationDisabled()
        #if os(macOS)
            .textFieldStyle(.roundedBorder)
            .controlSize(.large)
        #else
            .textFieldStyle(.plain)
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
            .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 12))
        #endif
    }
}
