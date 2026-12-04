import XCTest
@testable import Relay

final class DashboardTests: XCTestCase {
    func testDecodesAllWidgetKindsAndFallsBackOnUnknownKind() throws {
        let json = """
        {
          "id": "sleep",
          "title": "Sleep & Recovery",
          "subtitle": "Nightly metrics",
          "icon": "moon",
          "spec_version": 1,
          "snapshot_version": 1,
          "revision": 3,
          "etag": "\\"abc123\\"",
          "evaluated_at": "2026-12-03T08:16:00+00:00",
          "synced_at": "2026-12-03T08:12:00+00:00",
          "time_zone": "Europe/Brussels",
          "updated_at": "2026-12-03T08:16:00+00:00",
          "updated_by": "Claude",
          "warnings": [],
          "widgets": [
            {
              "id": "brief",
              "kind": "brief",
              "title": "AI analysis",
              "span": "full",
              "status": "ok",
              "warnings": [],
              "fallback_summary": "Ready",
              "data": { "status": "good", "headline": "Looking steady", "bullets": ["HRV up"] }
            },
            {
              "id": "goal",
              "kind": "progress",
              "title": "Running this week",
              "span": "half",
              "status": "ok",
              "warnings": [],
              "fallback_summary": "32 / 45 km",
              "data": { "value": 32, "target": 45, "ratio": 0.71, "formatted_value": "32 km", "formatted_target": "45 km", "tone": "warn", "badge": "13 km short" }
            },
            {
              "id": "future",
              "kind": "future_widget_v9",
              "title": "Future chart",
              "span": "half",
              "status": "ok",
              "warnings": [],
              "fallback_summary": "Summary for older apps",
              "data": { "arbitrary": 42 }
            }
          ]
        }
        """
        let snapshot = try JSONDecoder().decode(DashboardSnapshot.self, from: Data(json.utf8))
        XCTAssertEqual(snapshot.id, "sleep")
        XCTAssertEqual(snapshot.widgets.count, 3)
        if case .brief(let brief) = snapshot.widgets[0].payload {
            XCTAssertEqual(brief.headline, "Looking steady")
        } else {
            XCTFail("Expected brief payload")
        }
        if case .progress(let progress) = snapshot.widgets[1].payload {
            XCTAssertEqual(progress.badge, "13 km short")
        } else {
            XCTFail("Expected progress payload")
        }
        XCTAssertEqual(snapshot.widgets[2].payload, .unknown)
        XCTAssertEqual(snapshot.widgets[2].fallbackSummary, "Summary for older apps")
    }

    func testDashboardStoreRoundTripsAndClears() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let creds = Credentials(server: try ServerAddress("https://hub.example.com"), deviceID: "dev-1", token: "tok", name: "iPhone")
        let store = try DashboardStore(account: creds, directory: dir)
        var cache = DashboardCache()
        cache.dashboardsRevision = "rev-42"
        cache.summaries = DemoDashboards.summaries
        cache.snapshots = DemoDashboards.snapshots
        store.save(cache)

        let loaded = store.load()
        XCTAssertEqual(loaded.dashboardsRevision, "rev-42")
        XCTAssertEqual(loaded.summaries.count, 2)
        XCTAssertEqual(loaded.snapshots["sleep"]?.title, "Sleep & Recovery")

        store.clear()
        XCTAssertTrue(store.load().summaries.isEmpty)
    }
}
