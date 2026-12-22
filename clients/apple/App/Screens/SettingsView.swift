import SwiftUI
import SwiftWorkspace

#if os(iOS)
    struct SettingsView: View {
        @State private var model = SettingsModel()

        @State private var showAccountKeys = false

        @AppStorage("contactLinkedSites") private var contactLinkedSites: Bool = false
        @AppStorage("spellCheck") private var spellCheck: Bool = true
        @AppStorage("openInNewTab") private var openInNewTab: Bool = true

        var body: some View {
            Form {
                Section("Account") {
                    UsernameRow()

                    Button("Reveal Account Keys") {
                        AuthHelper.authenticateWithBiometricsOrPasscode { success in
                            showAccountKeys = success
                        }
                    }

                    if AppState.shared.account?.isSubAccount == false {
                        NavigationLink("Sub-accounts") {
                            SubAccountsView(settingsModel: model)
                        }
                    }

                    LogoutButton()
                }

                ChatGptSettingsSection()

                Section("Usage") {
                    UsageSettingsRows(model: model)
                }

                Section(
                    header: Text("Tabs"),
                    footer: Text(
                        "When off, files open in the current tab by default."
                    )
                ) {
                    Toggle("Open files in new tabs", isOn: $openInNewTab)
                }

                Section(
                    header: Text("Editor"),
                    footer: Text(
                        "Showing titles and preview cards means contacting the linked site, which reveals your IP address and that you opened the note. Off by default."
                    )
                ) {
                    Toggle("Fetch link previews", isOn: $contactLinkedSites)
                }

                Section {
                    Toggle("Check spelling", isOn: $spellCheck)
                }

                Section("Privacy") {
                    Text("[Privacy Policy](https://lockbook.net/privacy-policy)")
                        .foregroundColor(.accentColor)

                    Text("[Terms of Service](https://lockbook.net/tos)")
                        .foregroundColor(.accentColor)

                    DeleteAccountButton(model: model)
                }

                Section("Debug") {
                    ServerRow()

                    NavigationLink("Debug Info") {
                        DebugView()
                    }
                }
            }
            .navigationDestination(isPresented: $showAccountKeys) {
                AccountKeysView()
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.large)
            .onAppear {
                model.load()
            }
        }
    }

