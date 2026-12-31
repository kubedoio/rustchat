import Foundation
import UserNotifications
import XCTest
@testable import RustChatLite

private final class PushCoordinatorHarness {
    var permission: PushOSPermission = .authorized
    var session: StoredSession?
    var configBody = "{\"Version\":\"9.5.0\",\"NativePushProfile\":\"true\"}"
    var configStatus = 200
    var attachStatus = 200
    var throwOnDetach = false
    var slowDetach = false
    var configHeaders: [String: String] = [:]
    var attachHeaders: [String: String] = [:]
    var requestAuthResult = true
    var requestAuthCalls = 0
    var registerCalls = 0
    var unregisterCalls = 0
    var removeDeliveredCalls = 0
    var removePendingCalls = 0
    var clearPendingCalls = 0
    var httpRequests: [URLRequest] = []
    let dedup = FfiPushDedup()
    let defaults: UserDefaults
    let suiteName: String

    init(session: StoredSession?) {
        self.session = session
        let suite = "io.rustchat.lite.push.tests.\(UUID().uuidString)"
        self.suiteName = suite
        self.defaults = UserDefaults(suiteName: suite)!
    }

    func cleanup() {
        defaults.removePersistentDomain(forName: suiteName)
    }

    var attachRequests: [URLRequest] {
        httpRequests.filter { $0.httpMethod == "PUT" && $0.url?.path == pushDeviceAttachPath() }
    }

    var detachRequests: [URLRequest] {
        httpRequests.filter { $0.httpMethod == "DELETE" }
    }

    @MainActor func makeCoordinator() -> PushRegistrationCoordinator {
        PushRegistrationCoordinator(dependencies: dependencies())
    }

    func dependencies() -> PushRegistrationDependencies {
        PushRegistrationDependencies(
            activeSession: { [self] in session },
            permissionStatus: { [self] in permission },
            requestAuthorization: { [self] in
                requestAuthCalls += 1
                if requestAuthResult { permission = .authorized } else { permission = .denied }
                return requestAuthResult
            },
            registerForRemoteNotifications: { [self] in registerCalls += 1 },
            unregisterForRemoteNotifications: { [self] in unregisterCalls += 1 },
            removeAllDeliveredNotifications: { [self] in removeDeliveredCalls += 1 },
            removeAllPendingNotificationRequests: { [self] in removePendingCalls += 1 },
            clearPendingTarget: { [self] in clearPendingCalls += 1 },
            http: { [self] request, _ in
                httpRequests.append(request)
                if request.httpMethod == "GET", request.url?.path == "/api/v4/config/client" {
                    return HTTPReply(status: configStatus, body: Data(configBody.utf8), headers: configHeaders)
                }
                if request.httpMethod == "DELETE" {
                    if slowDetach {
                        try? await Task.sleep(nanoseconds: 5_000_000_000)
                    }
                    if throwOnDetach { throw URLError(.notConnectedToInternet) }
                    return HTTPReply(status: attachStatus, body: Data("{}".utf8), headers: [:])
                }
                return HTTPReply(status: attachStatus, body: Data("{\"status\":\"OK\"}".utf8), headers: attachHeaders)
            },
            defaults: defaults,
            dedup: dedup
        )
    }
}

final class IOSPushCoordinatorTests: XCTestCase {
    private let origin = "https://chat.example.com"
    private let userA = "q5ozsccp1jyotk5sg8izac69cc"

    private func session(token: String = "fixture-push-token-a") -> StoredSession {
        StoredSession(storageKey: "push-test-key", origin: origin, userId: userA, token: token)
    }

    private func fixedToken16() -> (Data, String) {
        let bytes: [UInt8] = [0x0a, 0xff, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55,
                              0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd]
        let expected = ["0aff", "0011", "2233", "4455", "6677", "8899", "aabb", "ccdd"].joined()
        return (Data(bytes), expected)
    }

