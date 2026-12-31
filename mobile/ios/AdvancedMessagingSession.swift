import Foundation
import ImageIO
import UIKit

enum AdvancedErrorKind: String {
    case unsupported, unauthorized, forbidden
    case invalidInput = "invalid_input"
    case inputTooLarge = "input_too_large"
    case malformedResponse = "malformed_response"
    case invalidOrigin = "invalid_origin"
    case network, cancelled
    case cacheIO = "cache_io"
    case http = "http_error"
}

struct AdvancedSessionError: Error, Equatable, CustomStringConvertible, CustomDebugStringConvertible {
    let kind: AdvancedErrorKind
    let status: Int
    init(kind: AdvancedErrorKind, status: Int = 0) { self.kind = kind; self.status = status }
    var description: String { "advanced error: \(kind.rawValue) status=\(status)" }
    var debugDescription: String { description }
}

enum AdvancedOriginGuard {
    static func effectivePort(_ url: URL) -> Int { url.port ?? ((url.scheme ?? "").lowercased() == "https" ? 443 : 80) }
    static func isSameOrigin(_ url: URL, canonicalOrigin: String) -> Bool {
        guard let base = URL(string: canonicalOrigin), let scheme = url.scheme?.lowercased(),
              let bScheme = base.scheme?.lowercased(), let host = url.host?.lowercased(),
              let bHost = base.host?.lowercased() else { return false }
        return scheme == bScheme && host == bHost && effectivePort(url) == effectivePort(base) && url.user == nil && url.password == nil
    }
}

final class AdvancedRequestCancellation: @unchecked Sendable {
    private let lock = NSLock()
    private var cancelled = false
    private var tasks: [URLSessionTask] = []
    var isCancelled: Bool { lock.lock(); defer { lock.unlock() }; return cancelled }
    func register(_ task: URLSessionTask) {
        lock.lock()
        if cancelled { lock.unlock(); task.cancel(); return }
        tasks.append(task); lock.unlock()
    }
    func cancel() {
        lock.lock()
        cancelled = true
        let pending = tasks; tasks.removeAll()
        lock.unlock()
        for task in pending { task.cancel() }
    }
}

protocol AdvancedHTTPClient: AnyObject {
    func data(for request: URLRequest, maxBytes: Int) async throws -> (Data, HTTPURLResponse)
    func upload(request: URLRequest, bodyFileURL: URL, maxBytes: Int, cancellation: AdvancedRequestCancellation?, progress: ((Double) -> Void)?) async throws -> (Data, HTTPURLResponse)
    func download(request: URLRequest, toFile fileURL: URL, maxBytes: Int64, cancellation: AdvancedRequestCancellation?) async throws -> (Int64, HTTPURLResponse)
    func cancelAllTasks()
}

private enum AdvancedTransferKind { case data, upload, download }

private struct AdvancedTransferResult {
    let data: Data
    let response: HTTPURLResponse
    let bytesWritten: Int64
}

private final class AdvancedTransferContext {
    let continuation: CheckedContinuation<AdvancedTransferResult, Error>
    let kind: AdvancedTransferKind
    let maxBytes: Int64
    var body = Data()
    var bytesWritten: Int64 = 0
    var fileHandle: FileHandle?
    let destinationURL: URL?
    var limitExceeded = false
    var localFailure = false
    let onProgress: ((Double) -> Void)?
    weak var task: URLSessionTask?

    init(kind: AdvancedTransferKind, maxBytes: Int64, fileHandle: FileHandle?, destinationURL: URL?,
         onProgress: ((Double) -> Void)?, continuation: CheckedContinuation<AdvancedTransferResult, Error>) {
        self.kind = kind; self.maxBytes = maxBytes; self.fileHandle = fileHandle; self.destinationURL = destinationURL
        self.onProgress = onProgress; self.continuation = continuation
    }

    func closeHandle() {
        if let fh = fileHandle { try? fh.close(); fileHandle = nil }
    }

    func removePartialFile() { if let url = destinationURL { try? FileManager.default.removeItem(at: url) } }
}

private final class AdvancedSessionDelegate: NSObject, URLSessionDataDelegate {
    private let lock = NSLock()
    private var contexts: [Int: AdvancedTransferContext] = [:]

    func register(_ context: AdvancedTransferContext, task: URLSessionTask) {
        lock.lock(); contexts[task.taskIdentifier] = context; lock.unlock()
    }

