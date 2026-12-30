import Foundation
import XCTest
@testable import RustChatLite
private final class Box<T> { var v: T; init(_ v: T) { self.v = v } }
final class FakeMessagingHTTP: MessagingHTTPTransport {
    struct Req { let method, url: String; let token: String?; let body: Data }
    private let lock = NSLock()
    private var items: [Req] = []
    private var onReq: ((Req) async throws -> HTTPReply)?
    var requests: [Req] { lock.lock(); defer { lock.unlock() }; return items }
    func setHandler(_ h: @escaping (Req) async throws -> HTTPReply) { lock.lock(); onReq = h; lock.unlock() }
    private func run(_ r: Req) async throws -> HTTPReply {
        lock.lock(); items.append(r); let h = onReq; lock.unlock()
        guard let h = h else { throw URLError(.cancelled) }; return try await h(r) }
    func get(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply { try await run(Req(method: "GET", url: url, token: token, body: Data())) }
    func post(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply { try await run(Req(method: "POST", url: url, token: token, body: body)) }
    func put(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply { try await run(Req(method: "PUT", url: url, token: token, body: body)) }
    func delete(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply { try await run(Req(method: "DELETE", url: url, token: token, body: Data())) }
}
final class MessagingSessionTests: XCTestCase {
    private let origin = "https://chat.example.com", chA = "huoo8q3h13ntfy8shhtm5amtwo"
    private let chB = "rrrrrrrrrrrrrrrrrrrrrrrrrr", team = "yyyyyyyyyyyyyyyyyyyyyyyyyy", user = "q5ozsccp1jyotk5sg8izac69cc"
    private func mm(_ n: Int) -> String { let s = String(format: "00000000-0000-0000-0000-%012d", n); return try! normalizeId(id: UUID(uuidString: s)!.uuidString) }
    private func chJson(_ id: String, _ type: String = "O", _ teamId: String? = nil) -> String {
        let t = teamId ?? (type == "D" ? "" : team)
        return #"{"id":"\#(id)","team_id":"\#(t)","type":"\#(type)","display_name":"Disp","name":"name","header":"H","purpose":"P","last_post_at":77}"#
    }
    private func postJson(_ id: String, _ ts: Int64, _ text: String = "hello", ch: String? = nil) -> String {
        #"{"id":"\#(id)","channel_id":"\#(ch ?? self.chA)","user_id":"\#(self.user)","root_id":"","message":"\#(text)","type":"","create_at":\#(ts),"update_at":\#(ts),"delete_at":0,"is_pinned":false}"#
    }
    private func pageJson(_ items: [(String, Int64)]) -> String {
        let ord = "[" + items.map { "\"\($0.0)\"" }.joined(separator: ",") + "]"
        let map = "{" + items.map { "\"\($0.0)\":" + self.postJson($0.0, $0.1) }.joined(separator: ",") + "}"
        return "{\"order\":\(ord),\"posts\":\(map)}" }
    private func reply(_ status: Int = 200, _ body: String = "{}") -> HTTPReply { HTTPReply(status: status, body: Data(body.utf8), headers: [:]) }
    func testChannelsUnreadAndNilTokenBlockedBeforeHTTP() async throws {
        let fake = FakeMessagingHTTP()
        fake.setHandler { r in
            if r.url.hasSuffix("/channels") { return self.reply(200, "[" + self.chJson(self.chA) + "," + self.chJson(self.chB, "D", "") + "]") }
            if r.url.hasSuffix("/unread") { return self.reply(200, "{\"team_id\":\"\(self.team)\",\"msg_count\":7,\"mention_count\":2}") }
            return self.reply(200, "{}") }; let msg = MessagingSession(baseUrl: origin + "/", tokenProvider: { "tok-1" }, transport: fake)
        let chs = try await msg.listChannels()
        XCTAssertEqual(chs.count, 2); XCTAssertEqual(msg.snapshotChannels().count, 2); XCTAssertEqual(chs[1].channelType, "D")
        let u = try await msg.fetchTeamUnread(teamId: team); XCTAssertEqual(u.msgCount, 7); XCTAssertEqual(msg.unreadFor(teamId: team), 7)
        let viewed = try await msg.markViewed(channelId: chA, teamId: team); XCTAssertTrue(viewed)
        let fakeNil = FakeMessagingHTTP(), msgNil = MessagingSession(baseUrl: origin, tokenProvider: { nil }, transport: fakeNil)
        do { _ = try await msgNil.listChannels(); XCTFail("expected unauthorized") } catch let e as MessagingFailure { XCTAssertEqual(e.kind, "unauthorized") }
        XCTAssertEqual(fakeNil.requests.count, 0); XCTAssertTrue(fake.requests.allSatisfy { $0.token == "tok-1" }) }
    func testPaginationBeforeDedupAndBodyTooLargeShrinkKeepsCache() async throws {
        let fake = FakeMessagingHTTP(), p1 = mm(1), p2 = mm(2), p3 = mm(3), threw = Box(false)
        fake.setHandler { r in
            if r.url.contains("before=") && r.url.contains("per_page=60") && !threw.v { threw.v = true; throw HTTPClientError.bodyTooLarge }
            if r.url.contains("before=") { return self.reply(200, self.pageJson([(p2, 200), (p3, 300)])) }
            return self.reply(200, self.pageJson([(p1, 100), (p2, 200)])) }
        let msg = MessagingSession(baseUrl: origin, tokenProvider: { "t" }, transport: fake)
        _ = try await msg.loadChannelPage(channelId: chA, perPage: 60)
        let merged = try await msg.loadChannelPage(channelId: chA, beforeId: p1, perPage: 60)
        XCTAssertEqual(merged.map { $0.id }, [p3, p2, p1]); XCTAssertEqual(msg.oldestCursor(channelId: chA), p1); XCTAssertFalse(msg.hasMore(channelId: chA))
        let urls = fake.requests.map { $0.url }; XCTAssertTrue(urls.contains { $0.contains("per_page=30") && $0.contains("before=\(p1)") })
        XCTAssertFalse(urls.contains { $0.contains("?page=") || $0.contains("&page=") })
        fake.setHandler { _ in throw URLError(.notConnectedToInternet) }
        do { _ = try await msg.loadChannelPage(channelId: chA); XCTFail("expected network") } catch let e as MessagingFailure { XCTAssertEqual(e.kind, "network") }
        XCTAssertEqual(msg.snapshotMessages(channelId: chA).count, 3); XCTAssertEqual(msg.lastErrorKind(), "network")
        fake.setHandler { _ in self.reply(200, self.pageJson([])) }; _ = try await msg.loadChannelPage(channelId: chA); XCTAssertEqual(msg.snapshotMessages(channelId: chA).count, 3); XCTAssertEqual(msg.oldestCursor(channelId: chA), p1) }
    func testAmbiguousTimeoutRetrySameKeyAndForbiddenNeverLeakOutboxSlots() async throws {
        let fake = FakeMessagingHTTP(), mode = Box("timeout"), postedKeys = Box<[String]>([]), pSrv = mm(50)
        fake.setHandler { r in
            if r.url.hasSuffix("/api/v4/posts") {
                let obj = (try? JSONSerialization.jsonObject(with: r.body)) as? [String: Any]
                postedKeys.v.append(obj?["client_msg_id"] as? String ?? "")
                if mode.v == "timeout" { throw URLError(.timedOut) }; if mode.v == "forbid" { return self.reply(403, "{}") }
                let m = obj?["message"] as? String ?? "ok"
                return self.reply(200, self.postJson(pSrv, 999, m)) }; return self.reply(200, "{}") }
        let msg = MessagingSession(baseUrl: origin, tokenProvider: { "t" }, transport: fake, selfUserId: user)
        do { _ = try await msg.sendMessage(channelId: chA, text: "secret body"); XCTFail("expected timeout") }
        catch let e as MessagingFailure { XCTAssertEqual(e.kind, "network"); XCTAssertFalse(e.description.contains("secret")) }
        let failed = try XCTUnwrap(msg.snapshotMessages(channelId: chA).first)
        XCTAssertEqual(failed.sendState, "failed"); XCTAssertFalse(failed.description.contains("secret body"))
        mode.v = "ok"; let key = try XCTUnwrap(failed.clientMsgId)
        try await msg.retryMessage(clientMsgId: key)
        let after = msg.snapshotMessages(channelId: chA)
        XCTAssertEqual(after.count, 1); XCTAssertEqual(after[0].id, pSrv); XCTAssertEqual(after[0].sendState, "sent")
        XCTAssertEqual(postedKeys.v.count, 2); XCTAssertEqual(postedKeys.v[0], key); XCTAssertEqual(postedKeys.v[1], key)
        mode.v = "forbid"
        for _ in 0..<70 {
            do { _ = try await msg.sendMessage(channelId: chB, text: "rejected"); XCTFail("expected 403") }
            catch let e as MessagingFailure { XCTAssertEqual(e.kind, "forbidden") } }; XCTAssertTrue(msg.snapshotMessages(channelId: chB).isEmpty)
        do { try await msg.retryMessage(clientMsgId: "missing-key"); XCTFail("expected invalid") } catch let e as MessagingFailure { XCTAssertEqual(e.kind, "invalid_input") }
    }
    func testDmMarkViewedAndNonRetryableSendAbandonsOnlyFailedKey() async throws {
        let fake = FakeMessagingHTTP(), outbox = FfiOutboxTracker(), donePid = mm(777), key0 = "pre-completed-key-1"
        _ = try outbox.beginSend(channelId: chA, message: "m", rootId: "", key: key0); try outbox.complete(key: key0, serverPostId: donePid)
        fake.setHandler { r in r.url.hasSuffix("/view") ? self.reply(200, "{}") : self.reply(400, "{}") }
        let msg = MessagingSession(baseUrl: origin, tokenProvider: { "t" }, transport: fake, outbox: outbox)
        let dmOk = try await msg.markViewed(channelId: chB, teamId: ""); let viewReq = try XCTUnwrap(fake.requests.last(where: { $0.url.hasSuffix("/view") }))
        let body = try XCTUnwrap(try JSONSerialization.jsonObject(with: viewReq.body) as? [String: String]); XCTAssertTrue(dmOk); XCTAssertEqual(body["channel_id"], chB); XCTAssertEqual(body.count, 1)
        do { _ = try await msg.sendMessage(channelId: chA, text: "rejected"); XCTFail("expected 400") } catch let e as MessagingFailure { XCTAssertEqual(e.kind, "invalid_request") }
        XCTAssertTrue(outbox.isCompletedPost(serverPostId: donePid)); XCTAssertEqual(outbox.pendingLen(), 0); XCTAssertTrue(msg.snapshotMessages(channelId: chA).isEmpty)
    }
    func testIncomingEchoDedup500CapEditDeleteAndSafeDisplay() async throws {
        let fake = FakeMessagingHTTP(), pA = mm(900)
        fake.setHandler { r in
            if r.method == "PUT" { return self.reply(200, self.postJson(pA, 10000, "edited")) }; return self.reply(200, "{}") }
        let msg = MessagingSession(baseUrl: origin, tokenProvider: { "t" }, transport: fake)
        for _ in 0..<4 { if let p = try? parsePost(bytes: Data(postJson(pA, 1).utf8)) { msg.applyIncomingPost(p) } }
        XCTAssertEqual(msg.snapshotMessages(channelId: chA).count, 1)
        for i in 0..<600 { if let p = try? parsePost(bytes: Data(self.postJson(mm(1000 + i), Int64(i)).utf8)) { msg.applyIncomingPost(p) } }
        XCTAssertEqual(msg.snapshotMessages(channelId: chA).count, 500)
        _ = try await msg.editMessage(postId: pA, newText: "edited")
        XCTAssertTrue(msg.snapshotMessages(channelId: chA).contains { $0.id == pA && $0.text == "edited" })
        _ = try await msg.deleteMessage(postId: pA)
        XCTAssertFalse(msg.snapshotMessages(channelId: chA).contains { $0.id == pA })
        XCTAssertEqual(MessagingSession.safeDisplay("<script>\u{0}\u{7}\nline"), "<script>\nline") }
    func testChannelCacheBoundedAndParseFailureClassified() async throws {
        let fake = FakeMessagingHTTP(), many = (1...250).map { chJson(mm($0), "O", team) }.joined(separator: ",")
        fake.setHandler { _ in self.reply(200, "[\(many)]") }
        let msg = MessagingSession(baseUrl: origin, tokenProvider: { "t" }, transport: fake)
        let list = try await msg.listChannels()
        XCTAssertEqual(list.count, 250); XCTAssertEqual(msg.snapshotChannels().count, 200)
        fake.setHandler { _ in self.reply(200, "{broken") }
        do { _ = try await msg.listChannels(); XCTFail("expected malformed") } catch let e as MessagingFailure { XCTAssertEqual(e.kind, "malformed_response") }
    }
    func testFetchStatusesCapsBatchSkipsInvalidAndParsesList() async throws {
        let fake = FakeMessagingHTTP(), ids = (1...130).map { mm($0) }, uA = mm(1), uB = mm(2)
        fake.setHandler { r in
            let body = "[{\"user_id\":\"\(uA)\",\"status\":\"online\",\"manual\":false,\"last_activity_at\":12},{\"user_id\":\"\(uB)\",\"status\":\"dnd\",\"manual\":true,\"last_activity_at\":13}]"
            return self.reply(200, body) }
        let msg = MessagingSession(baseUrl: origin + "/", tokenProvider: { "tok-status" }, transport: fake)
        let list = try await msg.fetchStatuses(userIds: ["bad-id"] + ids + [uA])
        XCTAssertEqual(list.count, 2); XCTAssertEqual(list[0].userId, uA); XCTAssertEqual(list[0].status, "online")
        XCTAssertEqual(list[1].status, "dnd"); XCTAssertTrue(list[1].manual); XCTAssertEqual(list[1].lastActivityAt, 13)
        let req = try XCTUnwrap(fake.requests.last); XCTAssertEqual(req.method, "POST"); XCTAssertEqual(req.token, "tok-status")
        XCTAssertTrue(req.url.hasSuffix("/api/v4/users/status/ids"))
        let obj = try XCTUnwrap(try JSONSerialization.jsonObject(with: req.body) as? [String: Any])
        let sent = try XCTUnwrap(obj["user_ids"] as? [String])
        XCTAssertEqual(sent.count, 100); XCTAssertEqual(sent.first, uA); XCTAssertFalse(sent.contains("bad-id")); XCTAssertEqual(Set(sent).count, 100)
        fake.setHandler { _ in self.reply(200, "{}") }
        do { _ = try await msg.fetchStatuses(userIds: [uA]); XCTFail("expected malformed") } catch let e as MessagingFailure { XCTAssertEqual(e.kind, "malformed_response") }
        let before = fake.requests.count; let emptyForInvalid = try await msg.fetchStatuses(userIds: ["bad-id"]).isEmpty; XCTAssertTrue(emptyForInvalid); XCTAssertEqual(fake.requests.count, before)
    } }
