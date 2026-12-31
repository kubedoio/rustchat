import Foundation
import SwiftUI
import UIKit
import XCTest
@testable import RustChatLite

private func advMm(_ n: Int) -> String {
    let uuid = String(format: "00000000-0000-4000-8000-%012x", n)
    return try! normalizeId(id: uuid)
}
private let advUserA = "q5ozsccp1jyotk5sg8izac69cc"
private let advUserB = "6ri3pmiusb8wfk44gpicmqb9oc"
private let advChannel = "huoo8q3h13ntfy8shhtm5amtwo"
private let advTeam = "b1698bmuqtr9jbi58mo5u1y4ao"
private let advOrigin = "https://chat.example.com"
private let advToken = "adv-test-token"

private func advJSONData(_ obj: Any) -> Data { try! JSONSerialization.data(withJSONObject: obj, options: [.sortedKeys]) }
private func advHTTP(url: URL, status: Int, headers: [String: String] = [:]) -> HTTPURLResponse {
    HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: headers)!
}

private struct AdvScript {
    let status: Int
    let headers: [String: String]
    let body: Data
    let responseURL: String?
}

private final class AdvRecordedCall {
    let kind: String
    let method: String
    let url: String
    let path: String
    let body: Data?
    let maxBytes: Int
    let headers: [String: String]
    let uploadBody: Data?
    let uploadFilePath: String?
    init(kind: String, request: URLRequest, maxBytes: Int, uploadBody: Data? = nil, uploadFilePath: String? = nil) {
        self.kind = kind
        self.method = request.httpMethod ?? "GET"
        self.url = request.url?.absoluteString ?? ""
        self.path = request.url?.path ?? ""
        self.body = request.httpBody
        self.maxBytes = maxBytes
        self.headers = request.allHTTPHeaderFields ?? [:]
        self.uploadBody = uploadBody
        self.uploadFilePath = uploadFilePath
    }
}

private final class AdvGate: @unchecked Sendable {
    private let lock = NSLock()
    private var openValue = false
    var isOpen: Bool { lock.lock(); defer { lock.unlock() }; return openValue }
    func open() { lock.lock(); openValue = true; lock.unlock() }
    func waitUpTo(seconds: Double) async {
        let deadline = Date().addingTimeInterval(seconds)
        while !isOpen && Date() < deadline { try? await Task.sleep(nanoseconds: 10_000_000) }
    }
}

private final class AdvFakeHTTPClient: AdvancedHTTPClient, @unchecked Sendable {
    typealias DataHandler = (URLRequest, Int, Int) async throws -> (Data, HTTPURLResponse)
    typealias UploadHandler = (URLRequest, URL, Int, AdvancedRequestCancellation?) async throws -> (Data, HTTPURLResponse)
    typealias DownloadHandler = (URLRequest, URL, Int64) async throws -> (Int64, HTTPURLResponse)

    private let lock = NSLock()
    private var callsStorage: [AdvRecordedCall] = []
    private var scripts: [AdvScript] = []
    var customData: DataHandler?
    var customUpload: UploadHandler?
    var customDownload: DownloadHandler?
    private(set) var lastCancellation: AdvancedRequestCancellation?
    private(set) var cancelAllCount = 0

    var calls: [AdvRecordedCall] { lock.lock(); defer { lock.unlock() }; return callsStorage }

    func enqueue(status: Int = 200, headers: [String: String] = [:], body: Data, responseURL: String? = nil) {
        lock.lock(); scripts.append(AdvScript(status: status, headers: headers, body: body, responseURL: responseURL)); lock.unlock()
    }
    func enqueueJSON(status: Int = 200, headers: [String: String] = [:], _ json: String, responseURL: String? = nil) {
        enqueue(status: status, headers: headers, body: Data(json.utf8), responseURL: responseURL)
    }
    private func nextScript() -> AdvScript? {
        lock.lock(); defer { lock.unlock() }
        return scripts.isEmpty ? nil : scripts.removeFirst()
    }
    @discardableResult
    private func record(_ call: AdvRecordedCall) -> Int {
        lock.lock(); callsStorage.append(call); let index = callsStorage.count - 1; lock.unlock()
        return index
    }
    private func scriptResponse(_ script: AdvScript, for request: URLRequest) -> (Data, HTTPURLResponse) {
        let url = URL(string: script.responseURL ?? request.url!.absoluteString)!
        return (script.body, advHTTP(url: url, status: script.status, headers: script.headers))
    }

    func data(for request: URLRequest, maxBytes: Int) async throws -> (Data, HTTPURLResponse) {
        let index = record(AdvRecordedCall(kind: "data", request: request, maxBytes: maxBytes))
        if let custom = customData { return try await custom(request, maxBytes, index) }
        guard let script = nextScript() else { throw AdvancedSessionError(kind: .http, status: 599) }
        return scriptResponse(script, for: request)
    }

    func upload(request: URLRequest, bodyFileURL: URL, maxBytes: Int, cancellation: AdvancedRequestCancellation?,
                progress: ((Double) -> Void)?) async throws -> (Data, HTTPURLResponse) {
        lock.lock(); lastCancellation = cancellation; lock.unlock()
        let uploadData = try? Data(contentsOf: bodyFileURL)
        record(AdvRecordedCall(kind: "upload", request: request, maxBytes: maxBytes, uploadBody: uploadData, uploadFilePath: bodyFileURL.path))
        if let custom = customUpload { return try await custom(request, bodyFileURL, maxBytes, cancellation) }
        guard let script = nextScript() else { throw AdvancedSessionError(kind: .http, status: 599) }
        progress?(1.0)
        return scriptResponse(script, for: request)
    }

    func download(request: URLRequest, toFile fileURL: URL, maxBytes: Int64, cancellation: AdvancedRequestCancellation?) async throws -> (Int64, HTTPURLResponse) {
        record(AdvRecordedCall(kind: "download", request: request, maxBytes: Int(maxBytes)))
        if let custom = customDownload { return try await custom(request, fileURL, maxBytes) }
        guard let script = nextScript() else { throw AdvancedSessionError(kind: .http, status: 599) }
        try script.body.write(to: fileURL)
        return (Int64(script.body.count), advHTTP(url: URL(string: script.responseURL ?? request.url!.absoluteString)!, status: script.status, headers: script.headers))
    }

    func cancelAllTasks() { lock.lock(); cancelAllCount += 1; lock.unlock() }
}

private final class AdvURLProtocolState: @unchecked Sendable {
    static let shared = AdvURLProtocolState()
    let lock = NSLock()
    var requests: [URLRequest] = []
    var chunks: [Data] = []
    var status = 200