    func cancelAll() {
        lock.lock(); let all = Array(contexts.values); lock.unlock()
        for ctx in all { ctx.task?.cancel() }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        lock.lock(); let ctx = contexts[dataTask.taskIdentifier]; lock.unlock()
        guard let ctx = ctx, !ctx.limitExceeded, !ctx.localFailure, !data.isEmpty else { return }
        switch ctx.kind {
        case .data, .upload:
            if Int64(ctx.body.count) + Int64(data.count) > ctx.maxBytes {
                ctx.limitExceeded = true; dataTask.cancel()
            } else { ctx.body.append(data) }
        case .download:
            let status = (ctx.task?.response as? HTTPURLResponse)?.statusCode ?? 0
            if !(200..<300).contains(status) { return }
            if ctx.bytesWritten + Int64(data.count) > ctx.maxBytes {
                ctx.limitExceeded = true; dataTask.cancel(); return
            }
            do {
                if let fh = ctx.fileHandle { try fh.write(contentsOf: data) }
                ctx.bytesWritten += Int64(data.count)
            } catch {
                ctx.localFailure = true; dataTask.cancel()
            }
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didSendBodyData bytesSent: Int64,
                    totalBytesSent: Int64, totalBytesExpectedToSend: Int64) {
        lock.lock(); let ctx = contexts[task.taskIdentifier]; lock.unlock()
        guard let ctx = ctx, let progress = ctx.onProgress, totalBytesExpectedToSend > 0 else { return }
        progress(min(1.0, max(0.0, Double(totalBytesSent) / Double(totalBytesExpectedToSend))))
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        lock.lock(); let ctx = contexts.removeValue(forKey: task.taskIdentifier); lock.unlock()
        guard let ctx = ctx else { return }
        ctx.closeHandle()
        let status = (task.response as? HTTPURLResponse)?.statusCode ?? 0
        if ctx.limitExceeded {
            ctx.removePartialFile()
            ctx.continuation.resume(throwing: AdvancedSessionError(kind: .inputTooLarge, status: status))
        } else if ctx.localFailure {
            ctx.removePartialFile()
            ctx.continuation.resume(throwing: AdvancedSessionError(kind: .cacheIO, status: status))
        } else if let error = error {
            ctx.removePartialFile()
            let cancelled = (error as? URLError)?.code == .cancelled || error is CancellationError
            ctx.continuation.resume(throwing: AdvancedSessionError(kind: cancelled ? .cancelled : .network, status: status))
        } else if let http = task.response as? HTTPURLResponse {
            ctx.continuation.resume(returning: AdvancedTransferResult(data: ctx.body, response: http, bytesWritten: ctx.bytesWritten))
        } else {
            ctx.removePartialFile()
            ctx.continuation.resume(throwing: AdvancedSessionError(kind: .malformedResponse, status: status))
        }
    }
}

final class AdvancedURLSessionClient: AdvancedHTTPClient, @unchecked Sendable {
    static let defaultUserAgent = "RustChatLite/1.0 CFNetwork/1568 Darwin/24"
    let canonicalOrigin: String
    private let tokenProvider: () -> String?
    private let delegate: AdvancedSessionDelegate
    private let queue: OperationQueue
    private let session: URLSession

    init(baseUrl: String, tokenProvider: @escaping () -> String?, allowInsecureLocal: Bool = false,
         configuration: URLSessionConfiguration? = nil) throws {
        let origin = try canonicalServerOrigin(input: baseUrl, allowInsecureLocal: allowInsecureLocal)
        canonicalOrigin = origin
        self.tokenProvider = tokenProvider
        let delegate = AdvancedSessionDelegate()
        self.delegate = delegate
        let queue = OperationQueue()
        queue.maxConcurrentOperationCount = 1
        queue.qualityOfService = .userInitiated
        self.queue = queue
        let baseCfg = configuration ?? .ephemeral
        let cfg = (baseCfg.copy() as? URLSessionConfiguration) ?? .ephemeral
        cfg.protocolClasses = baseCfg.protocolClasses
        cfg.urlCache = nil; cfg.httpCookieStorage = nil; cfg.httpShouldSetCookies = false; cfg.httpCookieAcceptPolicy = .never
        cfg.timeoutIntervalForRequest = 30; cfg.timeoutIntervalForResource = 180
        cfg.httpMaximumConnectionsPerHost = 6; cfg.waitsForConnectivity = false
        cfg.requestCachePolicy = .reloadIgnoringLocalCacheData
        session = URLSession(configuration: cfg, delegate: delegate, delegateQueue: queue)
    }

    deinit {
        session.invalidateAndCancel()
        queue.cancelAllOperations()
    }

    static func tokenValid(_ token: String) -> Bool {
        !token.isEmpty && token.count <= 4096 && token.unicodeScalars.allSatisfy { $0.value >= 0x21 && $0.value <= 0x7E }
    }

    func prepare(_ request: URLRequest) throws -> URLRequest {
        guard let url = request.url, AdvancedOriginGuard.isSameOrigin(url, canonicalOrigin: canonicalOrigin),
              url.path.hasPrefix("/api/v4/"), !url.path.hasPrefix("//"), !url.path.contains("\\"),
              !url.pathComponents.contains(".."), request.httpBodyStream == nil else {
            throw AdvancedSessionError(kind: .invalidOrigin)
        }
        guard let token = tokenProvider(), Self.tokenValid(token) else { throw AdvancedSessionError(kind: .unauthorized) }
        var req = request
        req.setValue(nil, forHTTPHeaderField: "Cookie")
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        if req.value(forHTTPHeaderField: "User-Agent") == nil { req.setValue(Self.defaultUserAgent, forHTTPHeaderField: "User-Agent") }
        return req
    }

    func validateResponseOrigin(_ response: HTTPURLResponse) throws {
        guard let url = response.url, AdvancedOriginGuard.isSameOrigin(url, canonicalOrigin: canonicalOrigin) else {
            throw AdvancedSessionError(kind: .invalidOrigin, status: response.statusCode)
        }
    }

