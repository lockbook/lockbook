import Bridge
import Foundation

public struct ChatGptSignInSession: Codable, Equatable, Sendable {
    public let authorizeURL: String
    public let state: String
    public let redirectURI: String
    public let callbackScheme: String

    enum CodingKeys: String, CodingKey {
        case authorizeURL = "authorize_url"
        case state
        case redirectURI = "redirect_uri"
        case callbackScheme = "callback_scheme"
    }
}

public struct ChatGptStatus: Codable, Equatable, Sendable {
    public let signedIn: Bool
    public let email: String?
    public let label: String?
    public let planType: String?
    public let expiresAt: Int64?

    public static let signedOut = ChatGptStatus(
        signedIn: false,
        email: nil,
        label: nil,
        planType: nil,
        expiresAt: nil
    )

    enum CodingKeys: String, CodingKey {
        case signedIn = "signed_in"
        case email
        case label
        case planType = "plan_type"
        case expiresAt = "expires_at"
    }
}

public enum ChatGptBridgeError: LocalizedError, Sendable {
    case ffi(String)
    case decoding(String)

    public var errorDescription: String? {
        switch self {
        case let .ffi(msg): return msg
        case let .decoding(msg): return msg
        }
    }
}

/// Thin Swift wrapper over `workspace-ffi`'s ChatGPT OAuth C-ABI entrypoints.
public enum ChatGptBridge {
    public static func beginSignIn(
        dataDir: String,
        redirectURI: String? = nil
    ) throws -> ChatGptSignInSession {
        let raw: CChatGptResult = dataDir.withCString { dirPtr in
            if let redirectURI {
                return redirectURI.withCString { redirectPtr in
                    chatgpt_begin_sign_in(dirPtr, redirectPtr)
                }
            } else {
                return chatgpt_begin_sign_in(dirPtr, nil)
            }
        }
        let json = try unwrap(raw)
        return try decode(ChatGptSignInSession.self, from: json)
    }

    public static func completeSignIn(
        dataDir: String,
        callbackURL: String
    ) throws -> ChatGptStatus {
        let raw: CChatGptResult = dataDir.withCString { dirPtr in
            callbackURL.withCString { urlPtr in
                chatgpt_complete_sign_in(dirPtr, urlPtr)
            }
        }
        let json = try unwrap(raw)
        return try decode(ChatGptStatus.self, from: json)
    }

    public static func cancelSignIn(state: String) {
        state.withCString { statePtr in
            chatgpt_cancel_sign_in(statePtr)
        }
    }

    public static func status(dataDir: String) throws -> ChatGptStatus {
        let raw: CChatGptResult = dataDir.withCString { dirPtr in
            chatgpt_status(dirPtr)
        }
        let json = try unwrap(raw)
        return try decode(ChatGptStatus.self, from: json)
    }

    public static func signOut(dataDir: String) throws {
        let raw: CChatGptResult = dataDir.withCString { dirPtr in
            chatgpt_sign_out(dirPtr)
        }
        _ = try unwrap(raw)
    }

    private static func unwrap(_ result: CChatGptResult) throws -> String {
        defer { chatgpt_free_result(result) }
        if let errPtr = result.error {
            throw ChatGptBridgeError.ffi(String(cString: errPtr))
        }
        guard let valPtr = result.value else {
            throw ChatGptBridgeError.ffi("empty response from ChatGPT bridge")
        }
        return String(cString: valPtr)
    }

    private static func decode<T: Decodable>(_ type: T.Type, from json: String) throws -> T {
        guard let data = json.data(using: .utf8) else {
            throw ChatGptBridgeError.decoding("invalid UTF-8 from ChatGPT bridge")
        }
        do {
            return try JSONDecoder().decode(type, from: data)
        } catch {
            throw ChatGptBridgeError.decoding("failed to decode ChatGPT payload: \(error.localizedDescription)")
        }
    }
}
