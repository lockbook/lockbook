import SwiftUI

#if os(macOS) && LOCKBOOK_DIRECT
    import Sparkle

    @MainActor private final class AppUpdates: ObservableObject {
        private let controller = SPUStandardUpdaterController(
            startingUpdater: !isPreviewEnvironmentKey.defaultValue,
            updaterDelegate: nil,
            userDriverDelegate: nil
        )
        @Published private(set) var canCheckForUpdates = false

        init() {
            controller.updater.publisher(for: \.canCheckForUpdates)
                .assign(to: &$canCheckForUpdates)
        }

        func checkForUpdates() {
            controller.updater.checkForUpdates()
        }
    }
#endif

let mainWindowId = "main"

@main
struct LockbookApp: App {
    private let crashReporter = MetricKitCrashReporter {
        URL(fileURLWithPath: ProcessInfo.processInfo.environment["LOCKBOOK_PATH"] ?? AppState.LB_LOC)
    }
    @State private var billingState = BillingState()
    #if os(macOS) && LOCKBOOK_DIRECT
        @StateObject private var updates = AppUpdates()
    #endif

    @Environment(\.openWindow) private var openWindow

    init() {
        #if os(iOS)
            UserDefaults.standard.register(defaults: ["openInNewTab": UIDevice.current.userInterfaceIdiom != .phone])
        #endif
        if !isPreviewEnvironmentKey.defaultValue {
            crashReporter.start()
        }
    }

    var body: some Scene {
        WindowGroup(id: mainWindowId) {
            ContentView()
                .environment(billingState)
                .handlesExternalEvents(preferring: ["*"], allowing: ["*"])
        }
        #if os(macOS)
            .handlesExternalEvents(matching: ["*"])
        #endif
        .commands {
            #if os(macOS) && LOCKBOOK_DIRECT
                CommandGroup(after: .appInfo) {
                    Button("Check for Updates…", action: updates.checkForUpdates)
                        .disabled(!updates.canCheckForUpdates)
                }
            #endif

            CommandGroup(replacing: .newItem) {
                Button("New File") {
                    NotificationCenter.default.post(name: .createNewFile, object: nil)
                }
                .keyboardShortcut("n", modifiers: .command)

                #if os(macOS)
                    Button("New Window") {
                        openWindow(id: mainWindowId)
                    }
                    .keyboardShortcut("n", modifiers: [.command, .shift])
                #endif
            }

            CommandGroup(after: .sidebar) {
                Button("Show Sidebar") {
                    NotificationCenter.default.post(name: .toggleSidebar, object: nil)
                }
                .keyboardShortcut("s", modifiers: .command)
            }

            #if os(iOS)
                CommandGroup(after: .textEditing) {
                    Button("Find in Document") {
                        NotificationCenter.default.post(name: .findInDocument, object: nil)
                    }
                    .keyboardShortcut("f", modifiers: .command)

                    Button("Search Everywhere") {
                        NotificationCenter.default.post(name: .searchEverywhere, object: nil)
                    }
                    .keyboardShortcut("f", modifiers: [.command, .shift])

                    Button("Open by Name") {
                        NotificationCenter.default.post(name: .openByName, object: nil)
                    }
                    .keyboardShortcut("o", modifiers: .command)
                }

                CommandGroup(replacing: .saveItem) {
                    Button("Close Tab") {
                        NotificationCenter.default.post(name: .closeActiveTab, object: nil)
                    }
                    .keyboardShortcut("w", modifiers: .command)
                }
            #endif
        }

        WindowGroup(id: documentWindowId, for: UUID.self) { $fileId in
            if let fileId {
                DocumentWindowView(fileId: fileId)
            }
        }
        #if os(macOS)
            .windowStyle(.hiddenTitleBar)
            .defaultSize(width: 640, height: 760)
        #endif

        #if os(macOS)
            Settings {
                SettingsView()
                    .environment(billingState)
            }
            .commands {
                CommandGroup(replacing: .appSettings) {
                    SettingsCommand()
                }
            }
        #endif
    }
}

#if os(macOS)
    private struct SettingsCommand: View {
        @Environment(\.openSettings) private var openSettings

        var body: some View {
            Button("Settings…") {
                openSettings()
            }
            .keyboardShortcut(",", modifiers: .command)
            .disabled(!AppState.shared.isLoggedIn)
        }
    }
#endif

extension Notification.Name {
    static let createNewFile = Notification.Name("createNewFile")
    static let toggleSidebar = Notification.Name("toggleSidebar")
    static let findInDocument = Notification.Name("findInDocument")
    static let searchEverywhere = Notification.Name("searchEverywhere")
    static let closeActiveTab = Notification.Name("closeActiveTab")
    static let focusSearchField = Notification.Name("focusSearchField")
    static let openByName = Notification.Name("openByName")
    static let showFromStorage = Notification.Name("showFromStorage")
}

struct ContentView: View {
    @State private var appState = AppState.shared

    var body: some View {
        Group {
            if appState.isLoggedIn {
                HomeView()
                    #if os(macOS)
                    .onAppear { FinderIntegration.shared.refresh() }
                    #endif
            } else {
                OnboardingView()
            }
        }
        .alert(item: $appState.error) { err in
            Alert(
                title: Text(err.title),
                message: Text(err.message),
                dismissButton: .default(Text("Ok"), action: {
                    AppState.shared.error = nil
                })
            )
        }
    }
}

#Preview {
    ContentView()
}
