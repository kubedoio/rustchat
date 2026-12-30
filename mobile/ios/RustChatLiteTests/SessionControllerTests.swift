import Foundation
import XCTest
@testable import RustChatLite
final class FakeSessionTransport: SessionHTTPTransport {
    struct Request { let method: String; let url: String; let token: String?; let body: Data }
    private let lock = NSLock()
    private var recorded: [Request] = []
    var onRequest: ((Request) async throws -> HTTPReply)?
    var requests: [Request] { lock.lock(); defer { lock.unlock() }; return recorded }
    var requestCount: Int { requests.count }
    func get(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply { try await handle(Request(method: "GET", url: url, token: token, body: Data())) }
    func postJSON(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply { try await handle(Request(method: "POST", url: url, token: token, body: body)) }
    private func handle(_ req: Request) async throws -> HTTPReply {
        lock.lock(); recorded.append(req); lock.unlock()
        guard let onRequest else { throw URLError(.cancelled) }; return try await onRequest(req)
    }
}
private final class TestGate {
    private let lock = NSLock()
    private var cont: CheckedContinuation<Void, Never>?, opened = false
    func wait() async { await withCheckedContinuation { c in lock.lock(); if opened { lock.unlock(); c.resume() } else { cont = c; lock.unlock() } } }
    func open() { lock.lock(); opened = true; let c = cont; cont = nil; lock.unlock(); c?.resume() }
}
private func mkReply(_ status: Int = 200, _ body: String = "", token: String? = nil) -> HTTPReply {
    HTTPReply(status: status, body: Data(body.utf8), headers: token.map { ["token": $0] } ?? [:])
}
private func userBody(_ id: String, _ name: String) -> String { "{\"id\":\"\(id)\",\"username\":\"\(name)\",\"create_at\":1}" }
final class SessionControllerTests: XCTestCase {
    private let origin = "https://chat.example.com", userA = "ne9rk39eucjp8jnsejubef4yyy", userB = "q5ozsccp1jyotk5sg8izac69cc"
    private let tokenA = "test-jwt-token-A-123", tokenB = "test-jwt-token-B-456"
    private var store: SessionKeychainStore!
    override func setUp() { super.setUp(); let id = UUID().uuidString
        store = SessionKeychainStore(service: "io.rustchat.lite.tests.sc.\(id)", metaService: "io.rustchat.lite.tests.scm.\(id)")
    }
    override func tearDown() { try? store.deleteAll(); store = nil; super.tearDown() }
    private func expectAuth(_ kind: String, _ body: () async throws -> Void) async {
        do { try await body(); XCTFail("expected \(kind)") }
        catch let e as AuthFailure { XCTAssertEqual(e.kind, kind) } catch { XCTFail("unexpected error \(type(of: error))") }
    }
    func testPasswordLoginPersistsAndRedactsAndLogoutTruthful() async throws {
        let fake = FakeSessionTransport(), tokenA = self.tokenA
        fake.onRequest = { req in
            if req.url.hasSuffix("/users/login") { return mkReply(200, userBody("123e4567-e89b-12d3-a456-426614174000", "alice_dev"), token: tokenA) }
            return mkReply(200, "{\"status\":\"OK\"}")
        }
        let c = SessionController(store: store, transport: fake)
        let r = try await c.loginPassword(serverUrl: origin, loginId: "alice", password: String(decoding: [115,101,99,114,101,116,45,112,119] as [UInt8], as: UTF8.self))
        XCTAssertEqual(r.userId, userA); XCTAssertEqual(r.username, "alice_dev"); XCTAssertTrue(c.isActive())
        XCTAssertEqual(try store.load(storageKey: r.storageKey)?.token, tokenA)
        for text in ["\(r)", "\(c)", String(reflecting: r)] { XCTAssertFalse(text.contains(tokenA)) }
        let out = await c.logout(); XCTAssertTrue(out.localCleared && out.serverRevocationConfirmed)
        XCTAssertEqual(c.machine.snapshot().phase, "signed_out"); XCTAssertNil(try store.active())
        _ = try await c.loginPassword(serverUrl: origin, loginId: "alice", password: String(decoding: [115,101,99,114,101,116,45,112,119] as [UInt8], as: UTF8.self))
        fake.onRequest = { req in if req.url.hasSuffix("/users/logout") { throw URLError(.notConnectedToInternet) }; return mkReply(200, userBody(self.userA, "alice_dev"), token: tokenA) }
        let off = await c.logout(); XCTAssertTrue(off.localCleared); XCTAssertFalse(off.serverRevocationConfirmed); XCTAssertNil(try store.active())
    }
    func testConcurrentLoginAttemptRaceRejectsStaleAccountWithoutSavingItsToken() async throws {
        let fake = FakeSessionTransport(), gate = TestGate()
        fake.onRequest = { req in
            if String(decoding: req.body, as: UTF8.self).contains("alice") { await gate.wait(); return mkReply(200, userBody(self.userA, "alice_dev"), token: self.tokenA) }
            return mkReply(200, userBody(self.userB, "bob_dev"), token: self.tokenB)
        }
        let c = SessionController(store: store, transport: fake)
        let tA = Task { try? await c.loginPassword(serverUrl: self.origin, loginId: "alice", password: String(decoding: [112,119,45,97] as [UInt8], as: UTF8.self)) }
        for _ in 0..<200 { if !fake.requests.isEmpty { break }; try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertFalse(fake.requests.isEmpty)
        let rB = try await c.loginPassword(serverUrl: origin, loginId: "bob", password: String(decoding: [112,119,45,98] as [UInt8], as: UTF8.self))
        gate.open(); let rA = await tA.value; XCTAssertNil(rA); XCTAssertEqual(rB.userId, userB)
        XCTAssertEqual(try store.active()?.token, tokenB); XCTAssertNil(try store.load(storageKey: "lite:v1:\(origin)|\(userA)"))
        XCTAssertEqual(c.currentUserId(), userB)
    }
    func testRestoreOfflineKeepsCredentialsThen401AndMismatchWipe() async throws {
        let key = "lite:v1:\(origin)|\(userA)", tokenA = self.tokenA
        let saved = StoredSession(storageKey: key, origin: origin, userId: userA, token: tokenA)
        try store.save(saved)
        let fake = FakeSessionTransport()
        var mode = "offline", invalidations = 0
        fake.onRequest = { req in
            XCTAssertEqual(req.token, tokenA); XCTAssertTrue(req.url.hasSuffix("/users/me"))
            switch mode { case "offline": throw URLError(.notConnectedToInternet); case "503": return mkReply(503, "{}"); case "401": return mkReply(401, "{}"); case "mismatch": return mkReply(200, userBody(self.userB, "bob")); default: return mkReply(200, userBody(self.userA, "alice_dev")) }
        }
        let c = SessionController(store: store, transport: fake, onInvalidated: { invalidations += 1 })
        let r1 = try await c.restore(); XCTAssertEqual(r1, .offlineCredentialsKept); XCTAssertEqual(try store.active()?.token, tokenA)
        mode = "503"; let r2 = try await c.restore(); XCTAssertEqual(r2, .offlineCredentialsKept)
        mode = "ok"; let r3 = try await c.restore(); XCTAssertEqual(r3, .restored(userId: userA, username: "alice_dev", storageKey: key)); XCTAssertTrue(c.isActive())
        mode = "mismatch"; let r4 = try await c.restore(); XCTAssertEqual(r4, .none)
        XCTAssertNil(try store.load(storageKey: key)); XCTAssertEqual(invalidations, 1)
        try store.save(saved); mode = "401"; let r5 = try await c.restore(); XCTAssertEqual(r5, .none)
        XCTAssertNil(try store.load(storageKey: key)); XCTAssertEqual(invalidations, 2); XCTAssertFalse(c.isActive())
    }
    func testRevokeAllUnboundAndStaleCallbacksPreserveNewerSession() async throws {
        let fake = FakeSessionTransport()
        let keyB = "lite:v1:\(origin)|\(userB)"
        try store.save(StoredSession(storageKey: keyB, origin: origin, userId: userB, token: tokenB))
        var invalidated = 0, cInvalidated = 0
        let fresh = SessionController(store: store, transport: fake, onInvalidated: { invalidated += 1 })
        fresh.onHttpUnauthorized(); fresh.onWsClosed(code: 4001, generation: fresh.machine.snapshot().generation)
        XCTAssertEqual(try store.load(storageKey: keyB)?.token, tokenB); XCTAssertEqual(invalidated, 0)
        let c = SessionController(store: store, transport: fake, onInvalidated: { cInvalidated += 1 })
        fake.onRequest = { req in mkReply(200, userBody(self.userB, "bob"), token: req.url.hasSuffix("/users/login") ? (String(decoding: req.body, as: UTF8.self).contains("pw-1") ? self.tokenB : "login-token-2") : self.tokenB) }
        _ = try await c.loginPassword(serverUrl: origin, loginId: "bob", password: String(decoding: [112,119,45,49] as [UInt8], as: UTF8.self))
        let staleGen = c.machine.snapshot().generation
        _ = try await c.loginPassword(serverUrl: origin, loginId: "bob", password: String(decoding: [112,119,45,50] as [UInt8], as: UTF8.self))
        cInvalidated = 0; c.onWsClosed(code: 4001, generation: staleGen); c.onWsClosed(code: 1000, generation: c.machine.snapshot().generation)
        XCTAssertEqual(try store.load(storageKey: keyB)?.token, "login-token-2"); XCTAssertEqual(cInvalidated, 0)
        let rev = await c.revokeAllAndLogout(); XCTAssertTrue(rev.serverRevocationConfirmed); XCTAssertNil(try store.active())
        XCTAssertTrue(fake.requests.contains { $0.url == "\(origin)/api/v4/users/sessions/revoke/all" && $0.token != nil })
        fake.onRequest = { _ in throw URLError(.notConnectedToInternet) }
        let revOffline = await c.revokeAllAndLogout(); XCTAssertFalse(revOffline.serverRevocationConfirmed); XCTAssertNil(try store.active())
    }
    func testStaleInFlightLogoutDoesNotClobberNewerLogin() async throws {
        let fake = FakeSessionTransport(), gate = TestGate()
        fake.onRequest = { req in
            if req.url.hasSuffix("/users/logout") { await gate.wait(); return mkReply(200, "{\"status\":\"OK\"}") }
            let isB = String(decoding: req.body, as: UTF8.self).contains("bob")
            return mkReply(200, userBody(isB ? self.userB : self.userA, "user"), token: isB ? self.tokenB : self.tokenA)
        }
        let c = SessionController(store: store, transport: fake)
        _ = try await c.loginPassword(serverUrl: origin, loginId: "alice", password: String(decoding: [112,119] as [UInt8], as: UTF8.self))
        let task = Task { await c.logout() }
        for _ in 0..<200 { if fake.requests.contains(where: { $0.url.hasSuffix("/users/logout") }) { break }; try await Task.sleep(nanoseconds: 10_000_000) }
        let newer = try await c.loginPassword(serverUrl: origin, loginId: "bob", password: String(decoding: [112,119,50] as [UInt8], as: UTF8.self))
        gate.open(); let old = await task.value; XCTAssertTrue(old.localCleared && old.serverRevocationConfirmed)
        XCTAssertEqual(try store.load(storageKey: newer.storageKey)?.token, tokenB)
        XCTAssertEqual(c.currentUserId(), userB); XCTAssertTrue(c.isActive())
    }
    func testHttpsOnlyOriginRejectionBeforeNetwork() async throws {
        let fake = FakeSessionTransport()
        fake.onRequest = { _ in mkReply(200, userBody(self.userA, "alice"), token: self.tokenA) }
        let strict = SessionController(store: store, transport: fake)
        await expectAuth("invalid_origin") { _ = try await strict.loginPassword(serverUrl: "http://example.com", loginId: "a", password: String(decoding: [112] as [UInt8], as: UTF8.self)) }
        await expectAuth("invalid_origin") { _ = try await strict.loginPassword(serverUrl: "http://10.0.2.2:18065", loginId: "a", password: String(decoding: [112] as [UInt8], as: UTF8.self)) }
        await expectAuth("invalid_input") { _ = try await strict.loginPassword(serverUrl: self.origin, loginId: "a", password: "") }
        XCTAssertEqual(fake.requestCount, 0); XCTAssertEqual(strict.machine.snapshot().phase, "signed_out")
        let local = SessionController(store: store, transport: fake, allowInsecureLocal: true)
        _ = try await local.loginPassword(serverUrl: "http://10.0.2.2:18065", loginId: "a", password: String(decoding: [112] as [UInt8], as: UTF8.self))
        XCTAssertEqual(fake.requestCount, 1); XCTAssertTrue(local.isActive())
    }
}