    private func execute(_ request: URLRequest, maxBytes: Int64, kind: AdvancedTransferKind, bodyFileURL: URL? = nil,
                         destinationURL: URL? = nil, cancellation: AdvancedRequestCancellation?,
                         progress: ((Double) -> Void)? = nil) async throws -> AdvancedTransferResult {
        guard maxBytes > 0 else { throw AdvancedSessionError(kind: .inputTooLarge) }
        let req = try prepare(request)
        var openedHandle: FileHandle? = nil
        if kind == .download, let dest = destinationURL {
            guard FileManager.default.createFile(atPath: dest.path, contents: nil) else { throw AdvancedSessionError(kind: .cacheIO) }
            do { openedHandle = try FileHandle(forWritingTo: dest) } catch { throw AdvancedSessionError(kind: .cacheIO) }
        }
        let handle = openedHandle
        let token = cancellation ?? AdvancedRequestCancellation()
        do {
            let result = try await withTaskCancellationHandler(operation: {
                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<AdvancedTransferResult, Error>) in
                    let ctx = AdvancedTransferContext(kind: kind, maxBytes: maxBytes, fileHandle: handle,
                                                      destinationURL: kind == .download ? destinationURL : nil,
                                                      onProgress: progress, continuation: cont)
                    let task: URLSessionTask
                    switch kind {
                    case .upload:
                        guard let bodyFileURL = bodyFileURL else {
                            cont.resume(throwing: AdvancedSessionError(kind: .invalidInput)); return
                        }
                        task = session.uploadTask(with: req, fromFile: bodyFileURL)
                    case .data, .download:
                        task = session.dataTask(with: req)
                    }
                    ctx.task = task
                    delegate.register(ctx, task: task)
                    task.resume()
                    token.register(task)
                    if Task.isCancelled { task.cancel() }
                }
            }, onCancel: { token.cancel() })
            try validateResponseOrigin(result.response)
            if kind != .download, Int64(result.data.count) > maxBytes {
                throw AdvancedSessionError(kind: .inputTooLarge, status: result.response.statusCode)
            }
            if kind == .download, result.bytesWritten > maxBytes {
                throw AdvancedSessionError(kind: .inputTooLarge, status: result.response.statusCode)
            }
            return result
        } catch {
            if let dest = destinationURL { try? FileManager.default.removeItem(at: dest) }
            throw error
        }
    }

    func data(for request: URLRequest, maxBytes: Int) async throws -> (Data, HTTPURLResponse) {
        let r = try await execute(request, maxBytes: Int64(maxBytes), kind: .data, cancellation: nil)
        return (r.data, r.response)
    }

    func upload(request: URLRequest, bodyFileURL: URL, maxBytes: Int, cancellation: AdvancedRequestCancellation?,
                progress: ((Double) -> Void)?) async throws -> (Data, HTTPURLResponse) {
        let r = try await execute(request, maxBytes: Int64(maxBytes), kind: .upload, bodyFileURL: bodyFileURL,
                                  cancellation: cancellation, progress: progress)
        return (r.data, r.response)
    }

    func download(request: URLRequest, toFile fileURL: URL, maxBytes: Int64,
                  cancellation: AdvancedRequestCancellation?) async throws -> (Int64, HTTPURLResponse) {
        let r = try await execute(request, maxBytes: maxBytes, kind: .download, destinationURL: fileURL, cancellation: cancellation)
        return (r.bytesWritten, r.response)
    }

    func cancelAllTasks() {
        delegate.cancelAll()
        session.getAllTasks { tasks in for task in tasks { task.cancel() } }
    }
}

final class AdvancedMessagingSession: @unchecked Sendable {
    static let maxSmallJSONBytes = 1 * 1024 * 1024
    static let maxPageBytes = 4 * 1024 * 1024
    static let maxListBytes = 2 * 1024 * 1024
    static let maxPreviewBytes = 16 * 1024 * 1024
    static let maxDownloadBytes: Int64 = 50 * 1024 * 1024
    static let defaultCacheLimitBytes: Int64 = 32 * 1024 * 1024
    static let multipartOverheadMaxBytes: Int64 = 1024 * 1024

    static var attachmentRootURL: URL {
        FileManager.default.temporaryDirectory.appendingPathComponent("RustChatLiteAttachments", isDirectory: true)
    }
    static var multipartRootURL: URL {
        FileManager.default.temporaryDirectory.appendingPathComponent("RustChatLiteMultipart", isDirectory: true)
    }

    let origin: String
    let accountNamespace: String
    let accountCacheDirectory: URL
    let multipartDirectory: URL
    let cacheLimitBytes: Int64
    private let client: AdvancedHTTPClient
    private let tokenProvider: () -> String?
    private let searchLock = NSLock()
    private var _searchUnavailable = false

    init(baseUrl: String, tokenProvider: @escaping () -> String?, client: AdvancedHTTPClient,
         accountKey: String, allowInsecureLocal: Bool = false, cacheLimitBytes: Int64 = AdvancedMessagingSession.defaultCacheLimitBytes) throws {
        let canonical = try canonicalServerOrigin(input: baseUrl, allowInsecureLocal: allowInsecureLocal)
        origin = canonical
        self.tokenProvider = tokenProvider
        self.client = client
        self.cacheLimitBytes = max(1024, cacheLimitBytes)
        accountNamespace = Self.namespaceHash(accountKey)
        accountCacheDirectory = Self.attachmentRootURL.appendingPathComponent(accountNamespace, isDirectory: true)
        multipartDirectory = Self.multipartRootURL.appendingPathComponent(accountNamespace, isDirectory: true)
        Self.registerNamespace(accountNamespace)
        Self.purgeOrphanedAttachmentCaches()
        try? FileManager.default.removeItem(at: accountCacheDirectory)
        try? FileManager.default.removeItem(at: multipartDirectory)
    }

