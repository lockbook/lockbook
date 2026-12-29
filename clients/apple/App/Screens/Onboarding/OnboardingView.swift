import SwiftUI

struct OnboardingView: View {
    @State private var model = OnboardingModel()
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    private static let wideWidth: CGFloat = 700

    var body: some View {
        GeometryReader { geometry in
            if geometry.size.width >= Self.wideWidth, !dynamicTypeSize.isAccessibilitySize {
                OnboardingWideView()
            } else {
                OnboardingCompactView()
            }
        }
        .environment(model)
        #if os(macOS)
            .frame(minWidth: 820, minHeight: 580)
            .toolbar(removing: .title)
            .toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
        #endif
    }
}

private struct OnboardingWideView: View {
    @Environment(OnboardingModel.self) private var model

    #if os(macOS)
        private static let pitchWidth: CGFloat = 360
        private static let formWidth: CGFloat = 280
        private static let keyWidth: CGFloat = 340
    #else
        private static let pitchWidth: CGFloat = 400
        private static let formWidth: CGFloat = 340
        private static let keyWidth: CGFloat = 400
    #endif

    private var step: OnboardingStep {
        model.path.last ?? .create
    }

    private var usesKeyWidth: Bool {
        switch step {
        case .backup, .backupMethod: true
        case .create, .signIn, .syncing: false
        }
    }

    var body: some View {
        HStack(spacing: 0) {
            pane {
                OnboardingPitch(logo: .beside)
                    .frame(maxWidth: Self.pitchWidth)
            }
            .background {
                OnboardingSidebarBackground().ignoresSafeArea()
            }
            .ignoresSafeArea(.keyboard)

            Divider().ignoresSafeArea()

            pane {
                form
                    .frame(maxWidth: usesKeyWidth ? Self.keyWidth : Self.formWidth)
            }
            .safeAreaInset(edge: .bottom) {
                if step == .create || step == .signIn {
                    VStack(spacing: 10) {
                        if step == .create {
                            OnboardingLegal()
                        }
                        OnboardingAdvancedButton()
                            .font(.caption)
                    }
                    .padding(.horizontal, 32)
                    .padding(.bottom, 20)
                }
            }
            #if os(macOS)
            .background {
                Color(nsColor: .textBackgroundColor).ignoresSafeArea()
            }
            #endif
        }
        .environment(\.onboardingCentered, true)
    }

    @ViewBuilder private var form: some View {
        switch step {
        case .create:
            VStack(spacing: 20) {
                CreateAccountForm()
                alternative("Already have an account?", "Sign In") { model.show(.signIn) }
            }
        case .signIn:
            VStack(spacing: 20) {
                SignInForm()
                alternative("New to Lockbook?", "Create Account") { model.show(nil) }
            }
        case .backup:
            BackupOptions()
        case let .backupMethod(method):
            BackupMethodForm(method: method)
        case .syncing:
            SyncingStatus()
        }
    }

    private func alternative(_ question: String, _ title: String, action: @escaping () -> Void) -> some View {
        HStack(spacing: 4) {
            Text(question)
                .foregroundStyle(.secondary)

            Button(action: action) {
                Text(title)
                    .foregroundStyle(Color.accentColor)
                    .padding(.vertical, 8)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .disabled(model.working)
        }
        .font(.callout)
    }

    private func pane(@ViewBuilder content: @escaping () -> some View) -> some View {
        GeometryReader { geometry in
            ScrollView {
                content()
                    .padding(.horizontal, 40)
                    .padding(.vertical, 32)
                    .padding(.bottom, max(0, geometry.safeAreaInsets.top - geometry.safeAreaInsets.bottom))
                    .frame(maxWidth: .infinity, minHeight: geometry.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
    }
}

private struct OnboardingCompactView: View {
    @Environment(OnboardingModel.self) private var model

    var body: some View {
        @Bindable var model = model

        NavigationStack(path: $model.path) {
            page {
                OnboardingPitch(logo: .above)

                Spacer(minLength: 32)

                VStack(spacing: 12) {
                    Button {
                        model.show(.create)
                    } label: {
                        OnboardingButtonLabel("Create Account")
                    }
                    .onboardingButton()

                    Button {
                        model.show(.signIn)
                    } label: {
                        OnboardingButtonLabel("I Have an Account")
                    }
                    .onboardingButton(prominent: false)

                    OnboardingLegal()
                        .padding(.top, 8)
                }
            }
            .navigationDestination(for: OnboardingStep.self) { step in
                page {
                    switch step {
                    case .create: CreateAccountForm()
                    case .signIn: SignInForm()
                    case .backup: BackupOptions()
                    case let .backupMethod(method): BackupMethodForm(method: method)
                    case .syncing: SyncingStatus()
                    }
                    Spacer(minLength: 0)
                }
                .toolbar {
                    if step == .create || step == .signIn {
                        ToolbarItem(placement: .primaryAction) {
                            OnboardingAdvancedButton()
                        }
                    }
                }
                .navigationBarBackButtonHidden(step == .backup || step == .syncing || model.working)
            }
        }
    }

    private func page(@ViewBuilder content: @escaping () -> some View) -> some View {
        GeometryReader { geometry in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    content()
                }
                .padding(.horizontal, 28)
                .padding(.vertical, 24)
                .frame(maxWidth: 540, minHeight: geometry.size.height, alignment: .top)
                .frame(maxWidth: .infinity)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
    }
}

#Preview("Onboarding") {
    OnboardingView()
}
