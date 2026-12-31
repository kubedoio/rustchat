import Foundation
import XCTest
@testable import RustChatLite

private final class PushHookIdleWs: WsConnection {
    func receive() async throws -> String { try await Task.sleep(nanoseconds: 60_000_000_000); throw CancellationError() }
    func close() {}
}

private final class PushRouterHarness {
    var session: StoredSession?
    var ready = true
    var resolveStatus = 200
    var resolveJSON = ""
    var resolveHeaders: [String: String] = [:]
    var resolveScript: [HTTPReply] = []
    var throwOnResolve = false
    var channelStatus = 200
    var channelJSON = ""
    var channelHeaders: [String: String] = [:]
    var requests: [URLRequest] = []
    var openedChannels: [ChannelRecord] = []
    var openedThreads: [(String, String, String)] = []
    var fallbackBanners: [String?] = []
    var fallbackCalls = 0
    let dedup = FfiPushDedup()
    let now: Int64 = 1_800_000_000_000

    init(session: StoredSession?) {
        self.session = session
    }

    var resolveRequests: [URLRequest] {
        requests.filter { $0.url?.path == pushTargetResolvePath() }
    }

    @MainActor func router() -> PushTargetRouter {
        PushTargetRouter(
            dedup: dedup,
            activeSession: { [self] in session },
            isSessionReady: { [self] s in ready && session?.token == s.token && session?.userId == s.userId },
            http: { [self] req, _ in
                requests.append(req)
                if req.url?.path == pushTargetResolvePath() {
                    if throwOnResolve { throw URLError(.timedOut) }
                    if !resolveScript.isEmpty { return resolveScript.removeFirst() }
                    return HTTPReply(status: resolveStatus, body: Data(resolveJSON.utf8), headers: resolveHeaders)
                }
                if req.httpMethod == "GET", req.url?.path.hasPrefix("/api/v4/channels/") == true {
                    return HTTPReply(status: channelStatus, body: Data(channelJSON.utf8), headers: channelHeaders)
                }
                return HTTPReply(status: 500, body: Data(), headers: [:])
            },
            channels: { [self] in self.channelsList },
            openChannel: { [self] ch in self.openedChannels.append(ch) },
            openThread: { [self] root, ch, team in self.openedThreads.append((root, ch, team)) },
            openFallback: { [self] banner in self.fallbackCalls += 1; self.fallbackBanners.append(banner) },
            nowMs: { [self] in self.now }
        )
    }

    var channelsList: [ChannelRecord] = []

    var resolveBodyRefs: [String] {
        resolveRequests.compactMap {
            guard let data = $0.httpBody, let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
            return obj["target_ref"] as? String
        }
    }
}

final class PushTargetRouterTests: XCTestCase {
    private let origin = "https://chat.example.com"
    private let channelId = "huoo8q3h13ntfy8shhtm5amtwo"
    private let teamId = "yyyyyyyyyyyyyyyyyyyyyyyyyy"
    private let token = "fixture-router-token-a"
    private let userA = "q5ozsccp1jyotk5sg8izac69cc"

    private func session(userId: String = "q5ozsccp1jyotk5sg8izac69cc", token: String? = nil) -> StoredSession {
        StoredSession(storageKey: "k-\(userId)", origin: origin, userId: userId, token: token ?? self.token)
    }

    private func postId() throws -> String {
        try normalizeId(id: "11111111-2222-4333-8444-555555555555")
    }

    private func channelRecord() -> ChannelRecord {
        ChannelRecord(id: channelId, teamId: teamId, channelType: "O", displayName: "General", name: "general",
                      header: "", purpose: "", lastPostAt: 1)
    }

    private func resolveJSONBody(channel: String, post: String = "", team: String = "yyyyyyyyyyyyyyyyyyyyyyyyyy", expiresAtMs: Int64) -> String {
        "{\"channel_id\":\"\(channel)\",\"post_id\":\"\(post)\",\"team_id\":\"\(team)\",\"expires_at_ms\":\(expiresAtMs)}"
    }

    private func channelJSONBody(id: String, team: String = "yyyyyyyyyyyyyyyyyyyyyyyyyy") -> String {
        "{\"id\":\"\(id)\",\"team_id\":\"\(team)\",\"type\":\"O\",\"display_name\":\"General\",\"name\":\"general\",\"header\":\"\",\"purpose\":\"\",\"last_post_at\":1}"
    }

