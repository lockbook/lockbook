import SwiftUI
import SwiftWorkspace

struct OpenLbLinkModifier: ViewModifier {
    static let trustedHost = "app.lockbook.net"
    static let openRoute = "open"
    static let sharedFilesHost = "sharedFiles"
    static let chatGptHost = "chatgpt"
    static let appGroupId = "group.app.lockbook"

    @Environment(\.openURL) private var openURL

    @Environment(FilesModel.self) private var filesModel
    @Environment(HomeState.self) private var homeState
    @Environment(WorkspaceInputState.self) private var workspaceInput
    @Environment(WorkspaceOutputState.self) private var workspaceOutput

    func body(content: Content) -> some View {
        content
            .onOpenURL { url in
                open(url, fromWorkspace: false)
            }
            .onContinueUserActivity(NSUserActivityTypeBrowsingWeb) { activity in
                if let url = activity.webpageURL {
                    open(url, fromWorkspace: false)
                }
            }
            .onChange(of: workspaceOutput.urlsOpened) { _, urls in
                guard !urls.isEmpty else {
                    return
                }

                for url in urls {
                    open(url, fromWorkspace: true)
                }

                workspaceOutput.urlsOpened = []
            }
            .onReceive(NotificationCenter.default.publisher(for: .chatGptAuthDidChange)) { _ in
                workspaceInput.redraw.send(())
            }
    }

    private func open(_ url: URL, fromWorkspace: Bool) {
        #if LOCKBOOK_DIRECT
        // Stripe's return link activates Lockbook. Only the server can confirm payment.
        if ["lb:", "lb://", "lb:///"].contains(url.absoluteString.lowercased()) {
            Task.detached { _ = AppState.lb.refreshUsage() }
            return
        }
        #endif
        if url.scheme == "lb" {
            if url.host() == Self.sharedFilesHost {
                // The share extension is iOS-only. Never import paths supplied
                // by an external URL with the unsandboxed app's privileges.
                #if !LOCKBOOK_DIRECT
                importSharedFiles(url)
                #endif
                return
            }

            if url.host() == "search" {
                #if os(iOS)
                    workspaceOutput.openSearch = true
                #else
                    workspaceInput.showSearch()
                #endif
                return
            }

            if url.host()?.lowercased() == Self.chatGptHost {
                handleChatGptLink(url, fromWorkspace: fromWorkspace)
                return
            }

            guard let host = url.host(), let id = UUID(uuidString: host) else {
                AppState.shared.error = .custom(title: "Could not open link", msg: "Invalid link")
                return
            }

            syncAndOpen(id: id, heading: url.fragment)
            return
        }

        if url.host() == Self.trustedHost,
           url.pathComponents.count > 2,
           url.pathComponents[1] == Self.openRoute,
           let id = UUID(uuidString: url.pathComponents[2])
        {
            syncAndOpen(id: id, heading: url.fragment)
            return
        }

        openURL(url)
    }

    private func handleChatGptLink(_ url: URL, fromWorkspace: Bool) {
        let action = url.pathComponents
            .dropFirst()
            .first?
            .lowercased()

        switch action {
        case "signin":
            // Only workspace UI actions may initiate OAuth sign-in / loopback listeners.
            guard fromWorkspace else {
                return
            }
            Task { @MainActor in
                do {
                    _ = try await ChatGptAuth.shared.signIn(dataDir: AppState.dataDir)
                    workspaceInput.redraw.send(())
                } catch ChatGptAuthError.cancelled, ChatGptAuthError.alreadyInProgress {
                    return
                } catch {
                    AppState.shared.error = .custom(
                        title: "ChatGPT Sign-In Failed",
                        msg: error.localizedDescription
                    )
                }
            }

        case "signout":
            // External deep links must never sign the user out of ChatGPT.
            guard fromWorkspace else {
                return
            }
            Task { @MainActor in
                do {
                    try await ChatGptAuth.shared.signOutAsync(dataDir: AppState.dataDir)
                    workspaceInput.redraw.send(())
                } catch {
                    AppState.shared.error = .custom(
                        title: "ChatGPT Sign-Out Failed",
                        msg: error.localizedDescription
                    )
                }
            }

        case "callback":
            // Handled by ASWebAuthenticationSession; ignore if delivered to the app delegate.
            return

        default:
            if fromWorkspace {
                AppState.shared.error = .custom(title: "Could not open link", msg: "Invalid link")
            }
        }
    }

    private func importSharedFiles(_ url: URL) {
        guard let query = url.query(),
              let container = FileManager.default.containerURL(
                  forSecurityApplicationGroupIdentifier: Self.appGroupId
              )
        else {
            return
        }

        let urls = query.components(separatedBy: ",").compactMap { component in
            component.removingPercentEncoding.map {
                container.appendingPathComponent($0)
            }
        }

        guard !urls.isEmpty else {
            return
        }

        importWhenRootLoads(urls)
    }

    private func importWhenRootLoads(_ urls: [URL]) {
        if let root = filesModel.root {
            filesModel.importFiles(urls: urls, into: root)
            return
        }

        DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) {
            importWhenRootLoads(urls)
        }
    }

    private func syncAndOpen(id: UUID, heading: String?) {
        homeState.openingLink = true

        DispatchQueue.global(qos: .userInitiated).async {
            let syncResult = AppState.lb.sync()
            let file = AppState.lb.getFile(id: id)

            DispatchQueue.main.async {
                homeState.openingLink = false
                filesModel.loadFiles()

                switch file {
                case let .success(file):
                    workspaceInput.openFile(id: file.id, heading: heading)
                    homeState.compactColumn = .detail
                case .failure:
                    if case let .failure(err) = syncResult {
                        AppState.shared.error = .lb(error: err)
                    } else {
                        AppState.shared.error = .custom(
                            title: "Could not open link",
                            msg: "This file was deleted or isn't shared with you."
                        )
                    }
                }
            }
        }
    }
}
