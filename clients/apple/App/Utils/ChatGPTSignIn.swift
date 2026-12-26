#if os(iOS)
    import AuthenticationServices
    import UIKit

    final class ChatGPTSignIn: NSObject, ASWebAuthenticationPresentationContextProviding {
        static let shared = ChatGPTSignIn()
        static let host = "auth.openai.com"
        static let returned = "chatgpt"

        private var session: ASWebAuthenticationSession?

        func start(_ url: URL) {
            session?.cancel()
            let session = ASWebAuthenticationSession(url: url, callback: .customScheme("lb")) { [weak self] _, _ in
                self?.session = nil
            }
            session.presentationContextProvider = self
            self.session = session
            session.start()
        }

        func presentationAnchor(for _: ASWebAuthenticationSession) -> ASPresentationAnchor {
            let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            let windows = scenes.flatMap(\.windows)
            return windows.first { $0.isKeyWindow } ?? windows.first ?? ASPresentationAnchor()
        }
    }
#endif