    @MainActor func testMalformedTargetRefsFallbackWithZeroResolveNetworkCalls() async {
        let h = PushRouterHarness(session: session())
        h.channelsList = [channelRecord()]
        let r = h.router()
        let badRefs: [String] = [
            "https://evil.example",
            String(repeating: "a", count: 129),
            "bad\u{0}ref",
            "bad\nref",
            "has space"
        ]
        for ref in badRefs {
            let outcome = await r.handleTargetRef(ref)
            XCTAssertEqual(outcome, .openInboxFallback, "ref category should fall back")
        }
        XCTAssertEqual(h.fallbackCalls, badRefs.count)
        for banner in h.fallbackBanners.compactMap({ $0 }) {
            XCTAssertEqual(banner, PushTargetRouter.unavailableBanner)
            XCTAssertFalse(banner.contains("evil.example"))
        }
        // Repeating the exact same malformed ref still falls back (not deduped away before validation).
        let routeOutcome1 = await r.handleTargetRef("https://evil.example")
        XCTAssertEqual(routeOutcome1, .openInboxFallback)
        XCTAssertTrue(h.resolveRequests.isEmpty)
        XCTAssertTrue(h.requests.isEmpty, "malformed refs must produce zero network traffic")
        XCTAssertTrue(h.openedChannels.isEmpty)
    }

    @MainActor func testResolveHTTPFailuresAndTimeoutFallbackWithoutChannelOpen() async {
        for status in [401, 403, 404, 410, 500] {
            let h = PushRouterHarness(session: session())
            h.resolveStatus = status
            h.resolveJSON = "{\"error\":\"CANARY_SERVER_BODY\"}"
            h.channelsList = [channelRecord()]
            let r = h.router()
            let outcome = await r.handleTargetRef("refStatus\(status)")
            XCTAssertEqual(outcome, .openInboxFallback, "status \(status)")
            XCTAssertEqual(h.fallbackCalls, 1)
            XCTAssertEqual(h.fallbackBanners.first ?? nil, PushTargetRouter.unavailableBanner)
            let banner = h.fallbackBanners.first ?? nil
            XCTAssertFalse(banner?.contains("CANARY_SERVER_BODY") ?? true)
            XCTAssertTrue(h.openedChannels.isEmpty)
            XCTAssertTrue(h.openedThreads.isEmpty)
        }
        let h = PushRouterHarness(session: session())
        h.throwOnResolve = true
        h.channelsList = [channelRecord()]
        let r = h.router()
        let routeOutcome2 = await r.handleTargetRef("refTimeoutA")
        XCTAssertEqual(routeOutcome2, .openInboxFallback)
        XCTAssertEqual(h.fallbackCalls, 1)
        XCTAssertTrue(h.openedChannels.isEmpty)
        XCTAssertEqual(h.resolveRequests.count, 1)
    }

    @MainActor func testExpiredResolveTargetRejectedByGateWithoutChannelOpen() async {
        let h = PushRouterHarness(session: session())
        let r = h.router()
        h.channelsList = [channelRecord()]
        h.resolveJSON = resolveJSONBody(channel: channelId, expiresAtMs: h.now - 1)
        let routeOutcome3 = await r.handleTargetRef("expiredRefA1")
        XCTAssertEqual(routeOutcome3, .openInboxFallback)
        XCTAssertTrue(h.openedChannels.isEmpty)
        XCTAssertEqual(h.fallbackBanners.first ?? nil, PushTargetRouter.unavailableBanner)

        // expires_at_ms == now is also expired (boundary uses <=).
        h.resolveJSON = resolveJSONBody(channel: channelId, expiresAtMs: h.now)
        let routeOutcome4 = await r.handleTargetRef("expiredRefB2")
        XCTAssertEqual(routeOutcome4, .openInboxFallback)
        XCTAssertTrue(h.openedChannels.isEmpty)
    }

