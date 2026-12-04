import Foundation
import CryptoKit

/// Protected per-account offline cache for evaluated dashboard snapshots.
struct DashboardCache: Codable {
    var dashboardsRevision: String?
    var summaries: [DashboardSummary] = []
    var snapshots: [String: DashboardSnapshot] = [:]
}

final class DashboardStore {
    private let file: URL

    init(account: Credentials, directory: URL? = nil) throws {
        let hash = SHA256.hash(data: Data((account.server.url.absoluteString + "/" + account.deviceID).utf8))
            .map { String(format: "%02x", $0) }.joined()
        var folder = directory ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Relay", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var values = URLResourceValues(); values.isExcludedFromBackup = true
        try folder.setResourceValues(values)
        file = folder.appendingPathComponent("dashboards-" + hash + ".json")
    }

    func load() -> DashboardCache {
        guard FileManager.default.fileExists(atPath: file.path),
              let data = try? Data(contentsOf: file),
              let decoded = try? JSONDecoder().decode(DashboardCache.self, from: data)
        else { return DashboardCache() }
        return decoded
    }

    func save(_ cache: DashboardCache) {
        guard let data = try? JSONEncoder().encode(cache) else { return }
        try? data.write(to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    func clear() {
        try? FileManager.default.removeItem(atPath: file.path)
    }
}