    static func namespaceHash(_ input: String) -> String {
        var hash: UInt64 = 14_695_981_039_346_656_037
        for byte in input.utf8 { hash = (hash ^ UInt64(byte)) &* 1_099_511_628_211 }
        return String(format: "%016llx", hash)
    }

    private static let namespaceLock = NSLock()
    private static var activeNamespaces: Set<String> = []

    private static func registerNamespace(_ namespace: String) {
        namespaceLock.lock(); activeNamespaces.insert(namespace); namespaceLock.unlock()
    }

    static func purgeOrphanedAttachmentCaches() {
        namespaceLock.lock(); let active = activeNamespaces; namespaceLock.unlock()
        let fm = FileManager.default
        for root in [attachmentRootURL, multipartRootURL] {
            guard let items = try? fm.contentsOfDirectory(at: root, includingPropertiesForKeys: [.isDirectoryKey], options: []) else { continue }
            for item in items {
                let vals = try? item.resourceValues(forKeys: [.isDirectoryKey])
                guard vals?.isDirectory == true, !active.contains(item.lastPathComponent) else { continue }
                try? fm.removeItem(at: item)
            }
        }
    }

    var searchUnavailable: Bool {
        searchLock.lock(); defer { searchLock.unlock() }; return _searchUnavailable
    }

    private func markSearchUnavailable() {
        searchLock.lock(); _searchUnavailable = true; searchLock.unlock()
    }

    func resetSearchAvailability() {
        searchLock.lock(); _searchUnavailable = false; searchLock.unlock()
    }

    func cancelAllTransfers() { client.cancelAllTasks() }

    func purgeAttachmentCache() {
        try? FileManager.default.removeItem(at: accountCacheDirectory)
        try? FileManager.default.removeItem(at: multipartDirectory)
    }

    private func fileSize(_ url: URL) -> Int64 {
        let attrs = try? FileManager.default.attributesOfItem(atPath: url.path)
        return (attrs?[.size] as? NSNumber)?.int64Value ?? 0
    }