    func reset(chunks: [Data], status: Int = 200) {
        lock.lock(); self.requests = []; self.chunks = chunks; self.status = status; lock.unlock()
    }
}

private final class AdvStubURLProtocol: URLProtocol {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let state = AdvURLProtocolState.shared
        state.lock.lock()
        state.requests.append(request)
        let status = state.status
        let chunks = state.chunks
        state.lock.unlock()
        let response = advHTTP(url: request.url!, status: status, headers: ["Content-Type": "application/octet-stream"])
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        for chunk in chunks { client?.urlProtocol(self, didLoad: chunk) }
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

private func advPostDict(_ id: String, channel: String = advChannel, user: String = advUserA, root: String = "",
                         message: String, createAt: Int64 = 1_700_000_000_000, pinned: Bool = false, fileIds: [String] = []) -> [String: Any] {
    ["id": id, "channel_id": channel, "user_id": user, "root_id": root, "message": message, "type": "",
     "create_at": createAt, "update_at": createAt, "delete_at": 0, "is_pinned": pinned, "file_ids": fileIds]
}

private func advPostListJSON(_ posts: [[String: Any]]) -> String {
    var map: [String: Any] = [:]
    var order: [String] = []
    for p in posts { if let id = p["id"] as? String { map[id] = p; order.append(id) } }
    let obj: [String: Any] = ["order": order, "posts": map]
    return String(data: advJSONData(obj), encoding: .utf8)!
}

private func advThreadPageJSON(rootId: String, channel: String = advChannel, rootMessage: String = "root",
                              replies: [(id: String, message: String)], nextCursor: String?) -> String {
    let rootPost = advPostDict(rootId, channel: channel, message: rootMessage, createAt: 1_700_000_000_000)
    var map: [String: Any] = [rootId: rootPost]
    var order: [String] = [rootId]
    for (index, r) in replies.enumerated() {
        map[r.id] = advPostDict(r.id, channel: channel, root: rootId, message: r.message, createAt: 1_700_000_000_100 + Int64(index))
        order.append(r.id)
    }
    var obj: [String: Any] = ["order": order, "posts": map]
    if let nextCursor = nextCursor { obj["next_cursor"] = nextCursor } else { obj["next_cursor"] = NSNull() }
    return String(data: advJSONData(obj), encoding: .utf8)!
}

private func advThreadDict(rootId: String, channel: String = advChannel, following: Bool, replyCount: Int64 = 2) -> [String: Any] {
    ["id": rootId, "reply_count": replyCount, "last_reply_at": 1_700_000_000_100, "last_viewed_at": 1_700_000_000_000,
     "participants": [["id": advUserA, "username": "alice"]],
     "post": ["id": rootId, "channel_id": channel, "user_id": advUserA, "message": "root", "create_at": 1_700_000_000_000],
     "unread_replies": 1, "unread_mentions": 0, "is_following": following]
}

private func advThreadJSON(_ dict: [String: Any]) -> String { String(data: advJSONData(dict), encoding: .utf8)! }

private func advThreadListJSON(_ threads: [[String: Any]]) -> String {
    let obj: [String: Any] = ["threads": threads, "total": threads.count, "total_unread_threads": 0, "total_unread_mentions": 0]
    return String(data: advJSONData(obj), encoding: .utf8)!
}

private func advReactionJSON(post: String, user: String, emoji: String) -> String {
    String(data: advJSONData(["user_id": user, "post_id": post, "emoji_name": emoji, "create_at": 1_700_000_000_000,
                              "update_at": 0, "delete_at": 0, "channel_id": advChannel]), encoding: .utf8)!
}

private func advFileInfoDict(id: String, user: String = advUserA, channel: String = advChannel, name: String = "photo.png",
                             ext: String = "png", mime: String = "image/png", size: Int64 = 1024) -> [String: Any] {
    ["id": id, "user_id": user, "post_id": "", "channel_id": channel, "name": name, "extension": ext,
     "size": size, "mime_type": mime, "width": 4, "height": 4, "has_preview_image": true,
     "create_at": 1_700_000_000_000, "update_at": 1_700_000_000_000, "delete_at": 0]
}

private func advUploadJSON(infos: [[String: Any]]) -> String {
    String(data: advJSONData(["file_infos": infos, "client_ids": []]), encoding: .utf8)!
}

private func advUserStatusJSON(user: String = advUserA, status: String = "away") -> String {
    String(data: advJSONData(["user_id": user, "status": status, "manual": true, "last_activity_at": 1_700_000_000_000]), encoding: .utf8)!
}

private func advMakeTempDir() throws -> URL {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("adv-tests-\(UUID().uuidString.lowercased())", isDirectory: true)
    try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true, attributes: nil)
    return url
}

final class AdvancedMessagingTests: XCTestCase {
    private var tempURLs: [URL] = []

    override func tearDown() {
        for url in tempURLs { try? FileManager.default.removeItem(at: url) }
        tempURLs = []
        super.tearDown()
    }

    private func makeSession(client: AdvancedHTTPClient, userId: String = advUserA, cacheLimit: Int64 = AdvancedMessagingSession.defaultCacheLimitBytes) throws -> AdvancedMessagingSession {
        let session = try AdvancedMessagingSession(baseUrl: advOrigin, tokenProvider: { advToken }, client: client,
                                                   accountKey: "\(advOrigin)|\(userId)|\(UUID().uuidString.lowercased())",
                                                   allowInsecureLocal: false, cacheLimitBytes: cacheLimit)
        tempURLs.append(session.accountCacheDirectory)
        tempURLs.append(session.multipartDirectory)
        return session
    }

    @MainActor
    private func makeModel(client: AdvFakeHTTPClient, userId: String = advUserA, cacheLimit: Int64 = AdvancedMessagingSession.defaultCacheLimitBytes) throws -> AdvancedMessagingModel {
        let session = try makeSession(client: client, userId: userId, cacheLimit: cacheLimit)
        return AdvancedMessagingModel(session: session, origin: advOrigin, userId: userId, accountKey: session.origin + "|" + userId)
    }

    private func localTempFile(name: String, data: Data) throws -> URL {
        let dir = try advMakeTempDir()
        tempURLs.append(dir)
        let url = dir.appendingPathComponent(name)
        try data.write(to: url)
        return url
    }

    private func dirFileCount(_ url: URL) -> Int {
        ((try? FileManager.default.contentsOfDirectory(at: url, includingPropertiesForKeys: nil, options: [])) ?? []).count
    }

    private func assertForbidden(_ work: () async throws -> Void, file: StaticString = #filePath, line: UInt = #line) async {
        do { try await work(); XCTFail("Expected forbidden error", file: file, line: line) }
        catch let error as AdvancedSessionError {
            XCTAssertEqual(error.kind, .forbidden, file: file, line: line)
            XCTAssertFalse(error.description.contains("secret"), file: file, line: line)
        } catch { XCTFail("Unexpected error \(error)", file: file, line: line) }
    }