    @MainActor func testValidResolveOpensChannelAndThreadOrChannelOnly() async throws {
        let h = PushRouterHarness(session: session())
        h.channelsList = [channelRecord()]
        let r = h.router()
        let pid = try postId()

        h.resolveJSON = resolveJSONBody(channel: channelId, post: pid, team: teamId, expiresAtMs: h.now + 60_000)
        let ref = "validThreadRef1"
        let routeOutcome5 = await r.handleTargetRef(ref)
        XCTAssertEqual(routeOutcome5, .openedThread)
        XCTAssertEqual(h.openedChannels.map { $0.id }, [channelId])
        XCTAssertEqual(h.openedThreads.count, 1)
        XCTAssertEqual(h.openedThreads.first?.0, pid)
        XCTAssertEqual(h.openedThreads.first?.1, channelId)
        XCTAssertEqual(h.openedThreads.first?.2, teamId)
        XCTAssertEqual(h.fallbackCalls, 0)

        let req = try XCTUnwrap(h.resolveRequests.first)
        XCTAssertEqual(req.httpMethod, "POST")
        XCTAssertEqual(req.url?.absoluteString, origin + pushTargetResolvePath())
        XCTAssertEqual(req.value(forHTTPHeaderField: "Authorization"), "Bearer \(token)")
        XCTAssertEqual(req.value(forHTTPHeaderField: "Content-Type"), "application/json")
        XCTAssertEqual(h.resolveBodyRefs, [ref])

        // Empty post_id opens channel only; empty team_id falls back to channel's team.
        let h2 = PushRouterHarness(session: session())
        h2.channelsList = [channelRecord()]
        let r2 = h2.router()
        h2.resolveJSON = resolveJSONBody(channel: channelId, post: "", team: "", expiresAtMs: h2.now + 60_000)
        let routeOutcome6 = await r2.handleTargetRef("channelOnlyRef2")
        XCTAssertEqual(routeOutcome6, .openedChannel)
        XCTAssertEqual(h2.openedChannels.count, 1)
        XCTAssertTrue(h2.openedThreads.isEmpty)

        // Thread with empty team_id in resolve uses loaded channel team_id.
        let h3 = PushRouterHarness(session: session())
        h3.channelsList = [channelRecord()]
        let r3 = h3.router()
        h3.resolveJSON = resolveJSONBody(channel: channelId, post: pid, team: "", expiresAtMs: h3.now + 60_000)
        let routeOutcome7 = await r3.handleTargetRef("threadFallbackTeam3")
        XCTAssertEqual(routeOutcome7, .openedThread)
        XCTAssertEqual(h3.openedThreads.first?.2, teamId)
    }


    @MainActor func testTransientResolveFailureUnmarksForRetryAndSuccessKeepsDedup() async {
        let h = PushRouterHarness(session: session())
        h.channelsList = [channelRecord()]
        h.resolveJSON = resolveJSONBody(channel: channelId, expiresAtMs: h.now + 60_000)
        h.resolveScript = [HTTPReply(status: 503, body: Data("transient".utf8), headers: [:])]
        let r = h.router()
        let ref = "retryableRef123"

        let first = await r.handleTargetRef(ref)
        XCTAssertEqual(first, .openInboxFallback)
        XCTAssertEqual(h.resolveRequests.count, 1)
        XCTAssertTrue(h.openedChannels.isEmpty)

        let second = await r.handleTargetRef(ref)
        XCTAssertEqual(second, .openedChannel)
        XCTAssertEqual(h.resolveRequests.count, 2, "failed ref must be unmarked so second tap makes a fresh resolve request")
        XCTAssertEqual(h.openedChannels.count, 1)

        let third = await r.handleTargetRef(ref)
        XCTAssertEqual(third, .ignoredDuplicate)
        XCTAssertEqual(h.resolveRequests.count, 2, "successful navigation keeps ref marked against duplicate taps")
        XCTAssertEqual(h.openedChannels.count, 1)
    }