    @MainActor func testCapabilityFalseBlocksAttachOnSyncAndTokenPaths() async {
        let bodies = [
            "{\"Version\":\"9.5.0\"}",
            "{\"Version\":\"9.5.0\",\"NativePushProfile\":\"false\"}",
            "{\"Version\":\"9.5.0\",\"NativePushProfile\":true}",
            "{\"NativePushProfile\":\"true\"}",
            "not-json"
        ]
        for body in bodies {
            let h = PushCoordinatorHarness(session: session())
            h.configBody = body
            defer { h.cleanup() }
            let c = h.makeCoordinator()
            await c.handleAPNsTokenData(fixedToken16().0)
            XCTAssertEqual(c.state, .unsupportedServer, body)
            XCTAssertTrue(h.attachRequests.isEmpty, body)
            XCTAssertTrue(h.httpRequests.allSatisfy { $0.httpMethod == "GET" && $0.url?.path == "/api/v4/config/client" }, body)

            h.permission = .authorized
            await c.syncRegistration()
            XCTAssertEqual(c.state, .unsupportedServer)
            XCTAssertEqual(h.registerCalls, 0)
            XCTAssertTrue(h.attachRequests.isEmpty)
        }
    }

    @MainActor func testAttachSuccessSendsExactPutAndLiteBodyWithoutTokenInDeviceId() async throws {
        let h = PushCoordinatorHarness(session: session())
        defer { h.cleanup() }
        let c = h.makeCoordinator()
        let (tokenData, expectedHex) = fixedToken16()
        await c.handleAPNsTokenData(tokenData)
        XCTAssertEqual(c.state, .registered)
        XCTAssertEqual(h.attachRequests.count, 1)
        let req = try XCTUnwrap(h.attachRequests.first)
        XCTAssertEqual(req.httpMethod, "PUT")
        XCTAssertEqual(req.url?.absoluteString, origin + pushDeviceAttachPath())
        XCTAssertEqual(pushDeviceAttachPath(), "/api/v4/users/sessions/device")
        XCTAssertEqual(req.value(forHTTPHeaderField: "Authorization"), "Bearer \(session().token)")
        XCTAssertEqual(req.value(forHTTPHeaderField: "Content-Type"), "application/json")
        XCTAssertEqual(req.value(forHTTPHeaderField: "Accept"), "application/json")
        let obj = try XCTUnwrap(try JSONSerialization.jsonObject(with: try XCTUnwrap(req.httpBody)) as? [String: Any])
        XCTAssertEqual(obj.count, 3)
        XCTAssertEqual(obj["client_kind"] as? String, "lite")
        XCTAssertEqual(obj["token"] as? String, expectedHex)
        let deviceId = try XCTUnwrap(obj["device_id"] as? String)
        let expectedDevice = try liteDeviceIdForInstall(platform: "ios", installIdHex: c.installIdHex())
        XCTAssertEqual(deviceId, expectedDevice)
        XCTAssertTrue(deviceId.hasPrefix("ios_lite_") && deviceId.hasSuffix(":"))
        let base = String(deviceId.dropFirst("ios_lite_".count).dropLast())
        XCTAssertEqual(base.count, 32)
        XCTAssertTrue(base.allSatisfy { $0.isNumber || ($0 >= "a" && $0 <= "f") })
        XCTAssertFalse(deviceId.contains(expectedHex))
        XCTAssertFalse(deviceId.contains(String(expectedHex.prefix(8))))

        // Login/sync with no active session does no network calls and disables local state.
        let noSession = PushCoordinatorHarness(session: nil)
        defer { noSession.cleanup() }
        let c2 = noSession.makeCoordinator()
        await c2.syncRegistration()
        XCTAssertEqual(c2.state, .disabledByUser)
        XCTAssertTrue(noSession.httpRequests.isEmpty)
        await c2.handleAPNsTokenData(tokenData)
        XCTAssertEqual(c2.state, .disabledByUser)
        XCTAssertTrue(noSession.httpRequests.isEmpty)
    }

