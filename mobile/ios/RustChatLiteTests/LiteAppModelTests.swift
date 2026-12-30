import Foundation
import XCTest
@testable import RustChatLite
private final class IdleWsConn: WsConnection {
    func receive() async throws -> String { try await Task.sleep(nanoseconds: 60_000_000_000); throw CancellationError() }
    func close() {}
}
private final class MFlag { var on: Bool; init(_ on: Bool = false) { self.on = on } }
private final class MGate {
    private let lock = NSLock(); private var calls = 0, released = false
    func nextCallIsLate() -> Bool { lock.lock(); defer { lock.unlock() }; calls += 1; return calls == 1 }
    func waitForRelease() async { for _ in 0..<500 { if isReleased { return }; try? await Task.sleep(nanoseconds: 10_000_000) } }
    var started: Bool { lock.lock(); defer { lock.unlock() }; return calls > 0 }
    var isReleased: Bool { lock.lock(); defer { lock.unlock() }; return released }
    func open() { lock.lock(); released = true; lock.unlock() }
}
private final class MText {
    private let lock = NSLock(); private var v = ""
    func set(_ s: String) { lock.lock(); v = s; lock.unlock() }
    var get: String { lock.lock(); defer { lock.unlock() }; return v }
}
private final class ScriptConn: WsConnection {
    private let lock = NSLock()
    private var it: AsyncThrowingStream<String, Error>.AsyncIterator
    private let cont: AsyncThrowingStream<String, Error>.Continuation
    private var closes = 0
    init() { var c: AsyncThrowingStream<String, Error>.Continuation?; let s = AsyncThrowingStream<String, Error> { c = $0 }; cont = c!; it = s.makeAsyncIterator() }
    func receive() async throws -> String { if let n = try await it.next() { return n }; throw CancellationError() }
    func close() { lock.lock(); closes += 1; lock.unlock(); cont.finish() }
    func feed(_ s: String) { cont.yield(s) }
    var closeCount: Int { lock.lock(); defer { lock.unlock() }; return closes }
}
private final class ScriptHub {
    private let lock = NSLock(); private var conns: [ScriptConn] = []
    func open(_ r: URLRequest) -> WsConnection { let c = ScriptConn(); lock.lock(); conns.append(c); lock.unlock(); return c }
    var all: [ScriptConn] { lock.lock(); defer { lock.unlock() }; return conns }
}
@MainActor private func mWait(_ cond: () -> Bool) async -> Bool {
    let end = Date().addingTimeInterval(5)
    while Date() < end { if cond() { return true }; try? await Task.sleep(nanoseconds: 20_000_000) }
    return cond()
}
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
        await m.send("reject-me"); XCTAssertNotNil(m.statusBanner)
        await m.send("hello world"); XCTAssertNil(m.statusBanner)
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
    @MainActor func testInitialLoadAfterResumeRefreshesOpenChannelFromServer() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP(), flags = [MFlag(), MFlag(), MFlag()]
        installFakes(sf, mf, flags)
        let extra = MText(), ch = chA, u = user, tid = team, pBg = modelMm(44), pWs = modelMm(55)
        mf.setHandler { r in
            if r.url.hasSuffix("/users/me/channels") { return mRep(200, "[{\"id\":\"\(ch)\",\"team_id\":\"\(tid)\",\"type\":\"O\",\"display_name\":\"General\",\"name\":\"general\",\"header\":\"\",\"purpose\":\"\",\"last_post_at\":1}]") }
            if r.url.contains("/view") { return mRep(200, "{}") }
            if r.url.contains("/unread") { return mRep(200, "{\"team_id\":\"\(tid)\",\"msg_count\":0,\"mention_count\":0}") }
            if r.url.contains("/posts?") {
                let pInit = modelMm(10), ex = extra.get
                let order = ex.isEmpty ? "[\"\(pInit)\"]" : "[\"\(pBg)\",\"\(pInit)\"]"
                let extraJson = ex.isEmpty ? "" : ",\"\(pBg)\":\(ex)"
                return mRep(200, "{\"order\":\(order),\"posts\":{\"\(pInit)\":\(mPost(pInit, ch, u, 100, "initial"))\(extraJson)}}")
            }
            return mRep(200, "{}")
        }
        let hub = ScriptHub()
        let m = LiteAppModel(store: store, sessionTransport: sf, messagingTransport: mf, wsOpenSocket: { req in hub.open(req) })
        await m.loginPassword(server: origin, loginId: "alice", password: String(decoding: [112,119,45,103,111,111,100] as [UInt8], as: UTF8.self))
        XCTAssertEqual(m.screen, "channels")
        let chRec = try XCTUnwrap(m.channels.first); await m.openChannel(chRec)
        XCTAssertTrue(m.messages.contains { $0.text == "initial" })
        let opened1 = await mWait { hub.all.count == 1 }; XCTAssertTrue(opened1)
        let cid = "11111111-2222-3333-4444-555555555555"
        hub.all[0].feed("{\"seq\":1,\"event\":\"hello\",\"data\":{\"connection_id\":\"\(cid)\",\"server_version\":\"9.5.0\"}}")
        let pWsEsc = mPost(pWs, ch, u, 110, "live-ws-before-bg").replacingOccurrences(of: "\"", with: "\\\"")
        hub.all[0].feed("{\"seq\":2,\"event\":\"posted\",\"data\":{\"post\":\"\(pWsEsc)\",\"channel_type\":\"O\",\"sender_name\":\"bob\"}}")
        let sawLive = await mWait { m.messages.contains { $0.text == "live-ws-before-bg" } }; XCTAssertTrue(sawLive)
        m.setForeground(false)
        let closed1 = await mWait { hub.all[0].closeCount >= 1 }; XCTAssertTrue(closed1)
        extra.set(mPost(pBg, ch, u, 150, "resumed-bg-post"))
        m.setForeground(true)
        let opened2 = await mWait { hub.all.count == 2 }; XCTAssertTrue(opened2)
        XCTAssertTrue(hub.all.count == 2)
        hub.all[1].feed("{\"seq\":2,\"event\":\"hello\",\"data\":{\"connection_id\":\"\(cid)\",\"server_version\":\"9.5.0\"}}")
        hub.all[1].feed("{\"event\":\"initial_load\",\"seq\":3,\"data\":{\"channels\":[],\"unreads\":[]}}")
        let refreshed = await mWait { m.messages.contains { $0.text == "resumed-bg-post" } }
        XCTAssertTrue(refreshed)
        await m.logout()
    }
    @MainActor func testPresenceInitialFetchAndWsStatusChange() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP()
        installFakes(sf, mf, [MFlag(), MFlag(), MFlag()])
        let peer = "6ri3pmiusb8wfk44gpicmqb9oc", other = modelMm(91), dmId = modelMm(33), u = user, tid = team
        mf.setHandler { r in
            if r.url.hasSuffix("/users/me/channels") { return mRep(200, "[{\"id\":\"\(dmId)\",\"team_id\":\"\",\"type\":\"D\",\"display_name\":\"Bob\",\"name\":\"\(u)__\(peer)\",\"header\":\"\",\"purpose\":\"\",\"last_post_at\":1}]") }
            if r.url.hasSuffix("/users/status/ids") {
                return mRep(200, "[{\"user_id\":\"\(peer)\",\"status\":\"online\",\"manual\":false,\"last_activity_at\":10},{\"user_id\":\"\(other)\",\"status\":\"bogus_status\",\"manual\":false,\"last_activity_at\":10}]")
            }
            if r.url.hasSuffix("/unread") { return mRep(200, "{\"team_id\":\"\(tid)\",\"msg_count\":0,\"mention_count\":0}") }
            return mRep(200, "{\"order\":[],\"posts\":{}}")
        }
        let m = makeModel(sf, mf)
        await m.loginPassword(server: origin, loginId: "alice", password: "pw-super-secret")
        XCTAssertEqual(m.presence[peer], "online"); XCTAssertNil(m.presence[other])
        let statusReq = try XCTUnwrap(mf.requests.last(where: { $0.url.hasSuffix("/users/status/ids") }))
        let body = try XCTUnwrap(try JSONSerialization.jsonObject(with: statusReq.body) as? [String: Any])
        let sentIds = try XCTUnwrap(body["user_ids"] as? [String])
        XCTAssertEqual(statusReq.method, "POST"); XCTAssertEqual(sentIds, [peer]); XCTAssertLessThanOrEqual(sentIds.count, 100)
        let frame = "{\"event\":\"status_change\",\"seq\":5,\"data\":{\"user_id\":\"\(peer)\",\"status\":\"dnd\",\"manual\":true,\"last_activity_at\":99}}"
        let ev = try parseWsEvent(bytes: Data(frame.utf8))
        XCTAssertEqual(ev.kind, "status_change"); XCTAssertEqual(ev.userId, peer); XCTAssertEqual(ev.status, "dnd")
        await m.handleWsEvents([ev]); XCTAssertEqual(m.presence[peer], "dnd")
        m.applyPresenceStatus(userId: peer, status: "offline\u{0}\n"); XCTAssertEqual(m.presence[peer], "dnd")
        m.applyPresenceStatus(userId: "bad-id", status: "online"); XCTAssertNil(m.presence["bad-id"])
        for i in 0..<600 { m.applyPresenceStatus(userId: modelMm(1000 + i), status: "away") }
        XCTAssertEqual(m.presence.count, LiteAppModel.maxPresenceUsers)
        await m.logout(); XCTAssertTrue(m.presence.isEmpty)
    }
    @MainActor func testLateStatusFetchFromOldAccountCannotApplyAfterSwitch() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP(), gate = MGate()
        installFakes(sf, mf, [MFlag(), MFlag(), MFlag()])
        let peer = "6ri3pmiusb8wfk44gpicmqb9oc", userB = modelMm(72), peerOnlyA = modelMm(73), dmId = modelMm(33), u = user, tokA = token
        let m = makeModel(sf, mf)
        await m.loginPassword(server: origin, loginId: "alice", password: "pw-super-secret")
        XCTAssertTrue(m.presence.isEmpty)
        sf.onRequest = { req in
            if req.url.hasSuffix("/users/login") {
                let raw = String(decoding: req.body, as: UTF8.self)
                if raw.contains("bob_b") { return mRep(200, "{\"id\":\"\(userB)\",\"username\":\"bob\",\"create_at\":1}", token: "tok-b-12345") }
                return mRep(200, "{\"id\":\"\(u)\",\"username\":\"alice\",\"create_at\":1}", token: tokA)
            }
            if req.url.hasSuffix("/users/logout") { return mRep(200, "{}") }
            return mRep(200, "{}")
        }
        mf.setHandler { r in
            if r.url.hasSuffix("/users/me/channels") { return mRep(200, "[{\"id\":\"\(dmId)\",\"team_id\":\"\",\"type\":\"D\",\"display_name\":\"Bob\",\"name\":\"\(peer)__\(u)\",\"header\":\"\",\"purpose\":\"\",\"last_post_at\":1}]") }
            if r.url.hasSuffix("/users/status/ids") {
                if gate.nextCallIsLate() {
                    await gate.waitForRelease()
                    return mRep(200, "[{\"user_id\":\"\(peer)\",\"status\":\"dnd\",\"manual\":true,\"last_activity_at\":20},{\"user_id\":\"\(peerOnlyA)\",\"status\":\"dnd\",\"manual\":true,\"last_activity_at\":20}]")
                }
                return mRep(200, "[{\"user_id\":\"\(peer)\",\"status\":\"online\",\"manual\":false,\"last_activity_at\":30}]")
            }
            return mRep(200, "{}")
        }
        let staleTask = Task { await m.loadChannels() }
        let started = await mWait { gate.started }; XCTAssertTrue(started)
        await m.loginPassword(server: origin, loginId: "bob_b", password: String(decoding: [112, 119, 45, 98, 111, 98, 45, 115, 101, 99, 114, 101, 116, 45, 49, 50, 51] as [UInt8], as: UTF8.self))
        XCTAssertEqual(m.currentUserId, userB); XCTAssertEqual(m.presence[peer], "online")
        gate.open(); await staleTask.value
        XCTAssertNil(m.presence[peerOnlyA]); XCTAssertEqual(m.presence[peer], "online")
    }
    @MainActor func testMentionCountsSeparateFromUnreadAndClearSemantics() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP(), msgN = MText(), mentionN = MText()
        installFakes(sf, mf, [MFlag(), MFlag(), MFlag()])
        msgN.set("7"); mentionN.set("4")
        let ch = chA, tid = team, peer = "6ri3pmiusb8wfk44gpicmqb9oc"
        mf.setHandler { r in
            if r.url.hasSuffix("/users/me/channels") { return mRep(200, "[{\"id\":\"\(ch)\",\"team_id\":\"\(tid)\",\"type\":\"O\",\"display_name\":\"General\",\"name\":\"general\",\"header\":\"\",\"purpose\":\"\",\"last_post_at\":1}]") }
            if r.url.hasSuffix("/view") { return mRep(200, "{}") }
            if r.url.hasSuffix("/unread") { return mRep(200, "{\"team_id\":\"\(tid)\",\"msg_count\":\(msgN.get),\"mention_count\":\(mentionN.get)}") }
            if r.url.contains("/posts?") { return mRep(200, "{\"order\":[],\"posts\":{}}") }
            return mRep(200, "{}")
        }
        let m = makeModel(sf, mf)
        await m.loginPassword(server: origin, loginId: "alice", password: "pw-super-secret")
        XCTAssertEqual(m.teamUnread, 7); XCTAssertEqual(m.mentionCount, 4)
        func ws(_ json: String) throws -> WsEventRecord { try parseWsEvent(bytes: Data(json.utf8)) }
        let postUnread = try ws("{\"event\":\"post_unread\",\"seq\":10,\"data\":{\"channel_id\":\"\(ch)\",\"post_id\":\"\(modelMm(10))\",\"msg_count\":5,\"mention_count\":2}}")
        await m.handleWsEvents([postUnread])
        XCTAssertEqual(m.channelMentionCounts[ch], 2); XCTAssertEqual(m.channelUnreadCounts[ch], 5)
        XCTAssertEqual(m.mentionCount, 4); XCTAssertEqual(m.teamUnread, 7)
        let viewed = try ws("{\"event\":\"channel_viewed\",\"seq\":11,\"data\":{\"channel_id\":\"\(ch)\"}}")
        await m.handleWsEvents([viewed])
        XCTAssertEqual(m.channelMentionCounts[ch] ?? 0, 0); XCTAssertEqual(m.channelUnreadCounts[ch] ?? 0, 0)
        XCTAssertEqual(m.mentionCount, 2); XCTAssertEqual(m.teamUnread, 2)
        let postUnread2 = try ws("{\"event\":\"post_unread\",\"seq\":12,\"data\":{\"channel_id\":\"\(ch)\",\"post_id\":\"\(modelMm(10))\",\"msg_count\":2,\"mention_count\":3}}")
        await m.handleWsEvents([postUnread2]); XCTAssertEqual(m.channelMentionCounts[ch], 3)
        msgN.set("0"); mentionN.set("0")
        let chRec = try XCTUnwrap(m.channels.first); await m.openChannel(chRec)
        XCTAssertEqual(m.channelMentionCounts[ch], 0); XCTAssertEqual(m.mentionCount, 0); XCTAssertEqual(m.teamUnread, 0)
        msgN.set("9"); mentionN.set("6"); await m.loadChannels()
        XCTAssertEqual(m.teamUnread, 9); XCTAssertEqual(m.mentionCount, 6)
        m.applyPresenceStatus(userId: peer, status: "online")
        await m.logout()
        XCTAssertEqual(m.mentionCount, 0); XCTAssertEqual(m.teamUnread, 0); XCTAssertTrue(m.channelMentionCounts.isEmpty); XCTAssertTrue(m.channelUnreadCounts.isEmpty); XCTAssertTrue(m.presence.isEmpty)
        await m.loginPassword(server: origin, loginId: "alice", password: "pw-super-secret")
        m.mentionCount = 4; m.channelMentionCounts[ch] = 4; m.applyPresenceStatus(userId: peer, status: "online")
        await m.handleSessionEnded()
        XCTAssertEqual(m.screen, "login"); XCTAssertEqual(m.mentionCount, 0); XCTAssertTrue(m.channelMentionCounts.isEmpty); XCTAssertTrue(m.presence.isEmpty)
    }
    @MainActor func testReconnectSnapshotClearsStaleChannelBadgesWhenTeamUnreadConfirmed() async throws {
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP()
        installFakes(sf, mf, [MFlag(), MFlag(), MFlag()])
        let ch = chA, tid = team
        mf.setHandler { r in
            if r.url.hasSuffix("/users/me/channels") { return mRep(200, "[{\"id\":\"\(ch)\",\"team_id\":\"\(tid)\",\"type\":\"O\",\"display_name\":\"General\",\"name\":\"general\",\"header\":\"\",\"purpose\":\"\",\"last_post_at\":1}]") }
            if r.url.hasSuffix("/unread") { return mRep(200, "{\"team_id\":\"\(tid)\",\"msg_count\":6,\"mention_count\":3}") }
            if r.url.hasSuffix("/users/status/ids") { return mRep(200, "[]") }
            return mRep(200, "{\"order\":[],\"posts\":{}}")
        }
        let m = makeModel(sf, mf)
        await m.loginPassword(server: origin, loginId: "alice", password: "pw-super-secret")
        m.channelMentionCounts[ch] = 4; m.channelUnreadCounts[ch] = 8
        let initialLoad = try parseWsEvent(bytes: Data("{\"event\":\"initial_load\",\"seq\":42,\"data\":{\"channels\":[],\"unreads\":[]}}".utf8))
        await m.handleWsEvents([initialLoad])
        XCTAssertTrue(m.channelMentionCounts.isEmpty); XCTAssertTrue(m.channelUnreadCounts.isEmpty)
        XCTAssertEqual(m.teamUnread, 6); XCTAssertEqual(m.mentionCount, 3)
        await m.logout()
    }
