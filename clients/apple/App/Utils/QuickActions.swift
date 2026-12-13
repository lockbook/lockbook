#if os(iOS)
    import SwiftUI
    import SwiftWorkspace

    enum QuickAction: Equatable {
        case create
        case search
        case open(UUID)

        private static let openType = "app.lockbook.open"
        private static let idKey = "id"

        init?(_ item: UIApplicationShortcutItem) {
            switch item.type {
            case "app.lockbook.create":
                self = .create
            case "app.lockbook.search":
                self = .search
            case Self.openType:
                guard let id = (item.userInfo?[Self.idKey] as? String).flatMap(UUID.init) else {
                    return nil
                }

                self = .open(id)
            default:
                return nil
            }
        }

        static func setPinned(_ files: [File]) {
            UIApplication.shared.shortcutItems = files.map { file in
                UIApplicationShortcutItem(
                    type: openType,
                    localizedTitle: file.name,
                    localizedSubtitle: nil,
                    icon: UIApplicationShortcutIcon(
                        systemImageName: FileIconHelper.docNameToSystemImageName(name: file.name)
                    ),
                    userInfo: [idKey: file.id.uuidString as NSString]
                )
            }
        }
    }

    final class AppDelegate: NSObject, UIApplicationDelegate {
        func application(
            _: UIApplication, configurationForConnecting session: UISceneSession, options _: UIScene.ConnectionOptions
        ) -> UISceneConfiguration {
            let configuration = UISceneConfiguration(name: nil, sessionRole: session.role)
            configuration.delegateClass = SceneDelegate.self
            return configuration
        }
    }

    @Observable final class SceneDelegate: NSObject, UIWindowSceneDelegate {
        var quickAction: QuickAction?
        @ObservationIgnored private var pending: QuickAction?

        func scene(_: UIScene, willConnectTo _: UISceneSession, options: UIScene.ConnectionOptions) {
            pending = options.shortcutItem.flatMap(QuickAction.init)
        }

        func windowScene(
            _ scene: UIWindowScene, performActionFor item: UIApplicationShortcutItem,
            completionHandler: @escaping (Bool) -> Void
        ) {
            pending = QuickAction(item)
            completionHandler(pending != nil)

            if scene.activationState == .foregroundActive {
                sceneDidBecomeActive(scene)
            }
        }

        func sceneDidBecomeActive(_: UIScene) {
            guard let pending else { return }

            self.pending = nil
            quickAction = pending
        }
    }
#endif
