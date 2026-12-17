// Compile with App/State/MacDataDirectory.swift, with and without -D LOCKBOOK_DIRECT.
import Foundation

@main enum DataDirectoryTests {
    static func main() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? fm.removeItem(at: root) }

        let sandbox = root.appendingPathComponent("Library/Containers/app.lockbook/Data")
        let legacy = sandbox.appendingPathComponent(".lockbook")
        let group = root.appendingPathComponent("Library/Group Containers/group.app.lockbook")
        let shared = group.appendingPathComponent("data")
        let cli = root.appendingPathComponent(".lockbook/cli")
        try fm.createDirectory(at: cli, withIntermediateDirectories: true)
        #if LOCKBOOK_DIRECT
        let home = root
        #else
        let home = sandbox
        #endif

        let suite = UUID().uuidString
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        func prepare() throws {
            let url = try prepareMacDataDirectory(group: group, home: home, defaults: defaults)
            precondition(url.path == shared.path && fm.fileExists(atPath: shared.path))
            precondition(fm.fileExists(atPath: cli.path))
        }

        // A fresh installation must leave the CLI's data alone.
        try prepare()
        try fm.removeItem(at: group)

        // Upgrade from a pre-app-group Store installation.
        try fm.createDirectory(at: legacy.appendingPathComponent("CoreV5"), withIntermediateDirectories: true)
        try Data("local edit".utf8).write(to: legacy.appendingPathComponent("ws_persistence.json"))
        #if LOCKBOOK_DIRECT
        try fm.setAttributes([.posixPermissions: 0], ofItemAtPath: sandbox.path)
        do {
            defer { try? fm.setAttributes([.posixPermissions: 0o700], ofItemAtPath: sandbox.path) }
            try prepare()
            fatalError("Denied access must fail without initializing a new account")
        } catch let error as NSError where error.domain == NSCocoaErrorDomain && error.code == NSFileReadNoPermissionError {
            precondition(!fm.fileExists(atPath: shared.path))
        }
        #endif
        try prepare()
        precondition(!fm.fileExists(atPath: legacy.path))
        precondition(fm.fileExists(atPath: shared.appendingPathComponent("CoreV5").path))

        #if LOCKBOOK_DIRECT
        // A modern Store account already has group data but sandboxed defaults.
        defaults.removePersistentDomain(forName: suite)
        defaults.set(800, forKey: "columnWidth")
        let prefs = sandbox.appendingPathComponent("Library/Preferences/app.lockbook.plist")
        try fm.createDirectory(at: prefs.deletingLastPathComponent(), withIntermediateDirectories: true)
        let old: [String: Any] = ["columnWidth": 900, "openInNewTab": true, "SUFeedURL": "ignored"]
        try PropertyListSerialization.data(fromPropertyList: old, format: .binary, options: 0).write(to: prefs)
        try prepare()
        precondition(defaults.integer(forKey: "columnWidth") == 800)
        precondition(defaults.bool(forKey: "openInNewTab"))
        precondition(defaults.object(forKey: "SUFeedURL") == nil)
        #endif

        // The shared directory always wins, even if old data reappears.
        try fm.createDirectory(at: legacy, withIntermediateDirectories: true)
        try prepare()
        precondition(fm.fileExists(atPath: legacy.path))
        let workspace = try Data(contentsOf: shared.appendingPathComponent("ws_persistence.json"))
        precondition(workspace == Data("local edit".utf8))
    }
}
