import Foundation
import XCTest
@testable import RustChatLite
private func pkceReply(_ status: Int = 200, _ body: String = "") -> HTTPReply {
    HTTPReply(status: status, body: Data(body.utf8), headers: [:])
}
private final class PkceGate { private let lock = NSLock(); private var cont: CheckedContinuation<Void, Never>?; private var done = false
    func wait() async { await withCheckedContinuation { c in lock.lock(); if done { lock.unlock(); c.resume() } else { cont = c; lock.unlock() } } }
    func open() { lock.lock(); done = true; let c = cont; cont = nil; lock.unlock(); c?.resume() }
}
final class PkceSessionClientTests: XCTestCase {
    private let origin = "https://chat.example.com", ssoUser = "q5ozsccp1jyotk5sg8izac69cc"
    private var store: SessionKeychainStore!
    override func setUp() {
        super.setUp(); let id = UUID().uuidString
        store = SessionKeychainStore(service: "io.rustchat.lite.tests.pk.\(id)", metaService: "io.rustchat.lite.tests.pkm.\(id)")
    }
    override func tearDown() { try? store.deleteAll(); store = nil; super.tearDown() }
    private func callback(_ code: String) -> String { "mmauth://callback?login_code=\(code)&srv=https%3A%2F%2Fchat.example.com" }
    private func expectPkce(_ kind: String, forbidden: String? = nil, _ body: () async throws -> Void) async {
        do { try await body(); XCTFail("expected \(kind)") }
        catch let e as PkceClientError {
            XCTAssertEqual(e.kind, kind)
            for s in [String(describing: e), String(reflecting: e), e.localizedDescription] { if let forbidden { XCTAssertFalse(s.contains(forbidden)) } }
        } catch { XCTFail("unexpected error \(type(of: error))") }
    }
    private func queryItem(_ name: String, in url: String) -> String? {
        URLComponents(string: url)?.queryItems?.first { $0.name == name }?.value
    }
    func testRfc7636VectorAndPairRedactionAndValidation() throws {
        XCTAssertEqual(PkceGenerator.s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")
        let p = try PkceGenerator.makePair(), p2 = try PkceGenerator.makePair()
        XCTAssertEqual(p.verifier.count, 43); XCTAssertEqual(p.challenge.count, 43); XCTAssertEqual(p.state.count, 43)
        XCTAssertTrue(authPkceValid(state: p.state, verifier: p.verifier, challenge: p.challenge))
        XCTAssertNotEqual(p.verifier, p2.verifier); XCTAssertNotEqual(p.state, p2.state)
        for text in ["\(p)", String(describing: p), String(reflecting: p), p.debugDescription] {
            XCTAssertFalse(text.contains(p.verifier)); XCTAssertFalse(text.contains(p.state))
        }
    }

    func testBeginValidatesBeforeStateMutationAndBuildsURL() throws {
        let fake = FakeSessionTransport(), machine = FfiSessionMachine()
        let client = PkceSessionClient(store: store, machine: machine, transport: fake)
        let url = try client.begin(serverUrl: origin, providerKey: "oidc")
        XCTAssertTrue(url.hasPrefix("\(origin)/api/v1/oauth2/oidc/login?mobile=true&state="))
        XCTAssertTrue(url.contains("&code_challenge=")); XCTAssertTrue(url.contains("code_challenge_method=S256"))
        XCTAssertTrue(url.contains("redirect_to=mmauth%3A%2F%2Fcallback")); XCTAssertFalse(url.contains("code_verifier"))
        XCTAssertTrue(client.hasPendingFlow()); XCTAssertEqual(machine.snapshot().phase, "authenticating")
        let attempt = try XCTUnwrap(client.activeAttemptId())
        client.cancel(attemptId: attempt)
        XCTAssertFalse(client.hasPendingFlow()); XCTAssertEqual(machine.snapshot().phase, "signed_out")
        try expectBeginError("invalid_origin") { try client.begin(serverUrl: "http://example.com", providerKey: "oidc") }
        try expectBeginError("invalid_provider") { try client.begin(serverUrl: origin, providerKey: "../evil") }
        XCTAssertFalse(client.hasPendingFlow()); XCTAssertEqual(fake.requestCount, 0)
    }

    func testSpoofedCallbackKeepsPendingWithoutNetworkAndRejectsTokens() async throws {
        let fake = FakeSessionTransport()
        let client = PkceSessionClient(store: store, transport: fake)
        _ = try client.begin(serverUrl: origin, providerKey: "oidc")
        let marker = "MARKER_SECRET_CODE_123"
        let bad = [
            "mmauth://evil?login_code=abc12345&srv=https%3A%2F%2Fchat.example.com",
            "mmauth://callback?login_code=abc12345&srv=https%3A%2F%2Fevil.example.com",
            "mmauth://callback?login_code=\(marker)&token=tok_evil&srv=https%3A%2F%2Fchat.example.com",
        ]
        for url in bad {
            await expectPkce("invalid_callback", forbidden: marker) { _ = try await client.handleRedirect(url) }
            XCTAssertTrue(client.hasPendingFlow())
        }
        XCTAssertEqual(fake.requestCount, 0)
    }

    func testExchangeFlowSuccessPersistsOnlyOn200AndBindsVerifier() async throws {
        let fake = FakeSessionTransport(), machine = FfiSessionMachine()
        var exchangeCount = 0, sentExchange: [String: Any]?
        fake.onRequest = { req in
            if req.url.hasSuffix("/sso/code-exchange") {
                exchangeCount += 1; XCTAssertNil(req.token)
                sentExchange = try JSONSerialization.jsonObject(with: req.body) as? [String: Any]
                return pkceReply(200, "{\"token\":\"sso-jwt-token-xyz\",\"csrf\":\"\"}")
            }
            if req.url.hasSuffix("/users/me") {
                XCTAssertEqual(req.token, "sso-jwt-token-xyz")
                return pkceReply(200, "{\"id\":\"\(self.ssoUser)\",\"username\":\"alice_sso\"}")
            }
            return pkceReply(200, "{\"status\":\"OK\"}")
        }
        let client = PkceSessionClient(store: store, machine: machine, transport: fake)
        let browser = try client.begin(serverUrl: origin, providerKey: "oidc")
        let challenge = try XCTUnwrap(queryItem("code_challenge", in: browser)), state = try XCTUnwrap(queryItem("state", in: browser))
        let result = try await client.handleRedirect(callback("oneTimeCode123"))
        XCTAssertEqual(result.userId, ssoUser); XCTAssertEqual(result.username, "alice_sso")
        XCTAssertEqual(try store.active()?.token, "sso-jwt-token-xyz"); XCTAssertEqual(machine.snapshot().phase, "active")
        let verifier = try XCTUnwrap(sentExchange?["code_verifier"] as? String)
        XCTAssertEqual(PkceGenerator.s256(verifier), challenge); XCTAssertEqual(sentExchange?["state"] as? String, state)
        await expectPkce("no_pending_flow") { _ = try await client.handleRedirect(callback("oneTimeCode123")) }
        XCTAssertEqual(exchangeCount, 1)
        let out = await client.logout()
        XCTAssertTrue(out.serverRevocationConfirmed); XCTAssertNil(try store.active()); XCTAssertEqual(machine.snapshot().phase, "signed_out")
    }

    func testServer400AndSaveFailureNeverPersistTokenAndResetMachine() async throws {
        let fake = FakeSessionTransport(), machine = FfiSessionMachine()
        var okExchange = false
        fake.onRequest = { req in
            if req.url.hasSuffix("/sso/code-exchange") {
                if !okExchange { return pkceReply(400, "{\"message\":\"bad code\"}") }
                return pkceReply(200, "{\"token\":\"sso-token-must-not-persist\"}")
            }
            return pkceReply(200, "{\"id\":\"\(self.ssoUser)\",\"username\":\"alice_sso\"}")
        }
        let codeMarker = "MARKER_CODE_400_FAIL"
        let c1 = PkceSessionClient(store: store, machine: machine, transport: fake)
        _ = try c1.begin(serverUrl: origin, providerKey: "oidc")
        await expectPkce("invalid_request", forbidden: codeMarker) { _ = try await c1.handleRedirect(self.callback(codeMarker)) }
        XCTAssertNil(try store.active()); XCTAssertEqual(machine.snapshot().phase, "signed_out")

        okExchange = true
        let c2 = PkceSessionClient(store: store, machine: machine, transport: fake, storeSaver: { _ in throw SessionStoreError.invalidInput })
        _ = try c2.begin(serverUrl: origin, providerKey: "oidc")
        await expectPkce("storage_unavailable", forbidden: "sso-token-must-not-persist") { _ = try await c2.handleRedirect(self.callback("secondCode123")) }
        XCTAssertNil(try store.active()); XCTAssertEqual(machine.snapshot().phase, "signed_out")
    }


    func testCancelDuringInFlightExchangeNeverPersistsToken() async throws {
        let fake = FakeSessionTransport(), machine = FfiSessionMachine(), started = PkceGate(), release = PkceGate()
        fake.onRequest = { req in
            if req.url.hasSuffix("/sso/code-exchange") { started.open(); await release.wait(); return pkceReply(200, "{\"token\":\"cancelled-tok-xyz\",\"csrf\":\"\"}") }
            return pkceReply(200, "{\"id\":\"\(self.ssoUser)\",\"username\":\"alice_sso\"}")
        }
        let client = PkceSessionClient(store: store, machine: machine, transport: fake)
        _ = try client.begin(serverUrl: origin, providerKey: "oidc"); let attemptId = try XCTUnwrap(client.activeAttemptId())
        let task = Task { _ = try? await client.handleRedirect(self.callback("inFlightCode1")) }
        await started.wait(); client.cancel(attemptId: attemptId); release.open(); _ = await task.value
        let saved = (try? store.active()) ?? nil
        XCTAssertNil(saved); XCTAssertEqual(machine.snapshot().phase, "signed_out"); XCTAssertFalse(client.hasPendingFlow())
    }

    func testInvalidationDuringPkceSaveDoesNotLeaveToken() async throws {
        let fake = FakeSessionTransport(), machine = FfiSessionMachine()
        fake.onRequest = { req in
            if req.url.hasSuffix("/sso/code-exchange") { return pkceReply(200, "{\"token\":\"toctou-tok-123\",\"csrf\":\"\"}") }
            return pkceReply(200, "{\"id\":\"\(self.ssoUser)\",\"username\":\"alice_sso\"}")
        }
        let client = PkceSessionClient(store: store, machine: machine, transport: fake, storeSaver: { s in
            try self.store.save(s); _ = machine.onUnauthorized()
        })
        _ = try client.begin(serverUrl: origin, providerKey: "oidc")
        await expectPkce("cancelled") { _ = try await client.handleRedirect(self.callback("toctouCode123")) }
        let saved = (try? store.active()) ?? nil
        XCTAssertNil(saved); XCTAssertEqual(machine.snapshot().phase, "signed_out")
    }

    private func expectBeginError(_ kind: String, _ body: () throws -> String) throws {
        do { _ = try body(); XCTFail("expected \(kind)") }
        catch let e as PkceClientError { XCTAssertEqual(e.kind, kind) }
        catch { XCTFail("unexpected error") }
    }
}