    @MainActor func testTokenRotationAttachesSameDeviceIdWithRotatedToken() async throws {
        let h = PushCoordinatorHarness(session: session())
        defer { h.cleanup() }
        let c = h.makeCoordinator()
        let first = Data((0..<16).map { UInt8($0) })
        let second = Data((0..<16).map { UInt8(255 - $0) })
        await c.handleAPNsTokenData(first)
        await c.handleAPNsTokenData(second)
        XCTAssertEqual(c.state, .registered)
        XCTAssertEqual(h.attachRequests.count, 2)
        let bodies = try h.attachRequests.map { req -> [String: Any] in
            try XCTUnwrap(try JSONSerialization.jsonObject(with: try XCTUnwrap(req.httpBody)) as? [String: Any])
        }
        XCTAssertEqual(bodies[0]["device_id"] as? String, bodies[1]["device_id"] as? String)
        XCTAssertEqual(bodies[0]["token"] as? String, PushRegistrationCoordinator.hexString(first))
        XCTAssertEqual(bodies[1]["token"] as? String, PushRegistrationCoordinator.hexString(second))
        XCTAssertNotEqual(bodies[0]["token"] as? String, bodies[1]["token"] as? String)
    }

    @MainActor func testHexConversionAndOversizeTokenRejectedBeforeAnyNetworkCall() async throws {
        let h = PushCoordinatorHarness(session: session())
        defer { h.cleanup() }
        let c = h.makeCoordinator()
        let (tokenData, expectedHex) = fixedToken16()
        XCTAssertEqual(PushRegistrationCoordinator.hexString(tokenData), expectedHex)
        XCTAssertEqual(PushRegistrationCoordinator.hexString(Data([0x0a, 0xff, 0x01])), "0aff01")

        await c.handleAPNsTokenData(Data())
        XCTAssertEqual(c.state, .registrationFailed)
        XCTAssertTrue(h.httpRequests.isEmpty)

        await c.handleAPNsTokenData(Data(repeating: 0xab, count: 128))
        XCTAssertEqual(c.state, .registrationFailed)
        XCTAssertTrue(h.httpRequests.isEmpty, "256 hex chars must be rejected before config/attach HTTP")

        await c.handleAPNsTokenData(Data(repeating: 0xab, count: 127))
        XCTAssertEqual(c.state, .registered, "254 hex chars within 255-byte server limit is accepted")
        XCTAssertEqual(h.attachRequests.count, 1)
    }

    @MainActor func testPermissionStatesAndContextualRequestOnlyOnExplicitAction() async {
        let h = PushCoordinatorHarness(session: session())
        defer { h.cleanup() }
        h.permission = .denied
        let denied = h.makeCoordinator()
        XCTAssertEqual(h.requestAuthCalls, 0)
        await denied.syncRegistration()
        XCTAssertEqual(denied.state, .permissionDenied)
        XCTAssertEqual(h.requestAuthCalls, 0)
        XCTAssertEqual(h.registerCalls, 0)
        await denied.handleAPNsTokenData(fixedToken16().0)
        XCTAssertEqual(denied.state, .permissionDenied)
        XCTAssertTrue(h.attachRequests.isEmpty)

        let h2 = PushCoordinatorHarness(session: session())
        defer { h2.cleanup() }
        h2.permission = .notDetermined
        let required = h2.makeCoordinator()
        XCTAssertEqual(h2.requestAuthCalls, 0, "init must never request permission")
        await required.syncRegistration()
        XCTAssertEqual(required.state, .permissionRequired)
        XCTAssertEqual(h2.requestAuthCalls, 0, "syncRegistration must not auto-prompt permission")
        XCTAssertEqual(h2.registerCalls, 0)
        XCTAssertTrue(h2.attachRequests.isEmpty)

        await required.enableFromUserAction()
        XCTAssertEqual(h2.requestAuthCalls, 1, "explicit user action requests permission contextually")
        XCTAssertEqual(required.state, .registering)
        XCTAssertEqual(h2.registerCalls, 1)
        await required.handleAPNsTokenData(fixedToken16().0)
        XCTAssertEqual(required.state, .registered)
        XCTAssertEqual(h2.attachRequests.count, 1)

        let h3 = PushCoordinatorHarness(session: session())
        defer { h3.cleanup() }
        h3.permission = .authorized
        let granted = h3.makeCoordinator()
        await granted.syncRegistration()
        XCTAssertEqual(granted.state, .registering)
        XCTAssertEqual(h3.registerCalls, 1, "already-authorized OS permission triggers APNs registration")
        XCTAssertEqual(h3.requestAuthCalls, 0)
        await granted.handleAPNsTokenData(fixedToken16().0)
        XCTAssertEqual(granted.state, .registered)
    }

