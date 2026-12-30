import Foundation
import XCTest
@testable import RustChatLite

private final class LiveNoRedirectDelegate: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) { completionHandler(nil) }
}

private final class DropOnePostTransport: MessagingHTTPTransport, @unchecked Sendable {
    private let inner = LiteMessagingTransport(), lock = NSLock()
    private var armed = false
    func armDropNextPost() { lock.lock(); armed = true; lock.unlock() }
    func get(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply { try await inner.get(url, token: token, maxBytes: maxBytes) }
    func put(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply { try await inner.put(url, token: token, body: body, maxBytes: maxBytes) }
    func delete(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply { try await inner.delete(url, token: token, maxBytes: maxBytes) }
    func post(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply {
        let r = try await inner.post(url, token: token, body: body, maxBytes: maxBytes)
        lock.lock(); let shouldDrop = armed && url.hasSuffix("/api/v4/posts"); if shouldDrop { armed = false }; lock.unlock()
        if shouldDrop { throw URLError(.networkConnectionLost) }
        return r
    }
}

private final class LiveWsCloseBox: @unchecked Sendable {
    private let lock = NSLock()
    private var _codes: [Int64] = []
    var codes: [Int64] { lock.lock(); defer { lock.unlock() }; return _codes }
    func add(_ code: Int64) { lock.lock(); _codes.append(code); lock.unlock() }
}

private final class LiveRecordingWsConnection: WsConnection {
    private let task: URLSessionWebSocketTask
    private let box: LiveWsCloseBox
    init(task: URLSessionWebSocketTask, box: LiveWsCloseBox) { self.task = task; self.box = box; task.resume() }
    var closeStatusCode: Int64 { Int64(task.closeCode.rawValue) }
    func receive() async throws -> String {
        do {
            while true {
                switch try await task.receive() {
                case .string(let text): return text
                case .data: continue
                @unknown default: continue
                }
            }
        } catch {
            let code = Int64(task.closeCode.rawValue)
            if code > 0 { box.add(code); throw WsCloseError(code: code) }
            throw error
        }
    }
    func close() { task.cancel(with: .normalClosure, reason: nil) }
}

final class LiveBackendJourneyTests: XCTestCase {
    private var bundle: [String: Any]?
    private var allowInsecure = true
    private var noRedir: URLSession!
    private let redirectDelegate = LiveNoRedirectDelegate()

    override func setUp() async throws {
        try await super.setUp()
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 20; cfg.timeoutIntervalForResource = 75
        cfg.httpCookieAcceptPolicy = .always; cfg.httpShouldSetCookies = true; cfg.urlCache = nil
        noRedir = URLSession(configuration: cfg, delegate: redirectDelegate, delegateQueue: nil)
        let env = ProcessInfo.processInfo.environment
        guard let base = env["LITE_LIVE_BASE_URL"], !base.isEmpty else {
            noRedir?.invalidateAndCancel(); noRedir = nil
            throw XCTSkip("LITE_LIVE_BASE_URL not set")
        }
        allowInsecure = base.lowercased().hasPrefix("http://")
        let ua = env["LITE_LIVE_USER_A"] ?? "", pa = env["LITE_LIVE_PASS_A"] ?? ""
        let ub = env["LITE_LIVE_USER_B"] ?? "", pb = env["LITE_LIVE_PASS_B"] ?? ""
        var b: [String: Any] = [
            "backend_url": base,
            "control_url": env["LITE_LIVE_CONTROL_URL"] ?? "",
            "cap": env["LITE_LIVE_CONTROL_CAP"] ?? "",
            "user_a": ["username": ua, "password": pa, "id": env["LITE_LIVE_USER_A_ID"] ?? ""],
            "user_b": ["username": ub, "password": pb, "id": env["LITE_LIVE_USER_B_ID"] ?? ""],
            "ids": [
                "team_id": env["LITE_TEAM_ID"] ?? "",
                "public_channel_id": env["LITE_PUBLIC_CHANNEL_ID"] ?? "",
                "private_channel_id": env["LITE_PRIVATE_CHANNEL_ID"] ?? "",
                "dm_channel_id": env["LITE_DM_CHANNEL_ID"] ?? "",
            ],
        ]
        if let ou = env["LITE_OIDC_USER"], !ou.isEmpty, let op = env["LITE_OIDC_PASS"], !op.isEmpty {
            b["oidc"] = ["email": ou, "password": op, "username": env["LITE_OIDC_USERNAME"] ?? ou, "issuer": env["LITE_OIDC_ISSUER"] ?? ""]
        }
        bundle = b
    }

    override func tearDown() async throws {
        await restoreBackends()
        noRedir?.invalidateAndCancel(); noRedir = nil
        try await super.tearDown()
    }

    private func rawGet(_ urlStr: String, token: String? = nil, method: String = "GET", body: Data? = nil, timeout: TimeInterval? = nil) async throws -> (Data, Int) {
        let url = try XCTUnwrap(URL(string: urlStr))
        var req = URLRequest(url: url)
        if let timeout { req.timeoutInterval = timeout }
        req.httpMethod = method; req.httpBody = body
        req.setValue("RustChatLite/1.0 CFNetwork/1568 Darwin/24", forHTTPHeaderField: "User-Agent")
        if let token { req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
        if body != nil { req.setValue("application/json; charset=utf-8", forHTTPHeaderField: "Content-Type") }
        let (data, resp) = try await noRedir.data(for: req)
        return (data, (resp as? HTTPURLResponse)?.statusCode ?? -1)
    }

    private func control(_ action: String, extra: [String: Any] = [:]) async throws -> Int {
        let b = try XCTUnwrap(bundle)
        let ctrlUrl = try field(b, "control_url")
        guard !ctrlUrl.isEmpty, let cap = b["cap"] as? String, !cap.isEmpty else { return -1 }
        var payload = extra; payload["action"] = action
        let body = try JSONSerialization.data(withJSONObject: payload)
        return (try await rawGet(ctrlUrl, token: cap, method: "POST", body: body, timeout: 150)).1
    }
    private func restoreBackends() async { _ = try? await control("unpause_backend"); _ = try? await control("start_backend") }
    private func userDict(_ key: String) throws -> [String: Any] { try XCTUnwrap(bundle?[key] as? [String: Any]) }
    private func idsDict() throws -> [String: Any] { try XCTUnwrap(bundle?["ids"] as? [String: Any]) }
    private func field(_ d: [String: Any], _ k: String) throws -> String { try XCTUnwrap(d[k] as? String) }
    private func freshStore() -> SessionKeychainStore {
        let s = "io.rustchat.lite.livetest.\(UUID().uuidString.lowercased())"
        return SessionKeychainStore(service: s, metaService: "\(s).meta")
    }
    private func meStatus(_ token: String) async -> Int {
        let base = (bundle?["backend_url"] as? String) ?? ""
        return (try? await rawGet("\(base)/api/v4/users/me", token: token))?.1 ?? -1
    }
    private func healthUrl() -> String { ((bundle?["backend_url"] as? String) ?? "") + "/api/v1/health/live" }
    private func waitUntil(_ seconds: TimeInterval, _ cond: @escaping () async -> Bool) async -> Bool {
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            if await cond() { return true }
            try? await Task.sleep(nanoseconds: 250_000_000)
        }
        return await cond()
    }
    private func serverPostCount(_ token: String, _ chId: String, _ text: String) async -> Int {
        let base = (bundle?["backend_url"] as? String) ?? ""
        guard let (d, st) = try? await rawGet("\(base)/api/v4/channels/\(chId)/posts?per_page=60", token: token), st == 200,
              let obj = try? JSONSerialization.jsonObject(with: d) as? [String: Any], let map = obj["posts"] as? [String: [String: Any]] else { return -1 }
        return map.values.filter { ($0["message"] as? String) == text && (($0["delete_at"] as? NSNumber)?.intValue ?? 0) == 0 }.count
    }

    private func runOAuthFormFlow(startUrl: String, login: String, password: String) async throws -> String {
        var url = URL(string: startUrl)!
        for _ in 0..<14 {
            let (data, resp) = try await noRedir.data(for: URLRequest(url: url))
            guard let http = resp as? HTTPURLResponse else { throw PkceClientError(kind: "oauth_no_http") }
            if (300..<400).contains(http.statusCode), let loc = http.value(forHTTPHeaderField: "Location") {
                let next = URL(string: loc, relativeTo: url)!.absoluteURL
                if next.scheme == "mmauth" { return next.absoluteString }
                url = next; continue
            }
            if http.statusCode == 200 {
                let html = String(data: data, encoding: .utf8) ?? ""
                if let ar = html.range(of: "action=\"") {
                    let tail = html[ar.upperBound...]
                    let action = String(tail[..<(tail.firstIndex(of: "\"") ?? tail.endIndex)]).replacingOccurrences(of: "&amp;", with: "&")
                    var fields: [String: String] = [:]
                    for part in html.components(separatedBy: "<input").dropFirst() {
                        let tag = String(part.components(separatedBy: ">").first ?? part)
                        func val(_ key: String) -> String? {
                            guard let r = tag.range(of: key + "=\"") else { return nil }
                            let t = tag[r.upperBound...]
                            return String(t[..<(t.firstIndex(of: "\"") ?? t.endIndex)])
                        }
                        if let n = val("name"), val("type") != "submit" { fields[n] = val("value") ?? "" }
                    }
                    fields["login"] = login; fields["password"] = password
                    let comp = fields.map { "\($0.key.urlFormEscaped)=\($0.value.urlFormEscaped)" }.sorted().joined(separator: "&")
                    var postReq = URLRequest(url: URL(string: action, relativeTo: url)!.absoluteURL)
                    postReq.httpMethod = "POST"; postReq.httpBody = comp.data(using: .utf8)
                    postReq.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
                    postReq.setValue("RustChatLite/1.0 CFNetwork/1568 Darwin/24", forHTTPHeaderField: "User-Agent")
                    let (_, presp) = try await noRedir.data(for: postReq)
                    guard let phttp = presp as? HTTPURLResponse, (300..<400).contains(phttp.statusCode), let ploc = phttp.value(forHTTPHeaderField: "Location") else { throw PkceClientError(kind: "oauth_form_rejected") }
                    url = URL(string: ploc, relativeTo: postReq.url!)!.absoluteURL
                    continue
                }
            }
            throw PkceClientError(kind: "oauth_unexpected_status")
        }
        throw PkceClientError(kind: "oauth_too_many_redirects")
    }

    func test01PasswordLoginRestoreLogoutAllWrongPasswordAndOfflineRecovery() async throws {
        let base = try field(try XCTUnwrap(bundle), "backend_url")
        let ua = try userDict("user_a"), ub = try userDict("user_b")
        let userA = try field(ua, "username"), pwA = try field(ua, "password"), pwB = try field(ub, "password")
        let storeA = freshStore(); defer { try? storeA.deleteAll() }
        let c1 = SessionController(store: storeA, allowInsecureLocal: allowInsecure)
        let login = try await c1.loginPassword(serverUrl: base, loginId: userA, password: pwA)
        let active1 = c1.isActive(), expectId = try field(ua, "id")
        XCTAssertTrue(active1); XCTAssertEqual(login.userId, expectId)
        let restored = try await SessionController(store: storeA, allowInsecureLocal: allowInsecure).restore()
        guard case .restored(let uid, _, _) = restored else { XCTFail("expected restored, got \(restored)"); return }
        XCTAssertEqual(uid, login.userId)
        let badStore = freshStore(); defer { try? badStore.deleteAll() }
        do { _ = try await SessionController(store: badStore, allowInsecureLocal: allowInsecure).loginPassword(serverUrl: base, loginId: userA, password: "wrong-zzzzzzzzzzzz"); XCTFail("bad password succeeded") } catch {
            XCTAssertFalse(String(describing: error).contains("zzzzzzzzzzzz"))
        }
        XCTAssertNil(try? badStore.active())

        let secondStore = freshStore(); defer { try? secondStore.deleteAll() }
        let second = SessionController(store: secondStore, allowInsecureLocal: allowInsecure)
        let login2 = try await second.loginPassword(serverUrl: base, loginId: userA, password: pwA)
        let s1 = try XCTUnwrap(try storeA.load(storageKey: login.storageKey)?.token)
        let s2 = try XCTUnwrap(try secondStore.load(storageKey: login2.storageKey)?.token)
        let st1a = await meStatus(s1), st2a = await meStatus(s2)
        XCTAssertEqual(st1a, 200); XCTAssertEqual(st2a, 200)
        let allOut = await second.revokeAllAndLogout()
        XCTAssertTrue(allOut.localCleared && allOut.serverRevocationConfirmed)
        let st1b = await meStatus(s1), st2b = await meStatus(s2)
        XCTAssertEqual(st1b, 401); XCTAssertEqual(st2b, 401)

        let offStore = freshStore(); defer { try? offStore.deleteAll() }
        _ = try await SessionController(store: offStore, allowInsecureLocal: allowInsecure).loginPassword(serverUrl: base, loginId: try field(ub, "username"), password: pwB)
        let offFresh = SessionController(store: offStore, allowInsecureLocal: allowInsecure)
        let stopCode = try await control("stop_backend")
        XCTAssertEqual(stopCode, 200)
        do {
            let rOff = try await offFresh.restore()
            guard case .offlineCredentialsKept = rOff else { await restoreBackends(); XCTFail("expected offlineCredentialsKept"); return }
            XCTAssertFalse(offFresh.isActive())
            XCTAssertNotNil(try offStore.active())
            let offOut = await offFresh.logout()
            XCTAssertTrue(offOut.localCleared && !offOut.serverRevocationConfirmed)
            XCTAssertNil(try? offStore.active())
        } catch { await restoreBackends(); throw error }
        await restoreBackends()
        let baseUp = await waitUntil(60) { ((try? await self.rawGet(self.healthUrl()))?.1 ?? -1) == 200 }
        XCTAssertTrue(baseUp)
        let cOnStore = freshStore(); defer { try? cOnStore.deleteAll() }
        let cOn = SessionController(store: cOnStore, allowInsecureLocal: allowInsecure)
        _ = try await cOn.loginPassword(serverUrl: base, loginId: try field(ub, "username"), password: pwB)
        let onOut = await cOn.logout()
        XCTAssertTrue(onOut.localCleared && onOut.serverRevocationConfirmed)
    }

    func test02PkceNegativeAndRealOidcFormExchangeOnSimulator() async throws {
        let base = try field(try XCTUnwrap(bundle), "backend_url")
        let store = freshStore(); defer { try? store.deleteAll() }
        let pkce = PkceSessionClient(store: store, allowInsecureLocal: allowInsecure)
        XCTAssertThrowsError(try pkce.begin(serverUrl: "http://example.com", providerKey: "oidc")) { err in
            XCTAssertEqual((err as? PkceClientError)?.kind, "invalid_origin")
        }
        let urlStr = try pkce.begin(serverUrl: base, providerKey: "oidc")
        XCTAssertTrue(urlStr.contains("code_challenge_method=S256") && urlStr.contains("mobile=true"))
        let attempt = try XCTUnwrap(pkce.activeAttemptId())
        pkce.cancel(attemptId: attempt)
        do { _ = try await pkce.handleRedirect("\(urlStr)"); XCTFail("cancelled flow must fail") } catch {
            XCTAssertEqual((error as? PkceClientError)?.kind, "no_pending_flow")
        }
        let pkceTok = PkceSessionClient(store: freshStore(), allowInsecureLocal: allowInsecure)
        _ = try pkceTok.begin(serverUrl: base, providerKey: "oidc")
        do {
            _ = try await pkceTok.handleRedirect("\(base)/callback?token=secret-token-zzzz")
            XCTFail("callback carrying token query parameter must fail")
        } catch {
            XCTAssertEqual((error as? PkceClientError)?.kind, "invalid_callback")
            XCTAssertFalse(String(describing: error).contains("secret-token-zzzz"))
        }
        if let pendingAttempt = pkceTok.activeAttemptId() { pkceTok.cancel(attemptId: pendingAttempt) }
        guard let oidc = try? userDict("oidc"), let oidcEmail = oidc["email"] as? String, !oidcEmail.isEmpty else {
            throw XCTSkip("LITE_OIDC_USER / LITE_OIDC_PASS not set; local PKCE negatives passed")
        }
        let pkce2 = PkceSessionClient(store: store, allowInsecureLocal: allowInsecure)
        let start2 = try pkce2.begin(serverUrl: base, providerKey: "oidc")
        let finalUrl = try await runOAuthFormFlow(startUrl: start2, login: try field(oidc, "email"), password: try field(oidc, "password"))
        XCTAssertTrue(finalUrl.hasPrefix("mmauth://callback?"))
        let res = try await pkce2.handleRedirect(finalUrl)
        let expName = try field(oidc, "username")
        XCTAssertEqual(res.username, expName)
        let storedToken = try XCTUnwrap(try store.active()?.token)
        let m1 = await meStatus(storedToken)
        XCTAssertEqual(m1, 200)
        let out = await pkce2.logout()
        XCTAssertTrue(out.serverRevocationConfirmed)
        let m2 = await meStatus(storedToken)
        XCTAssertEqual(m2, 401)

        let pkce3 = PkceSessionClient(store: store, allowInsecureLocal: allowInsecure)
        let startA = try pkce3.begin(serverUrl: base, providerKey: "oidc")
        let cbA = try await runOAuthFormFlow(startUrl: startA, login: try field(oidc, "email"), password: try field(oidc, "password"))
        _ = try pkce3.begin(serverUrl: base, providerKey: "oidc")
        do {
            _ = try await pkce3.handleRedirect(cbA)
            XCTFail("exchange with superseded/wrong verifier must fail")
        } catch {
            XCTAssertNil(try? store.active())
            let pwStr = try field(oidc, "password")
            XCTAssertFalse(String(describing: error).contains(pwStr))
        }
    }

    @MainActor
    func test03FullMessagingJourneyBidirectionalPaginationInterruptionRestartAndRestore() async throws {
        let b = try XCTUnwrap(bundle), base = try field(b, "backend_url"), ids = try idsDict()
        let ua = try userDict("user_a"), ub = try userDict("user_b")
        let storeA = freshStore(), storeB = freshStore()
        defer { try? storeA.deleteAll(); try? storeB.deleteAll() }
        let fault = DropOnePostTransport()
        let modelA = LiteAppModel(store: storeA, allowInsecureLocal: allowInsecure, messagingTransport: fault)
        let modelB = LiteAppModel(store: storeB, allowInsecureLocal: allowInsecure)
        await modelA.loginPassword(server: base, loginId: try field(ua, "username"), password: try field(ua, "password"))
        await modelB.loginPassword(server: base, loginId: try field(ub, "username"), password: try field(ub, "password"))
        let scrA = modelA.screen, scrB = modelB.screen, nA = modelA.channels.count
        XCTAssertEqual(scrA, "channels"); XCTAssertEqual(scrB, "channels"); XCTAssertGreaterThan(nA, 0)
        let pubId = try field(ids, "public_channel_id"), teamId = try field(ids, "team_id")
        guard let chA = modelA.channels.first(where: { $0.id == pubId }) ?? modelA.channels.first(where: { $0.channelType == "O" }) else { XCTFail("no public channel"); return }
        await modelA.openChannel(chA)
        await modelB.openChannel(chA)
        let tokA = try XCTUnwrap(try storeA.active()?.token), tokB = try XCTUnwrap(try storeB.active()?.token)
        let tag = "e2e-\(UUID().uuidString.prefix(8).lowercased())"
        let mA = "\(tag)-fromA", mB = "\(tag)-fromB"

        await modelA.send(mA)
        let gotOnB = await waitUntil(20) { modelB.messages.contains { $0.text == mA } }
        XCTAssertTrue(gotOnB, "B model did not receive A message via live WSS")
        await modelB.send(mB)
        let gotOnA = await waitUntil(20) { modelA.messages.contains { $0.text == mB } }
        XCTAssertTrue(gotOnA, "A model did not receive B message via live WSS")

        guard let itemA = modelA.messages.first(where: { $0.text == mA }) else { XCTFail("missing mA"); return }
        let edited = mA + "-edited"
        await modelA.edit(itemA, newText: edited)
        let editSeenB = await waitUntil(20) { modelB.messages.contains { $0.id == itemA.id && $0.text == edited } }
        XCTAssertTrue(editSeenB)
        await modelA.delete(itemA)
        let delSeenB = await waitUntil(20) { modelB.messages.allSatisfy { $0.id != itemA.id } }
        XCTAssertTrue(delSeenB)

        fault.armDropNextPost()
        let ambMsg = "\(tag)-ambiguous"
        await modelA.send(ambMsg)
        guard let failedItem = modelA.messages.first(where: { $0.text == ambMsg && $0.sendState == "failed" }) else { XCTFail("missing failed bubble"); return }
        XCTAssertEqual(failedItem.sendState, "failed")
        let failedKey = try XCTUnwrap(failedItem.clientMsgId)
        await modelA.retry(failedItem)
        let sentAfterRetry = modelA.messages.first { $0.text == ambMsg }?.sendState
        let bubblesAfterRetry = modelA.messages.filter { $0.text == ambMsg }.count
        let countServer = await serverPostCount(tokA, chA.id, ambMsg)
        XCTAssertEqual(sentAfterRetry, "sent"); XCTAssertEqual(countServer, 1); XCTAssertEqual(bubblesAfterRetry, 1)

        let unreadMsg = "\(tag)-unread"
        let mBSession = MessagingSession(baseUrl: base, tokenProvider: { tokB })
        _ = try? await mBSession.markViewed(channelId: chA.id, teamId: teamId)
        let uBefore = (try? await mBSession.fetchTeamUnread(teamId: teamId).msgCount) ?? 0
        await modelA.send(unreadMsg)
        let uGrew = await waitUntil(15) {
            let v = try? await mBSession.fetchTeamUnread(teamId: teamId).msgCount
            return (v ?? 0) > uBefore
        }
        XCTAssertTrue(uGrew)
        let uAfterMsg = (try? await mBSession.fetchTeamUnread(teamId: teamId).msgCount) ?? 0
        await modelB.openChannel(chA)
        let uAfterView = (try? await mBSession.fetchTeamUnread(teamId: teamId).msgCount) ?? -1
        XCTAssertLessThan(uAfterView, uAfterMsg); XCTAssertLessThanOrEqual(uAfterView, uBefore)

        var seededOk = 0
        for i in 0..<65 {
            let stSeed = (try await rawGet("\(base)/api/v4/posts", token: tokB, method: "POST", body: try JSONSerialization.data(withJSONObject: ["channel_id": chA.id, "message": "\(tag)-seed-\(i)", "client_msg_id": "\(tag)-seed-key-\(i)"]))).1
            if (200..<300).contains(stSeed) { seededOk += 1 }
        }
        XCTAssertEqual(seededOk, 65)
        // modelA's live WS already cached seeded posts into its merge map; use a cold
        // MessagingSession without WS to prove real server older-page growth via loadOlder paging.
        let pager = MessagingSession(baseUrl: base, tokenProvider: { tokA })
        let firstColdPage = try await pager.loadChannelPage(channelId: chA.id, beforeId: nil, perPage: 60)
        var lastColdPage = firstColdPage
        for _ in 0..<4 {
            guard let cur = pager.oldestCursor(channelId: chA.id) else { break }
            lastColdPage = try await pager.loadChannelPage(channelId: chA.id, beforeId: cur, perPage: 60)
        }
        XCTAssertGreaterThan(firstColdPage.count, 0)
        XCTAssertGreaterThan(lastColdPage.count, firstColdPage.count)
        XCTAssertEqual(Set(lastColdPage.map { $0.id }).count, lastColdPage.count)
        await modelA.openChannel(chA)
        for _ in 0..<2 { await modelA.loadOlder() }
        XCTAssertEqual(Set(modelA.messages.map { $0.id }).count, modelA.messages.count)

        modelA.setForeground(false)
        try? await Task.sleep(nanoseconds: 1_000_000_000)
        let bgMsg = "\(tag)-bg"
        await modelB.send(bgMsg)
        modelA.setForeground(true)
        let bgConverged = await waitUntil(25) { modelA.messages.contains { $0.text == bgMsg } }
        let bgServerCount = await serverPostCount(tokA, chA.id, bgMsg)
        var bridgeInfo = "noBridge"
        for child in Mirror(reflecting: modelA).children where child.label == "bridge" {
            if let ws = child.value as? LiteWsSync {
                let mws = Mirror(reflecting: ws).children
                var engPhase = "?", cursSeq = Int64(-1), reauth = false, lastPh = "?", closedVal = false
                for f in mws {
                    if f.label == "engine", let eng = f.value as? FfiSyncEngine {
                        engPhase = eng.phase(); cursSeq = eng.cursorSeq(); reauth = eng.needsReauth()
                    }
                    if f.label == "lastPhase" { lastPh = f.value as? String ?? "?" }
                    if f.label == "closed" { closedVal = f.value as? Bool ?? false }
                }
                bridgeInfo = "engPhase=\(engPhase) lastPh=\(lastPh) seq=\(cursSeq) reauth=\(reauth) closed=\(closedVal) msgCount=\(modelA.messages.count)"
            }
        }
        let bgDiag = "bgServer=\(bgServerCount) aScr=\(modelA.screen) aActMatch=\(modelA.activeChannelId == chA.id) aBnr=\(modelA.statusBanner ?? "nil") | \(bridgeInfo)"
        print("BGDIAG " + bgDiag)
        XCTAssertTrue(bgConverged, bgDiag)

        let idA = try field(ua, "id"), idB = try field(ub, "id")
        let dmBody = try JSONSerialization.data(withJSONObject: [idA, idB])
        let (dmData, dmSt) = try await rawGet("\(base)/api/v4/channels/direct", token: tokA, method: "POST", body: dmBody)
        let dmObj = (dmSt == 201 || dmSt == 200) ? (try? JSONSerialization.jsonObject(with: dmData) as? [String: Any]) ?? nil : nil
        let dmFallback = try field(ids, "dm_channel_id")
        let dmId = (dmObj?["id"] as? String) ?? dmFallback
        await modelA.loadChannels(); await modelB.loadChannels()
        guard let dmCh = modelA.channels.first(where: { $0.id == dmId }) else { XCTFail("DM channel not in A list"); return }
        await modelA.openChannel(dmCh); await modelB.openChannel(dmCh)
        let dmText = "\(tag)-dmAtoB"
        await modelA.send(dmText)
        let dmGot = await waitUntil(20) { modelB.messages.contains { $0.text == dmText } }
        XCTAssertTrue(dmGot)

        await modelB.openChannel(chA)
        let rstCode = try await control("restart_backend")
        XCTAssertEqual(rstCode, 200)
        await modelA.openChannel(chA)
        let postRestartMsg = "\(tag)-afterRestart"
        await modelA.send(postRestartMsg)
        let afterRestartGot = await waitUntil(35) { modelB.messages.contains { $0.text == postRestartMsg } }
        XCTAssertTrue(afterRestartGot)
        XCTAssertNotEqual(modelA.screen, "login")

        let modelA2 = LiteAppModel(store: storeA, allowInsecureLocal: allowInsecure)
        await modelA2.tryRestore()
        let restoredScr = modelA2.screen, restoredUser = modelA2.username
        XCTAssertEqual(restoredScr, "channels"); XCTAssertEqual(restoredUser, modelA.username)
        await modelA.logout()

        let switchStore = freshStore(); defer { try? switchStore.deleteAll() }
        let mSA = LiteAppModel(store: switchStore, allowInsecureLocal: allowInsecure)
        await mSA.loginPassword(server: base, loginId: try field(ua, "username"), password: try field(ua, "password"))
        if let ch = mSA.channels.first(where: { $0.id == chA.id }) { await mSA.openChannel(ch) }
        let mSALoaded = !mSA.messages.isEmpty
        XCTAssertTrue(mSALoaded)
        await mSA.logout()
        let mSB = LiteAppModel(store: switchStore, allowInsecureLocal: allowInsecure)
        await mSB.loginPassword(server: base, loginId: try field(ub, "username"), password: try field(ub, "password"))
        let flatB = (try? switchStore.active()) ?? nil
        let sbScr = mSB.screen, sbUser = mSB.username, sbActiveCh = mSB.activeChannelId, sbMsgsEmpty = mSB.messages.isEmpty
        XCTAssertEqual(sbScr, "channels"); XCTAssertEqual(sbUser, try field(ub, "username"))
        XCTAssertNil(sbActiveCh); XCTAssertTrue(sbMsgsEmpty)
        XCTAssertEqual(flatB?.userId, try field(ub, "id"))
        await mSB.logout()
    }

    @MainActor
    func test04RemoteRevocationDuringActiveUseReturnsToLoginAndClearsData() async throws {
        let base = try field(try XCTUnwrap(bundle), "backend_url"), ua = try userDict("user_a")
        let storeA = freshStore(); defer { try? storeA.deleteAll() }
        let modelA = LiteAppModel(store: storeA, allowInsecureLocal: allowInsecure)
        await modelA.loginPassword(server: base, loginId: try field(ua, "username"), password: try field(ua, "password"))
        XCTAssertEqual(modelA.screen, "channels")
        if let ch = modelA.channels.first(where: { $0.channelType == "O" }) { await modelA.openChannel(ch) }
        let token = try XCTUnwrap(try storeA.active()?.token)
        let revCode = try await control("revoke_all_sessions", extra: ["user": "a"])
        XCTAssertEqual(revCode, 200)
        let returnedToLogin = await waitUntil(30) { modelA.screen == "login" }
        XCTAssertTrue(returnedToLogin)
        let cleared = modelA.channels.isEmpty && modelA.messages.isEmpty && ((try? storeA.active()) ?? nil) == nil
        XCTAssertTrue(cleared)
        let revTokSt = await meStatus(token)
        XCTAssertEqual(revTokSt, 401)
    }

    @MainActor
    func test05PasswordChangeExpirationAndSessionIsolationOnLiveBackend() async throws {
        let b = try XCTUnwrap(bundle), base = try field(b, "backend_url")
        let ua = try userDict("user_a"), ub = try userDict("user_b")
        let userA = try field(ua, "username"), pwA = try field(ua, "password"), pwB = try field(ub, "password")
        let newPass = "LiteAccIos-\(UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(16))!zZ9"
        let storeA1 = freshStore(), storeA2 = freshStore(), storeB = freshStore()
        defer { for s in [storeA1, storeA2, storeB] { try? s.deleteAll() } }

        let cA1 = SessionController(store: storeA1, allowInsecureLocal: allowInsecure)
        let cA2 = SessionController(store: storeA2, allowInsecureLocal: allowInsecure)
        let cB = SessionController(store: storeB, allowInsecureLocal: allowInsecure)
        let l1 = try await cA1.loginPassword(serverUrl: base, loginId: userA, password: pwA)
        let l2 = try await cA2.loginPassword(serverUrl: base, loginId: userA, password: pwA)
        let lB = try await cB.loginPassword(serverUrl: base, loginId: try field(ub, "username"), password: pwB)
        let tokA1 = try XCTUnwrap(try storeA1.load(storageKey: l1.storageKey)?.token)
        let tokA2 = try XCTUnwrap(try storeA2.load(storageKey: l2.storageKey)?.token)
        let tokB = try XCTUnwrap(try storeB.load(storageKey: lB.storageKey)?.token)
        let allSecrets = [tokA1, tokA2, tokB, pwA, newPass]
        let stInit1 = await meStatus(tokA1), stInit2 = await meStatus(tokA2), stInitB = await meStatus(tokB)
        XCTAssertEqual(stInit1, 200); XCTAssertEqual(stInit2, 200); XCTAssertEqual(stInitB, 200)

        let closeBox = LiveWsCloseBox()
        let wsSession = URLSession(configuration: .ephemeral)
        defer { wsSession.invalidateAndCancel() }
        let engineA = try FfiSyncEngine(origin: base, userId: l1.userId, allowInsecureLocal: allowInsecure)
        let wsA = try LiteWsSync(origin: base, engine: engineA, tokenProvider: { tokA1 }, allowInsecureLocal: allowInsecure,
            openSocket: { url in LiveRecordingWsConnection(task: wsSession.webSocketTask(with: url), box: closeBox) })
        defer { wsA.close() }
        wsA.startForeground()
        let initialConnected = await waitUntil(15) { engineA.phase() == "connected" }
        XCTAssertTrue(initialConnected, "WS A1 initial connect timeout")

        var passwordMayBeChanged = false, candidateCurrentPassword = pwA
        do {
            let wrongPw = "wrong-\(UUID().uuidString)"
            let (badBody, badSt) = await putPassword(base, token: tokA1, current: wrongPw, new: newPass)
            XCTAssertTrue((400..<500).contains(badSt), "wrong current_password must be 4xx, got \(badSt)")
            let badText = String(data: badBody, encoding: .utf8) ?? ""
            for s in allSecrets { XCTAssertFalse(badText.contains(s), "secret leaked in password error body") }
            let stWrong1 = await meStatus(tokA1), stWrong2 = await meStatus(tokA2)
            XCTAssertEqual(stWrong1, 200); XCTAssertEqual(stWrong2, 200)

            passwordMayBeChanged = true; candidateCurrentPassword = newPass
            let (okBody, okSt) = await putPassword(base, token: tokA1, current: pwA, new: newPass)
            XCTAssertEqual(okSt, 200)
            let okText = String(data: okBody, encoding: .utf8) ?? ""
            for s in allSecrets { XCTAssertFalse(okText.contains(s), "secret leaked in password change body") }
            let a1Gone = await waitUntil(15) { await self.meStatus(tokA1) == 401 }
            let a2Gone = await waitUntil(15) { await self.meStatus(tokA2) == 401 }
            XCTAssertTrue(a1Gone && a2Gone, "A1/A2 tokens must be rejected after password change")
            let saw4003 = await waitUntil(15) { closeBox.codes.contains(4003) }
            XCTAssertTrue(saw4003, "expected WS close 4003, saw \(closeBox.codes)")
            let stBAfterPw = await meStatus(tokB)
            XCTAssertEqual(stBAfterPw, 200, "user B token must remain valid")

            let (oldSt, _) = await loginRaw(base, loginId: userA, password: pwA)
            XCTAssertEqual(oldSt, 401)
            let (newSt, freshNewTok) = await loginRaw(base, loginId: userA, password: newPass)
            XCTAssertEqual(newSt, 200)
            let actingNewTok = try XCTUnwrap(freshNewTok)
            let (_, restSt) = await putPassword(base, token: actingNewTok, current: newPass, new: pwA)
            if restSt == 200 {
                let (verifySt, _) = await loginRaw(base, loginId: userA, password: pwA)
                if verifySt == 200 { passwordMayBeChanged = false }
            }
            XCTAssertEqual(restSt, 200)
            let stActingAfterRestore = await meStatus(actingNewTok)
            XCTAssertEqual(stActingAfterRestore, 401, "restoration revokes the session that performed it")
            let (origSt, origTok) = await loginRaw(base, loginId: userA, password: pwA)
            XCTAssertEqual(origSt, 200)
            if let ot = origTok {
                let stOrigMe = await meStatus(ot)
                XCTAssertEqual(stOrigMe, 200)
            }

            wsA.close()
            let (expLoginSt, expTokOpt) = await loginRaw(base, loginId: userA, password: pwA)
            XCTAssertEqual(expLoginSt, 200)
            let expTok = try XCTUnwrap(expTokOpt)
            let expSid = try XCTUnwrap((jwtPayload(expTok)?["sid"] as? String))
            let expCode = try await control("expire_session", extra: ["session_id": expSid, "user": "a"])
            XCTAssertEqual(expCode, 200)
            let expRejected = await waitUntil(10) { await self.meStatus(expTok) == 401 }
            XCTAssertTrue(expRejected, "expired session token must 401 immediately")
            let stBAfterExp = await meStatus(tokB)
            XCTAssertEqual(stBAfterExp, 200, "user B unaffected by A session expiry")

            let modelStore = freshStore()
            defer { try? modelStore.deleteAll() }
            let model = LiteAppModel(store: modelStore, allowInsecureLocal: allowInsecure)
            await model.loginPassword(server: base, loginId: userA, password: pwA)
            XCTAssertEqual(model.screen, "channels")
            guard let storedModel = (try? modelStore.active()) ?? nil else { throw AuthFailure(kind: "model_token_missing") }
            let modelSid = try XCTUnwrap((jwtPayload(storedModel.token)?["sid"] as? String))
            let expModelCode = try await control("expire_session", extra: ["session_id": modelSid, "user": "a"])
            XCTAssertEqual(expModelCode, 200)
            await model.tryRestore()
            XCTAssertEqual(model.screen, "login")
            XCTAssertNil((try? modelStore.active()) ?? nil)
            await model.handleSessionEnded()
            XCTAssertEqual(model.screen, "login")
            XCTAssertTrue(model.channels.isEmpty && model.messages.isEmpty)
            await model.tryRestore()
            XCTAssertEqual(model.screen, "login")
            XCTAssertNil((try? modelStore.active()) ?? nil)
            await model.logout()
            let (againSt, _) = await loginRaw(base, loginId: userA, password: pwA)
            XCTAssertEqual(againSt, 200, "password unchanged by session expiry")
            if passwordMayBeChanged {
                let restored = await restoreOriginalPasswordIfNeeded(base: base, userA: userA, originalPw: pwA, candidatePw: candidateCurrentPassword)
                if restored { passwordMayBeChanged = false }
                XCTAssertTrue(restored, "original password must be restored after test05")
            }
        } catch {
            if passwordMayBeChanged {
                _ = await restoreOriginalPasswordIfNeeded(base: base, userA: userA, originalPw: pwA, candidatePw: candidateCurrentPassword)
            }
            throw error
        }
    }

    private func restoreOriginalPasswordIfNeeded(base: String, userA: String, originalPw: String, candidatePw: String) async -> Bool {
        if candidatePw != originalPw {
            let (loginSt, tokOpt) = await loginRaw(base, loginId: userA, password: candidatePw)
            if loginSt == 200, let tok = tokOpt { _ = await putPassword(base, token: tok, current: candidatePw, new: originalPw) }
        }
        let (origSt, origTok) = await loginRaw(base, loginId: userA, password: originalPw)
        return origSt == 200 && origTok != nil
    }

    private func putPassword(_ base: String, token: String, current: String, new: String) async -> (Data, Int) {
        guard let body = try? JSONSerialization.data(withJSONObject: ["current_password": current, "new_password": new]) else { return (Data(), -1) }
        return (try? await rawGet("\(base)/api/v4/users/me/password", token: token, method: "PUT", body: body)) ?? (Data(), -1)
    }

    private func loginRaw(_ base: String, loginId: String, password: String) async -> (Int, String?) {
        guard let url = URL(string: "\(base)/api/v4/users/login"),
              let body = try? JSONSerialization.data(withJSONObject: ["login_id": loginId, "password": password]) else { return (-1, nil) }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"; req.httpBody = body
        req.setValue("application/json; charset=utf-8", forHTTPHeaderField: "Content-Type")
        req.setValue("RustChatLite/1.0 CFNetwork/1568 Darwin/24", forHTTPHeaderField: "User-Agent")
        guard let (_, resp) = try? await noRedir.data(for: req), let http = resp as? HTTPURLResponse else { return (-1, nil) }
        let tok = http.value(forHTTPHeaderField: "Token")
        return (http.statusCode, tok)
    }

    private func jwtPayload(_ token: String) -> [String: Any]? {
        let parts = token.split(separator: ".")
        guard parts.count == 3 else { return nil }
        var b64 = String(parts[1]).replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        while b64.count % 4 != 0 { b64.append("=") }
        guard let data = Data(base64Encoded: b64) else { return nil }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
    }
}

private extension String {
    var urlFormEscaped: String {
        var allowed = CharacterSet.alphanumerics; allowed.insert(charactersIn: "-._*")
        return addingPercentEncoding(withAllowedCharacters: allowed)?.replacingOccurrences(of: " ", with: "+") ?? ""
    }
}