#if DEBUG
    @MainActor func testUITestMockFactorySeedsWorkspaceAndBadges() async throws {
        let m = LiteAppModel.makeUITestModel()
        XCTAssertEqual(m.screen, "login")
        await m.bootstrapUITestScreen()
        XCTAssertEqual(m.screen, "channels"); XCTAssertEqual(m.teamUnread, 5); XCTAssertEqual(m.mentionCount, 2)
        XCTAssertEqual(m.currentUserId, LiteUITestFixture.userId); XCTAssertEqual(m.username, "alice_ui"); XCTAssertFalse(m.channels.isEmpty)
        XCTAssertNotNil(LiteUIFormat.mentionBadgeText(m.mentionCount)); XCTAssertNotNil(LiteUIFormat.unreadBadgeText(m.teamUnread))
        let chRec = try XCTUnwrap(m.channels.first(where: { $0.channelType == "O" }))
        XCTAssertEqual(m.channelMentionCounts[chRec.id], 2); XCTAssertEqual(m.channelUnreadCounts[chRec.id], 5)
        XCTAssertEqual(m.presence[LiteUITestFixture.peerId], "online")
        await m.openChannel(chRec)
        XCTAssertEqual(m.screen, "messages"); XCTAssertTrue(m.messages.contains { $0.text.contains("<script>") })
        await m.logout()
        XCTAssertEqual(m.screen, "login")
    }
#endif
}
