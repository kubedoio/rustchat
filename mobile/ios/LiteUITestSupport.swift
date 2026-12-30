#if DEBUG
import Foundation

enum LiteUITestFixture {
    static let origin = "https://chat.example.com"
    static let token = ["ui", "mock", "token"].joined(separator: "-")
    static let password = ["ui", "test", "login"].joined(separator: "-")
    static let userId = "q5ozsccp1jyotk5sg8izac69cc"
    static let peerId = "6ri3pmiusb8wfk44gpicmqb9oc"
    static let teamId = "yyyyyyyyyyyyyyyyyyyyyyyyyy"
    static let publicChannelId = "huoo8q3h13ntfy8shhtm5amtwo"
    static let dmChannelId = "rrrrrrrrrrrrrrrrrrrrrrrrrr"
    static let hostilePostId = mmId(201)
    static let welcomePostId = mmId(202)
    static let threadReplyId = mmId(203)

    static func mmId(_ n: Int) -> String {
        let s = String(format: "00000000-0000-0000-0000-%012d", n)
        return try! normalizeId(id: UUID(uuidString: s)!.uuidString)
    }

    static func jsonData(_ obj: Any) -> Data {
        (try? JSONSerialization.data(withJSONObject: obj)) ?? Data("{}".utf8)
    }

    static func reply(_ obj: Any, status: Int = 200) -> HTTPReply {
        HTTPReply(status: status, body: jsonData(obj), headers: [:])
    }

    static func userDict() -> [String: Any] {
        ["id": userId, "username": "alice_ui", "create_at": 1]
    }

    static func postDict(_ id: String, _ channelId: String, _ sender: String, _ ts: Int64, _ text: String, root: String = "") -> [String: Any] {
        ["id": id, "channel_id": channelId, "user_id": sender, "root_id": root, "message": text, "type": "",
         "create_at": ts, "update_at": ts, "delete_at": 0, "is_pinned": false, "file_ids": [String]()]
    }

    static func channelPage() -> [String: Any] {
        let p1 = postDict(hostilePostId, publicChannelId, peerId, 1_700_000_000_100, "<script>alert(1)</script>")
        let p2 = postDict(welcomePostId, publicChannelId, userId, 1_700_000_000_000, "Welcome to General")
        return ["order": [hostilePostId, welcomePostId], "posts": [hostilePostId: p1, welcomePostId: p2]]
    }
}

private final class LiteUITestIdleWsConnection: WsConnection {
    func receive() async throws -> String { try await Task.sleep(nanoseconds: 120_000_000_000); throw CancellationError() }
    func close() {}
}