    @MainActor func testCompatUnsupportedAndChannelFetchFailureUnmarkForRetry() async {
        let h = PushRouterHarness(session: session())
        h.channelsList = [channelRecord()]
        h.resolveJSON = resolveJSONBody(channel: channelId, expiresAtMs: h.now + 60_000)
        h.resolveHeaders = ["x-mm-compat": "unsupported"]
        let r = h.router()
        let ref = "compatUnsupportedRef"
        let first = await r.handleTargetRef(ref)
        XCTAssertEqual(first, .openInboxFallback)
        XCTAssertTrue(h.openedChannels.isEmpty)
        XCTAssertEqual(h.fallbackBanners.first ?? nil, PushTargetRouter.unavailableBanner)

        h.resolveHeaders = [:]
        let retry = await r.handleTargetRef(ref)
        XCTAssertEqual(retry, .openedChannel)
        XCTAssertEqual(h.resolveRequests.count, 2)
        XCTAssertEqual(h.openedChannels.count, 1)

        // Channel-not-in-loaded-list fetch returning x-mm-compat unsupported also unmarks for retry.
        let h2 = PushRouterHarness(session: session())
        h2.channelsList = []
        h2.resolveJSON = h.resolveJSON
        h2.channelJSON = channelJSONBody(id: channelId)
        h2.channelHeaders = ["x-mm-compat": "unsupported"]
        let r2 = h2.router()
        let chFirst = await r2.handleTargetRef("channelFetchRetryRef")
        XCTAssertEqual(chFirst, .openInboxFallback)
        XCTAssertTrue(h2.openedChannels.isEmpty)
        h2.channelHeaders = [:]
        let chRetry = await r2.handleTargetRef("channelFetchRetryRef")
        XCTAssertEqual(chRetry, .openedChannel)
        XCTAssertEqual(h2.openedChannels.count, 1)
    }

    @MainActor func testDuplicateTargetRefIgnoredUntilDedupCleared() async {
        let h = PushRouterHarness(session: session())
        h.channelsList = [channelRecord()]
        h.resolveJSON = resolveJSONBody(channel: channelId, expiresAtMs: h.now + 60_000)
        let r = h.router()
        let routeOutcome8 = await r.handleTargetRef("dupRefTarget123")
        XCTAssertEqual(routeOutcome8, .openedChannel)
        let routeOutcome9 = await r.handleTargetRef("dupRefTarget123")
        XCTAssertEqual(routeOutcome9, .ignoredDuplicate)
        XCTAssertEqual(h.resolveRequests.count, 1)
        XCTAssertEqual(h.openedChannels.count, 1)
        h.dedup.clear()
        let routeOutcome10 = await r.handleTargetRef("dupRefTarget123")
        XCTAssertEqual(routeOutcome10, .openedChannel)
        XCTAssertEqual(h.resolveRequests.count, 2)
    }

    @MainActor func testAccountSwitchMidResolveDropsResultWithoutNavigation() async {
        let h = PushRouterHarness(session: session())
        h.channelsList = [channelRecord()]
        let userB = "6ri3pmiusb8wfk44gpicmqb9oc"
        let sessionB = session(userId: userB, token: "fixture-router-token-b")
        let r = PushTargetRouter(
            dedup: h.dedup,
            activeSession: { [h] in h.session },
            isSessionReady: { [h] s in h.session?.token == s.token },
            http: { [h] req, _ in
                h.requests.append(req)
                // Simulate user logging out A and signing in B while resolve HTTP is in flight.
                h.session = sessionB
                h.resolveJSON = self.resolveJSONBody(channel: self.channelId, expiresAtMs: h.now + 60_000)
                return HTTPReply(status: 200, body: Data(h.resolveJSON.utf8), headers: [:])
            },
            channels: { [h] in h.channelsList },
            openChannel: { [h] ch in h.openedChannels.append(ch) },
            openThread: { [h] a, b, c in h.openedThreads.append((a, b, c)) },
            openFallback: { [h] b in h.fallbackCalls += 1; h.fallbackBanners.append(b) },
            nowMs: { [h] in h.now }
        )
        let outcome = await r.handleTargetRef("accountSwitchRef")
        XCTAssertEqual(outcome, .droppedUnauthenticated)
        XCTAssertTrue(h.openedChannels.isEmpty)
        XCTAssertTrue(h.openedThreads.isEmpty)
        XCTAssertEqual(h.fallbackCalls, 0, "mid-flight account switch must not navigate for old account")

        // Not logged in / not ready model also drops without any resolve network request.
        let h2 = PushRouterHarness(session: session())
        h2.ready = false
        let r2 = h2.router()
        let routeOutcome11 = await r2.handleTargetRef("whileOnLoginRef")
        XCTAssertEqual(routeOutcome11, .droppedUnauthenticated)
        XCTAssertTrue(h2.requests.isEmpty)
        XCTAssertEqual(h2.fallbackCalls, 0)
        let h3 = PushRouterHarness(session: nil)
        let routeOutcome12 = await h3.router().handleTargetRef("noSessionRef")
        XCTAssertEqual(routeOutcome12, .droppedUnauthenticated)
        XCTAssertTrue(h3.requests.isEmpty)
    }

