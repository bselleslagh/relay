import XCTest
import HealthKit
import CryptoKit
@testable import Relay

final class MemoryWearablesVault: WearablesCredentialStore {
    var credentials: WearablesCredentials?
    init(_ credentials: WearablesCredentials? = nil) { self.credentials = credentials }
    func read() throws -> WearablesCredentials? { credentials }
    func save(_ credentials: WearablesCredentials) throws { self.credentials = credentials }
    func clear() throws { credentials = nil }
}

@MainActor
final class WearablesTests: XCTestCase {
    private func account(_ origin: String = "https://health.example.test", user: String = "00000000-0000-4000-8000-000000000001") throws -> WearablesCredentials {
        WearablesCredentials(server: try ServerAddress(origin), userID: user, accessToken: "test-access", refreshToken: "test-refresh")
    }
    private func session() -> URLSession {
        let config = URLSessionConfiguration.ephemeral; config.protocolClasses = [StubProtocol.self]
        return URLSession(configuration: config)
    }
    private func batch(count: Int = 1) -> SyncBatch {
        SyncBatch(typeID: "steps", group: .activity, body: Data("{}".utf8), nextAnchor: Data([2]), recordCount: count, deletedIDs: ["deleted"])
    }
    private func directory() -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: dir) }; return dir
    }
    private func preferences() throws -> UserDefaults {
        let name = "RelayTests." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        addTeardownBlock { defaults.removePersistentDomain(forName: name) }; return defaults
    }
    /// Write exactly the old app's JSON schema, including an unsent wire payload.
    private func legacyCheckpoint(_ account: WearablesCredentials, in directory: URL) throws -> URL {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let hash = SHA256.hash(data: Data((account.server.url.absoluteString + "/" + account.userID).utf8))
            .map { String(format: "%02x", $0) }.joined()
        let fixture: [String: Any] = ["anchors": ["steps": Data([1]).base64EncodedString()], "deletedIDs": ["old-deletion"],
            "totalSent": 42, "pending": ["id": "original-request", "typeID": "steps", "group": "Activity",
            "body": Data("{\"provider\":\"apple\",\"data\":{\"records\":[]}}".utf8).base64EncodedString(),
            "nextAnchor": Data([2]).base64EncodedString(), "recordCount": 1, "deletedIDs": ["new-deletion"]]]
        let url = directory.appendingPathComponent(hash + ".json")
        try JSONSerialization.data(withJSONObject: fixture).write(to: url); return url
    }
    func testUpgradeRestoresOriginalConnectionAndUnsentBatchWithoutRewritingAnything() throws {
        let dir = directory(); let credentials = try account(); let file = try legacyCheckpoint(credentials, in: dir)
        let original = try Data(contentsOf: file)
        let defaults = try preferences(); defaults.set(true, forKey: "healthRequested")
        let vault = MemoryWearablesVault(credentials)
        let model = AppModel(demo: false, defaults: defaults, vault: MemoryVault(), wearablesVault: vault, directory: dir)
        XCTAssertTrue(model.connected); XCTAssertEqual(model.serverKind, .openWearables)
        XCTAssertFalse(model.healthNeedsReview); XCTAssertEqual(model.state.window, .all)
        XCTAssertEqual(model.state.totalSent, 42); XCTAssertEqual(model.state.pending?.id, "original-request")
        XCTAssertEqual(model.state.anchors["steps"], Data([1])); XCTAssertEqual(model.state.deletedIDs, ["old-deletion"])
        XCTAssertEqual(vault.credentials?.accessToken, "test-access"); XCTAssertEqual(try Data(contentsOf: file), original)
    }
    func testSavedBackendWinsAndNewUsersDefaultToHub() throws {
        let defaults = try preferences()
        let fresh = AppModel(demo: false, defaults: defaults, vault: MemoryVault(), wearablesVault: MemoryWearablesVault(), directory: directory())
        XCTAssertFalse(fresh.connected); XCTAssertEqual(fresh.serverKind, .relayHub)
        fresh.selectServerKind(.openWearables); XCTAssertEqual(fresh.serverKind, .openWearables)
        let hub = Credentials(server: try ServerAddress("https://hub.test"), deviceID: "hub-device", token: "hub-token", name: "iPhone")
        defaults.set(ServerKind.openWearables.rawValue, forKey: "serverKind")
        let existing = AppModel(demo: false, defaults: defaults, vault: MemoryVault(hub), wearablesVault: MemoryWearablesVault(try account()), directory: directory())
        XCTAssertTrue(existing.connected); XCTAssertEqual(existing.serverKind, .openWearables)
        existing.selectServerKind(.relayHub); XCTAssertEqual(existing.serverKind, .openWearables, "Disconnect before changing the upload destination")
        defaults.set(ServerKind.relayHub.rawValue, forKey: "serverKind")
        let hubModel = AppModel(demo: false, defaults: defaults, vault: MemoryVault(hub), wearablesVault: MemoryWearablesVault(try account()), directory: directory())
        XCTAssertEqual(hubModel.serverKind, .relayHub); XCTAssertEqual(hubModel.state.window, .month)
    }
    func testLegacyBatchSurvivesFailureAndCommitsDeletionJournalOnlyAfterAcceptance() async throws {
        let dir = directory(); let credentials = try account(); _ = try legacyCheckpoint(credentials, in: dir)
        let disk = try SyncStore(account: credentials, directory: dir); let state = try disk.load()
        do {
            _ = try await PendingDelivery.deliver(state, upload: { _ in throw URLError(.timedOut) }, persist: disk.save)
            XCTFail("Failed uploads must keep the batch")
        } catch {}
        XCTAssertEqual(try disk.load().pending?.id, "original-request")
        let restored = try await PendingDelivery.deliver(state, upload: { pending in
            XCTAssertEqual(pending.body, state.pending?.body); XCTAssertEqual(pending.id, "original-request")
        }, persist: disk.save)
        XCTAssertNil(restored.pending); XCTAssertEqual(restored.anchors["steps"], Data([2]))
        XCTAssertEqual(restored.deletedIDs, ["old-deletion", "new-deletion"])
        XCTAssertEqual(restored.totalSent, 43)
    }
    func testBackendsWithSameHostAndAccountNeverShareCheckpoints() throws {
        let dir = directory(); let credentials = try account()
        _ = try legacyCheckpoint(credentials, in: dir)
        let hub = Credentials(server: credentials.server, deviceID: credentials.userID, token: "hub-token", name: "iPhone")
        let hubStore = try SyncStore(account: hub, directory: dir)
        XCTAssertNil(try hubStore.load().pending)
        var hubState = SyncState(); hubState.totalSent = 9; try hubStore.save(hubState)
        let legacy = try SyncStore(account: credentials, directory: dir).load()
        XCTAssertEqual(legacy.totalSent, 42); XCTAssertNotNil(legacy.pending)
    }
    func testInvitationPairingUsesOriginalAPIAndCredentialFormat() async throws {
        let vault = MemoryWearablesVault(); let client = WearablesClient(vault: vault, session: session())
        StubProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/v1/invitation-code/redeem")
            XCTAssertEqual(request.httpMethod, "POST"); XCTAssertNil(request.value(forHTTPHeaderField: "Authorization"))
            return (200, Data(#"{"access_token":"test-access","refresh_token":"test-refresh","user_id":"00000000-0000-4000-8000-000000000001"}"#.utf8))
        }
        let paired = try await client.pair(server: account().server, code: "abcd-23ef")
        XCTAssertEqual(paired.userID, try account().userID)
        let data = try JSONEncoder().encode(paired)
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(Set(json.keys), ["server", "userID", "accessToken", "refreshToken"])
        XCTAssertEqual(vault.credentials?.refreshToken, "test-refresh")
    }
    func testRejectedOpenWearablesBatchDoesNotAdvanceItsAnchor() async throws {
        let vault = MemoryWearablesVault(try account()); let client = WearablesClient(vault: vault, session: session())
        StubProtocol.handler = { _ in (202, Data(#"{"status_code":202,"response":"queued","dropped_count":1}"#.utf8)) }
        var state = SyncState(); state.anchors["steps"] = Data([1]); state.pending = batch()
        do {
            _ = try await PendingDelivery.deliver(state, upload: { try await client.upload($0, wifiOnly: false) }, persist: { _ in XCTFail("Must not commit") })
            XCTFail("Dropped records must stop delivery")
        } catch { XCTAssertEqual(error as? RelayError, .rejectedRecords(1)) }
        XCTAssertEqual(state.anchors["steps"], Data([1])); XCTAssertNotNil(state.pending)
    }
    func testUploadRefreshesExpiredTokenAndRetriesSameBatch() async throws {
        let vault = MemoryWearablesVault(try account()); let client = WearablesClient(vault: vault, session: session())
        var uploads = 0; var requestIDs: [String] = []
        StubProtocol.handler = { request in
            if request.url!.path.hasSuffix("token/refresh") {
                return (200, Data("{\"access_token\":\"new-access\",\"refresh_token\":\"rotated-refresh\"}".utf8))
            }
            uploads += 1; requestIDs.append(request.value(forHTTPHeaderField: "X-Request-Id")!)
            if uploads == 1 { return (401, Data()) }
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer new-access")
            return (202, Data("{\"status_code\":202,\"response\":\"queued\"}".utf8))
        }
        try await client.upload(batch(), wifiOnly: true)
        XCTAssertEqual(uploads, 2); XCTAssertEqual(Set(requestIDs).count, 1)
        XCTAssertEqual(vault.credentials?.refreshToken, "rotated-refresh")
    }
    func testTransientRefreshFailureKeepsCredentials() async throws {
        let vault = MemoryWearablesVault(try account()); let client = WearablesClient(vault: vault, session: session())
        StubProtocol.handler = { request in
            if request.url!.path.hasSuffix("token/refresh") { throw URLError(.notConnectedToInternet) }
            return (401, Data())
        }
        do { try await client.upload(batch(), wifiOnly: false); XCTFail("Expected network failure") } catch {}
        XCTAssertEqual(vault.credentials?.refreshToken, "test-refresh")
    }
    func testCatalogHasUniqueAvailableTypesAndExpectedConversions() throws {
        XCTAssertEqual(WearablesCatalog.metrics.count, 71)
        XCTAssertEqual(Set(WearablesCatalog.entries.map(\.id)).count, WearablesCatalog.entries.count)
        let oxygen = try XCTUnwrap(WearablesCatalog.metrics.first { $0.id.hasSuffix("OxygenSaturation") })
        XCTAssertEqual(HKQuantity(unit: .percent(), doubleValue: 0.97).doubleValue(for: oxygen.hkUnit) * oxygen.scale, 97, accuracy: 0.001)
        let fat = try XCTUnwrap(WearablesCatalog.metrics.first { $0.id.hasSuffix("BodyFatPercentage") })
        XCTAssertEqual(fat.scale, 1)
        let bmi = try XCTUnwrap(WearablesCatalog.metrics.first { $0.id.hasSuffix("BodyMassIndex") })
        XCTAssertEqual(bmi.hkUnit, .count())
        for metric in WearablesCatalog.metrics {
            let type = try XCTUnwrap(metric.sampleType, metric.id)
            XCTAssertTrue(type.is(compatibleWith: metric.hkUnit), metric.id + " / " + metric.unit)
        }
    }
    func testQuantityPayloadPreservesIdentityAndCanonicalUnit() throws {
        let type = HKQuantityType.quantityType(forIdentifier: .heartRate)!
        let date = Date(timeIntervalSince1970: 1_700_000_000)
        let sample = HKQuantitySample(type: type, quantity: HKQuantity(unit: .count().unitDivided(by: .minute()), doubleValue: 65), start: date, end: date)
        let page = HealthPage(samples: [sample], deletedIDs: [], anchor: Data([1]))
        let entry = HealthEntry(type: type, title: "Heart rate", group: .vitals)
        let result = try WearablesPayloadBuilder.build(page: page, entry: entry, sessionID: "test-session", historical: true)
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: result.body) as? [String: Any])
        let data = json["data"] as! [String: Any]; let record = (data["records"] as! [[String: Any]])[0]
        XCTAssertEqual(record["id"] as? String, sample.uuid.uuidString)
        XCTAssertEqual(record["value"] as? Double, 65)
        XCTAssertEqual(record["unit"] as? String, "count/min")
        XCTAssertEqual(json["syncType"] as? String, "historical")
    }
    func testSleepStagePayload() throws {
        let type = HKObjectType.categoryType(forIdentifier: .sleepAnalysis)!
        let sample = HKCategorySample(type: type, value: HKCategoryValueSleepAnalysis.asleepREM.rawValue, start: Date(), end: Date().addingTimeInterval(60))
        let result = try WearablesPayloadBuilder.build(page: HealthPage(samples: [sample], deletedIDs: [], anchor: Data([1])), entry: HealthEntry(type: type, title: "Sleep", group: .sleep), sessionID: "test", historical: false)
        let root = try JSONSerialization.jsonObject(with: result.body) as! [String: Any]
        let sleep = (root["data"] as! [String: Any])["sleep"] as! [[String: Any]]
        XCTAssertEqual(sleep[0]["stage"] as? String, "rem")
    }
}
