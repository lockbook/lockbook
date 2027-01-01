import SwiftUI

struct OnboardingView: View {
    @State private var model = OnboardingModel()
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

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
        .overlay {
            GeometryReader { geometry in
                if let burst = model.burst, !reduceMotion {
                    let space = geometry.frame(in: .global).origin
                    Confetti(
                        origin: CGPoint(x: burst.origin.x - space.x, y: burst.origin.y - space.y),
                        started: burst.started
                    )
                }
            }
            .ignoresSafeArea()
            .allowsHitTesting(false)
        }
        .task(id: model.burst?.started) {
            guard model.burst != nil, (try? await Task.sleep(for: .seconds(Confetti.duration))) != nil else { return }
            model.endCelebration()
        }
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
                DecryptIntro { OnboardingPitch() }
                    .frame(maxWidth: Self.pitchWidth)
            }
            .background {
                OnboardingSidebarBackground().ignoresSafeArea()
            }
            .ignoresSafeArea(.keyboard)

            Divider().ignoresSafeArea()

            pane {
                ZStack { form }
                    .frame(maxWidth: usesKeyWidth ? Self.keyWidth : Self.formWidth)
                    .animation(.smooth(duration: 0.4), value: step)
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
            .onboardingStepTransition()
        case .signIn:
            VStack(spacing: 20) {
                SignInForm()
                alternative("New to Lockbook?", "Create Account") { model.show(nil) }
            }
            .onboardingStepTransition()
        case .backup:
            BackupOptions()
                .onboardingStepTransition()
        case let .backupMethod(method):
            BackupMethodForm(method: method)
                .onboardingStepTransition()
        case .syncing:
            SyncingStatus()
                .onboardingStepTransition()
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

private struct OnboardingWelcome: View {
    @Environment(OnboardingModel.self) private var model

    private static let maxWidth: CGFloat = 540

    var body: some View {
        GeometryReader { geometry in
            let margin = max(0, geometry.size.width - Self.maxWidth) / 2 + 28
            let tall = geometry.size.height > 700

            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if tall {
                        Spacer(minLength: 0)
                    }

                    OnboardingTitle(logoWidth: 44, gap: 12)
                        .padding(.horizontal, margin)

                    Spacer(minLength: 20)
                        .frame(maxHeight: tall ? 28 : .infinity)

                    DecryptIntro {
                        OnboardingCarousel(width: geometry.size.width, margin: margin)
                    }

                    if tall {
                        Spacer(minLength: 0)
                    }

                    actions
                        .padding(.top, 20)
                        .padding(.horizontal, margin)
                }
                .padding(.top, 24)
                .padding(.bottom, 16)
                .frame(minHeight: geometry.size.height, alignment: .top)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
    }

    private var actions: some View {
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
        }
    }
}

private struct OnboardingCompactView: View {
    @Environment(OnboardingModel.self) private var model

    var body: some View {
        @Bindable var model = model

        NavigationStack(path: $model.path) {
            OnboardingWelcome()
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
                .navigationBarBackButtonHidden(step == .backup || step == .syncing || model.working || (step == .create && model.created))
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
