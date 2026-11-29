import XCTest
@testable import Relay

@MainActor
final class CompatibilityCoreTests: XCTestCase {
    func testConnectionSelectionPreservesExistingUsersAndDefaultsNewUsersToHub() async {
        XCTAssertEqual(ServerKind.restored(preferred: nil, hasHub: false, hasWearables: true), .openWearables)
        XCTAssertEqual(ServerKind.restored(preferred: nil, hasHub: false, hasWearables: false), .relayHub)
        XCTAssertEqual(ServerKind.restored(preferred: nil, hasHub: true, hasWearables: true), .relayHub)
        XCTAssertEqual(ServerKind.restored(preferred: .openWearables, hasHub: true, hasWearables: true), .openWearables)
        XCTAssertEqual(ServerKind.restored(preferred: .relayHub, hasHub: false, hasWearables: true), .relayHub,
                       "Never silently reconnect another backend after an explicit choice")
    }
    func testOriginalKeychainJSONStillDecodesAndRoundTrips() async throws {
        let bytes = Data(#"{"server":{"url":"https://health.example.test"},"userID":"00000000-0000-4000-8000-000000000001","accessToken":"test-access","refreshToken":"test-refresh"}"#.utf8)
        let credentials = try JSONDecoder().decode(WearablesCredentials.self, from: bytes)
        XCTAssertEqual(credentials.accessToken, "test-access"); XCTAssertEqual(credentials.refreshToken, "test-refresh")
        let roundTrip = try JSONDecoder().decode(WearablesCredentials.self, from: JSONEncoder().encode(credentials))
        XCTAssertEqual(roundTrip.userID, credentials.userID); XCTAssertEqual(roundTrip.server, credentials.server)
        XCTAssertThrowsError(try JSONDecoder().decode(Credentials.self, from: bytes), "Hub credentials must remain separate")
    }
    private func legacy() throws -> SyncState {
        let bytes = Data(#"{"totalSent":42,"anchors":{"steps":"AQ=="},"deletedIDs":["old"],"pending":{"id":"original-id","typeID":"steps","group":"Activity","body":"e30=","nextAnchor":"Ag==","recordCount":1,"deletedIDs":["new"]}}"#.utf8)
        return try JSONDecoder().decode(SyncState.self, from: bytes)
    }
    func testUnsentLegacyBatchRetainsItsBodyIDAnchorAndDeletionJournal() async throws {
        let original = try legacy()
        let restored = try JSONDecoder().decode(SyncState.self, from: JSONEncoder().encode(original))
        XCTAssertEqual(restored.pending?.id, "original-id"); XCTAssertEqual(restored.pending?.body, Data("{}".utf8))
        XCTAssertEqual(restored.pending?.deletions, 0); XCTAssertEqual(restored.pending?.statsDays, [])
        XCTAssertEqual(restored.anchors["steps"], Data([1])); XCTAssertEqual(restored.deletedIDs, ["old"])
        do {
            _ = try await PendingDelivery.deliver(restored, upload: { _ in throw URLError(.timedOut) }, persist: { _ in XCTFail("No commit on failure") })
            XCTFail("Delivery must fail")
        } catch {}
        XCTAssertEqual(restored.totalSent, 42); XCTAssertEqual(restored.anchors["steps"], Data([1]))
        let accepted = try await PendingDelivery.deliver(restored, upload: { batch in
            XCTAssertEqual(batch.id, "original-id"); XCTAssertEqual(batch.body, Data("{}".utf8))
        }, persist: { state in
            XCTAssertNil(state.pending); XCTAssertEqual(state.anchors["steps"], Data([2]))
        })
        XCTAssertEqual(accepted.deletedIDs, ["old", "new"]); XCTAssertEqual(accepted.totalSent, 43)
    }
    func testLegacyDeletionOnlyPageStaysLocalAndHubDeletionOnlyPageUploads() async throws {
        var legacy = SyncState()
        legacy.pending = SyncBatch(typeID: "steps", group: .activity, body: Data("{}".utf8), nextAnchor: Data([2]), recordCount: 0, deletedIDs: ["gone"])
        let local = try await PendingDelivery.deliver(legacy, upload: { _ in XCTFail("Open Wearables cannot mirror deletions") }, persist: { _ in })
        XCTAssertEqual(local.deletedIDs, ["gone"]); XCTAssertEqual(local.anchors["steps"], Data([2]))
        var hub = SyncState()
        hub.pending = SyncBatch(typeID: "steps", group: .activity, body: Data("{}".utf8), nextAnchor: Data([3]), recordCount: 0, deletions: 1)
        var uploads = 0
        let sent = try await PendingDelivery.deliver(hub, upload: { _ in uploads += 1 }, persist: { _ in })
        XCTAssertEqual(uploads, 1); XCTAssertNil(sent.pending)
    }
    func testRejectedWearablesReceiptsNeverCountAsAcceptance() async throws {
        for (body, status) in [(#"{"status_code":202,"response":"queued","dropped_count":1}"#,202),
                               (#"{"status_code":500,"response":"failed"}"#,202), ("{}",202),
                               (#"{"status_code":202,"response":"queued"}"#,500)] {
            XCTAssertThrowsError(try WearablesUploadReceipt.validate(data: Data(body.utf8), httpStatus: status))
        }
        let accepted = try WearablesUploadReceipt.validate(data: Data(#"{"status_code":202,"response":"queued"}"#.utf8), httpStatus: 202)
        XCTAssertEqual(accepted.statusCode, 202)
    }
}
