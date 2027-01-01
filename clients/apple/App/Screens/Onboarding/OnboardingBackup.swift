#if os(iOS)
    import AuthenticationServices
#endif
import SwiftUI

struct BackupOptions: View {
    @Environment(OnboardingModel.self) private var model

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            OnboardingHeading(
                "Back up your account",
                "Your key is the only way back in, and we can’t recover it for you. Pick at least one."
            )

            VStack(spacing: 0) {
                ForEach(BackupMethod.allCases, id: \.self) { method in
                    if method != BackupMethod.allCases.first {
                        Divider().padding(.leading, 56).padding(.trailing, 14)
                    }
                    row(method)
                }
            }
            .background(.quaternary.opacity(0.5))
            .clipShape(.rect(cornerRadius: 12))

            Button(action: model.finish) {
                OnboardingButtonLabel(model.shownBackups.isEmpty ? "Continue" : "Start Writing")
            }
            .onboardingButton()
            .keyboardShortcut(.defaultAction)
            .disabled(model.backups.isEmpty)
        }
        .task(id: model.backups) {
            guard model.shownBackups != model.backups,
                  (try? await Task.sleep(for: .milliseconds(350))) != nil
            else { return }
            withAnimation(.bouncy) { model.revealBackups() }
        }
        #if os(iOS)
        .sensoryFeedback(.success, trigger: model.shownBackups)
        #endif
    }

    private func row(_ method: BackupMethod) -> some View {
        let done = model.shownBackups.contains(method)

        return Button {
            model.showBackup(method)
        } label: {
            HStack(spacing: 12) {
                Image(systemName: method.icon)
                    .font(.title2)
                    .foregroundStyle(Color.accentColor)
                    .frame(width: 30)
                    .accessibilityHidden(true)

                VStack(alignment: .leading, spacing: 2) {
                    Text(method.title)
                        .font(.headline)

                    Text(method.detail)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }

                Spacer(minLength: 8)

                Image(systemName: done ? "checkmark.circle.fill" : "chevron.right")
                    .font(done ? .title3 : .callout.weight(.semibold))
                    .foregroundStyle(done ? AnyShapeStyle(.green) : AnyShapeStyle(.tertiary))
                    .contentTransition(.symbolEffect(.replace))
                    .symbolEffect(.bounce, value: done)
                    .accessibilityLabel(done ? "Done" : "")
                    .accessibilityHidden(!done)
            }
            .multilineTextAlignment(.leading)
            .padding(14)
            .contentShape(.rect)
        }
        .buttonStyle(OnboardingRowStyle())
    }
}

struct BackupMethodForm: View {
    @Environment(OnboardingModel.self) private var model
    @Environment(\.onboardingCentered) private var wide

    let method: BackupMethod

    @State private var offeredSave = false

    private var savesDirectly: Bool {
        #if os(iOS)
            if #available(iOS 26.2, *) {
                return method == .passwordManager
            }
        #endif
        return false
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            OnboardingHeading(
                method.title,
                savesDirectly ? "Save your key now, or copy it over yourself." : method.instructions
            )

            switch method {
            case .device: code
            case .passwordManager:
                #if os(iOS)
                    if #available(iOS 26.2, *) {
                        SavePasswordButton(username: model.username, password: model.compactKey, offered: $offeredSave)
                    }
                #endif
                credentials
            case .phrase: PhraseGrid(words: model.phrase)
            }

            Button {
                model.backedUp(method)
            } label: {
                OnboardingButtonLabel(method.confirmation)
            }
            .onboardingButton(prominent: !savesDirectly || offeredSave)
            .keyboardShortcut(.defaultAction)

            if wide {
                Button(action: model.showBackupOptions) {
                    Text("Back")
                        .foregroundStyle(Color.accentColor)
                        .padding(.vertical, 8)
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .keyboardShortcut(.cancelAction)
                .font(.callout)
                .frame(maxWidth: .infinity)
            }
        }
    }

    private var code: some View {
        QRView(text: model.compactKey)
            .background(.white, in: .rect(cornerRadius: 12))
            .frame(maxWidth: .infinity)
            .accessibilityElement()
            .accessibilityLabel("QR code containing your account key")
    }

    private var credentials: some View {
        VStack(spacing: 0) {
            CopyRow(title: "Username", value: model.username)
            Divider().padding(.horizontal, 14)
            CopyRow(title: "Password", value: model.compactKey, masked: true)
        }
        .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 12))
    }
}