    @MainActor func testDisableDetachClearsDedupNotificationsAndPendingAndSurvivesHTTPFailure() async throws {
        let h = PushCoordinatorHarness(session: session())
        defer { h.cleanup() }
        let c = h.makeCoordinator()
        await c.handleAPNsTokenData(fixedToken16().0)
        let installId = c.installIdHex()
        let expectedDevice = try liteDeviceIdForInstall(platform: "ios", installIdHex: installId)

        let ref = "opaqueRef_1234567890"
        XCTAssertTrue(h.dedup.markIfNew(targetRef: ref))
        h.throwOnDetach = true
        await c.setDevicePushEnabled(false)
        XCTAssertEqual(c.state, .disabledByUser)
        XCTAssertFalse(c.optInEnabled)
        XCTAssertEqual(h.unregisterCalls, 1)
        XCTAssertEqual(h.removeDeliveredCalls, 1)
        XCTAssertEqual(h.removePendingCalls, 1)
        XCTAssertEqual(h.clearPendingCalls, 1)
        XCTAssertTrue(h.dedup.markIfNew(targetRef: ref), "dedup.clear must forget previously marked refs")

        let deletes = h.detachRequests
        XCTAssertEqual(deletes.count, 1)
        let del = try XCTUnwrap(deletes.first)
        XCTAssertEqual(del.url?.absoluteString, origin + pushDeviceAttachPath())
        XCTAssertEqual(del.value(forHTTPHeaderField: "Authorization"), "Bearer \(session().token)")
        let obj = try XCTUnwrap(try JSONSerialization.jsonObject(with: try XCTUnwrap(del.httpBody)) as? [String: String])
        XCTAssertEqual(obj, ["device_id": expectedDevice])

        // Opt-in false persisted per account, so a later sync does not re-attach or re-register.
        let callsBefore = h.httpRequests.count
        await c.syncRegistration()
        XCTAssertEqual(c.state, .disabledByUser)
        XCTAssertEqual(h.httpRequests.count, callsBefore, "disabled opt-in must not even fetch config")

        // Session-end cleanup (logout/account switch) detaches best-effort without unregistering APNs globally.
        let h2 = PushCoordinatorHarness(session: session())
        defer { h2.cleanup() }
        h2.attachStatus = 500
        let c2 = h2.makeCoordinator()
        await c2.cleanupOnSessionEnd(session())
        XCTAssertEqual(h2.unregisterCalls, 0, "account switch/logout must not unregister APNs for the whole app")
        XCTAssertEqual(h2.removeDeliveredCalls, 1)
        XCTAssertEqual(h2.removePendingCalls, 1)
        XCTAssertEqual(h2.clearPendingCalls, 1)
        XCTAssertEqual(h2.detachRequests.count, 1)
        XCTAssertEqual(c2.state, .disabledByUser)

        // Raw token / target_ref are never persisted in UserDefaults.
        for value in h.defaults.dictionaryRepresentation().values {
            if let s = value as? String {
                XCTAssertFalse(s.contains(session().token))
                XCTAssertFalse(s.contains(ref))
            }
        }
    }


