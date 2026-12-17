#if os(macOS)
import Foundation

func prepareMacDataDirectory(group: URL, home: URL, defaults: UserDefaults = .standard) throws -> URL {
    let fm = FileManager.default
    let location = group.appendingPathComponent("data", isDirectory: true)
    // Outside the sandbox ~/.lockbook belongs to the CLI and other clients.
    #if LOCKBOOK_DIRECT
    let sandbox = home.appendingPathComponent("Library/Containers/app.lockbook/Data", isDirectory: true)
    #else
    let sandbox = home
    #endif
    if !fm.fileExists(atPath: location.path) {
        let legacy = sandbox.appendingPathComponent(".lockbook", isDirectory: true)
        if try hasLegacyMacData(at: legacy) {
            try fm.createDirectory(at: group, withIntermediateDirectories: true)
            try fm.moveItem(at: legacy, to: location)
        }
    }
    try fm.createDirectory(at: location, withIntermediateDirectories: true)
    #if LOCKBOOK_DIRECT
    importStorePreferences(from: sandbox, into: defaults)
    #endif
    return location
}

#if LOCKBOOK_DIRECT
// UserDefaults.standard changes domains outside the sandbox. Only bring over
// Lockbook settings, leaving existing choices and Sparkle's own defaults alone.
private func importStorePreferences(from sandbox: URL, into defaults: UserDefaults) {
    guard !defaults.bool(forKey: "importedStorePreferences") else { return }
    let url = sandbox.appendingPathComponent("Library/Preferences/app.lockbook.plist")
    if let data = try? Data(contentsOf: url),
       let values = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any] {
        let keys = ["openInNewTab", "spellCheck", "contactLinkedSites", "columnWidth",
                    "usageBarMode", "sidebarTab", "hideOutOfSpaceAlert", "lastCompactColumnWasSidebar"]
        for (key, value) in values where keys.contains(key) || key.hasPrefix("CollapsableSection_") {
            if defaults.object(forKey: key) == nil { defaults.set(value, forKey: key) }
        }
    }
    defaults.set(true, forKey: "importedStorePreferences")
}
#endif

private func hasLegacyMacData(at url: URL) throws -> Bool {
    #if LOCKBOOK_DIRECT
    // fileExists also returns false for denied access. Don't strand an account
    // by creating an empty data directory if macOS blocks the migration.
    do {
        let attributes = try FileManager.default.attributesOfItem(atPath: url.path)
        guard attributes[.type] as? FileAttributeType == .typeDirectory else {
            throw CocoaError(.fileReadInvalidFileName)
        }
        return true
    } catch let error as NSError where error.domain == NSCocoaErrorDomain && error.code == NSFileReadNoSuchFileError {
        return false
    }
    #else
    return FileManager.default.fileExists(atPath: url.path)
    #endif
}
#endif