#else
    struct SettingsView: View {
        @State private var model = SettingsModel()

        var body: some View {
            NavigationStack {
                TabView {
                    SettingsAccountView(model: model)
                        .tabItem {
                            Label("Account", systemImage: "person")
                        }

                    SettingsUsageView(model: model)
                        .tabItem {
                            Label("Storage", systemImage: "externaldrive")
                        }

                    SettingsGeneralView()
                        .tabItem {
                            Label("General", systemImage: "gearshape")
                        }

                    SettingsEditorView()
                        .tabItem {
                            Label("Editor", systemImage: "doc.text")
                        }

                    SettingsDebugView(model: model)
                        .tabItem {
                            Label("Debug", systemImage: "hammer")
                        }
                }
                .navigationTitle("Settings")
            }
            .frame(width: 540, height: 520)
            .onAppear {
                model.load()
            }
            #if LOCKBOOK_DIRECT
            .onChange(of: AppState.lb.events.status.usage.dataCap) {
                model.usage = AppState.lb.events.status.usage
                model.loadSubscriptionInfo()
            }
            #endif
        }
    }

    struct SettingsAccountView: View {
        let model: SettingsModel

        @State private var showAccountKeys = false

        var body: some View {
            Form {
                Section("Account") {
                    UsernameRow()

                    Button(action: {
                        AuthHelper.authenticateWithBiometricsOrPasscode { success in
                            showAccountKeys = success
                        }
                    }, label: {
                        Text("Reveal Account Keys")
                            .foregroundStyle(.foreground)
                        Spacer()
                        Image(systemName: "chevron.right")
                            .imageScale(.small)
                            .foregroundStyle(.gray)
                    })
                    .buttonStyle(.borderless)

                    if AppState.shared.account?.isSubAccount == false {
                        NavigationLink("Sub-accounts") {
                            SubAccountsView(settingsModel: model)
                        }
                    }

                    HStack {
                        Text("Logout")
                        Spacer()
                        LogoutButton()
                    }
                }

                ChatGptSettingsSection()

                Section("Privacy") {
                    HStack {
                        Text("Privacy Policy")
                        Spacer()
                        Link("Open in browser", destination: URL(string: "https://lockbook.net/privacy-policy")!)
                    }

                    HStack {
                        Text("Terms of Service")
                        Spacer()
                        Link("Open in browser", destination: URL(string: "https://lockbook.net/tos")!)
                    }

                    HStack {
                        Text("Delete Account")
                        Spacer()
                        DeleteAccountButton(model: model)
                    }
                }
            }
            .formStyle(.grouped)
            .navigationDestination(isPresented: $showAccountKeys) {
                AccountKeysView()
                    .toolbar {
                        ToolbarItem(placement: .principal) {
                            Text("Account Keys").font(.headline)
                        }
                    }
            }
        }
    }

    struct SettingsUsageView: View {
        let model: SettingsModel

        @State private var storage = StorageModel()

        var body: some View {
            Form {
                if let usage = storage.usage {
                    Section {
                        StorageSummaryView(usage: usage)
                    }

                    if let message = storageMessage(usage: usage, outOfSpace: AppState.lb.events.status.outOfSpace) {
                        Section {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(message.title)
                                    .font(.headline)
                                Text(message.detail)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                }

                Section("Plan") {
                    UsageSettingsRows(model: model)
                }

                Section {
                    Picker("Breakdown", selection: $storage.tab) {
                        ForEach(StorageTab.allCases) { tab in
                            Text(tab.rawValue).tag(tab)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()

                    if let report = storage.report {
                        StorageBreakdownRows(model: storage, report: report)
                    } else {
                        ProgressView()
                            .frame(maxWidth: .infinity)
                    }
                } header: {
                    Text("Breakdown")
                }
            }
            .formStyle(.grouped)
            .onAppear {
                storage.load()
            }
            .onChange(of: AppState.lb.events.status.usage) {
                storage.load(refreshCap: false)
            }
        }
    }

    struct SettingsGeneralView: View {
        @State private var finder = FinderIntegration.shared
        @AppStorage("openInNewTab") private var openInNewTab: Bool = true

        var body: some View {
            Form {
                Section("Finder") {
                    #if DEBUG
                    Toggle("Show Lockbook in Finder", isOn: .constant(false))
                        .disabled(true)
                    Text("Finder integration is disabled in development builds.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    #else
                    Toggle("Show Lockbook in Finder", isOn: Binding(
                        get: { finder.enabled }, set: { finder.setEnabled($0) }
                    ))
                    .disabled(finder.busy)
                    if finder.enabled {
                        Button("Open in Finder") { finder.open() }
                    }
                    Text("Files you open in Finder are downloaded as regular, unencrypted files on this Mac.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    #endif
                }
                Section("Tabs") {
                    Toggle("Open files in new tabs", isOn: $openInNewTab)
                    Text(
                        "When off, files open in the current tab by default."
                    )
                    .font(.caption)
                    .foregroundColor(.secondary)
                }
            }
            .formStyle(.grouped)
            .onAppear { finder.refresh() }
        }
    }

    struct SettingsEditorView: View {
        @AppStorage("contactLinkedSites") private var contactLinkedSites: Bool = false
        @AppStorage("spellCheck") private var spellCheck: Bool = true
        @AppStorage("columnWidth") private var columnWidth: Double = 900

        var body: some View {
            Form {
                Section("Link Previews") {
                    Toggle("Fetch link previews", isOn: $contactLinkedSites)
                    Text(
                        "Showing titles and preview cards means contacting the linked site, which reveals your IP address and that you opened the note. Off by default."
                    )
                    .font(.caption)
                    .foregroundColor(.secondary)
                }
                Section("Writing") {
                    Toggle("Check spelling", isOn: $spellCheck)
                    Picker("Text width", selection: $columnWidth) {
                        Text("Narrow").tag(600.0)
                        Text("Medium").tag(900.0)
                        Text("Wide").tag(1200.0)
                    }
                    .pickerStyle(.segmented)
                }
            }
            .formStyle(.grouped)
        }
    }

    struct SettingsDebugView: View {
        let model: SettingsModel

        var body: some View {
            Form {
                Section("Debug") {
                    ServerRow()

                    DebugView()
                }
            }
            .formStyle(.grouped)
        }
    }
#endif

struct UsernameRow: View {
    var body: some View {
        if let account = AppState.shared.account {
            HStack {
                Text("Username:")
                Spacer()
                Text(account.username)
            }
        } else {
            ProgressView()
        }
    }
}

struct ChatGptSettingsSection: View {
    @Environment(\.isPreview) private var isPreview

    @State private var status: ChatGptStatus = .signedOut
    @State private var hasLoaded = false
    @State private var isWorking = false
    @State private var errorMessage: String? = nil

    private var accountLabel: String {
        if let email = status.email, !email.isEmpty {
            return email
        }
        if let label = status.label, !label.isEmpty {
            return label
        }
        return "Connected"
    }

    private var formattedPlan: String? {
        guard let raw = status.planType?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty
        else {
            return nil
        }
        return raw.prefix(1).uppercased() + raw.dropFirst()
    }

    var body: some View {
        #if os(iOS)
            Section(
                header: Text("ChatGPT"),
                footer: Text(
                    "Sign in with your ChatGPT account to use OpenAI models in threads on this device. Credentials are stored locally."
                )
            ) {
                sectionContent
            }
        #else
            Section("ChatGPT") {
                sectionContent
                Text(
                    "Sign in with your ChatGPT account to use OpenAI models in threads on this device. Credentials are stored locally."
                )
                .font(.caption)
                .foregroundStyle(.secondary)
            }
        #endif
    }

    @ViewBuilder
    private var sectionContent: some View {
        Group {
            if !hasLoaded {
                ProgressView()
            } else if status.signedIn {
                HStack {
                    Text("Account")
                    Spacer()
                    Text(accountLabel)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }

                if let plan = formattedPlan {
                    HStack {
                        Text("Plan")
                        Spacer()
                        Text(plan)
                            .foregroundStyle(.secondary)
                    }
                }

                #if os(macOS)
                    HStack {
                        Text("Sign out")
                        Spacer()
                        signOutButton
                    }
                #else
                    signOutButton
                #endif
            } else {
                Button {
                    signIn()
                } label: {
                    HStack {
                        Text("Continue with ChatGPT")
                        if isWorking {
                            Spacer()
                            ProgressView()
                                #if os(macOS)
                                    .controlSize(.small)
                                #endif
                        }
                    }
                }
                .disabled(isWorking)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundStyle(.red)
            }
        }
        .task {
            await refreshStatus()
        }
        .onReceive(NotificationCenter.default.publisher(for: .chatGptAuthDidChange)) { notification in
            if let updated = notification.object as? ChatGptStatus {
                status = updated
                hasLoaded = true
                errorMessage = nil
            } else {
                Task { await refreshStatus() }
            }
        }
    }

    private var signOutButton: some View {
        Button("Sign out", role: .destructive) {
            signOut()
        }
        .disabled(isWorking)
    }

    private func refreshStatus() async {
        guard !isPreview else {
            hasLoaded = true
            return
        }
        status = await ChatGptAuth.shared.fetchStatus()
        hasLoaded = true
    }

    private func signIn() {
        guard !isWorking else { return }
        isWorking = true
        errorMessage = nil
        Task {
            defer { isWorking = false }
            do {
                status = try await ChatGptAuth.shared.signIn()
                hasLoaded = true
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }

    private func signOut() {
        guard !isWorking else { return }
        isWorking = true
        errorMessage = nil
        Task {
            defer { isWorking = false }
            do {
                try await ChatGptAuth.shared.signOutAsync()
                status = .signedOut
                hasLoaded = true
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }
}

struct ServerRow: View {
    var body: some View {
        if let account = AppState.shared.account {
            HStack {
                Text("Server:")
                    .padding(.trailing, 10)
                Text(account.apiUrl)
                    .lineLimit(1)
                    .truncationMode(.head)
                    .frame(maxWidth: .infinity, alignment: .trailing)
            }
        } else {
            ProgressView()
        }
    }
}

struct LogoutButton: View {
    @State private var confirmLogout = false

    var body: some View {
        Button("Logout", role: .destructive) {
            confirmLogout = true
        }
        .confirmationDialog(
            "Are you sure? Please make sure your key is backed up.",
            isPresented: $confirmLogout,
            titleVisibility: .visible
        ) {
            Button("Logout", role: .destructive) {
                #if os(macOS)
                FinderIntegration.shared.setEnabled(false) { AppState.lb.logoutAndExit() }
                #else
                AppState.lb.logoutAndExit()
                #endif
            }
        }
    }
}

struct DeleteAccountButton: View {
    let model: SettingsModel

    @State private var confirmDeleteAccount = false

    var body: some View {
        Button("Delete Account", role: .destructive) {
            confirmDeleteAccount = true
        }
        .confirmationDialog(
            "Are you sure you want to delete your account?",
            isPresented: $confirmDeleteAccount,
            titleVisibility: .visible
        ) {
            Button("Delete account", role: .destructive) {
                model.deleteAccountAndExit()
            }
        }
    }
}

struct UsageSettingsRows: View {
    let model: SettingsModel

    @State private var confirmCancelSubscription = false
    #if LOCKBOOK_DIRECT
    @State private var showUpgrade = false
    #endif
    #if os(macOS)
        @AppStorage("usageBarMode") private var usageBarMode: UsageBarDisplayMode = .whenHalf
    #endif

    var body: some View {
        if let isPremium = model.isPremium {
            HStack {
                Text("Current Tier:")
                Spacer()
                Text(isPremium ? "Premium" : "Free")
            }
            #if LOCKBOOK_DIRECT
            .sheet(isPresented: $showUpgrade) {
                UpgradeAccountView(settingsModel: model)
            }
            #endif

            if !isPremium {
                #if LOCKBOOK_DIRECT
                Button("Upgrade now") { showUpgrade = true }
                #else
                NavigationLink("Upgrade now") {
                    UpgradeAccountView(settingsModel: model)
                }
                #endif
            }
        }

        #if os(iOS)
            if let usage = model.usage {
                NavigationLink {
                    StorageView(settingsModel: model)
                } label: {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Text("Storage")
                            Spacer()
                            Text(usage.dataCap.map { "\(usage.local.human) of \($0.human)" } ?? usage.local.human)
                                .foregroundStyle(usage.overCap ? StorageInk.over : .secondary)
                        }
                        StorageBar(usage: usage)
                            .frame(height: 6)
                    }
                    .padding(.vertical, 4)
                }
            } else {
                ProgressView()
            }
        #endif

        #if os(macOS)
            Picker("Sidebar usage bar", selection: $usageBarMode) {
                ForEach(UsageBarDisplayMode.allCases) { mode in
                    Text(mode.label).tag(mode)
                }
            }
        #endif

        if model.isPremium == true {
            #if LOCKBOOK_DIRECT
            switch model.paymentPlatform {
            case .stripe:
                StripeBillingButton(model: model)
            case .appStore:
                Text("Manage your subscription in the App Store.").foregroundStyle(.secondary)
            case .googlePlay:
                cancelButton
            case nil:
                EmptyView()
            }
            #else
            cancelButton
            #endif
        }
    }

    private var cancelButton: some View {
        Button("Cancel Subscription", role: .destructive) {
            confirmCancelSubscription = true
        }
        .confirmationDialog(
            "Are you sure you want to cancel your subscription?",
            isPresented: $confirmCancelSubscription,
            titleVisibility: .visible
        ) {
            Button("Confirm", role: .destructive) {
                model.cancelSubscription()
            }
        }
    }
}

#if LOCKBOOK_DIRECT
private struct StripeBillingButton: View {
    let model: SettingsModel
    @Environment(BillingState.self) private var billingState
    @State private var opening = false
    @State private var refreshOnReturn = false
    @State private var failed = false

    var body: some View {
        Button("Manage billing…") { opening = true }
            .disabled(opening || billingState.openingStripe)
            .task(id: opening) {
                guard opening else { return }
                defer { opening = false }
                do {
                    try await billingState.open(.portal)
                    refreshOnReturn = true
                } catch {
                    failed = !Task.isCancelled
                }
            }
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
                guard refreshOnReturn else { return }
                refreshOnReturn = false
                model.load()
            }
            .alert("Couldn’t open Stripe billing. Please try again.", isPresented: $failed) {}
    }
}
#endif

struct AccountKeysView: View {
    let title: String
    let accountKey: String
    let phrase: String?

    init() {
        title = "Account Keys"
        accountKey = (try? AppState.lb.exportAccountPrivateKey().get()) ?? "ERROR"
        phrase = nil
    }

    init(title: String, accountKey: String, phrase: String) {
        self.title = title
        self.accountKey = accountKey
        self.phrase = phrase
    }

    var body: some View {
        Form {
            Section("Phrase") {
                AccountPhraseView(includeBackground: false, phrase: phrase)
            }

            Section("Compact") {
                VStack {
                    HStack {
                        Text(accountKey)
                            .font(.system(.body, design: .monospaced))
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .padding(10)

                        Spacer()

                        Button(action: {
                            ClipboardHelper.copyToClipboard(accountKey)
                        }) {
                            Image(systemName: "doc.on.doc")
                                .foregroundColor(.accentColor)
                                .padding(8)
                        }
                    }

                    HStack {
                        Spacer()
                        QRView(text: accountKey)
                        Spacer()
                    }
                    .padding(.top, 5)
                }
                .padding(.vertical, 5)
            }
        }
        #if os(iOS)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.large)
        #else
            .formStyle(.grouped)
        #endif
    }
}

#Preview {
    NavigationStack {
        SettingsView()
    }
    .environment(BillingState.preview)
}
