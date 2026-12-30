import Foundation
protocol MessagingHTTPTransport {
    func get(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply
    func post(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply
    func put(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply
    func delete(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply }
struct LiteMessagingTransport: MessagingHTTPTransport {
    let client: LiteHTTPClient
    init(client: LiteHTTPClient = LiteHTTPClient()) { self.client = client }
    func get(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply { try await client.get(url, token: token, maxBytes: maxBytes) }
    func post(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply { try await client.postJSON(url, token: token, body: body, maxBytes: maxBytes) }
    func put(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply { try await send("PUT", url: url, token: token, body: body, maxBytes: maxBytes) }
    func delete(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply { try await send("DELETE", url: url, token: token, body: nil, maxBytes: maxBytes) }
    private func send(_ method: String, url: String, token: String?, body: Data?, maxBytes: Int) async throws -> HTTPReply {
        guard let u = URL(string: url) else { throw HTTPClientError.invalidURL }
        guard let token = token, !token.isEmpty, token.count <= 4096, token.unicodeScalars.allSatisfy({ $0.value >= 0x21 && $0.value <= 0x7E }) else { throw HTTPClientError.invalidToken }
        var req = URLRequest(url: u, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        req.httpMethod = method; req.httpBody = body; req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        if body != nil { req.setValue("application/json; charset=utf-8", forHTTPHeaderField: "Content-Type") }
        return try await client.fetch(req, maxBytes: maxBytes) } }
struct MobileMessage: Equatable, CustomStringConvertible {
    let id, channelId, senderId, text: String; let createAt: Int64; var sendState: String; let clientMsgId: String?
    var description: String { "MobileMessage(id: \(id), state: \(sendState))" } }
struct MessagingFailure: Error, Equatable, CustomStringConvertible {
    let kind: String; var description: String { "messaging failure: \(kind)" } }
final class MessagingSession {
    static let maxCachedPosts = 500, maxTrackedChannels = 200
    private let base: String, tokenProvider: () -> String?, transport: MessagingHTTPTransport
    private let outbox: FfiOutboxTracker, selfUserId: String, lock = NSLock()
    private var channelCache: [String: ChannelRecord] = [:], confirmed: [String: [String: PostRecord]] = [:]
    private var pending: [String: MobileMessage] = [:], retryDrafts: [String: (channelId: String, message: String)] = [:]
    private var cursors: [String: String] = [:], morePages: [String: Bool] = [:], teamUnreadMap: [String: Int64] = [:]
    private var lastError: String?
    init(baseUrl: String, tokenProvider: @escaping () -> String?, transport: MessagingHTTPTransport = LiteMessagingTransport(), outbox: FfiOutboxTracker = FfiOutboxTracker(), selfUserId: String = "") {
        var b = baseUrl; while b.hasSuffix("/") { b.removeLast() }
        self.base = b; self.tokenProvider = tokenProvider; self.transport = transport; self.outbox = outbox; self.selfUserId = selfUserId }
    private func locked<T>(_ body: () throws -> T) rethrows -> T { lock.lock(); defer { lock.unlock() }; return try body() }
    private func setError(_ kind: String?) { locked { lastError = kind } }
private func canon(_ id: String) throws -> String {
        do { return try normalizeId(id: id) } catch { setError("invalid_input"); throw MessagingFailure(kind: "invalid_input") } }
    private func token() throws -> String {
        guard let t = tokenProvider(), !t.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { setError("unauthorized"); throw MessagingFailure(kind: "unauthorized") }; return t
    }
private func checkOk(_ r: HTTPReply) throws {
        let hs = classifyHttpStatus(status: Int64(r.status), retryAfterHeader: r.header("Retry-After"), compatHeader: r.header("x-mm-compat"))
        if !hs.ok { setError(hs.kind); throw MessagingFailure(kind: hs.kind) } }
    private func fetchError(_ error: Error) -> MessagingFailure {
        if let e = error as? HTTPClientError, e == .bodyTooLarge { return MessagingFailure(kind: "input_too_large") }
        return (error as? MessagingFailure) ?? MessagingFailure(kind: "network") }
func listChannels() async throws -> [ChannelRecord] {
        let tok = try token(), r: HTTPReply
        do { r = try await transport.get("\(base)/api/v4/users/me/channels", token: tok, maxBytes: 4 * 1024 * 1024) }
        catch { let f = fetchError(error); setError(f.kind); throw f }; try checkOk(r)
        guard let list = try? parseChannelList(bytes: r.body) else { setError("malformed_response"); throw MessagingFailure(kind: "malformed_response") }
        locked { for ch in list { cacheChannelLocked(ch) }; lastError = nil }; return list }
    private func cacheChannelLocked(_ ch: ChannelRecord) {
        if channelCache.count >= Self.maxTrackedChannels, channelCache[ch.id] == nil, let first = channelCache.keys.sorted().first { channelCache.removeValue(forKey: first) }
        channelCache[ch.id] = ch }
func snapshotChannels() -> [ChannelRecord] { locked { channelCache.values.sorted { $0.id < $1.id } } }
    func loadChannelPage(channelId: String, beforeId: String? = nil, perPage: Int = 60) async throws -> [MobileMessage] {
        let ch = try canon(channelId), before = try beforeId.map({ try canon($0) }), tok = try token()
        var size = Int64(max(1, min(200, perPage)))
        attemptLoop: for attempt in 0..<5 {
            let q = (try? postsPageQuery(beforeId: before, afterId: nil, perPage: size)) ?? "?per_page=\(size)", r: HTTPReply
            do { r = try await transport.get("\(base)/api/v4/channels/\(ch)/posts\(q)", token: tok, maxBytes: 4 * 1024 * 1024) } catch {
                if let e = error as? HTTPClientError, e == .bodyTooLarge { size = try shrink(size, attempt); continue attemptLoop }
                let f = fetchError(error); setError(f.kind); throw f }; try checkOk(r)
            let page: PostPageRecord
            do { page = try parsePostPage(bytes: r.body) } catch {
                if let e = error as? FfiError, e == .InputTooLarge { size = try shrink(size, attempt); continue attemptLoop }
                setError("malformed_response"); throw MessagingFailure(kind: "malformed_response") }; locked {
                var map = confirmed[ch] ?? [:]
                for p in page.posts { mergePost(&map, p) }
                confirmed[ch] = map; cursors[ch] = map.values.min { $0.createAt != $1.createAt ? $0.createAt < $1.createAt : $0.id < $1.id }?.id ?? cursors[ch]; morePages[ch] = page.order.count >= Int(size); lastError = nil }
            return snapshotMessages(channelId: ch) }; setError("input_too_large"); throw MessagingFailure(kind: "input_too_large") }
    private func shrink(_ size: Int64, _ attempt: Int) throws -> Int64 {
        if attempt < 4, let next = shrinkPerPageOnOversize(current: size) { return next }
        setError("input_too_large"); throw MessagingFailure(kind: "input_too_large") }
    private func mergePost(_ map: inout [String: PostRecord], _ p: PostRecord) {
        if p.deleteAt > 0 { map.removeValue(forKey: p.id) } else if map[p.id] == nil || p.updateAt >= map[p.id]!.updateAt { map[p.id] = p }; if map.count > Self.maxCachedPosts {
            let keep = Set(map.values.sorted(by: Self.newer).prefix(Self.maxCachedPosts).map { $0.id })
            map = map.filter { keep.contains($0.key) } } }
    private static func newer(_ a: PostRecord, _ b: PostRecord) -> Bool { a.createAt != b.createAt ? a.createAt > b.createAt : a.id < b.id }
    private static func newerItem(_ a: MobileMessage, _ b: MobileMessage) -> Bool { a.createAt != b.createAt ? a.createAt > b.createAt : a.id < b.id }
    func snapshotMessages(channelId: String) -> [MobileMessage] {
        let ch = (try? normalizeId(id: channelId)) ?? channelId
        return locked {
            let sent = (confirmed[ch] ?? [:]).values.filter { $0.deleteAt <= 0 }.map { MobileMessage(id: $0.id, channelId: $0.channelId, senderId: $0.userId, text: Self.safeDisplay($0.message), createAt: $0.createAt, sendState: "sent", clientMsgId: nil) }
                return Array((sent + pending.values.filter { $0.channelId == ch }).sorted(by: Self.newerItem).prefix(Self.maxCachedPosts)) }
    }
func oldestCursor(channelId: String) -> String? { locked { cursors[(try? normalizeId(id: channelId)) ?? channelId] } }
    func hasMore(channelId: String) -> Bool { locked { morePages[(try? normalizeId(id: channelId)) ?? channelId] == true } }
    func lastErrorKind() -> String? { locked { lastError } }
    func unreadFor(teamId: String) -> Int64 { locked { teamUnreadMap[(try? normalizeId(id: teamId)) ?? teamId] ?? 0 } }
    func markViewed(channelId: String, teamId: String) async throws -> Bool {
        let ch = try canon(channelId), tok = try token()
        let body = try JSONSerialization.data(withJSONObject: ["channel_id": ch]), r: HTTPReply
        do { r = try await transport.post("\(base)/api/v4/channels/members/me/view", token: tok, body: body, maxBytes: 65_536) }
        catch { let f = fetchError(error); setError(f.kind); throw f }; try checkOk(r); setError(nil); return true }
    func fetchTeamUnread(teamId: String) async throws -> TeamUnreadRecord {
        let tid = try canon(teamId), tok = try token(), r: HTTPReply
        do { r = try await transport.get("\(base)/api/v4/users/me/teams/\(tid)/unread", token: tok, maxBytes: 65_536) }
        catch { let f = fetchError(error); setError(f.kind); throw f }; try checkOk(r)
        guard let u = try? parseTeamUnread(bytes: r.body) else { setError("malformed_response"); throw MessagingFailure(kind: "malformed_response") }
        locked { teamUnreadMap[tid] = u.msgCount; lastError = nil }; return u }
    func fetchStatuses(userIds: [String]) async throws -> [UserStatusRecord] {
        let tok = try token()
        var ids: [String] = []
        for raw in userIds {
            guard let id = try? normalizeId(id: raw), !ids.contains(id) else { continue }
            ids.append(id); if ids.count == 100 { break }
        }
        guard !ids.isEmpty else { return [] }
        let body = try JSONSerialization.data(withJSONObject: ["user_ids": ids]), r: HTTPReply
        do { r = try await transport.post("\(base)/api/v4/users/status/ids", token: tok, body: body, maxBytes: 1024 * 1024) }
        catch { let f = fetchError(error); setError(f.kind); throw f }; try checkOk(r)
        guard let list = try? parseStatusList(bytes: r.body) else { setError("malformed_response"); throw MessagingFailure(kind: "malformed_response") }
        setError(nil); return list }
    func sendMessage(channelId: String, text: String) async throws -> String {
        let tok = try token()
        guard let draft = try? buildPostDraft(channelId: channelId, message: text, rootId: "") else { setError("invalid_input"); throw MessagingFailure(kind: "invalid_input") }
        let key = try validateClientMessageId(value: UUID().uuidString.lowercased())
        let began: Bool
        do { began = try outbox.beginSend(channelId: draft.channelId, message: draft.message, rootId: "", key: key) }
        catch { throw MessagingFailure(kind: "outbox_full") }; guard began else { return key }; locked {
            pending[key] = MobileMessage(id: "pending:\(key)", channelId: draft.channelId, senderId: selfUserId, text: Self.safeDisplay(draft.message), createAt: Int64(Date().timeIntervalSince1970 * 1000), sendState: "sending", clientMsgId: key)
            retryDrafts[key] = (draft.channelId, draft.message) }
        try await performSend(key: key, channelId: draft.channelId, message: draft.message, token: tok); return key }
    func retryMessage(clientMsgId: String) async throws {
        let tok = try token()
        guard let key = outbox.retryKey(key: clientMsgId), let draft = locked({ retryDrafts[key] }) else { throw MessagingFailure(kind: "invalid_input") }
        try await performSend(key: key, channelId: draft.channelId, message: draft.message, token: tok) }
    private func performSend(key: String, channelId: String, message: String, token: String) async throws {
        guard let body = try? JSONSerialization.data(withJSONObject: ["channel_id": channelId, "message": message, "client_msg_id": key]) else { throw MessagingFailure(kind: "invalid_input") }
        locked { pending[key]?.sendState = "sending" }; let r: HTTPReply
        do { r = try await transport.post("\(base)/api/v4/posts", token: token, body: body, maxBytes: 2 * 1024 * 1024) }
        catch { markFailed(key, "network"); throw MessagingFailure(kind: "network") }
        let hs = classifyHttpStatus(status: Int64(r.status), retryAfterHeader: r.header("Retry-After"), compatHeader: r.header("x-mm-compat"))
        if !hs.ok {
            if hs.retryable { markFailed(key, hs.kind); throw MessagingFailure(kind: hs.kind) }
            locked { pending.removeValue(forKey: key); retryDrafts.removeValue(forKey: key); _ = outbox.abandon(key: key); lastError = hs.kind }
            throw MessagingFailure(kind: hs.kind) }
        guard let p = try? parsePost(bytes: r.body) else { markFailed(key, "malformed_response"); throw MessagingFailure(kind: "malformed_response") }
        locked {
            try? outbox.complete(key: key, serverPostId: p.id); pending.removeValue(forKey: key); retryDrafts.removeValue(forKey: key)
            var map = confirmed[p.channelId] ?? [:]; mergePost(&map, p); confirmed[p.channelId] = map; lastError = nil } }
    private func markFailed(_ key: String, _ kind: String) { locked { outbox.markAmbiguous(key: key); pending[key]?.sendState = "failed"; lastError = kind } }
    func editMessage(postId: String, newText: String) async throws -> Bool {
        let pid = try canon(postId)
        guard !newText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, newText.count <= 4000 else { throw MessagingFailure(kind: "invalid_input") }
        let body = try JSONSerialization.data(withJSONObject: ["message": newText]), tok = try token(), r: HTTPReply
        do { r = try await transport.put("\(base)/api/v4/posts/\(pid)/patch", token: tok, body: body, maxBytes: 2 * 1024 * 1024) }
        catch { let f = fetchError(error); setError(f.kind); throw f }; try checkOk(r)
        guard let p = try? parsePost(bytes: r.body) else { setError("malformed_response"); throw MessagingFailure(kind: "malformed_response") }
        locked { var map = confirmed[p.channelId] ?? [:]; mergePost(&map, p); confirmed[p.channelId] = map; lastError = nil }; return true }
    func deleteMessage(postId: String) async throws -> Bool {
        let pid = try canon(postId), tok = try token(), r: HTTPReply
        do { r = try await transport.delete("\(base)/api/v4/posts/\(pid)", token: tok, maxBytes: 65_536) }
        catch { let f = fetchError(error); setError(f.kind); throw f }; try checkOk(r)
        locked { for ch in Array(confirmed.keys) { confirmed[ch]?.removeValue(forKey: pid) }; lastError = nil }; return true }
    func applyIncomingPost(_ post: PostRecord) { locked { var map = confirmed[post.channelId] ?? [:]; mergePost(&map, post); confirmed[post.channelId] = map } }
    static func safeDisplay(_ raw: String) -> String {
        String(raw.compactMap { ch -> Character? in
            let bad = ch.unicodeScalars.contains { s in (s.value < 32 && s.value != 9 && s.value != 10) || (s.value >= 127 && s.value <= 159) }
            return bad ? nil : ch
        }) } }