    func buildRequest(path: String, method: String, body: Data? = nil, contentType: String? = nil, accept: String = "application/json") throws -> URLRequest {
        guard path.hasPrefix("/api/v4/"), !path.contains("\\"), !path.contains("://"),
              !path.dropFirst().contains("//"), !path.hasPrefix("//") else {
            throw AdvancedSessionError(kind: .invalidOrigin)
        }
        guard let url = URL(string: origin + path), AdvancedOriginGuard.isSameOrigin(url, canonicalOrigin: origin),
              url.path.hasPrefix("/api/v4/"), !url.pathComponents.contains("..") else {
            throw AdvancedSessionError(kind: .invalidOrigin)
        }
        guard let token = tokenProvider(), AdvancedURLSessionClient.tokenValid(token) else {
            throw AdvancedSessionError(kind: .unauthorized)
        }
        var req = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 30)
        req.httpMethod = method
        req.httpBody = body
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        req.setValue(accept, forHTTPHeaderField: "Accept")
        req.setValue(AdvancedURLSessionClient.defaultUserAgent, forHTTPHeaderField: "User-Agent")
        if let contentType = contentType { req.setValue(contentType, forHTTPHeaderField: "Content-Type") }
        else if body != nil { req.setValue("application/json; charset=utf-8", forHTTPHeaderField: "Content-Type") }
        return req
    }

    static func statusError(status: Int, compat: String?) -> AdvancedSessionError? {
        if status == 501 || isUnsupportedApiError(status: Int64(status), compatHeader: compat) {
            return AdvancedSessionError(kind: .unsupported, status: status)
        }
        if status == 401 { return AdvancedSessionError(kind: .unauthorized, status: status) }
        if status == 403 { return AdvancedSessionError(kind: .forbidden, status: status) }
        if !(200..<300).contains(status) { return AdvancedSessionError(kind: .http, status: status) }
        return nil
    }

    func validateResponse(_ data: Data, response: HTTPURLResponse, maxBytes: Int, checkStatus: Bool = true) throws {
        guard let url = response.url, AdvancedOriginGuard.isSameOrigin(url, canonicalOrigin: origin) else {
            throw AdvancedSessionError(kind: .invalidOrigin, status: response.statusCode)
        }
        if data.count > maxBytes { throw AdvancedSessionError(kind: .inputTooLarge, status: response.statusCode) }
        if checkStatus, let failure = Self.statusError(status: response.statusCode, compat: response.value(forHTTPHeaderField: "x-mm-compat")) {
            throw failure
        }
    }

    private func mappedError(_ error: Error) -> Error {
        if error is FfiError { return error }
        if let e = error as? AdvancedSessionError { return e }
        if error is CancellationError || (error as? URLError)?.code == .cancelled { return AdvancedSessionError(kind: .cancelled) }
        return AdvancedSessionError(kind: .network)
    }

    func sendAPI(method: String, path: String, body: Data? = nil, contentType: String? = nil,
                 accept: String = "application/json", maxBytes: Int = AdvancedMessagingSession.maxSmallJSONBytes) async throws -> Data {
        let req = try buildRequest(path: path, method: method, body: body, contentType: contentType, accept: accept)
        do {
            let (data, response) = try await client.data(for: req, maxBytes: maxBytes)
            try validateResponse(data, response: response, maxBytes: maxBytes)
            if Task.isCancelled { throw AdvancedSessionError(kind: .cancelled) }
            return data
        } catch { throw mappedError(error) }
    }

    private func jsonData(_ string: String) -> Data { Data(string.utf8) }

    // MARK: Capabilities

    func fetchCapabilities() async throws -> AdvancedCapabilityFlagsRecord {
        let data = try await sendAPI(method: "GET", path: "/api/v4/config/client?format=old")
        return try parseAdvancedCapabilities(bytes: data)
    }

    // MARK: Threads & replies

    func sendReply(channelId: String, message: String, rootId: String, fileIds: [String] = [], clientMsgId: String?) async throws -> PostRecord {
        let body = try buildReplyBody(channelId: channelId, message: message, rootId: rootId, fileIds: fileIds, clientMsgId: clientMsgId)
        let path = replyPostPath()
        let data = try await sendAPI(method: "POST", path: path, body: jsonData(body), maxBytes: AdvancedMessagingSession.maxPageBytes)
        return try parsePost(bytes: data)
    }

    func createPost(channelId: String, message: String, rootId: String = "", fileIds: [String] = [], clientMsgId: String? = nil) async throws -> PostRecord {
        if !rootId.isEmpty || fileIds.isEmpty {
            return try await sendReplyOrRoot(channelId: channelId, message: message, rootId: rootId, fileIds: fileIds, clientMsgId: clientMsgId)
        }
        let ch = try normalizeId(id: channelId)
        guard message.count <= 4000 else { throw FfiError.InputTooLarge }
        var canonicalFileIds: [String] = []
        for id in fileIds { canonicalFileIds.append(try normalizeId(id: id)) }
        var obj: [String: Any] = ["channel_id": ch, "message": message, "file_ids": canonicalFileIds]
        if let key = clientMsgId, !key.isEmpty { obj["client_msg_id"] = try validateClientMessageId(value: key) }
        let raw = try JSONSerialization.data(withJSONObject: obj)
        let data = try await sendAPI(method: "POST", path: "/api/v4/posts", body: raw, maxBytes: AdvancedMessagingSession.maxPageBytes)
        return try parsePost(bytes: data)
    }

    private func sendReplyOrRoot(channelId: String, message: String, rootId: String, fileIds: [String], clientMsgId: String?) async throws -> PostRecord {
        if !rootId.isEmpty { return try await sendReply(channelId: channelId, message: message, rootId: rootId, fileIds: fileIds, clientMsgId: clientMsgId) }
        let draft = try buildPostDraft(channelId: channelId, message: message, rootId: "")
        var obj: [String: Any] = ["channel_id": draft.channelId, "message": draft.message]
        if let key = clientMsgId, !key.isEmpty { obj["client_msg_id"] = try validateClientMessageId(value: key) }
        let raw = try JSONSerialization.data(withJSONObject: obj)
        let data = try await sendAPI(method: "POST", path: "/api/v4/posts", body: raw, maxBytes: AdvancedMessagingSession.maxPageBytes)
        return try parsePost(bytes: data)
    }

    func fetchChannelPostPage(channelId: String, perPage: Int64 = 60) async throws -> PostPageRecord {
        let ch = try normalizeId(id: channelId)
        let query = try postsPageQuery(beforeId: nil, afterId: nil, perPage: min(200, max(1, perPage)))
        let data = try await sendAPI(method: "GET", path: "/api/v4/channels/\(ch)/posts\(query)", maxBytes: AdvancedMessagingSession.maxPageBytes)
        return try parsePostPage(bytes: data)
    }

    func fetchThreadPage(rootId: String, limit: Int64 = 60, cursor: String? = nil) async throws -> ThreadPostsPageRecord {
        let path = try threadPostsPath(postId: rootId, limit: min(100, max(1, limit)), cursor: cursor)
        let data = try await sendAPI(method: "GET", path: path, maxBytes: AdvancedMessagingSession.maxPageBytes)
        return try parseThreadPostsPage(bytes: data)
    }

    func fetchFollowedThreads(userId: String = "me", teamId: String, page: Int64 = 0, perPage: Int64 = 25, unread: Bool = false) async throws -> ThreadListRecord {
        let path = try followedThreadsPath(userId: userId, teamId: teamId, page: max(0, page), perPage: min(100, max(1, perPage)), unread: unread)
        let data = try await sendAPI(method: "GET", path: path, maxBytes: AdvancedMessagingSession.maxListBytes)
        return try parseThreadList(bytes: data)
    }

    func setThreadFollowing(userId: String = "me", teamId: String, threadId: String, follow: Bool) async throws -> ThreadRecord {
        let path = try threadFollowingPath(userId: userId, teamId: teamId, threadId: threadId)
        let data = try await sendAPI(method: follow ? "PUT" : "DELETE", path: path, body: follow ? Data() : nil, contentType: follow ? "application/json" : nil)
        return try parseThread(bytes: data)
    }

    func markThreadRead(userId: String = "me", teamId: String, threadId: String, timestampMs: Int64) async throws -> ThreadRecord {
        let path = try threadMarkReadPath(userId: userId, teamId: teamId, threadId: threadId, timestampMs: timestampMs)
        let data = try await sendAPI(method: "PUT", path: path, body: Data(), contentType: "application/json")
        return try parseThread(bytes: data)
    }

    // MARK: Search

    func searchTeam(teamId: String, terms: String, page: Int64, perPage: Int64) async throws -> SearchPostsPageRecord {
        guard !searchUnavailable else { throw AdvancedSessionError(kind: .unsupported, status: 501) }
        let pp = min(200, max(1, perPage))
        let path = try teamSearchPath(teamId: teamId)
        let body = try buildSearchBody(terms: terms, page: max(0, page), perPage: pp)
        do {
            let data = try await sendAPI(method: "POST", path: path, body: jsonData(body), maxBytes: AdvancedMessagingSession.maxPageBytes)
            return try parseSearchPostsPage(bytes: data, perPage: pp)
        } catch {
            let mapped = mappedError(error)
            if (mapped as? AdvancedSessionError)?.kind == .unsupported { markSearchUnavailable() }
            throw mapped
        }
    }

    // MARK: Reactions & pins

    static let curatedEmojiNames = ["thumbsup", "heart", "smile", "tada", "eyes", "rocket"]

    func addReaction(postId: String, emojiName: String, userId: String) async throws -> ReactionRecord {
        let body = try buildAddReactionBody(userId: userId, postId: postId, emojiName: emojiName)
        let data = try await sendAPI(method: "POST", path: addReactionPath(), body: jsonData(body), maxBytes: AdvancedMessagingSession.maxSmallJSONBytes)
        return try parseReaction(bytes: data)
    }

    func removeReaction(postId: String, emojiName: String) async throws {
        let path = try removeReactionPath(postId: postId, emojiName: emojiName)
        let data = try await sendAPI(method: "DELETE", path: path, maxBytes: AdvancedMessagingSession.maxSmallJSONBytes)
        _ = try parseStatusOk(bytes: data)
    }

    func listReactions(postId: String) async throws -> [ReactionRecord] {
        let path = try listReactionsPath(postId: postId)
        let data = try await sendAPI(method: "GET", path: path, maxBytes: AdvancedMessagingSession.maxListBytes)
        return try parseReactionList(bytes: data)
    }

    func setPin(postId: String, pinned: Bool) async throws {
        let path: String
        if pinned { path = try pinPostPath(postId: postId) } else { path = try unpinPostPath(postId: postId) }
        let data = try await sendAPI(method: "POST", path: path, body: nil, maxBytes: AdvancedMessagingSession.maxSmallJSONBytes)
        _ = try parseStatusOk(bytes: data)
    }

    struct PinnedPage {
        let posts: [PostRecord]
        let hasMore: Bool
    }

    func fetchPinnedPosts(channelId: String, page: Int64 = 0, perPage: Int64 = 50) async throws -> PinnedPage {
        let pp = min(100, max(1, perPage))
        let path = try pinnedPostsPath(channelId: channelId, page: max(0, page), perPage: pp)
        let data = try await sendAPI(method: "GET", path: path, maxBytes: AdvancedMessagingSession.maxPageBytes)
        let parsed = try parsePinnedPosts(bytes: data)
        return PinnedPage(posts: parsed.posts, hasMore: parsed.order.count == Int(pp))
    }

    // MARK: Status, preferences, profile notify_props

    func fetchMyStatus() async throws -> UserStatusRecord {
        let data = try await sendAPI(method: "GET", path: "/api/v4/users/me/status")
        return try parseUserStatus(bytes: data)
    }

    func updateStatus(_ status: String, userId: String?) async throws -> UserStatusRecord {
        let body = try buildStatusBody(status: status, userId: userId)
        let data = try await sendAPI(method: "PUT", path: updateMyStatusPath(), body: jsonData(body))
        return try parseUserStatus(bytes: data)
    }

    func fetchPushPreference() async throws -> String? {
        let data = try await sendAPI(method: "GET", path: userPreferencesPath(), maxBytes: AdvancedMessagingSession.maxListBytes)
        guard let list = try JSONSerialization.jsonObject(with: data) as? [[String: Any]] else { return nil }
        for item in list where (item["category"] as? String) == "notifications" && (item["name"] as? String) == "push" {
            if let value = item["value"] as? String, ["all", "mention", "none"].contains(value) { return value }
        }
        return nil
    }

    func updatePushPreference(userId: String, value: String) async throws {
        let body = try buildPushPreferenceBody(userId: userId, value: value)
        let data = try await sendAPI(method: "PUT", path: userPreferencesPath(), body: jsonData(body))
        _ = try parseStatusOk(bytes: data)
    }

    func fetchCurrentNotifyPropsJSON() async throws -> String {
        let data = try await sendAPI(method: "GET", path: "/api/v4/users/me")
        guard let user = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw FfiError.InvalidJson }
        let props = (user["notify_props"] as? [String: Any]) ?? [:]
        guard JSONSerialization.isValidJSONObject(props) else { throw FfiError.InvalidJson }
        let serialized = try JSONSerialization.data(withJSONObject: props, options: [.sortedKeys])
        guard serialized.count <= 65_536, let string = String(data: serialized, encoding: .utf8) else { throw FfiError.InputTooLarge }
        return string
    }

    func updateProfileNotifyProps(currentJson: String, push: String?, email: String?, desktop: String?) async throws -> String {
        let body = try buildProfileNotifyPropsPatch(currentJson: currentJson, push: push, email: email, desktop: desktop)
        let data = try await sendAPI(method: "PUT", path: profilePatchPath(), body: jsonData(body))
        if let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            if let props = obj["notify_props"] as? [String: Any],
               let encoded = try? JSONSerialization.data(withJSONObject: props, options: [.sortedKeys]),
               let text = String(data: encoded, encoding: .utf8) { return text }
        }
        return try mergeProfileNotifyProps(currentJson: currentJson, push: push, email: email, desktop: desktop)
    }

    // MARK: Files

    func validateUpload(fileURL: URL) throws -> ValidatedAttachmentRecord {
        let size = fileSize(fileURL)
        let validated = try validateAttachment(filename: fileURL.lastPathComponent, sizeBytes: size)
        try validateUploadBatchBytes(totalFileBytes: validated.sizeBytes)
        return validated
    }

    func fetchFileInfo(fileId: String) async throws -> FileInfoRecord {
        let path = try fileInfoPath(fileId: fileId)
        let data = try await sendAPI(method: "GET", path: path)
        return try parseFileInfo(bytes: data)
    }

    static func headerSafeFilename(_ raw: String, ext: String) -> String {
        let mapped = String(raw.map { ch -> Character in
            let scalars = ch.unicodeScalars
            let ok = scalars.count == 1 && scalars.first.map { $0.value >= 0x20 && $0.value <= 0x7E } == true && ch != "\"" && ch != "\\" && ch != ";"
            return ok ? ch : "_"
        })
        return mapped.isEmpty || mapped.allSatisfy({ $0 == "." }) ? "file.\(ext)" : mapped
    }

    func buildMultipartTempFile(fileURL: URL, validated: ValidatedAttachmentRecord, boundary: String) throws -> (url: URL, byteCount: Int64) {
        let fm = FileManager.default
        try fm.createDirectory(at: multipartDirectory, withIntermediateDirectories: true, attributes: nil)
        let mpURL = multipartDirectory.appendingPathComponent("upload-\(UUID().uuidString.lowercased()).multipart")
        guard fm.createFile(atPath: mpURL.path, contents: nil) else { throw AdvancedSessionError(kind: .cacheIO) }
        do {
            let out = try FileHandle(forWritingTo: mpURL)
            defer { try? out.close() }
            guard let input = InputStream(url: fileURL) else { throw AdvancedSessionError(kind: .cacheIO) }
            input.open()
            defer { input.close() }
            let safeName = Self.headerSafeFilename(validated.filename, ext: validated.`extension`)
            let head = "--\(boundary)\r\nContent-Disposition: form-data; name=\"files\"; filename=\"\(safeName)\"\r\nContent-Type: \(validated.mimeType)\r\n\r\n"
            try out.write(contentsOf: Data(head.utf8))
            var buffer = [UInt8](repeating: 0, count: 32 * 1024)
            var remaining = validated.sizeBytes
            while remaining > 0 {
                if Task.isCancelled { throw AdvancedSessionError(kind: .cancelled) }
                let want = Int(min(remaining, Int64(buffer.count)))
                let n = input.read(&buffer, maxLength: want)
                if n < 0 { throw AdvancedSessionError(kind: .network) }
                if n == 0 { throw AdvancedSessionError(kind: .inputTooLarge) }
                try out.write(contentsOf: Data(buffer[0..<n]))
                remaining -= Int64(n)
            }
            var extra: UInt8 = 0
            if input.read(&extra, maxLength: 1) > 0 { throw AdvancedSessionError(kind: .inputTooLarge) }
            let tail = "\r\n--\(boundary)--\r\n"
            try out.write(contentsOf: Data(tail.utf8))
            try out.synchronize()
            let total = fileSize(mpURL)
            guard total <= validated.sizeBytes + 65_536, total <= 48 * 1024 * 1024 + Self.multipartOverheadMaxBytes else {
                throw AdvancedSessionError(kind: .inputTooLarge)
            }
            return (mpURL, total)
        } catch {
            try? fm.removeItem(at: mpURL)
            throw error
        }
    }

    func uploadAttachment(fileURL: URL, channelId: String, cancellation: AdvancedRequestCancellation? = nil,
                          onProgress: ((Double) -> Void)? = nil) async throws -> FileUploadRecord {
        let ch = try normalizeId(id: channelId)
        let scoped = fileURL.startAccessingSecurityScopedResource()
        defer { if scoped { fileURL.stopAccessingSecurityScopedResource() } }
        let validated = try validateUpload(fileURL: fileURL)
        let boundary = "RustChatLiteBoundary\(UUID().uuidString.replacingOccurrences(of: "-", with: ""))"
        let built = try await Task { try self.buildMultipartTempFile(fileURL: fileURL, validated: validated, boundary: boundary) }.value
        defer { try? FileManager.default.removeItem(at: built.url) }
        let req = try buildRequest(path: "/api/v4/files?channel_id=\(ch)", method: "POST", body: nil,
                                   contentType: "multipart/form-data; boundary=\(boundary)")
        do {
            let (data, response) = try await withTaskCancellationHandler(operation: {
                try await client.upload(request: req, bodyFileURL: built.url, maxBytes: AdvancedMessagingSession.maxSmallJSONBytes,
                                        cancellation: cancellation, progress: onProgress)
            }, onCancel: { cancellation?.cancel() })
            if cancellation?.isCancelled == true || Task.isCancelled { throw AdvancedSessionError(kind: .cancelled) }
            try validateResponse(data, response: response, maxBytes: AdvancedMessagingSession.maxSmallJSONBytes)
            return try parseFileUploadResponse(bytes: data)
        } catch {
            if cancellation?.isCancelled == true || Task.isCancelled { throw AdvancedSessionError(kind: .cancelled) }
            throw mappedError(error)
        }
    }

    func fetchPreviewBytes(fileId: String, thumbnail: Bool = false) async throws -> Data {
        let path: String
        if thumbnail { path = try fileThumbnailPath(fileId: fileId) } else { path = try filePreviewPath(fileId: fileId) }
        return try await sendAPI(method: "GET", path: path, accept: "image/*", maxBytes: Self.maxPreviewBytes)
    }

    func downloadOriginal(fileId: String, fileInfo: FileInfoRecord? = nil, cancellation: AdvancedRequestCancellation? = nil) async throws -> URL {
        let info: FileInfoRecord
        if let fileInfo = fileInfo { info = fileInfo } else { info = try await fetchFileInfo(fileId: fileId) }
        let path = try fileDownloadPath(fileId: fileId)
        let fm = FileManager.default
        try fm.createDirectory(at: accountCacheDirectory, withIntermediateDirectories: true, attributes: nil)
        let uuid = UUID().uuidString.lowercased()
        let partialURL = accountCacheDirectory.appendingPathComponent("\(uuid).partial")
        let finalURL = accountCacheDirectory.appendingPathComponent("\(uuid)-\(Self.localSafeName(info.name))")
        let cap: Int64 = info.size > 0 ? min(info.size, Self.maxDownloadBytes) : Self.maxDownloadBytes
        let req = try buildRequest(path: path, method: "GET", accept: "*/*")
        do {
            let (count, response) = try await withTaskCancellationHandler(operation: {
                try await client.download(request: req, toFile: partialURL, maxBytes: cap, cancellation: cancellation)
            }, onCancel: { cancellation?.cancel() })
            if cancellation?.isCancelled == true || Task.isCancelled { throw AdvancedSessionError(kind: .cancelled) }
            try validateResponse(Data(), response: response, maxBytes: Int(cap), checkStatus: true)
            let diskSize = fileSize(partialURL)
            guard count <= cap, diskSize <= cap else { throw AdvancedSessionError(kind: .inputTooLarge, status: response.statusCode) }
            if info.size > 0, count != info.size || diskSize != info.size {
                throw AdvancedSessionError(kind: .malformedResponse, status: response.statusCode)
            }
            if fm.fileExists(atPath: finalURL.path) { try fm.removeItem(at: finalURL) }
            try fm.moveItem(at: partialURL, to: finalURL)
            evictCacheIfNeeded()
            return finalURL
        } catch {
            try? fm.removeItem(at: partialURL)
            try? fm.removeItem(at: finalURL)
            throw mappedError(error)
        }
    }

    static func localSafeName(_ raw: String) -> String {
        let mapped = String(raw.map { ch -> Character in
            let s = ch.unicodeScalars
            let ok = s.count == 1 && s.first.map { ($0.value >= 48 && $0.value <= 57) || ($0.value >= 65 && $0.value <= 90) || ($0.value >= 97 && $0.value <= 122) || ch == "." || ch == "-" || ch == "_" } == true
            return ok ? ch : "_"
        })
        return mapped.isEmpty ? "file" : String(mapped.prefix(120))
    }

    func cacheFileURLs() -> [URL] {
        guard let urls = try? FileManager.default.contentsOfDirectory(at: accountCacheDirectory, includingPropertiesForKeys: [.contentModificationDateKey], options: []) else { return [] }
        return urls.filter { $0.pathExtension != "partial" }
    }

    func evictCacheIfNeeded() {
        let fm = FileManager.default
        var entries: [(url: URL, size: Int64, modified: Date)] = cacheFileURLs().map { url in
            let vals = try? url.resourceValues(forKeys: [.contentModificationDateKey])
            return (url, fileSize(url), vals?.contentModificationDate ?? .distantPast)
        }
        var total = entries.reduce(Int64(0)) { $0 + $1.size }
        guard total > cacheLimitBytes else { return }
        entries.sort { $0.modified < $1.modified }
        for entry in entries where total > cacheLimitBytes {
            try? fm.removeItem(at: entry.url)
            total -= entry.size
        }
    }
}