    @MainActor func testHTTPStatus200WithCompatUnsupportedHeaderFailsAttachAndCapability() async {
        let h = PushCoordinatorHarness(session: session())
        defer { h.cleanup() }
        h.attachStatus = 200
        h.attachHeaders = ["x-mm-compat": "unsupported"]
        let c = h.makeCoordinator()
        await c.handleAPNsTokenData(fixedToken16().0)
        XCTAssertEqual(c.state, .registrationFailed)
        XCTAssertEqual(h.attachRequests.count, 1)

        let h2 = PushCoordinatorHarness(session: session())
        defer { h2.cleanup() }
        h2.configHeaders = ["x-mm-compat": "unsupported"]
        let c2 = h2.makeCoordinator()
        await c2.handleAPNsTokenData(fixedToken16().0)
        XCTAssertEqual(c2.state, .unsupportedServer)
        XCTAssertTrue(h2.attachRequests.isEmpty)

        XCTAssertFalse(pushReplySucceeded(HTTPReply(status: 200, body: Data(), headers: ["X-MM-Compat": "Unsupported"])))
        XCTAssertTrue(pushReplySucceeded(HTTPReply(status: 200, body: Data(), headers: ["X-MM-Compat": "1"])))
        XCTAssertFalse(pushReplySucceeded(HTTPReply(status: 302, body: Data(), headers: [:])))
    }

    @MainActor func testDetachWallClockTimeoutBoundsSlowTransportAndHelper() async {
        let start = Date()
        let ok = await runWithWallClockTimeout(seconds: 0.2) {
            try? await Task.sleep(nanoseconds: 5_000_000_000)
        }
        XCTAssertFalse(ok)
        XCTAssertLessThan(Date().timeIntervalSince(start), 1.5)

        let fastOK = await runWithWallClockTimeout(seconds: 2.0) {}
        XCTAssertTrue(fastOK)
        XCTAssertLessThanOrEqual(PushRegistrationCoordinator.detachWallClockTimeout, 3.0)

        let h = PushCoordinatorHarness(session: session())
        defer { h.cleanup() }
        h.slowDetach = true
        let c = h.makeCoordinator()
        let detachStart = Date()
        await c.cleanupOnSessionEnd(session())
        let elapsed = Date().timeIntervalSince(detachStart)
        XCTAssertLessThan(elapsed, 2.5, "best-effort detach must finish at wall-clock deadline (~2s), not 5s trickle: \(elapsed)s")
        XCTAssertEqual(h.detachRequests.count, 1)
        XCTAssertEqual(h.removeDeliveredCalls, 1)
        XCTAssertEqual(h.removePendingCalls, 1)
        XCTAssertEqual(h.clearPendingCalls, 1)
        XCTAssertEqual(c.state, .disabledByUser)
    }

    func testPureTargetRefExtractionAndForegroundPresentationOptions() {
        let ref = "AbC_123xyz-987"
        let hostile: [AnyHashable: Any] = [
            "aps": ["alert": ["title": "RustChat", "body": "New RustChat activity"], "sound": "default"],
            "target_ref": ref,
            "sender_name": "CANARY_SENDER",
            "channel_name": "CANARY_CHANNEL",
            "body": "CANARY_BODY",
            "message": "CANARY_MESSAGE"
        ]
        XCTAssertEqual(PushTargetRouter.extractTargetRef(fromUserInfo: hostile), ref)
        let opts = pushWillPresentOptions(userInfo: hostile)
        XCTAssertTrue(opts.contains(.banner))
        XCTAssertTrue(opts.contains(.sound))
        XCTAssertFalse(opts.contains(.badge))

        for bad in [42 as Any, NSNull() as Any, ["a"] as Any, ["nested": 1] as Any] {
            var info = hostile
            info["target_ref"] = bad
            XCTAssertNil(PushTargetRouter.extractTargetRef(fromUserInfo: info))
        }
        XCTAssertNil(PushTargetRouter.extractTargetRef(fromUserInfo: [:]))

        let hostileNoAlert: [AnyHashable: Any] = ["body": "CANARY_BODY", "message": "CANARY_MESSAGE", "target_ref": ref]
        XCTAssertEqual(pushWillPresentOptions(userInfo: hostileNoAlert), [])
        XCTAssertEqual(pushWillPresentOptions(userInfo: ["aps": ["content-available": 1]]), [])
    }
}
