import AuthenticationServices
import Foundation
import SwiftWorkspace

#if os(iOS)
    import UIKit
#elseif os(macOS)
    import AppKit
#endif

enum ChatGptAuthError: LocalizedError {
    case alreadyInProgress
    case invalidAuthorizeURL
    case cancelled
    case missingCallbackURL
    case sessionStartFailed
    case bridge(String)

    var errorDescription: String? {
        switch self {
        case .alreadyInProgress:
            return "ChatGPT sign-in is already in progress."
        case .invalidAuthorizeURL:
            return "Could not build ChatGPT sign-in URL."
        case .cancelled:
            return "ChatGPT sign-in was cancelled."
        case .missingCallbackURL:
            return "ChatGPT sign-in finished without returning a callback URL."
        case .sessionStartFailed:
            return "Could not present the ChatGPT sign-in sheet."
        case let .bridge(message):
            return message
        }
    }
}

/// Native iOS & macOS `ASWebAuthenticationSession` coordinator for Sign in with ChatGPT.
///
/// Generates PKCE + loopback/callback session state in Rust via `ChatGptBridge`,
/// presents the system authentication sheet, and completes the HTTPS token exchange
/// off the main thread before persisting credentials locally (`0600`).
@MainActor
final class ChatGptAuth: NSObject, ASWebAuthenticationPresentationContextProviding {
    static let shared = ChatGptAuth()

    private var activeSession: ASWebAuthenticationSession?
    private var activeContinuation: CheckedContinuation<URL, Error>?
    private var isSigningIn = false

    private override init() {
        super.init()
    }

    /// Launches the native `ASWebAuthenticationSession` sheet and resolves with the
    /// persisted account status once the authorization code is exchanged for tokens.
    func signIn(
        dataDir: String = AppState.dataDir,
        redirectURI: String? = nil,
        ephemeral: Bool = false
    ) async throws -> ChatGptStatus {
        guard !isSigningIn, activeSession == nil else {
            throw ChatGptAuthError.alreadyInProgress
        }
        isSigningIn = true
        defer { isSigningIn = false }

        let sessionInfo: ChatGptSignInSession = try await Task.detached(priority: .userInitiated) {
            do {
                return try ChatGptBridge.beginSignIn(
                    dataDir: dataDir,
                    redirectURI: redirectURI
                )
            } catch {
                throw ChatGptAuthError.bridge(error.localizedDescription)
            }
        }.value

        guard let authURL = URL(string: sessionInfo.authorizeURL) else {
            ChatGptBridge.cancelSignIn(state: sessionInfo.state)
            throw ChatGptAuthError.invalidAuthorizeURL
        }

        let callbackURL: URL
        do {
            callbackURL = try await presentSession(
                url: authURL,
                callbackScheme: sessionInfo.callbackScheme,
                ephemeral: ephemeral
            )
        } catch {
            ChatGptBridge.cancelSignIn(state: sessionInfo.state)
            throw error
        }

        let callbackString = callbackURL.absoluteString
        let status: ChatGptStatus = try await Task.detached(priority: .userInitiated) {
            do {
                return try ChatGptBridge.completeSignIn(
                    dataDir: dataDir,
                    callbackURL: callbackString
                )
            } catch {
                throw ChatGptAuthError.bridge(error.localizedDescription)
            }
        }.value

        NotificationCenter.default.post(name: .chatGptAuthDidChange, object: status)
        return status
    }

    /// Completion-handler convenience wrapper for non-async UI callers.
    func signIn(
        dataDir: String = AppState.dataDir,
        redirectURI: String? = nil,
        ephemeral: Bool = false,
        completion: @escaping @MainActor (Result<ChatGptStatus, Error>) -> Void
    ) {
        Task { @MainActor in
            do {
                let status = try await signIn(
                    dataDir: dataDir,
                    redirectURI: redirectURI,
                    ephemeral: ephemeral
                )
                completion(.success(status))
            } catch {
                completion(.failure(error))
            }
        }
    }

    /// Reads the device's local ChatGPT sign-in status off the main thread without network IO.
    func fetchStatus(dataDir: String = AppState.dataDir) async -> ChatGptStatus {
        await Task.detached(priority: .userInitiated) {
            (try? ChatGptBridge.status(dataDir: dataDir)) ?? .signedOut
        }.value
    }

    /// Reads the device's local ChatGPT sign-in status synchronously without performing network IO.
    func status(dataDir: String = AppState.dataDir) -> ChatGptStatus {
        (try? ChatGptBridge.status(dataDir: dataDir)) ?? .signedOut
    }

    /// Deletes local ChatGPT credentials and clears cached model listings off the main thread.
    func signOutAsync(dataDir: String = AppState.dataDir) async throws {
        try await Task.detached(priority: .userInitiated) {
            try ChatGptBridge.signOut(dataDir: dataDir)
        }.value
        NotificationCenter.default.post(
            name: .chatGptAuthDidChange,
            object: ChatGptStatus.signedOut
        )
    }

    /// Deletes local ChatGPT credentials and clears cached model listings.
    func signOut(dataDir: String = AppState.dataDir) throws {
        try ChatGptBridge.signOut(dataDir: dataDir)
        NotificationCenter.default.post(
            name: .chatGptAuthDidChange,
            object: ChatGptStatus.signedOut
        )
    }

    private func finishSession(with result: Result<URL, Error>) {
        activeSession = nil
        guard let continuation = activeContinuation else {
            return
        }
        activeContinuation = nil
        continuation.resume(with: result)
    }

    private func presentSession(
        url: URL,
        callbackScheme: String,
        ephemeral: Bool
    ) async throws -> URL {
        try await withCheckedThrowingContinuation { continuation in
            self.activeContinuation = continuation
            let webSession = ASWebAuthenticationSession(
                url: url,
                callbackURLScheme: callbackScheme
            ) { [weak self] callbackURL, error in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    if let error {
                        if let authErr = error as? ASWebAuthenticationSessionError,
                           authErr.code == .canceledLogin
                        {
                            self.finishSession(with: .failure(ChatGptAuthError.cancelled))
                        } else {
                            self.finishSession(with: .failure(error))
                        }
                        return
                    }
                    guard let callbackURL else {
                        self.finishSession(with: .failure(ChatGptAuthError.missingCallbackURL))
                        return
                    }
                    self.finishSession(with: .success(callbackURL))
                }
            }
            webSession.presentationContextProvider = self
            webSession.prefersEphemeralWebBrowserSession = ephemeral
            self.activeSession = webSession

            if !webSession.start() {
                self.finishSession(with: .failure(ChatGptAuthError.sessionStartFailed))
            }
        }
    }

    nonisolated func presentationAnchor(
        for session: ASWebAuthenticationSession
    ) -> ASPresentationAnchor {
        MainActor.assumeIsolated {
            #if os(iOS)
                let scenes = UIApplication.shared.connectedScenes
                    .compactMap { $0 as? UIWindowScene }
                let activeScene = scenes.first { $0.activationState == .foregroundActive }
                    ?? scenes.first
                if let keyWindow = activeScene?.windows.first(where: { $0.isKeyWindow }) {
                    return keyWindow
                }
                if let firstWindow = activeScene?.windows.first {
                    return firstWindow
                }
                if let activeScene {
                    return UIWindow(windowScene: activeScene)
                }
                return ASPresentationAnchor()
            #elseif os(macOS)
                return NSApplication.shared.keyWindow
                    ?? NSApplication.shared.mainWindow
                    ?? NSApplication.shared.windows.first
                    ?? ASPresentationAnchor()
            #endif
        }
    }
}