#if os(iOS)
    @available(iOS 26.2, *)
    private struct SavePasswordButton: View {
        let username: String
        let password: String
        @Binding var offered: Bool

        @State private var saving = false
        @State private var error: String?

        var body: some View {
            VStack(alignment: .leading, spacing: 8) {
                Button(action: save) {
                    OnboardingButtonLabel("Save Password", working: saving)
                }
                .onboardingButton(prominent: !offered)
                .disabled(saving)

                OnboardingError(message: error)
            }
        }

        private func save() {
            let window = UIApplication.shared.connectedScenes
                .compactMap { ($0 as? UIWindowScene)?.keyWindow }
                .first
            guard let window else { return }

            saving = true
            error = nil
            Task {
                defer { saving = false }
                do {
                    try await ASCredentialDataManager().save(
                        password: ASPasswordCredential(user: username, password: password),
                        for: ASAutoFillURLScope(host: "app.lockbook.net"),
                        title: "Lockbook",
                        anchor: window
                    )
                    offered = true
                } catch {
                    self.error = "Couldn’t save the password. Try again, or copy the details below."
                }
            }
        }
    }
#endif

private struct CopyRow: View {
    let title: String
    let value: String
    var masked = false

    @State private var copied = false

    private var shown: String {
        masked ? "\(value.prefix(4)) •••• •••• \(value.suffix(4))" : value
    }

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.caption)
                    .foregroundStyle(.secondary)

                Text(shown)
                    .font(.callout.monospaced())
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .accessibilityLabel(masked ? "Hidden" : value)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            Button {
                ClipboardHelper.copyToClipboard(value)
                copied = true
            } label: {
                Text(copied ? "Copied" : "Copy")
                    .contentTransition(.numericText())
            }
            .animation(.snappy, value: copied)
            .buttonStyle(.bordered)
            .buttonBorderShape(.capsule)
            .accessibilityLabel(copied ? "\(title) copied" : "Copy \(title)")
        }
        .padding(14)
        .task(id: copied) {
            guard copied, (try? await Task.sleep(for: .seconds(2))) != nil else { return }
            copied = false
        }
    }
}

private struct PhraseGrid: View {
    let words: [String]

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var revealed = false

    private static let columns = 3

    var body: some View {
        let rows = (words.count + Self.columns - 1) / Self.columns

        Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 8) {
            ForEach(0 ..< rows, id: \.self) { row in
                GridRow {
                    ForEach(0 ..< Self.columns, id: \.self) { column in
                        let index = column * rows + row
                        if index < words.count {
                            HStack(alignment: .firstTextBaseline, spacing: 6) {
                                Text("\(index + 1)")
                                    .font(.caption.monospacedDigit())
                                    .foregroundStyle(.secondary)
                                    .frame(width: 18, alignment: .trailing)

                                Text(words[index])
                                    .font(.callout.monospaced())
                                    .lineLimit(1)
                                    .minimumScaleFactor(0.7)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .accessibilityElement(children: .combine)
                            .opacity(revealed ? 1 : 0)
                            .offset(y: revealed || reduceMotion ? 0 : 6)
                            .animation(.smooth(duration: 0.3).delay(reduceMotion ? 0 : 0.15 + Double(index) * 0.02), value: revealed)
                        }
                    }
                }
            }
        }
        .padding(14)
        .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 12))
        .onAppear { revealed = true }
    }
}

private extension BackupMethod {
    #if os(macOS)
        static let otherDevice = "phone"
    #else
        static let otherDevice = "computer"
    #endif

    var icon: String {
        switch self {
        case .device: "laptopcomputer.and.iphone"
        case .passwordManager: "key"
        case .phrase: "pencil.and.list.clipboard"
        }
    }

    var title: String {
        switch self {
        case .device: "Sign in on another device"
        case .passwordManager: "Save to a password manager"
        case .phrase: "24-word phrase"
        }
    }

    var detail: String {
        switch self {
        case .device: "Back up your key and sync your notes automatically to your \(Self.otherDevice)."
        case .passwordManager: "Store your compact key."
        case .phrase: "Keep your key on paper."
        }
    }

    var instructions: LocalizedStringKey {
        switch self {
        case .device: "Open Lockbook on your other device, choose to sign in, then scan this code."
        case .passwordManager: "Create a new login for Lockbook with these details."
        case .phrase: "Write these down in order. Anyone who has them can open your account."
        }
    }

    var confirmation: String {
        switch self {
        case .device: "I’ve Signed In There"
        case .passwordManager: "I’ve Saved It"
        case .phrase: "I’ve Written Them Down"
        }
    }
}