    @MainActor func testNilAndEmptyTargetRefRouteToDefaultChannelsWithoutResolve() async {
        for value in [nil, "", "  \n\t"] as [String?] {
            let h = PushRouterHarness(session: session())
            h.channelsList = [channelRecord()]
            let r = h.router()
            let routeOutcome13 = await r.handleTargetRef(value)
            XCTAssertEqual(routeOutcome13, .openInboxFallback)
            XCTAssertEqual(h.fallbackCalls, 1)
            XCTAssertNil(h.fallbackBanners.first ?? nil, "default channels route carries no error banner")
            XCTAssertTrue(h.requests.isEmpty, "nil/empty ref must not trigger resolve HTTP")
            XCTAssertTrue(h.openedChannels.isEmpty)
        }
    }

    @MainActor func testChannelMissingFromLoadedListFetchedAuthoritativelyOrFallsBack() async throws {
        let h = PushRouterHarness(session: session())
        h.channelsList = []
        h.resolveJSON = resolveJSONBody(channel: channelId, expiresAtMs: h.now + 60_000)
        h.channelStatus = 200
        h.channelJSON = channelJSONBody(id: channelId)
        let r = h.router()
        let routeOutcome14 = await r.handleTargetRef("missingLoadedFetch1")
        XCTAssertEqual(routeOutcome14, .openedChannel)
        XCTAssertEqual(h.openedChannels.map { $0.id }, [channelId])
        let getReq = try XCTUnwrap(h.requests.first { $0.httpMethod == "GET" })
        XCTAssertEqual(getReq.url?.path, "/api/v4/channels/\(channelId)")
        XCTAssertEqual(getReq.value(forHTTPHeaderField: "Authorization"), "Bearer \(token)")

        // 403 on authoritative fetch falls back to channel list and never opens.
        let h2 = PushRouterHarness(session: session())
        h2.channelsList = []
        h2.resolveJSON = h.resolveJSON
        h2.channelStatus = 403
        h2.channelJSON = "{}"
        let routeOutcome15 = await h2.router().handleTargetRef("missingLoaded403")
        XCTAssertEqual(routeOutcome15, .openInboxFallback)
        XCTAssertTrue(h2.openedChannels.isEmpty)

        // Fetched channel ID mismatch with resolved ID is refused (never fabricate/open wrong channel).
        let h3 = PushRouterHarness(session: session())
        h3.channelsList = []
        h3.resolveJSON = h.resolveJSON
        h3.channelStatus = 200
        h3.channelJSON = channelJSONBody(id: "rrrrrrrrrrrrrrrrrrrrrrrrrr")
        let routeOutcome16 = await h3.router().handleTargetRef("missingLoadedMismatch")
        XCTAssertEqual(routeOutcome16, .openInboxFallback)
        XCTAssertTrue(h3.openedChannels.isEmpty)
    }

    @MainActor func testHostileNotificationPayloadOnlyUsesTargetRefAndServerResolution() async throws {
        let pid = try postId()
        let userInfo: [AnyHashable: Any] = [
            "target_ref": "hostileEnvelopeRef1",
            "sender_name": "CANARY_SENDER_NAME",
            "channel_name": "CANARY_CHANNEL_NAME",
            "body": "CANARY_MESSAGE_BODY",
            "message": "CANARY_MESSAGE",
            "channel_id": "rrrrrrrrrrrrrrrrrrrrrrrrrr",
            "post_id": pid
        ]
        let extracted = PushTargetRouter.extractTargetRef(fromUserInfo: userInfo)
        XCTAssertEqual(extracted, "hostileEnvelopeRef1")

        let h = PushRouterHarness(session: session())
        h.channelsList = [channelRecord()]
        h.resolveJSON = resolveJSONBody(channel: channelId, expiresAtMs: h.now + 60_000)
        let r = h.router()
        let routeOutcome17 = await r.handleTargetRef(extracted)
        XCTAssertEqual(routeOutcome17, .openedChannel)
        XCTAssertEqual(h.openedChannels.map { $0.id }, [channelId])
        XCTAssertTrue(h.openedThreads.isEmpty)
        XCTAssertEqual(h.resolveBodyRefs, ["hostileEnvelopeRef1"])

        // Non-string target_ref extracts as nil -> generic default channels route with zero resolve calls.
        var nonString = userInfo
        nonString["target_ref"] = ["evil"]
        let nilRef = PushTargetRouter.extractTargetRef(fromUserInfo: nonString)
        XCTAssertNil(nilRef)
        let h2 = PushRouterHarness(session: session())
        let routeOutcome18 = await h2.router().handleTargetRef(nilRef)
        XCTAssertEqual(routeOutcome18, .openInboxFallback)
        XCTAssertTrue(h2.resolveRequests.isEmpty)
        XCTAssertTrue(h2.openedChannels.isEmpty)
        for banner in h.fallbackBanners.compactMap({ $0 }) + h2.fallbackBanners.compactMap({ $0 }) {
            XCTAssertFalse(banner.contains("CANARY_"))
        }
    }

