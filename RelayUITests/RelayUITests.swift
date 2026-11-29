import XCTest

final class RelayUITests: XCTestCase {
    private func capture(_ name: String, app: XCUIApplication) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name; attachment.lifetime = .keepAlways
        add(attachment)
    }
    func testTabsAndCoverageNavigation() throws {
        let app = XCUIApplication(); app.launchArguments = ["--demo"]; app.launch()
        XCTAssertTrue(app.staticTexts["In sync."].waitForExistence(timeout: 5))
        capture("Relay-Sync", app: app)
        app.tabBars.buttons["Data"].tap()
        XCTAssertTrue(app.staticTexts["Health data"].waitForExistence(timeout: 3))
        capture("Relay-Data", app: app)
        app.buttons["All data types"].tap()
        XCTAssertTrue(app.navigationBars["Data coverage"].waitForExistence(timeout: 3))
        app.buttons["Done"].tap()
        app.tabBars.buttons["Settings"].tap()
        XCTAssertTrue(app.switches["automatic-toggle"].waitForExistence(timeout: 3))
        capture("Relay-Settings", app: app)
        app.switches["wifi-toggle"].tap()
        XCTAssertEqual(app.switches["wifi-toggle"].value as? String, "1")
    }
    func testFreshInstallHasNoFabricatedSyncedData() throws {
        let app = XCUIApplication(); app.launch()
        XCTAssertTrue(app.buttons["primary-sync-action"].waitForExistence(timeout: 5))
        capture("Relay-First-Launch", app: app)
        XCTAssertFalse(app.staticTexts["In sync."].exists)
        app.buttons["primary-sync-action"].tap()
        XCTAssertTrue(app.textFields["server-address"].waitForExistence(timeout: 3))
        XCTAssertTrue(app.secureTextFields["pairing-code"].exists, "Pairing codes are entered in a secure field")
        XCTAssertFalse(app.buttons["pair-button"].isEnabled)
        app.buttons["server-kind"].tap()
        app.buttons["Open Wearables"].tap()
        XCTAssertTrue(app.staticTexts["Invitation code"].exists)
        XCTAssertFalse(app.buttons["pair-button"].isEnabled)
        app.buttons["server-kind"].tap()
        app.buttons["Relay Hub"].tap()
        XCTAssertTrue(app.staticTexts["Pairing code"].exists)
        capture("Relay-Connect", app: app)
    }
    func testMealLoggingShowsWriteAccessAndRecentEntries() throws {
        let app = XCUIApplication(); app.launchArguments = ["--demo"]; app.launch()
        app.tabBars.buttons["Settings"].tap()
        let row = app.buttons["meal-log-row"]
        XCTAssertTrue(row.waitForExistence(timeout: 3))
        for _ in 0..<6 where !row.isHittable { app.swipeUp() }
        row.tap()
        XCTAssertTrue(app.navigationBars["Meal logging"].waitForExistence(timeout: 3))
        let allowed = NSPredicate(format: "label CONTAINS %@ OR value CONTAINS %@", "Allowed", "Allowed")
        XCTAssertTrue(app.descendants(matching: .any).matching(allowed).firstMatch.exists, "Write access is shown")
        XCTAssertTrue(app.staticTexts["Chicken salad · 610 kcal"].exists)
        XCTAssertFalse(app.buttons["meal-access-button"].isEnabled, "Demo mode never requests Health access")
        capture("Relay-Meal-Logging", app: app)
    }
    func testOpenWearablesSettingsKeepConnectionAndHideHubMealLogging() throws {
        let app = XCUIApplication(); app.launchArguments = ["--demo", "--open-wearables"]; app.launch()
        app.tabBars.buttons["Settings"].tap()
        XCTAssertTrue(app.buttons["Open Wearables"].waitForExistence(timeout: 3))
        XCTAssertFalse(app.buttons["meal-log-row"].exists)
        app.buttons["Open Wearables"].tap()
        XCTAssertTrue(app.staticTexts["Your Open Wearables is connected"].waitForExistence(timeout: 3))
    }
    func testLargeTextKeepsNavigationAndActionsAccessible() throws {
        let app = XCUIApplication()
        app.launchArguments = ["--demo", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        app.launch()
        app.tabBars.buttons["Settings"].tap()
        XCTAssertTrue(app.switches["automatic-toggle"].waitForExistence(timeout: 3))
        capture("Relay-Large-Text", app: app)
        for _ in 0..<8 {
            if app.buttons["Data coverage"].isHittable { break }
            app.swipeUp()
        }
        XCTAssertTrue(app.buttons["Data coverage"].isHittable)
    }
}