    @MainActor
    func testThreadCursorPagingReplyRetryAndFollowVerbs() async throws {
        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)
        model.setTeamId(advTeam)
        let root = advMm(101), r1 = advMm(102), r2 = advMm(103), r3 = advMm(104)

        client.enqueueJSON(status: 200, advThreadPageJSON(rootId: root, replies: [(r1, "one"), (r2, "two")], nextCursor: r2))
        await model.openThread(rootId: root, channelId: advChannel, teamId: advTeam, limit: 2)
        XCTAssertEqual(model.threadPosts.count, 3)
        XCTAssertEqual(model.threadNextCursor, r2)

        client.enqueueJSON(status: 200, advThreadPageJSON(rootId: root, replies: [(r3, "three")], nextCursor: nil))
        await model.loadMoreThreadReplies(limit: 2)
        XCTAssertEqual(model.threadPosts.map { $0.id }, [root, r1, r2, r3])
        XCTAssertEqual(Set(model.threadPosts.map { $0.id }).count, 4)
        XCTAssertFalse(model.hasMoreThreadReplies)

        let dataCalls = client.calls.filter { $0.kind == "data" }
        XCTAssertEqual(dataCalls.count, 2)
        XCTAssertFalse(dataCalls[0].url.contains("cursor="))
        XCTAssertTrue(dataCalls[1].url.contains("cursor=\(r2)"))
        XCTAssertTrue(dataCalls[1].url.contains("limit=2"))

        client.enqueueJSON(status: 200, advThreadJSON(advThreadDict(rootId: root, following: true, replyCount: 3)))
        await model.setThreadFollowing(true)
        XCTAssertTrue(model.threadIsFollowing)
        client.enqueueJSON(status: 200, advThreadJSON(advThreadDict(rootId: root, following: false, replyCount: 3)))
        await model.setThreadFollowing(false)
        XCTAssertFalse(model.threadIsFollowing)
        client.enqueueJSON(status: 200, advThreadJSON(advThreadDict(rootId: root, following: false, replyCount: 3)))
        await model.markOpenThreadRead()

        let followCalls = client.calls.filter { $0.path.contains("/following") }
        XCTAssertEqual(followCalls.map { $0.method }, ["PUT", "DELETE"])
        XCTAssertEqual(followCalls[0].body?.count ?? -1, 0)
        XCTAssertTrue(followCalls[0].url.contains("/api/v4/users/\(advUserA)/teams/\(advTeam)/threads/\(root)/following"))
        let readCall = client.calls.first { $0.path.contains("/read/") }
        XCTAssertEqual(readCall?.method, "PUT")

        client.enqueueJSON(status: 500, "{\"error\":\"SUPERSECRET_SERVER_DETAIL\"}")
        let firstSend = await model.sendReply(message: "reply body")
        XCTAssertFalse(firstSend)
        XCTAssertTrue(model.replySendFailed)
        XCTAssertFalse((model.replyErrorMessage ?? "").contains("SUPERSECRET"))
        let failedKey = try XCTUnwrap(model.pendingReplyClientMsgId)

        client.enqueueJSON(status: 200, String(data: advJSONData(advPostDict(advMm(105), root: root, message: "reply body")), encoding: .utf8)!)
        let retrySend = await model.sendReply(message: "reply body")
        XCTAssertTrue(retrySend)
        XCTAssertNil(model.pendingReplyClientMsgId)
        XCTAssertFalse(model.replySendFailed)
        XCTAssertNil(model.replyErrorMessage)

