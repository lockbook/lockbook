import SwiftUI

struct OnboardingPoint: Identifiable {
    let id: Int
    let icon: String
    let title: String
    let detail: String

    static let all = [
        OnboardingPoint(
            id: 0, icon: "lock.shield", title: "Private by design",
            detail: "Everything is end-to-end encrypted. Only you, and people you share with, can read it."
        ),
        OnboardingPoint(
            id: 1, icon: "square.and.pencil", title: "Notes, drawings and files",
            detail: "Write in Markdown, sketch, and keep PDFs and photos in real folders."
        ),
        OnboardingPoint(
            id: 2, icon: "person.2", title: "Share by username",
            detail: "Invite someone to one note or a whole folder. No email needed."
        ),
    ]
}

struct OnboardingPitch: View {
    private static let iconWidth: CGFloat = 48
    private static let gap: CGFloat = 16

    var body: some View {
        VStack(alignment: .leading, spacing: 32) {
            OnboardingTitle(logoWidth: Self.iconWidth, gap: Self.gap)

            VStack(alignment: .leading, spacing: 24) {
                ForEach(OnboardingPoint.all) { feature($0) }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func feature(_ point: OnboardingPoint) -> some View {
        HStack(alignment: .top, spacing: Self.gap) {
            Image(systemName: point.icon)
                .font(.title2)
                .foregroundStyle(Color.accentColor)
                .frame(width: Self.iconWidth)
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 2) {
                Text(point.title)
                    .font(.headline)

                DecryptingText(point.detail, order: point.id)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

struct OnboardingTitle: View {
    let logoWidth: CGFloat
    let gap: CGFloat

    var body: some View {
        HStack(alignment: .top, spacing: gap) {
            OnboardingLogo(width: logoWidth)

            VStack(alignment: .leading, spacing: 4) {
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
        ZStack(alignment: .leading) {
            if let message {
                Label(message, systemImage: "exclamationmark.circle")
                    .font(.callout)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .transition(.opacity)
            }
        }
        .animation(.snappy(duration: 0.25), value: message)
    }
}

struct OnboardingButtonLabel: View {
    @Environment(\.isEnabled) private var isEnabled

    let title: String
    let working: Bool
    let done: Bool

    init(_ title: String, working: Bool = false, done: Bool = false) {
        self.title = title
        self.working = working
        self.done = done
    }

    var body: some View {
        Text(title)
            .fontWeight(.semibold)
            .contentTransition(.numericText())
            .opacity(working || done ? 0 : 1)
            .overlay {
                if done {
                    Image(systemName: "checkmark")
                        .fontWeight(.bold)
                        .transition(.scale(scale: 0.3).combined(with: .opacity))
                        .accessibilityLabel("Done")
                } else if working {
                    ProgressView()
                        .controlSize(.small)
                        .tint(isEnabled ? .white : nil)
                        .transition(.opacity)
                }
            }
            .animation(.snappy, value: title)
            .animation(.snappy(duration: 0.2), value: working)
            .animation(.bouncy(duration: 0.35), value: done)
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
    func onboardingButton(prominent: Bool = true) -> some View {
        buttonStyle(OnboardingDipStyle(prominent: prominent))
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