enum AdvancedPreviewDecoder {
    static let maxEncodedPreviewBytes = 16 * 1024 * 1024

    static func image(from data: Data, targetMaxDim: Int64 = 1024) -> UIImage? {
        guard !data.isEmpty, data.count <= maxEncodedPreviewBytes else { return nil }
        guard let source = CGImageSourceCreateWithData(data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary) else { return nil }
        guard let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any] else { return nil }
        let width = (props[kCGImagePropertyPixelWidth] as? NSNumber)?.int64Value ?? 0
        let height = (props[kCGImagePropertyPixelHeight] as? NSNumber)?.int64Value ?? 0
        guard width > 0, height > 0, let plan = try? previewDecodePlan(width: width, height: height, targetMaxDim: targetMaxDim), plan.canDecode else { return nil }
        let cap = min(Int64(1024), max(Int64(1), targetMaxDim))
        let maxDim = max(width, height)
        let maxPixel = Int(min(cap, maxDim))
        let options: [CFString: Any] = [
            kCGImageSourceThumbnailMaxPixelSize: maxPixel,
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        guard let cg = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary),
              cg.width > 0, cg.height > 0, cg.width <= 1024, cg.height <= 1024,
              Int64(cg.width) * Int64(cg.height) * 4 <= 16 * 1024 * 1024 else { return nil }
        return UIImage(cgImage: cg)
    }
}
