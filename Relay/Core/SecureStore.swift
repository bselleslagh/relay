import Foundation
import Security
import CryptoKit

protocol CredentialStore {
    func read() throws -> Credentials?
    func save(_ credentials: Credentials) throws
    func clear() throws
}

private struct KeychainRecord<Value: Codable> {
    private static func query(_ account: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: AppIdentity.bundleID, kSecAttrAccount as String: account]
    }
    let account: String
    private var query: [String: Any] { Self.query(account) }
    func read() throws -> Value? {
        var q = query; q[kSecReturnData as String] = true; q[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(q as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = item as? Data else { throw RelayError.storage }
        return try JSONDecoder().decode(Value.self, from: data)
    }
    func save(_ credentials: Value) throws {
        let data = try JSONEncoder().encode(credentials)
        let attributes: [String: Any] = [kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
        var status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            status = SecItemAdd(query.merging(attributes) { _, new in new } as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw RelayError.storage }
    }
    func clear() throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw RelayError.storage }
    }
}

struct KeychainStore: CredentialStore {
    private let record = KeychainRecord<Credentials>(account: "relay-hub")
    func read() throws -> Credentials? { try record.read() }
    func save(_ credentials: Credentials) throws { try record.save(credentials) }
    func clear() throws { try record.clear() }
}

struct WearablesKeychainStore: WearablesCredentialStore {
    private let record = KeychainRecord<WearablesCredentials>(account: "connection")
    func read() throws -> WearablesCredentials? { try record.read() }
    func save(_ credentials: WearablesCredentials) throws { try record.save(credentials) }
    func clear() throws { try record.clear() }
}

final class SyncStore {
    private let file: URL
    private let kind: ServerKind
    init(account: Credentials, directory: URL? = nil) throws {
        kind = .relayHub
        let hash = SHA256.hash(data: Data((account.server.url.absoluteString + "/" + account.deviceID).utf8))
            .map { String(format: "%02x", $0) }.joined()
        let directory = try Self.directory(directory)
        file = directory.appendingPathComponent("sync-" + hash + ".json")
    }
    private static func directory(_ override: URL?) throws -> URL {
        var directory = override ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Relay", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        var values = URLResourceValues(); values.isExcludedFromBackup = true
        try directory.setResourceValues(values)
        return directory
    }
    init(account: WearablesCredentials, directory: URL? = nil) throws {
        kind = .openWearables
        let hash = SHA256.hash(data: Data((account.server.url.absoluteString + "/" + account.userID).utf8))
            .map { String(format: "%02x", $0) }.joined()
        file = try Self.directory(directory).appendingPathComponent(hash + ".json")
    }
    func load() throws -> SyncState {
        guard FileManager.default.fileExists(atPath: file.path) else {
            var empty = SyncState()
            if kind == .openWearables { empty.historyWindow = HistoryWindow.all.rawValue }
            return empty
        }
        // A damaged or locked checkpoint must never silently become an empty checkpoint.
        let data = try Data(contentsOf: file)
        var state = try JSONDecoder().decode(SyncState.self, from: data)
        if kind == .openWearables,
           (try JSONSerialization.jsonObject(with: data) as? [String: Any])?["historyWindow"] == nil {
            state.historyWindow = HistoryWindow.all.rawValue
        }
        return state
    }
    func save(_ state: SyncState) throws {
        let data = try JSONEncoder().encode(state)
        try data.write(to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }
}
