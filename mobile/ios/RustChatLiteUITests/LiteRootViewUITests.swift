import XCTest

final class LiteRootViewUITests: XCTestCase {
    override func setUp() {
        super.setUp()
        continueAfterFailure = false
    }

    private func element(_ app: XCUIApplication, _ id: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: id).firstMatch
    }

    private func waitFor(_ target: XCUIElement, timeout: TimeInterval = 10, in app: XCUIApplication) -> Bool {
        if target.waitForExistence(timeout: timeout) { return true }
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = "ui-test-failure-screen"
        shot.lifetime = .keepAlways
        add(shot)
        print("UI mock state on failure: loginTitle=\(app.staticTexts["loginTitle"].exists) statusBanner=\(element(app, "statusBanner").exists)")
        return false
    }

    private func launchMock(extraEnv: [String: String] = [:], launchArgs: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        var env = app.launchEnvironment
        env["LITE_UI_TEST_MOCK"] = "1"
        for (key, value) in extraEnv { env[key] = value }
        app.launchEnvironment = env
        app.launchArguments = launchArgs
        app.launch()
        return app
    }

    private func overwrite(_ field: XCUIElement, with text: String) {
        field.tap()
        let existing = (field.value as? String) ?? ""
        if !existing.isEmpty {
            // XCUITest has no clear(): backspace out the current value (or placeholder) before typing.
            field.typeText(String(repeating: "\u{8}", count: max(existing.count + 16, 64)))
        }
        field.typeText(text)
    }

    private func dismissKeyboardIfPresent(_ app: XCUIApplication) {
        let ret = app.keyboards.buttons.matching(NSPredicate(format: "label IN {'return', 'Return', 'go', 'Go', 'done', 'Done'}")).firstMatch
        if ret.exists { ret.tap() }
    }

    func testChannelListPresenceAndMentionBadgesAccessible() {
        let app = launchMock()
        let mention = element(app, "teamMentionBadge")
        let unread = element(app, "teamUnreadBadge")
        XCTAssertTrue(waitFor(mention, in: app))
        XCTAssertTrue(waitFor(unread, in: app))
        XCTAssertEqual(mention.label, "2 mentions")
        XCTAssertEqual(unread.label, "5 unread messages")
        XCTAssertNotEqual(mention.label, unread.label)

        let row = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "channel-")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        XCTAssertGreaterThanOrEqual(row.frame.width, 44)
        XCTAssertGreaterThanOrEqual(row.frame.height, 44)

        let presence = element(app, "presence-online")
        XCTAssertTrue(presence.waitForExistence(timeout: 10))
        XCTAssertEqual(presence.label, "Presence: online")
        XCTAssertEqual(app.webViews.count, 0)
    }

    func testOpenChannelMessagesThreadActionsAndLogout() {
        let app = launchMock()
        let row = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "channel-")).firstMatch
        XCTAssertTrue(waitFor(row, in: app))
        row.tap()

        let composer = app.textFields["composerInput"]
        let send = app.buttons["sendButton"]
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertTrue(send.waitForExistence(timeout: 10))
        XCTAssertGreaterThanOrEqual(send.frame.width, 44)
        XCTAssertGreaterThanOrEqual(send.frame.height, 44)

        let hostile = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", "<script>")).firstMatch
        XCTAssertTrue(hostile.waitForExistence(timeout: 10))
        XCTAssertEqual(app.webViews.count, 0)

        let pinButton = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "pinButton-")).firstMatch
        XCTAssertTrue(pinButton.waitForExistence(timeout: 5))
        let reactButton = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "reactButton-")).firstMatch
        XCTAssertTrue(reactButton.waitForExistence(timeout: 5))

        let threadButton = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "threadButton-")).firstMatch
        XCTAssertTrue(threadButton.waitForExistence(timeout: 10))
        threadButton.tap()

        let closeButton = app.buttons["closeThreadButton"]
        XCTAssertTrue(closeButton.waitForExistence(timeout: 10))
        if closeButton.waitForExistence(timeout: 2) { closeButton.tap() }

        XCTAssertTrue(composer.waitForExistence(timeout: 5))
        let back = app.buttons["backButton"]
        XCTAssertTrue(back.waitForExistence(timeout: 5))
        back.tap()

        let logout = app.buttons["logoutButton"]
        XCTAssertTrue(logout.waitForExistence(timeout: 5))
        logout.tap()

        XCTAssertTrue(app.textFields["loginIdInput"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["passwordLoginButton"].waitForExistence(timeout: 5))
    }

    func testDynamicTypeLargeFontAndPlainTextSafety() {
        let app = launchMock(launchArgs: ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityExtraLarge"])
        let mention = element(app, "teamMentionBadge")
        XCTAssertTrue(waitFor(mention, in: app))
        let row = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "channel-")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        XCTAssertGreaterThanOrEqual(row.frame.height, 44)
        row.tap()

        let composer = app.textFields["composerInput"]
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        let hostile = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", "<script>")).firstMatch
        XCTAssertTrue(hostile.waitForExistence(timeout: 10))
        XCTAssertEqual(app.webViews.count, 0)
    }

    func testLiveBackendSwiftUIJourneyWhenEnabled() throws {
        let env = ProcessInfo.processInfo.environment
        guard env["LITE_UI_TEST_LIVE"] == "1" else { throw XCTSkip("LITE_UI_TEST_LIVE not enabled") }
        guard let base = env["LITE_LIVE_BASE_URL"], !base.isEmpty,
              let user = env["LITE_LIVE_USER_A"], !user.isEmpty,
              let pass = env["LITE_LIVE_PASS_A"], !pass.isEmpty else {
            XCTFail("LITE_LIVE_BASE_URL, LITE_LIVE_USER_A and LITE_LIVE_PASS_A are required when LITE_UI_TEST_LIVE=1")
            return
        }

        let app = XCUIApplication()
        var launchEnv = app.launchEnvironment
        launchEnv.removeValue(forKey: "LITE_UI_TEST_MOCK")
        app.launchEnvironment = launchEnv
        app.launch()

        let serverField = app.textFields["serverInput"]
        XCTAssertTrue(serverField.waitForExistence(timeout: 10))
        overwrite(serverField, with: base)

        let userField = app.textFields["loginIdInput"]
        overwrite(userField, with: user)
        let passField = app.secureTextFields["passwordInput"]
        overwrite(passField, with: pass)
        dismissKeyboardIfPresent(app)

        let signIn = app.buttons["passwordLoginButton"]
        XCTAssertTrue(signIn.waitForExistence(timeout: 5))
        signIn.tap()

        let logout = app.buttons["logoutButton"]
        XCTAssertTrue(logout.waitForExistence(timeout: 20), "Expected channel list after live login")

        var publicRow: XCUIElement
        if let chId = env["LITE_PUBLIC_CHANNEL_ID"], !chId.isEmpty {
            publicRow = app.buttons["channel-\(chId)"]
            if !publicRow.waitForExistence(timeout: 5) {
                publicRow = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "channel-")).firstMatch
            }
        } else {
            publicRow = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "channel-")).firstMatch
        }
        XCTAssertTrue(publicRow.waitForExistence(timeout: 10))
        publicRow.tap()

        let composer = app.textFields["composerInput"]
        XCTAssertTrue(composer.waitForExistence(timeout: 15))
        let unique = "uitest-" + UUID().uuidString
        composer.tap()
        composer.typeText(unique)
        dismissKeyboardIfPresent(app)
        let send = app.buttons["sendButton"]
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        send.tap()

        let posted = app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", unique)).firstMatch
        XCTAssertTrue(posted.waitForExistence(timeout: 15), "Sent message did not appear in live channel")

        let back = app.buttons["backButton"]
        if back.waitForExistence(timeout: 5) { back.tap() }
        XCTAssertTrue(logout.waitForExistence(timeout: 10))
        logout.tap()
        XCTAssertTrue(app.buttons["passwordLoginButton"].waitForExistence(timeout: 15))
    }
}
