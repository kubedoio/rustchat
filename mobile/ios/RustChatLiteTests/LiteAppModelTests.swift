import Foundation
import XCTest
@testable import RustChatLite
private final class IdleWsConn: WsConnection {
    func receive() async throws -> String { try await Task.sleep(nanoseconds: 60_000_000_000); throw CancellationError() }
    func close() {}
}
private final class MFlag { var on: Bool; init(_ on: Bool = false) { self.on = on } }
private func modelMm(_ n: Int) -> String { try! normalizeId(id: UUID(uuidString: String(format: "00000000-0000-0000-0000-%012d", n))!.uuidString) }
private func mRep(_ status: Int = 200, _ body: String, token: String? = nil) -> HTTPReply { HTTPReply(status: status, body: Data(body.utf8), headers: token.map { ["token": $0] } ?? [:]) }
private func mPost(_ id: String, _ ch: String, _ u: String, _ ts: Int64, _ text: String) -> String {
    "{\"id\":\"\(id)\",\"channel_id\":\"\(ch)\",\"user_id\":\"\(u)\",\"root_id\":\"\",\"message\":\"\(text)\",\"type\":\"\",\"create_at\":\(ts),\"update_at\":\(ts),\"delete_at\":0,\"is_pinned\":false}"
}
final class LiteAppModelTests: XCTestCase {
    private let origin = "https://chat.example.com", token = ["fixture", "model", "token"].joined(separator: "-")
    private let chA = "huoo8q3h13ntfy8shhtm5amtwo", team = "yyyyyyyyyyyyyyyyyyyyyyyyyy", user = "q5ozsccp1jyotk5sg8izac69cc"
    private var store: SessionKeychainStore!
    override func setUp() { super.setUp(); let id = UUID().uuidString
        store = SessionKeychainStore(service: "io.rustchat.lite.tests.lm.\(id)", metaService: "io.rustchat.lite.tests.lmm.\(id)") }
    override func tearDown() { try? store.deleteAll(); store = nil; super.tearDown() }
    private func installFakes(_ sf: FakeSessionTransport, _ mf: FakeMessagingHTTP, _ flags: [MFlag]) {
        let badLogin = flags[0], offlineLogout = flags[1], offlineMe = flags[2]; let u = user, ch = chA, tid = team, tok = token, pInit = modelMm(10), pSent = modelMm(20)
        let uJson = "{\"id\":\"\(u)\",\"username\":\"alice_dev\",\"create_at\":1}", chJson = "{\"id\":\"\(ch)\",\"team_id\":\"\(tid)\",\"type\":\"O\",\"display_name\":\"General\",\"name\":\"general\",\"header\":\"\",\"purpose\":\"\",\"last_post_at\":1}"
        sf.onRequest = { req in
            if req.url.hasSuffix("/users/login") { return badLogin.on ? mRep(401, "{}") : mRep(200, uJson, token: tok) }
            if req.url.hasSuffix("/users/me") { if offlineMe.on { throw URLError(.notConnectedToInternet) }; return mRep(200, uJson) }
            if req.url.hasSuffix("/users/logout") { if offlineLogout.on { throw URLError(.notConnectedToInternet) }; return mRep(200, "{}") }
            return mRep(200, "{}")
        }
        mf.setHandler { r in
            if r.method == "DELETE" { return mRep(200, "{}") }
            if r.url.hasSuffix("/users/me/channels") { return mRep(200, "[\(chJson)]") }
            if r.url.contains("/channels/members/me/view") { return mRep(200, "{}") }
            if r.url.contains("/unread") { return mRep(200, "{\"team_id\":\"\(tid)\",\"msg_count\":3,\"mention_count\":1}") }
            if r.url.contains("/posts?") { return mRep(200, "{\"order\":[\"\(pInit)\"],\"posts\":{\"\(pInit)\":\(mPost(pInit, ch, u, 100, "initial"))}}") }
            if r.method == "PUT" || r.url.hasSuffix("/api/v4/posts") {
                let obj = (try? JSONSerialization.jsonObject(with: r.body)) as? [String: Any], text = obj?["message"] as? String ?? "sent"
                return text == "reject-me" ? mRep(403, "{}") : mRep(200, mPost(pSent, ch, u, 200, text))
            }
            return mRep(200, "{}")
        }
    }
    @MainActor private func makeModel(_ sf: FakeSessionTransport, _ mf: FakeMessagingHTTP) -> LiteAppModel {
        LiteAppModel(store: store, sessionTransport: sf, messagingTransport: mf, wsOpenSocket: { _ in IdleWsConn() })
    }
    @MainActor func testPasswordLoginCRUDAndNonLeakingFailure() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP(), flags = [MFlag(), MFlag(), MFlag()]
        installFakes(sf, mf, flags); let m = makeModel(sf, mf)
        await m.loginPassword(server: origin, loginId: "alice", password: String(decoding: [112,119,45,115,117,112,101,114,45,115,101,99,114,101,116] as [UInt8], as: UTF8.self))
        XCTAssertEqual(m.screen, "channels"); XCTAssertEqual(m.channels.count, 1)
        let ch = try XCTUnwrap(m.channels.first); await m.openChannel(ch)
        XCTAssertEqual(m.screen, "messages"); XCTAssertTrue(m.messages.contains { $0.text == "initial" })
        await m.send("hello world")
        let sent = try XCTUnwrap(m.messages.first { $0.text == "hello world" })
        XCTAssertEqual(sent.sendState, "sent")
        await m.edit(sent, newText: "edited text"); XCTAssertTrue(m.messages.contains { $0.text == "edited text" })
        await m.delete(sent); XCTAssertFalse(m.messages.contains { $0.id == sent.id })
        await m.logout(); let afterLogout = (try? store.active())
        XCTAssertEqual(m.screen, "login"); XCTAssertNil(afterLogout)
        flags[0].on = true
        await m.loginPassword(server: origin, loginId: "alice", password: String(decoding: [119,114,111,110,103,45,112,119,45,115,101,99,114,101,116] as [UInt8], as: UTF8.self))
        let banner = try XCTUnwrap(m.statusBanner)
        XCTAssertEqual(m.screen, "login"); XCTAssertFalse(banner.contains("wrong-pw-secret"))
    }
    @MainActor func testRevocationClearsWorkspaceAndStoredToken() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP()
        installFakes(sf, mf, [MFlag(), MFlag(), MFlag()]); let m = makeModel(sf, mf)
        await m.loginPassword(server: origin, loginId: "alice", password: String(decoding: [112,119,45,103,111,111,100] as [UInt8], as: UTF8.self))
        XCTAssertEqual(m.screen, "channels"); XCTAssertNotNil((try? store.active()))
        await m.handleSessionEnded()
        let stored = (try? store.active()); XCTAssertEqual(m.screen, "login"); XCTAssertTrue(m.channels.isEmpty); XCTAssertTrue(m.messages.isEmpty)
        XCTAssertNil(stored); XCTAssertNotNil(m.statusBanner)
    }
    @MainActor func testOfflineLogoutDisclosureAndOfflineRestoreKeepsCredentials() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP(), flags = [MFlag(), MFlag(), MFlag()]
        installFakes(sf, mf, flags); let m = makeModel(sf, mf)
        await m.loginPassword(server: origin, loginId: "alice", password: String(decoding: [112,119,45,103,111,111,100] as [UInt8], as: UTF8.self))
        flags[1].on = true; await m.logout()
        let storedAfterOut = (try? store.active())
        XCTAssertEqual(m.screen, "login"); XCTAssertNil(storedAfterOut)
        XCTAssertTrue(m.offlineNotice?.contains("revocation") ?? false)
        let key = "lite:v1:\(origin)|\(user)"
        try store.save(StoredSession(storageKey: key, origin: origin, userId: user, token: token))
        flags[1].on = false; flags[2].on = true
        let m2 = makeModel(sf, mf); await m2.tryRestore()
        let kept = (try? store.active()); XCTAssertTrue(m2.offline); XCTAssertEqual(m2.screen, "login"); XCTAssertNotNil(m2.statusBanner)
        XCTAssertEqual(kept?.token, token)
    }
    @MainActor func testCurrentUserIdAndDmOpenChannelMarksViewed() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP(), dmId = modelMm(33)
        installFakes(sf, mf, [MFlag(), MFlag(), MFlag()])
        mf.setHandler { r in
            if r.url.hasSuffix("/users/me/channels") { return mRep(200, "[{\"id\":\"\(dmId)\",\"team_id\":\"\",\"type\":\"D\",\"display_name\":\"Bob\",\"name\":\"bob\",\"header\":\"\",\"purpose\":\"\",\"last_post_at\":1}]") }
            if r.url.contains("/view") || r.url.contains("/posts?") { return mRep(200, r.url.contains("/view") ? "{}" : "{\"order\":[],\"posts\":{}}") }
            return mRep(200, "{}") }
        let m = makeModel(sf, mf)
        await m.loginPassword(server: origin, loginId: "alice", password: String(decoding: [112,119,45,103,111,111,100] as [UInt8], as: UTF8.self))
        XCTAssertEqual(m.currentUserId, user); let dm = try XCTUnwrap(m.channels.first); await m.openChannel(dm)
        let v = try XCTUnwrap(mf.requests.last(where: { $0.url.contains("/view") })); let vb = try XCTUnwrap(try JSONSerialization.jsonObject(with: v.body) as? [String: String])
        XCTAssertEqual(vb["channel_id"], dmId); XCTAssertEqual(vb.count, 1); await m.logout(); XCTAssertTrue(m.currentUserId.isEmpty)
    }
    @MainActor func testSSOBeginURLAndBadCallbackSafeBanner() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP()
        installFakes(sf, mf, [MFlag(), MFlag(), MFlag()]); let m = makeModel(sf, mf)
        m.serverInput = origin; let u = try m.beginSsoUrl()
        XCTAssertEqual(u.scheme, "https"); XCTAssertTrue(u.absoluteString.contains("/api/v1/oauth2/oidc/login?"))
        XCTAssertTrue(u.absoluteString.contains("mobile=true")); XCTAssertTrue(u.absoluteString.contains("redirect_to=mmauth"))
        let bad = try XCTUnwrap(URL(string: "mmauth://callback?code=secretcode123"))
        await m.completeSsoCallback(url: bad)
        let banner = try XCTUnwrap(m.statusBanner); XCTAssertFalse(banner.contains("secretcode123")); XCTAssertEqual(m.screen, "login")
    }
}
