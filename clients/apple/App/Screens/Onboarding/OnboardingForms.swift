#if os(iOS)
    import CodeScanner
#endif
import SwiftUI

struct CreateAccountForm: View {
    @Environment(OnboardingModel.self) private var model
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var model = model

        VStack(alignment: .leading, spacing: 20) {
            OnboardingHeading("Create your account")

            VStack(alignment: .leading, spacing: 8) {
                TextField("Username", text: $model.username)
                    .onboardingField()
                    .focused($focused)
                    .onSubmit(model.createAccount)
                    .onChange(of: model.username) { model.clearError() }

                OnboardingError(message: model.usernameProblem ?? model.error)
            }

            Button {
                if model.username.isEmpty {
                    focused = true
                } else {
                    model.createAccount()
                }
            } label: {
                OnboardingButtonLabel("Create Account", working: model.working)
            }
            .onboardingButton()
            .keyboardShortcut(.defaultAction)
            .disabled(model.usernameProblem != nil || model.working)
        }
        #if os(macOS)
            .onAppear { focused = true }
        #endif
    }
}

struct SignInForm: View {
    @Environment(OnboardingModel.self) private var model
    @FocusState private var focused: Bool
    @State private var showScanner = false

    var body: some View {
        @Bindable var model = model

        VStack(alignment: .leading, spacing: 20) {
            OnboardingHeading(
                "Sign in with your key",
                "Settings → Account on an existing device"
            )

            VStack(alignment: .leading, spacing: 8) {
                SecureField("Phrase or compact key", text: $model.accountKey)
                    .textContentType(.password)
                    .onboardingField()
                    .focused($focused)
                    .onSubmit { model.signIn() }
                    .onChange(of: model.accountKey) { model.keyChanged() }

                OnboardingError(message: model.error)
            }

            Button {
                if model.accountKey.isEmpty {
                    focused = true
                } else {
                    model.signIn()
                }
            } label: {
                OnboardingButtonLabel("Sign In", working: model.working)
            }
            .onboardingButton()
            .keyboardShortcut(.defaultAction)
            .disabled(model.working)

            Button {
                showScanner = true
            } label: {
                Label("Scan QR Code", systemImage: "qrcode.viewfinder")
                    .fontWeight(.semibold)
                    .frame(maxWidth: .infinity)
                #if os(iOS)
                    .frame(minHeight: 30)
                #endif
            }
            .onboardingButton(prominent: false)
            .disabled(model.working)
            .sheet(isPresented: $showScanner) { scanner }
        }
        #if os(macOS)
            .onAppear { focused = true }
        #endif
    }

    private var scanner: some View {
        #if os(iOS)
            CodeScannerView(codeTypes: [.qr], simulatedData: "This is simulated data") { result in
                showScanner = false
                switch result {
                case let .success(scan): model.scanned(scan.string)
                case .failure(.permissionDenied): model.scanFailed(cameraDenied: true)
                case .failure: model.scanFailed(cameraDenied: false)
                }
            }
        #else
            QRScannerSheet { text in
                showScanner = false
                model.scanned(text)
            }
        #endif
    }
}

struct SyncingStatus: View {
    @Environment(OnboardingModel.self) private var model
    @Environment(\.onboardingCentered) private var centered

    var body: some View {
        VStack(spacing: 20) {
            if let error = model.error {
                OnboardingHeading("Couldn’t load your notes", "You’re signed in, but the first sync didn’t finish.")
                OnboardingError(message: error)
                    .frame(maxWidth: .infinity, alignment: centered ? .center : .leading)

                Button(action: model.sync) {
                    OnboardingButtonLabel("Try Again")
                }
                .onboardingButton()
            } else {
                ProgressView("Loading your notes…")
            }
        }
        .frame(maxWidth: .infinity, minHeight: 200)
    }
}
