import Foundation
import Observation
import SwiftUI
import SwiftWorkspace

enum OnboardingStep: Hashable {
    case create
    case signIn
    case backup
    case backupMethod(BackupMethod)
    case syncing
}

enum BackupMethod: CaseIterable, Hashable {
    case device
    case passwordManager
    case phrase
}

@MainActor @Observable final class OnboardingModel {
    var path: [OnboardingStep] = []

    var username = ""
    var accountKey = ""
    var apiURL = ""

    private(set) var phrase: [String] = []
    private(set) var compactKey = ""
    private(set) var backups: Set<BackupMethod> = []
    private(set) var working = false
    private(set) var error: String?

    private static let maxUsernameLength = 32

    var usernameProblem: String? {
        let allowed = username.unicodeScalars.allSatisfy {
            $0.isASCII && (CharacterSet.alphanumerics.contains($0) || "-_.@".unicodeScalars.contains($0))
        }
        guard allowed else { return "Use only letters, numbers and - _ . @" }
        return username.count <= Self.maxUsernameLength ? nil : "Use \(Self.maxUsernameLength) characters or fewer"
    }

    private var server: String {
        apiURL.isEmpty ? AppState.defaultApiUrl : apiURL
    }

    private static func looksComplete(_ key: String) -> Bool {
        let words = key.split { $0.isWhitespace || $0 == "," }
        return words.count == 24 || (words.count == 1 && words[0].count >= 44)
    }

    func show(_ step: OnboardingStep?) {
        error = nil
        path = step.map { [$0] } ?? []
    }

    func clearError() {
        error = nil
    }

    func createAccount() {
        guard !working, !username.isEmpty, usernameProblem == nil else { return }
        let username = username, server = server

        run {
            AppState.lb.createAccount(username: username, apiUrl: server, welcomeDoc: true)
        } onSuccess: { [self] _ in
            accountCreated()
        } onFailure: { [self] in
            if case let .success(account) = AppState.lb.getAccount() {
                self.username = account.username
                accountCreated()
            }
        }
    }

    private func accountCreated() {
        error = nil
        AppState.shared.accountCreatedThisSession = true
        if case let .success(text) = AppState.lb.exportAccountPhrase() {
            phrase = text.split(separator: " ").map(String.init)
        }
        if case let .success(text) = AppState.lb.exportAccountPrivateKey() {
            compactKey = text
        }
        path = [.backup]
    }

    func keyChanged() {
        error = nil
        if Self.looksComplete(accountKey) {
            signIn(reportsFailure: false)
        }
    }

    func signIn(reportsFailure: Bool = true) {
        guard !working, !accountKey.isEmpty else { return }
        let key = accountKey, server = server

        run(reportsFailure: reportsFailure) {
            AppState.lb.importAccount(key: key, apiUrl: server)
        } onSuccess: { [self] _ in
            path = [.syncing]
            sync()
        } onFailure: { [self] in
            if accountKey != key {
                keyChanged()
            }
        }
    }

    func scanned(_ text: String) {
        guard Self.looksComplete(text) else {
            error = "That QR code isn’t a Lockbook key"
            return
        }
        accountKey = text
        signIn()
    }

    func scanFailed(cameraDenied: Bool) {
        error = cameraDenied
            ? "Lockbook can’t use the camera. Allow it in Settings, then try again."
            : "Couldn’t read that QR code"
    }

    func sync() {
        run {
            AppState.lb.sync()
        } onSuccess: { _ in
            AppState.shared.checkIfLoggedIn()
        }
    }

    func showBackup(_ method: BackupMethod) {
        path = [.backup, .backupMethod(method)]
    }

    func showBackupOptions() {
        path = [.backup]
    }

    func backedUp(_ method: BackupMethod) {
        backups.insert(method)
        path = [.backup]
    }

    func finish() {
        AppState.shared.checkIfLoggedIn()
    }

    private static func message(for error: LbError) -> String {
        switch error.code {
        case .accountNonexistent, .usernameNotFound: "No account uses that key"
        case .keyPhraseInvalid: "That phrase isn’t right. Check the words and their order."
        case .serverUnreachable: "Couldn’t reach the server. Check your connection and try again."
        default: error.msg
        }
    }

    private func run<T>(
        reportsFailure: Bool = true,
        _ operation: @escaping () -> Result<T, LbError>,
        onSuccess: @escaping (T) -> Void,
        onFailure: @escaping () -> Void = {}
    ) {
        working = true
        error = nil

        DispatchQueue.global(qos: .userInitiated).async {
            let result = operation()
            DispatchQueue.main.async { [self] in
                working = false
                switch result {
                case let .success(value):
                    onSuccess(value)
                case let .failure(err):
                    if reportsFailure {
                        error = Self.message(for: err)
                    }
                    onFailure()
                }
            }
        }
    }
}