    @MainActor func testLiteAppModelLifecycleHooksAndPushThreadState() async throws {
        let store = SessionKeychainStore(service: "io.rustchat.lite.tests.push.\(UUID().uuidString)",
                                         metaService: "io.rustchat.lite.tests.pushm.\(UUID().uuidString)")
        defer { try? store.deleteAll() }
        let sf = FakeSessionTransport(), mf = FakeMessagingHTTP()
        let uJson = "{\"id\":\"\(userA)\",\"username\":\"alice\",\"create_at\":1}"
        let tok = token
        sf.onRequest = { req in
            if req.url.hasSuffix("/users/login") {
                return HTTPReply(status: 200, body: Data(uJson.utf8), headers: ["token": tok])
            }
            if req.url.hasSuffix("/users/logout") { return HTTPReply(status: 200, body: Data("{}".utf8), headers: [:]) }
            return HTTPReply(status: 200, body: Data("{}".utf8), headers: [:])
        }
        let chJson = channelJSONBody(id: channelId)
        mf.setHandler { r in
            if r.url.hasSuffix("/users/me/channels") { return HTTPReply(status: 200, body: Data("[\(chJson)]".utf8), headers: [:]) }
            if r.url.contains("/unread") { return HTTPReply(status: 200, body: Data("{\"team_id\":\"\(self.teamId)\",\"msg_count\":0,\"mention_count\":0}".utf8), headers: [:]) }
            if r.url.contains("/posts?") { return HTTPReply(status: 200, body: Data("{\"order\":[],\"posts\":{}}".utf8), headers: [:]) }
            return HTTPReply(status: 200, body: Data("{}".utf8), headers: [:])
        }
        var endedTokens: [String] = []
        var readyCount = 0
        let m = LiteAppModel(store: store, sessionTransport: sf, messagingTransport: mf,
                             wsOpenSocket: { _ in PushHookIdleWs() },
                             pushSessionEnding: { s in if let t = s?.token { endedTokens.append(t) } },
                             pushWorkspaceReady: { readyCount += 1 })
        XCTAssertFalse(m.workspaceReady)
        await m.loginPassword(server: origin, loginId: "alice", password: "pw-push-hook")
        XCTAssertEqual(m.screen, "channels")
        XCTAssertTrue(m.workspaceReady)
        XCTAssertEqual(readyCount, 1)

        let root = try postId()
        m.openPushThread(rootId: root, channelId: channelId, teamId: teamId)
        XCTAssertEqual(m.pushThreadRoute?.rootId, root)
        XCTAssertEqual(m.pushThreadRoute?.teamId, teamId)

        await m.logout()
        XCTAssertEqual(endedTokens, [tok], "detach hook must receive session token before keychain wipe")
        XCTAssertFalse(m.workspaceReady)
        XCTAssertNil(m.pushThreadRoute)
        XCTAssertEqual(m.screen, "login")

        await m.loginPassword(server: origin, loginId: "alice", password: "pw-push-hook")
        XCTAssertTrue(m.workspaceReady)
        await m.handleSessionEnded()
        XCTAssertEqual(endedTokens, [tok, tok], "session-ended path also invokes push cleanup hook")
        XCTAssertEqual(m.screen, "login")
        XCTAssertFalse(m.workspaceReady)
        XCTAssertNil(try store.active())
    }
}