        let postCalls = client.calls.filter { $0.method == "POST" && $0.path == "/api/v4/posts" }
        XCTAssertEqual(postCalls.count, 2)
        for call in postCalls {
            let obj = try JSONSerialization.jsonObject(with: call.body!) as! [String: Any]
            XCTAssertEqual(obj["root_id"] as? String, root)
            XCTAssertEqual(obj["client_msg_id"] as? String, failedKey)
            XCTAssertEqual(obj["channel_id"] as? String, advChannel)
        }
        model.resetForAccountChange()
        XCTAssertEqual(model.threadPosts.count, 0)
        XCTAssertNil(model.openThreadRootId)
    }

    @MainActor
    func testFollowedThreadsListAndPaging() async throws {
        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)
        model.setTeamId(advTeam)
        let root = advMm(201)
        client.enqueueJSON(status: 200, advThreadListJSON([advThreadDict(rootId: root, following: true)]))
        await model.loadFollowedThreads(teamId: advTeam)
        XCTAssertEqual(model.followedThreads.count, 1)
        XCTAssertEqual(model.threadsTotal, 1)
        let call = try XCTUnwrap(client.calls.first)
        XCTAssertEqual(call.method, "GET")
        XCTAssertTrue(call.url.contains("/api/v4/users/me/teams/\(advTeam)/threads"))
        XCTAssertTrue(call.url.contains("per_page=25"))
    }

    @MainActor
    func testSearchPagingDedupeUnsupportedAnd403WithoutClearingMessages() async throws {
        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)
        model.setTeamId(advTeam)
        let p1 = advMm(301), p2 = advMm(302), p3 = advMm(303)

        client.enqueueJSON(status: 200, advPostListJSON([advPostDict(p1, message: "hit one"), advPostDict(p2, message: "hit two")]))
        await model.search(terms: "hit", teamId: advTeam, perPage: 2)
        XCTAssertEqual(model.searchResults.map { $0.id }, [p1, p2])
        XCTAssertTrue(model.searchHasMore)

        client.enqueueJSON(status: 200, advPostListJSON([advPostDict(p2, message: "hit two"), advPostDict(p3, message: "hit three")]))
        await model.loadMoreSearch()
        XCTAssertEqual(model.searchResults.map { $0.id }, [p1, p2, p3])
        XCTAssertEqual(model.searchPage, 1)
        let searches = client.calls.filter { $0.path.hasSuffix("/posts/search") }
        XCTAssertEqual(searches.count, 2)
        let body0 = try JSONSerialization.jsonObject(with: searches[0].body!) as! [String: Any]
        let body1 = try JSONSerialization.jsonObject(with: searches[1].body!) as! [String: Any]
        XCTAssertEqual((body0["page"] as? NSNumber)?.intValue, 0)
        XCTAssertEqual((body1["page"] as? NSNumber)?.intValue, 1)
        XCTAssertEqual((body1["per_page"] as? NSNumber)?.intValue, 2)

        client.enqueueJSON(status: 403, headers: ["x-mm-compat": "something"], "{\"error\":\"forbidden SECRET\"}")
        await model.search(terms: "hit again", teamId: advTeam, perPage: 2)
        XCTAssertNotNil(model.permissionMessage)
        XCTAssertFalse(model.permissionMessage!.contains("SECRET"))
        XCTAssertFalse(model.searchUnavailable)
        XCTAssertEqual(model.searchResults.count, 3)

        client.enqueueJSON(status: 501, headers: ["x-mm-compat": "unsupported"], "{\"error\":\"unsupported SECRET\"}")
        await model.search(terms: "unsupported query", teamId: advTeam, perPage: 2)
        XCTAssertTrue(model.searchUnavailable)
        XCTAssertEqual(model.searchMessage, "Search unavailable on this server")
        let beforeCalls = client.calls.count
        await model.search(terms: "another", teamId: advTeam, perPage: 2)
        await model.loadMoreSearch()
        XCTAssertEqual(client.calls.count, beforeCalls)
        XCTAssertTrue(isUnsupportedApiError(status: 200, compatHeader: "unsupported"))
        XCTAssertFalse(isUnsupportedApiError(status: 200, compatHeader: nil))

        let compatClient = AdvFakeHTTPClient()
        let compatModel = try makeModel(client: compatClient)
        compatModel.setTeamId(advTeam)
        compatClient.enqueueJSON(status: 400, headers: ["x-mm-compat": "Unsupported"], "{\"error\":\"route fallback\"}")
        await compatModel.search(terms: "fallback", teamId: advTeam, perPage: 10)
        XCTAssertTrue(compatModel.searchUnavailable)
        XCTAssertEqual(compatClient.calls.count, 1)
    }

    @MainActor
    func testStaleSearchSequenceDropped() async throws {
        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)
        model.setTeamId(advTeam)
        let oldPost = advMm(311), newPost = advMm(312)
        let gate = AdvGate()
        let started = AdvGate()

        client.customData = { _, _, _ in
            if !started.isOpen {
                started.open()
                await gate.waitUpTo(seconds: 5)
                return (Data(advPostListJSON([advPostDict(oldPost, message: "old")]).utf8), advHTTP(url: URL(string: advOrigin + "/api/v4/teams")!, status: 200))
            }
            return (Data(advPostListJSON([advPostDict(newPost, message: "new")]).utf8), advHTTP(url: URL(string: advOrigin + "/api/v4/teams")!, status: 200))
        }
        let oldTask = Task { await model.search(terms: "old", teamId: advTeam, perPage: 10) }
        await started.waitUpTo(seconds: 2)
        XCTAssertTrue(started.isOpen)
        await model.search(terms: "new", teamId: advTeam, perPage: 10)
        XCTAssertEqual(model.searchResults.map { $0.id }, [newPost])
        gate.open()
        await oldTask.value
        XCTAssertEqual(model.searchResults.map { $0.id }, [newPost])
        XCTAssertFalse(model.searching)
    }

    @MainActor
    func testReactionsCanonicalUserEmojiValidationAndGroups() async throws {
        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)
        let post = advMm(401)

        client.enqueueJSON(status: 201, advReactionJSON(post: post, user: advUserA, emoji: "thumbsup"))
        await model.toggleReaction(postId: post, emojiName: "thumbsup")
        let addCall = try XCTUnwrap(client.calls.first)
        XCTAssertEqual(addCall.method, "POST")
        XCTAssertTrue(addCall.url.hasSuffix("/api/v4/reactions"))
        let body = try JSONSerialization.jsonObject(with: addCall.body!) as! [String: Any]
        let sentUser = try XCTUnwrap(body["user_id"] as? String)
        XCTAssertEqual(sentUser, advUserA)
        XCTAssertNotEqual(sentUser, "me")
        XCTAssertEqual(model.reactionGroups(for: post), [AdvancedReactionGroup(emojiName: "thumbsup", count: 1, reactedByMe: true)])

        client.enqueueJSON(status: 200, "{\"status\":\"OK\"}")
        await model.toggleReaction(postId: post, emojiName: "thumbsup")
        let removeCall = try XCTUnwrap(client.calls.last)
        XCTAssertEqual(removeCall.method, "DELETE")
        XCTAssertTrue(removeCall.path.hasSuffix("/api/v4/users/me/posts/\(post)/reactions/thumbsup"))
        XCTAssertTrue(model.reactionGroups(for: post).isEmpty)

        let countBefore = client.calls.count
        for bad in ["bad name", "heart/1", "é", "a\nb", String(repeating: "a", count: 65)] {
            do {
                try await model.session.removeReaction(postId: post, emojiName: bad)
                XCTFail("Invalid emoji accepted: \(bad)")
            } catch { }
        }
        XCTAssertEqual(client.calls.count, countBefore)
        XCTAssertEqual(AdvancedMessagingSession.curatedEmojiNames.count, 6)

        let multi = "[" + [advReactionJSON(post: post, user: advUserA, emoji: "heart"), advReactionJSON(post: post, user: advUserB, emoji: "heart")].joined(separator: ",") + "]"
        client.enqueueJSON(status: 200, multi)
        await model.loadReactions(postId: post)
        XCTAssertEqual(model.reactionGroups(for: post).first?.count, 2)
        XCTAssertEqual(model.reactionGroups(for: post).first?.reactedByMe, true)
    }

    @MainActor
    func testPinUnpinAndPinnedList() async throws {
        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)
        let post = advMm(501)

        client.enqueueJSON(status: 200, "{\"status\":\"OK\"}")
        await model.setPinned(postId: post, pinned: true, channelId: advChannel)
        XCTAssertTrue(model.isPostPinned(post))
        XCTAssertTrue(client.calls[0].path.hasSuffix("/api/v4/posts/\(post)/pin"))
        XCTAssertEqual(client.calls[0].method, "POST")

        client.enqueueJSON(status: 200, advPostListJSON([advPostDict(post, message: "pinned message", pinned: true)]))
        await model.loadPinned(channelId: advChannel)
        XCTAssertEqual(model.pinnedPosts.count, 1)
        XCTAssertTrue(client.calls.last!.url.contains("/api/v4/channels/\(advChannel)/pinned?"))

        client.enqueueJSON(status: 200, "{\"status\":\"OK\"}")
        await model.setPinned(postId: post, pinned: false, channelId: advChannel)
        XCTAssertFalse(model.isPostPinned(post))
        XCTAssertTrue(model.pinnedPosts.isEmpty)
        XCTAssertTrue(client.calls.last!.path.hasSuffix("/unpin"))

        client.enqueueJSON(status: 200, "{\"status\":\"NO\"}")
        do {
            try await model.session.setPin(postId: post, pinned: true)
            XCTFail("parseStatusOk should reject non-OK")
        } catch { XCTAssertTrue(error is FfiError) }
    }

    @MainActor
    func testStatusPushAndProfileNotifyPropsMerge() async throws {
        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)

        client.enqueueJSON(status: 200, advUserStatusJSON(status: "away"))
        await model.setStatus("away")
        XCTAssertEqual(model.currentStatus, "away")
        let statusCall = client.calls.last!
        XCTAssertEqual(statusCall.method, "PUT")
        XCTAssertTrue(statusCall.url.hasSuffix("/api/v4/users/me/status"))
        let statusBody = try JSONSerialization.jsonObject(with: statusCall.body!) as! [String: Any]
        XCTAssertEqual(statusBody["status"] as? String, "away")
        XCTAssertEqual(statusBody["user_id"] as? String, advUserA)

        client.enqueueJSON(status: 200, "{\"status\":\"OK\"}")
        await model.setPushPreference("mention")
        let pushCall = client.calls.last!
        XCTAssertTrue(pushCall.url.hasSuffix("/api/v4/users/me/preferences"))
        let pushArray = try JSONSerialization.jsonObject(with: pushCall.body!) as! [[String: Any]]
        XCTAssertEqual(pushArray.count, 1)
        XCTAssertEqual(pushArray[0]["user_id"] as? String, advUserA)
        XCTAssertEqual(pushArray[0]["category"] as? String, "notifications")
        XCTAssertEqual(pushArray[0]["name"] as? String, "push")
        XCTAssertEqual(pushArray[0]["value"] as? String, "mention")

        let existingProps = ["push": "all", "desktop": "mention", "email": "false", "mark_unread": "all", "custom": "keep"]
        let updatedProps = ["push": "none", "desktop": "mention", "email": "true", "mark_unread": "all", "custom": "keep"]
        client.enqueueJSON(status: 200, String(data: advJSONData(["id": advUserA, "username": "alice", "notify_props": existingProps]), encoding: .utf8)!)
        client.enqueueJSON(status: 200, String(data: advJSONData(["id": advUserA, "username": "alice", "notify_props": updatedProps]), encoding: .utf8)!)
        await model.updateProfileNotifyProps(push: "none", email: true, desktop: nil)
        XCTAssertEqual(model.permissionMessage, nil)

        let patchCall = try XCTUnwrap(client.calls.last)
        XCTAssertEqual(patchCall.method, "PUT")
        XCTAssertTrue(patchCall.url.hasSuffix("/api/v4/users/me/patch"))
        let patchBody = try JSONSerialization.jsonObject(with: patchCall.body!) as! [String: Any]
        let sentProps = try XCTUnwrap(patchBody["notify_props"] as? [String: String])
        XCTAssertEqual(sentProps["push"], "none")
        XCTAssertEqual(sentProps["email"], "true")
        XCTAssertEqual(sentProps["desktop"], "mention")
        XCTAssertEqual(sentProps["mark_unread"], "all")
        XCTAssertEqual(sentProps["custom"], "keep")

        for call in client.calls {
            XCTAssertFalse(call.url.contains("/users/notifications"))
            XCTAssertFalse(call.url.contains("/notifications/ack"))
        }
    }

    @MainActor
    func testCapabilitiesFlagsAndDirectSearchFallback() async throws {
        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)
        model.setTeamId(advTeam)
        client.enqueueJSON(status: 200, "{\"Version\":\"9.5.0\",\"EnableFile\":\"true\",\"EnableMobileFileUpload\":\"true\",\"EnableMobileFileDownload\":\"true\",\"EnableUserStatuses\":\"true\",\"EnableEmojiPicker\":\"true\",\"MaxReactionsPerPost\":\"25\"}")
        await model.loadCapabilities(force: true)
        XCTAssertTrue(model.fileUploadEnabled)
        XCTAssertTrue(model.fileDownloadEnabled)
        XCTAssertTrue(model.userStatusesEnabled)
        XCTAssertTrue(model.reactionsEnabled)
        XCTAssertEqual(model.capabilities?.maxReactionsPerPost, 25)
        XCTAssertEqual(model.capabilities?.postSearchNegotiated, false)

        client.enqueueJSON(status: 200, "{\"Version\":\"9.5.0\",\"EnableFile\":\"false\",\"EnableMobileFileUpload\":\"true\",\"EnableMobileFileDownload\":\"true\",\"EnableUserStatuses\":\"false\",\"EnableEmojiPicker\":\"false\"}")
        await model.loadCapabilities(force: true)
        XCTAssertFalse(model.fileUploadEnabled)
        XCTAssertFalse(model.fileDownloadEnabled)
        XCTAssertFalse(model.userStatusesEnabled)
        XCTAssertFalse(model.reactionsEnabled)
        XCTAssertFalse(model.searchUnavailable)
    }

    @MainActor
    func testFileValidationRejectsWithZeroNetworkRequests() async throws {
        let client = AdvFakeHTTPClient()
        let session = try makeSession(client: client)
        let svg = try localTempFile(name: "evil.svg", data: Data("<svg/>".utf8))
        let exe = try localTempFile(name: "run.exe", data: Data("MZ".utf8))
        let empty = try localTempFile(name: "empty.png", data: Data())
        let control = try localTempFile(name: "bad\nname.png", data: Data("abc".utf8))

        let bigPNG = try localTempFile(name: "huge.png", data: Data("x".utf8))
        let fh1 = try FileHandle(forWritingTo: bigPNG); try fh1.truncate(atOffset: 11 * 1024 * 1024); try fh1.close()
        let bigPDF = try localTempFile(name: "huge.pdf", data: Data("x".utf8))
        let fh2 = try FileHandle(forWritingTo: bigPDF); try fh2.truncate(atOffset: 26 * 1024 * 1024); try fh2.close()
        let bigZip = try localTempFile(name: "huge.zip", data: Data("x".utf8))
        let fh3 = try FileHandle(forWritingTo: bigZip); try fh3.truncate(atOffset: 49 * 1024 * 1024); try fh3.close()

        for url in [svg, exe, empty, control, bigPNG, bigPDF, bigZip] {
            do {
                _ = try await session.uploadAttachment(fileURL: url, channelId: advChannel)
                XCTFail("Expected validation rejection for \(url.lastPathComponent)")
            } catch { XCTAssertTrue(error is FfiError || (error as? AdvancedSessionError)?.kind == .inputTooLarge) }
        }
        XCTAssertEqual(client.calls.count, 0)
        XCTAssertEqual(dirFileCount(session.multipartDirectory), 0)
    }

    @MainActor
    func testMultipartBodyExactBytesAndTempCleanupOnSuccessAndFailure() async throws {
        let client = AdvFakeHTTPClient()
        let session = try makeSession(client: client)
        let fileId = advMm(601)
        let payload = Data((0..<70_000).map { UInt8($0 % 251) })
        let source = try localTempFile(name: "photo.png", data: payload)
        let info = advFileInfoDict(id: fileId, name: "photo.png", size: Int64(payload.count))

        client.enqueueJSON(status: 201, advUploadJSON(infos: [info]))
        let uploaded = try await session.uploadAttachment(fileURL: source, channelId: advChannel)
        XCTAssertEqual(uploaded.fileInfos.map { $0.id }, [fileId])

        let call = try XCTUnwrap(client.calls.last)
        XCTAssertEqual(call.method, "POST")
        XCTAssertTrue(call.url.contains("/api/v4/files?channel_id=\(advChannel)"))
        let contentType = call.headers.first(where: { $0.key.lowercased() == "content-type" })?.value ?? ""
        XCTAssertTrue(contentType.hasPrefix("multipart/form-data; boundary="))
        let boundary = String(contentType.split(separator: "=").last ?? "")
        XCTAssertFalse(boundary.isEmpty)
        let body = try XCTUnwrap(call.uploadBody)
        XCTAssertTrue(String(decoding: body.prefix(1024), as: UTF8.self).contains("filename=\"photo.png\""))
        XCTAssertTrue(String(decoding: body.prefix(1024), as: UTF8.self).contains("Content-Type: image/png"))
        XCTAssertNotNil(body.range(of: payload))
        XCTAssertTrue(String(decoding: body.suffix(512), as: UTF8.self).contains("--\(boundary)--"))
        XCTAssertLessThanOrEqual(Int64(body.count), Int64(payload.count) + 65_536)
        XCTAssertEqual(dirFileCount(session.multipartDirectory), 0)
        if let path = call.uploadFilePath { XCTAssertFalse(FileManager.default.fileExists(atPath: path)) }

        client.enqueueJSON(status: 500, "{\"error\":\"upload failed\"}")
        do {
            _ = try await session.uploadAttachment(fileURL: source, channelId: advChannel)
            XCTFail("500 should throw")
        } catch { XCTAssertEqual((error as? AdvancedSessionError)?.kind, .http) }
        XCTAssertEqual(dirFileCount(session.multipartDirectory), 0)

        let safe = AdvancedMessagingSession.headerSafeFilename("a\"b\\c\n.svg.png", ext: "png")
        XCTAssertFalse(safe.contains("\"")); XCTAssertFalse(safe.contains("\\")); XCTAssertFalse(safe.contains("\n"))
    }

    @MainActor
    func testUploadCancellationCancelsTokenAndDeletesMultipartFile() async throws {
        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)
        let payload = Data((0..<128_000).map { UInt8($0 % 199) })
        let source = try localTempFile(name: "large.png", data: payload)
        let entered = AdvGate()
        let sawTokenCancel = AdvLockFlag()

        client.customUpload = { request, _, _, cancellation in
            entered.open()
            for _ in 0..<500 {
                if cancellation?.isCancelled == true || Task.isCancelled {
                    if cancellation?.isCancelled == true { sawTokenCancel.setTrue() }
                    throw AdvancedSessionError(kind: .cancelled)
                }
                try? await Task.sleep(nanoseconds: 10_000_000)
            }
            throw AdvancedSessionError(kind: .network)
        }

        let uploadId = model.startUpload(from: source, targetKey: "channel:\(advChannel)", channelId: advChannel)
        await entered.waitUpTo(seconds: 5)
        XCTAssertTrue(entered.isOpen)
        let mpDuring = await waitMultipartPresent(session: model.session)
        XCTAssertTrue(mpDuring)
        model.cancelUpload(id: uploadId)
        XCTAssertFalse(model.uploads.contains { $0.id == uploadId })

        let cleanDeadline = Date().addingTimeInterval(5)
        while Date() < cleanDeadline && dirFileCount(model.session.multipartDirectory) > 0 {
            try? await Task.sleep(nanoseconds: 20_000_000)
        }
        XCTAssertEqual(dirFileCount(model.session.multipartDirectory), 0)
        XCTAssertTrue(sawTokenCancel.isTrue)
        XCTAssertEqual(client.lastCancellation?.isCancelled, true)
        XCTAssertEqual(client.cancelAllCount, 0)
    }

    private func waitMultipartPresent(session: AdvancedMessagingSession) async -> Bool {
        let deadline = Date().addingTimeInterval(5)
        while Date() < deadline {
            if dirFileCount(session.multipartDirectory) > 0 { return true }
            try? await Task.sleep(nanoseconds: 20_000_000)
        }
        return dirFileCount(session.multipartDirectory) > 0
    }

    @MainActor
    func testDownloadByteCapExactSizeAndCacheEvictionAndPurgeOnReset() async throws {
        let client = AdvFakeHTTPClient()
        let session = try makeSession(client: client, cacheLimit: 1500)
        let model = AdvancedMessagingModel(session: session, origin: advOrigin, userId: advUserA, accountKey: session.origin + "|" + advUserA)

        let f1 = advMm(701), f2 = advMm(702), f3 = advMm(703), f4 = advMm(704)
        let info1 = try parseFileInfo(bytes: Data(String(data: advJSONData(advFileInfoDict(id: f1, size: 1000)), encoding: .utf8)!.utf8))
        let info2 = try parseFileInfo(bytes: Data(String(data: advJSONData(advFileInfoDict(id: f2, size: 900)), encoding: .utf8)!.utf8))

        client.customDownload = { request, url, _ in
            try Data(repeating: 0x41, count: 1000).write(to: url)
            return (1000, advHTTP(url: request.url!, status: 200))
        }
        let url1 = try await session.downloadOriginal(fileId: f1, fileInfo: info1)
        XCTAssertTrue(FileManager.default.fileExists(atPath: url1.path))
        try FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSince1970: 10)], ofItemAtPath: url1.path)

        client.customDownload = { request, url, _ in
            try Data(repeating: 0x42, count: 900).write(to: url)
            return (900, advHTTP(url: request.url!, status: 200))
        }
        let url2 = try await session.downloadOriginal(fileId: f2, fileInfo: info2)
        XCTAssertTrue(FileManager.default.fileExists(atPath: url2.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: url1.path), "Oldest cache entry should be evicted above limit")

        client.customDownload = { request, url, _ in
            try Data(repeating: 0x43, count: 700).write(to: url)
            return (700, advHTTP(url: request.url!, status: 200))
        }
        do {
            _ = try await session.downloadOriginal(fileId: f3, fileInfo: infoWithSize(f3, size: 500))
            XCTFail("Oversized download must fail")
        } catch { XCTAssertEqual((error as? AdvancedSessionError)?.kind, .inputTooLarge) }

        client.customDownload = { request, url, _ in
            try Data(repeating: 0x44, count: 200).write(to: url)
            return (200, advHTTP(url: request.url!, status: 200))
        }
        do {
            _ = try await session.downloadOriginal(fileId: f4, fileInfo: infoWithSize(f4, size: 500))
            XCTFail("Size mismatch download must fail")
        } catch { XCTAssertEqual((error as? AdvancedSessionError)?.kind, .malformedResponse) }

        let leftovers = (try? FileManager.default.contentsOfDirectory(at: session.accountCacheDirectory, includingPropertiesForKeys: nil, options: [])) ?? []
        XCTAssertFalse(leftovers.contains { $0.pathExtension == "partial" })
        XCTAssertEqual(leftovers.count, 1)
        XCTAssertTrue(leftovers[0].lastPathComponent == url2.lastPathComponent)

        client.customDownload = { request, url, _ in
            try Data("forbidden body".utf8).write(to: url)
            return (14, advHTTP(url: request.url!, status: 403))
        }
        await assertForbidden { _ = try await session.downloadOriginal(fileId: f3, fileInfo: infoWithSize(f3, size: 0)) }
        XCTAssertEqual(leftoversAfterReset(session).count, 1)

        model.fileInfos[f1] = info1
        model.downloadedURLs[f1] = url2
        XCTAssertTrue(FileManager.default.fileExists(atPath: session.accountCacheDirectory.path))
        model.resetForAccountChange()
        XCTAssertFalse(FileManager.default.fileExists(atPath: session.accountCacheDirectory.path))
        XCTAssertTrue(model.downloadedURLs.isEmpty)
        XCTAssertTrue(model.uploads.isEmpty)
        XCTAssertTrue(model.searchResults.isEmpty)
        XCTAssertGreaterThan(client.cancelAllCount, 0)
    }

    private func infoWithSize(_ id: String, size: Int64) -> FileInfoRecord {
        let info: [String: Any] = advFileInfoDict(id: id, size: size)
        return try! parseFileInfo(bytes: Data(String(data: advJSONData(info), encoding: .utf8)!.utf8))
    }
    private func leftoversAfterReset(_ session: AdvancedMessagingSession) -> [URL] {
        (try? FileManager.default.contentsOfDirectory(at: session.accountCacheDirectory, includingPropertiesForKeys: nil, options: [])) ?? []
    }

    @MainActor
    func testAccountSwitchDropsStaleAsyncResponseAndNamespacesIsolate() async throws {
        let clientA = AdvFakeHTTPClient(), clientB = AdvFakeHTTPClient()
        let sessionA = try makeSession(client: clientA, userId: advUserA)
        let sessionB = try makeSession(client: clientB, userId: advUserB)
        XCTAssertNotEqual(sessionA.accountNamespace, sessionB.accountNamespace)
        XCTAssertNotEqual(sessionA.accountCacheDirectory.path, sessionB.accountCacheDirectory.path)

        let model = AdvancedMessagingModel(session: sessionA, origin: advOrigin, userId: advUserA, accountKey: sessionA.origin + "|" + advUserA)
        let gate = AdvGate(), started = AdvGate()
        clientA.customData = { request, _, _ in
            started.open()
            await gate.waitUpTo(seconds: 5)
            return (Data(advThreadListJSON([advThreadDict(rootId: advMm(801), following: true)]).utf8),
                    advHTTP(url: request.url!, status: 200))
        }
        let task = Task { await model.loadFollowedThreads(teamId: advTeam) }
        await started.waitUpTo(seconds: 2)
        XCTAssertTrue(started.isOpen)
        model.resetForAccountChange()
        gate.open()
        await task.value
        XCTAssertTrue(model.followedThreads.isEmpty)
    }

    func testOriginRedirectAndAuthorizationGuardsOnRealAndFakeClients() async throws {
        let token = "secret-bearer-token-123"
        let realClient = try AdvancedURLSessionClient(baseUrl: advOrigin, tokenProvider: { token }, configuration: .ephemeral)
        var withCookie = URLRequest(url: URL(string: advOrigin + "/api/v4/posts")!)
        withCookie.setValue("session=abc", forHTTPHeaderField: "Cookie")
        withCookie.setValue("attacker", forHTTPHeaderField: "Authorization")
        let prepared = try realClient.prepare(withCookie)
        XCTAssertEqual(prepared.value(forHTTPHeaderField: "Authorization"), "Bearer \(token)")
        XCTAssertNil(prepared.value(forHTTPHeaderField: "Cookie"))
        XCTAssertFalse(prepared.url!.absoluteString.contains(token))

        for bad in ["https://evil.example.com/api/v4/posts", "https://\(URL(string: advOrigin)!.host!):8443/api/v4/posts", advOrigin + "/other/path", advOrigin + "/api/v4evil/posts"] {
            do {
                let req = URLRequest(url: URL(string: bad)!)
                _ = try realClient.prepare(req)
                XCTFail("Should reject non-API or non-origin URL: \(bad)")
            } catch { XCTAssertEqual((error as? AdvancedSessionError)?.kind, .invalidOrigin) }
            do {
                _ = try await realClient.data(for: URLRequest(url: URL(string: bad)!), maxBytes: 1024)
                XCTFail("data should reject non-API or non-origin URL")
            } catch { XCTAssertEqual((error as? AdvancedSessionError)?.kind, .invalidOrigin) }
        }
        let evilResponse = advHTTP(url: URL(string: "https://evil.example.com/api/v4/posts")!, status: 200)
        XCTAssertThrowsError(try realClient.validateResponseOrigin(evilResponse))

        let fake = AdvFakeHTTPClient()
        let session = try makeSession(client: fake)
        let req = try session.buildRequest(path: "/api/v4/posts", method: "GET")
        XCTAssertEqual(req.value(forHTTPHeaderField: "Authorization"), "Bearer \(advToken)")
        XCTAssertThrowsError(try session.buildRequest(path: "/evil", method: "GET"))
        XCTAssertThrowsError(try session.buildRequest(path: "https://evil.example.com/api/v4/x", method: "GET"))

        fake.enqueueJSON(status: 200, "{\"status\":\"OK\"}", responseURL: "https://evil.example.com/api/v4/posts")
        do {
            _ = try await session.sendAPI(method: "POST", path: "/api/v4/posts", body: Data("{}".utf8))
            XCTFail("Cross-origin response URL must be rejected before trusting data")
        } catch { XCTAssertEqual((error as? AdvancedSessionError)?.kind, .invalidOrigin) }

        fake.enqueueJSON(status: 200, "{\"status\":\"OK\"}", responseURL: advOrigin + ":443/api/v4/other")
        let okSameOrigin = try await session.sendAPI(method: "POST", path: "/api/v4/posts", body: Data("{}".utf8))
        XCTAssertFalse(okSameOrigin.isEmpty)
    }

    func testRealClientBoundedStreamingAndDownloadCap() async throws {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [AdvStubURLProtocol.self]
        let client = try AdvancedURLSessionClient(baseUrl: advOrigin, tokenProvider: { advToken }, configuration: config)
        let fileURL = URL(string: advOrigin + "/api/v4/files/\(advMm(901))")!

        AdvURLProtocolState.shared.reset(chunks: [Data(repeating: 1, count: 60), Data(repeating: 2, count: 80)])
        do {
            _ = try await client.data(for: URLRequest(url: fileURL), maxBytes: 100)
            XCTFail("Expected bounded JSON data cap")
        } catch { XCTAssertEqual((error as? AdvancedSessionError)?.kind, .inputTooLarge) }

        let state = AdvURLProtocolState.shared
        state.lock.lock(); state.chunks = [Data(repeating: 3, count: 60), Data(repeating: 4, count: 80)]; state.lock.unlock()
        let dir = try advMakeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let dest = dir.appendingPathComponent("partial-download")
        do {
            _ = try await client.download(request: URLRequest(url: fileURL), toFile: dest, maxBytes: 100, cancellation: nil)
            XCTFail("Expected download cap failure")
        } catch { XCTAssertEqual((error as? AdvancedSessionError)?.kind, .inputTooLarge) }
        XCTAssertFalse(FileManager.default.fileExists(atPath: dest.path))
        state.lock.lock(); let seen = state.requests; state.lock.unlock()
        XCTAssertEqual(seen.count, 2)
        XCTAssertTrue(seen.allSatisfy { $0.value(forHTTPHeaderField: "Authorization") == "Bearer \(advToken)" })
    }

    @MainActor
    func testPreviewPolicyDecodePlanAndImageIODownsampling() async throws {
        XCTAssertEqual(filePreviewPolicy(mimeType: "image/svg+xml"), "download_only")
        XCTAssertNotEqual(filePreviewPolicy(mimeType: "image/svg+xml"), "image")
        XCTAssertNotEqual(filePreviewPolicy(mimeType: "text/html"), "image")
        XCTAssertEqual(filePreviewPolicy(mimeType: "application/pdf"), "download_only")
        XCTAssertEqual(filePreviewPolicy(mimeType: "text/plain"), "text_metadata")

        let plan = try previewDecodePlan(width: 8000, height: 8000, targetMaxDim: 1024)
        XCTAssertTrue(plan.canDecode)
        XCTAssertGreaterThanOrEqual(plan.sampleSize, 8)
        XCTAssertLessThanOrEqual(plan.targetWidth, 1024)
        XCTAssertLessThanOrEqual(plan.targetHeight, 1024)
        XCTAssertLessThanOrEqual(plan.decodedBytes, 16 * 1024 * 1024)

        let zero = try previewDecodePlan(width: 0, height: 100, targetMaxDim: 1024)
        XCTAssertFalse(zero.canDecode)
        XCTAssertEqual(zero.targetWidth, 0)
        XCTAssertThrowsError(try previewDecodePlan(width: 9000, height: 100, targetMaxDim: 1024)) { error in
            XCTAssertEqual(error as? FfiError, .InputTooLarge)
        }
        XCTAssertThrowsError(try previewDecodePlan(width: -1, height: 100, targetMaxDim: 1024)) { error in
            XCTAssertEqual(error as? FfiError, .InvalidInput)
        }

        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 2048, height: 2048))
        let png = renderer.pngData { context in
            context.cgContext.setFillColor(UIColor.blue.cgColor)
            context.cgContext.fill(CGRect(x: 0, y: 0, width: 2048, height: 2048))
        }
        let image = try XCTUnwrap(AdvancedPreviewDecoder.image(from: png, targetMaxDim: 1024))
        XCTAssertLessThanOrEqual(image.cgImage?.width ?? 0, 1024)
        XCTAssertGreaterThan(image.cgImage?.width ?? 0, 0)
        XCTAssertNil(AdvancedPreviewDecoder.image(from: Data("<svg width=\"10\" height=\"10\"></svg>".utf8)))

        let client = AdvFakeHTTPClient()
        let model = try makeModel(client: client)
        let svgId = advMm(902)
        client.enqueueJSON(status: 200, String(data: advJSONData(advFileInfoDict(id: svgId, name: "vector.svg", ext: "svg", mime: "image/svg+xml", size: 512)), encoding: .utf8)!)
        await model.loadFileInfo(fileId: svgId)
        let svgPreview = await model.boundedPreviewImage(fileId: svgId)
        XCTAssertNil(svgPreview)
        XCTAssertEqual(client.calls.count, 1)
    }

    func testViewHelpersLabelsAndFilePickerTypes() {
        XCTAssertEqual(AdvancedUIFormat.fileSizeLabel(512), "512 B")
        XCTAssertEqual(AdvancedUIFormat.fileSizeLabel(2048), "2.0 KiB")
        XCTAssertTrue(AdvancedUIFormat.canSendReply(text: "", fileCount: 1, isSending: false))
        XCTAssertFalse(AdvancedUIFormat.canSendReply(text: "   ", fileCount: 0, isSending: false))
        XCTAssertTrue(AdvancedUIFormat.canSendReply(text: String(repeating: "a", count: 4000), fileCount: 0, isSending: false))
        XCTAssertFalse(AdvancedUIFormat.canSendReply(text: String(repeating: "a", count: 4001), fileCount: 0, isSending: false))
        XCTAssertFalse(AdvancedUIFormat.canSendReply(text: "hi", fileCount: 0, isSending: true))
        XCTAssertEqual(AdvancedUIFormat.reactionAccessibilityLabel(emoji: "heart", count: 1, reactedByMe: true), "heart reaction, 1 reaction, reacted by you")
        XCTAssertEqual(AdvancedUIFormat.reactionAccessibilityLabel(emoji: "tada", count: 2, reactedByMe: false), "tada reaction, 2 reactions")
        XCTAssertFalse(AdvancedFilePicker.allowedTypes.contains(.data))
        XCTAssertFalse(AdvancedFilePicker.allowedTypes.contains(.movie))
        XCTAssertFalse(AdvancedFilePicker.allowedTypes.isEmpty)
    }
}

private final class AdvLockFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var value = false
    var isTrue: Bool { lock.lock(); defer { lock.unlock() }; return value }
    func setTrue() { lock.lock(); value = true; lock.unlock() }
}