private final class LiteUITestSessionTransport: SessionHTTPTransport {
    func get(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply {
        let path = URL(string: url)?.path ?? url
        if path == "/api/v4/users/me" { return LiteUITestFixture.reply(LiteUITestFixture.userDict()) }
        return LiteUITestFixture.reply(["ok": true])
    }
    func postJSON(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply {
        let path = URL(string: url)?.path ?? url
        if path == "/api/v4/users/login" {
            return HTTPReply(status: 200, body: LiteUITestFixture.jsonData(LiteUITestFixture.userDict()),
                             headers: ["token": LiteUITestFixture.token])
        }
        return LiteUITestFixture.reply(["ok": true])
    }
}

private final class LiteUITestMessagingTransport: MessagingHTTPTransport {
    private let lock = NSLock()
    private var counter = 300

    func get(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply {
        let path = URL(string: url)?.path ?? url
        if path.hasSuffix("/users/me/channels") {
            let publicCh: [String: Any] = ["id": LiteUITestFixture.publicChannelId, "team_id": LiteUITestFixture.teamId,
                "type": "O", "display_name": "General", "name": "general", "header": "", "purpose": "", "last_post_at": 1]
            let dmCh: [String: Any] = ["id": LiteUITestFixture.dmChannelId, "team_id": "",
                "type": "D", "display_name": "Bob", "name": "\(LiteUITestFixture.userId)__\(LiteUITestFixture.peerId)",
                "header": "", "purpose": "", "last_post_at": 2]
            return LiteUITestFixture.reply([publicCh, dmCh])
        }
        if path.hasSuffix("/unread") {
            return LiteUITestFixture.reply(["team_id": LiteUITestFixture.teamId, "msg_count": 5, "mention_count": 2])
        }
        if path.contains("/posts") { return LiteUITestFixture.reply(LiteUITestFixture.channelPage()) }
        return LiteUITestFixture.reply([String: Any]())
    }

    func post(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply {
        let path = URL(string: url)?.path ?? url
        if path.hasSuffix("/users/status/ids") {
            return LiteUITestFixture.reply([
                ["user_id": LiteUITestFixture.peerId, "status": "online", "manual": false, "last_activity_at": 1_700_000_000_000],
                ["user_id": LiteUITestFixture.userId, "status": "online", "manual": false, "last_activity_at": 1_700_000_000_000],
            ])
        }
        if path == "/api/v4/posts" { return makePostReply(body: body) }
        return LiteUITestFixture.reply([String: Any]())
    }

    func put(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply {
        return makePostReply(body: body)
    }

    func delete(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply {
        return LiteUITestFixture.reply([String: Any]())
    }

    private func makePostReply(body: Data) -> HTTPReply {
        let obj = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
        let text = obj?["message"] as? String ?? "sent"
        let chId = obj?["channel_id"] as? String ?? LiteUITestFixture.publicChannelId
        lock.lock(); counter += 1; let n = counter; lock.unlock()
        let post = LiteUITestFixture.postDict(LiteUITestFixture.mmId(n), chId, LiteUITestFixture.userId, 1_700_000_000_000 + Int64(n) * 1000, text)
        return LiteUITestFixture.reply(post)
    }
}

private final class LiteUITestAdvancedClient: AdvancedHTTPClient {
    private func httpResponse(_ request: URLRequest) -> HTTPURLResponse {
        HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: ["Content-Type": "application/json"])!
    }

    func data(for request: URLRequest, maxBytes: Int) async throws -> (Data, HTTPURLResponse) {
        let path = request.url?.path ?? ""
        let method = request.httpMethod ?? "GET"
        if path.hasSuffix("/api/v4/config/client") {
            return (Data("{\"Version\":\"9.5.0\",\"EnableFile\":\"true\",\"EnableMobileFileUpload\":\"true\",\"EnableMobileFileDownload\":\"true\",\"EnableUserStatuses\":\"true\",\"EnableEmojiPicker\":\"true\",\"MaxReactionsPerPost\":\"25\"}".utf8), httpResponse(request))
        }
        if method == "PUT", path.contains("/threads/") {
            let threadId = path.split(separator: "/").dropLast(2).last.map(String.init) ?? LiteUITestFixture.hostilePostId
            let dict: [String: Any] = [
                "id": threadId, "reply_count": 1, "last_reply_at": 1_700_000_000_100, "last_viewed_at": 1_700_000_000_000,
                "participants": [["id": LiteUITestFixture.userId, "username": "alice_ui"]],
                "post": LiteUITestFixture.postDict(threadId, LiteUITestFixture.publicChannelId, LiteUITestFixture.peerId, 1_700_000_000_100, "<script>alert(1)</script>"),
                "unread_replies": 0, "unread_mentions": 0, "is_following": true,
            ]
            return (LiteUITestFixture.jsonData(dict), httpResponse(request))
        }
        if path.hasSuffix("/thread") {
            let rootId = path.split(separator: "/").dropLast().last.map(String.init) ?? LiteUITestFixture.hostilePostId
            let reply = LiteUITestFixture.postDict(LiteUITestFixture.threadReplyId, LiteUITestFixture.publicChannelId, LiteUITestFixture.userId, 1_700_000_000_200, "Thread reply", root: rootId)
            let root = LiteUITestFixture.postDict(rootId, LiteUITestFixture.publicChannelId, LiteUITestFixture.peerId, 1_700_000_000_100, "<script>alert(1)</script>")
            let page: [String: Any] = ["order": [rootId, LiteUITestFixture.threadReplyId],
                                       "posts": [rootId: root, LiteUITestFixture.threadReplyId: reply], "next_cursor": NSNull()]
            return (LiteUITestFixture.jsonData(page), httpResponse(request))
        }
        if method == "POST", path == "/api/v4/posts" {
            let obj = (try? JSONSerialization.jsonObject(with: request.httpBody ?? Data())) as? [String: Any]
            let post = LiteUITestFixture.postDict(LiteUITestFixture.mmId(555), LiteUITestFixture.publicChannelId,
                LiteUITestFixture.userId, 1_700_000_000_500, obj?["message"] as? String ?? "reply")
            return (LiteUITestFixture.jsonData(post), httpResponse(request))
        }
        if path.contains("/posts") {
            return (LiteUITestFixture.jsonData(["order": [String](), "posts": [String: Any]()]), httpResponse(request))
        }
        return (LiteUITestFixture.jsonData(["ok": true]), httpResponse(request))
    }

    func upload(request: URLRequest, bodyFileURL: URL, maxBytes: Int, cancellation: AdvancedRequestCancellation?, progress: ((Double) -> Void)?) async throws -> (Data, HTTPURLResponse) {
        (LiteUITestFixture.jsonData(["file_infos": [], "client_ids": []]), httpResponse(request))
    }

    func download(request: URLRequest, toFile fileURL: URL, maxBytes: Int64, cancellation: AdvancedRequestCancellation?) async throws -> (Int64, HTTPURLResponse) {
        try? Data().write(to: fileURL)
        return (0, httpResponse(request))
    }

    func cancelAllTasks() {}
}

extension LiteAppModel {
    static func makeUITestModel() -> LiteAppModel {
        let id = UUID().uuidString.lowercased()
        let store = SessionKeychainStore(service: "io.rustchat.lite.uitest.\(id)", metaService: "io.rustchat.lite.uitest.meta.\(id)")
        return LiteAppModel(store: store, sessionTransport: LiteUITestSessionTransport(), allowInsecureLocal: false,
                            messagingTransport: LiteUITestMessagingTransport(), wsOpenSocket: { _ in LiteUITestIdleWsConnection() },
                            advancedClient: LiteUITestAdvancedClient())
    }

    func bootstrapUITestScreen() async {
        let requested = ProcessInfo.processInfo.environment["LITE_UI_TEST_SCREEN"] ?? "channels"
        guard requested != "login" else { serverInput = LiteUITestFixture.origin; return }
        await loginPassword(server: LiteUITestFixture.origin, loginId: "alice_ui", password: LiteUITestFixture.password)
        guard let ch = channels.first(where: { $0.id == LiteUITestFixture.publicChannelId }) ?? channels.first else { return }
        channelMentionCounts[ch.id] = 2; channelUnreadCounts[ch.id] = 5
        applyPresenceStatus(userId: LiteUITestFixture.peerId, status: "online")
        if requested == "messages" { await openChannel(ch) }
    }
}
#endif
