import Foundation
struct AuthLoginResult { let userId: String; let username: String; let storageKey: String }
struct AuthLogoutResult { let localCleared: Bool; let serverRevocationConfirmed: Bool }
enum RestoreOutcome: Equatable { case restored(userId: String, username: String, storageKey: String), none, offlineCredentialsKept }
struct AuthFailure: Error, Equatable, CustomStringConvertible, CustomDebugStringConvertible {
    let kind: String
    var description: String { "auth failed: \(kind)" }
    var debugDescription: String { description }
}
protocol SessionHTTPTransport {
    func get(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply
    func postJSON(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply
}
struct LiteSessionTransport: SessionHTTPTransport {
    let client: LiteHTTPClient
    init(client: LiteHTTPClient = LiteHTTPClient()) { self.client = client }
    func get(_ url: String, token: String?, maxBytes: Int) async throws -> HTTPReply { try await client.get(url, token: token, maxBytes: maxBytes) }
    func postJSON(_ url: String, token: String?, body: Data, maxBytes: Int) async throws -> HTTPReply { try await client.postJSON(url, token: token, body: body, maxBytes: maxBytes) }
}
final class SessionController: CustomStringConvertible {
    private static let maxBody = 65_536
    private let store: SessionKeychainStore
    let machine: FfiSessionMachine
    private let transport: SessionHTTPTransport
    private let allowInsecureLocal: Bool
    private let onInvalidated: () -> Void
    private let lock = NSLock()
    private var persistedStorageKey: String?, boundToken: String?
    var description: String { "SessionController(active: \(isActive()))" }
    init(store: SessionKeychainStore, machine: FfiSessionMachine = FfiSessionMachine(), transport: SessionHTTPTransport = LiteSessionTransport(),
         allowInsecureLocal: Bool = false, onInvalidated: @escaping () -> Void = {}) {
        self.store = store; self.machine = machine; self.transport = transport
        self.allowInsecureLocal = allowInsecureLocal; self.onInvalidated = onInvalidated
    }
    private func locked<T>(_ body: () throws -> T) rethrows -> T { lock.lock(); defer { lock.unlock() }; return try body() }
    func loginPassword(serverUrl: String, loginId: String, password: String) async throws -> AuthLoginResult {
        guard let origin = try? canonicalServerOrigin(input: serverUrl, allowInsecureLocal: allowInsecureLocal) else { throw AuthFailure(kind: "invalid_origin") }
        guard let attempt = locked({ try? machine.beginLogin(origin: origin, allowInsecureLocal: allowInsecureLocal) }) else { throw AuthFailure(kind: "invalid_origin") }
        guard let body = try? authPasswordLoginBody(loginId: loginId, password: password) else { _ = machine.cancelLogin(attemptId: attempt); throw AuthFailure(kind: "invalid_input") }
        let reply: HTTPReply
        do { reply = try await transport.postJSON("\(origin)/api/v4/users/login", token: nil, body: body, maxBytes: Self.maxBody) }
        catch { _ = machine.cancelLogin(attemptId: attempt)
            if error is CancellationError || Task.isCancelled { throw CancellationError() }
            throw AuthFailure(kind: "network")
        }
        let hs = classifyHttpStatus(status: Int64(reply.status), retryAfterHeader: reply.header("Retry-After"), compatHeader: reply.header("x-mm-compat"))
        guard hs.ok else { _ = machine.cancelLogin(attemptId: attempt); throw AuthFailure(kind: hs.kind) }
        guard let rawToken = reply.header("Token"), let token = try? authLoginTokenFromHeader(headerValue: rawToken), let user = try? parseUser(bytes: reply.body) else {
            _ = machine.cancelLogin(attemptId: attempt); throw AuthFailure(kind: "malformed_response")
        }
        let committed: Result<AuthLoginResult, AuthFailure> = locked {
            guard let ns = try? machine.completeLogin(attemptId: attempt, userId: user.id) else { return .failure(AuthFailure(kind: "cancelled")) }
            do { try store.save(StoredSession(storageKey: ns.storageKey, origin: ns.origin, userId: user.id, token: token)) }
            catch {
                _ = machine.logout(serverRevocationConfirmed: false); persistedStorageKey = nil; boundToken = nil
                return .failure(AuthFailure(kind: "storage_unavailable"))
            }
            persistedStorageKey = ns.storageKey; boundToken = token
            return .success(AuthLoginResult(userId: user.id, username: user.username, storageKey: ns.storageKey))
        }
        return try committed.get()
    }
    func restore() async throws -> RestoreOutcome {
        let initial = locked { () -> (Result<StoredSession?, Error>, Int64) in (Result { try store.active() }, machine.snapshot().generation) }
        guard let stored = try initial.0.get() else { locked { if persistedStorageKey != nil { persistedStorageKey = nil; boundToken = nil; _ = machine.logout(serverRevocationConfirmed: false) } }; return .none }
        let gen = initial.1
        guard let origin = try? canonicalServerOrigin(input: stored.origin, allowInsecureLocal: allowInsecureLocal) else {
            if locked({ wipeAuthLocked(stored, generation: gen) }) { onInvalidated() }; return .none
        }
        let reply: HTTPReply
        do { reply = try await transport.get("\(origin)/api/v4/users/me", token: stored.token, maxBytes: Self.maxBody) }
        catch { if error is CancellationError || Task.isCancelled { throw CancellationError() }; return .offlineCredentialsKept }
        let hs = classifyHttpStatus(status: Int64(reply.status), retryAfterHeader: reply.header("Retry-After"), compatHeader: reply.header("x-mm-compat"))
        if hs.kind == "unauthorized" { if locked({ wipeAuthLocked(stored, generation: gen) }) { onInvalidated() }; return .none }
        if !hs.ok { return .offlineCredentialsKept }
        guard let user = try? parseUser(bytes: reply.body), user.id == stored.userId else {
            if locked({ wipeAuthLocked(stored, generation: gen) }) { onInvalidated() }; return .none
        }
        return locked {
            guard machine.isGenerationCurrent(generation: gen), let ns = try? machine.restoreVerified(origin: origin, userId: user.id, allowInsecureLocal: allowInsecureLocal) else { return .offlineCredentialsKept }
            persistedStorageKey = stored.storageKey; boundToken = stored.token
            return .restored(userId: user.id, username: user.username, storageKey: ns.storageKey)
        }
    }
    func logout() async -> AuthLogoutResult { await logoutPath("/api/v4/users/logout") }
    func revokeAllAndLogout() async -> AuthLogoutResult { await logoutPath("/api/v4/users/sessions/revoke/all") }
    // Token compare and generation gate protect newer sessions; localCleared verifies the old token is no longer stored (or superseded).
    private func logoutPath(_ path: String) async -> AuthLogoutResult {
        let captured = locked { () -> (StoredSession?, Int64) in ((try? store.active()) ?? nil, machine.snapshot().generation) }
        var confirmed = false
        if let stored = captured.0, let origin = try? canonicalServerOrigin(input: stored.origin, allowInsecureLocal: allowInsecureLocal),
           let r = try? await transport.postJSON("\(origin)\(path)", token: stored.token, body: Data("{}".utf8), maxBytes: Self.maxBody) {
            confirmed = classifyHttpStatus(status: Int64(r.status), retryAfterHeader: r.header("Retry-After"), compatHeader: r.header("x-mm-compat")).ok
        }
        let cleared = locked { () -> Bool in
            var ok = false
            do { if let s = captured.0 {
                    if (try store.load(storageKey: s.storageKey))?.token == s.token { try store.remove(storageKey: s.storageKey) }
                    ok = try store.load(storageKey: s.storageKey)?.token != s.token
                } else { ok = try store.active() == nil }
            } catch { ok = false }
            if machine.isGenerationCurrent(generation: captured.1) { persistedStorageKey = nil; boundToken = nil; _ = machine.logout(serverRevocationConfirmed: confirmed) }
            return ok
        }
        return AuthLogoutResult(localCleared: cleared, serverRevocationConfirmed: confirmed)
    }
    func onHttpUnauthorized() {
        let cleared = locked { () -> Bool in
            guard persistedStorageKey != nil else { return false }; clearBoundLocked(); _ = machine.onUnauthorized(); return true
        }
        if cleared { onInvalidated() }
    }
    func onWsClosed(code: Int64, generation: Int64) {
        let cleared = locked { () -> Bool in
            guard persistedStorageKey != nil, machine.isGenerationCurrent(generation: generation), machine.onTerminalClose(code: code) != nil else { return false }
            clearBoundLocked(); return true
        }
        if cleared { onInvalidated() }
    }
    func isActive() -> Bool { machine.snapshot().phase == "active" }
    func currentUserId() -> String? { machine.snapshot().userId }
    private func clearBoundLocked() { if let key = persistedStorageKey, let token = boundToken { removeIfTokenMatchesLocked(key, token: token) }; persistedStorageKey = nil; boundToken = nil }
    private func wipeAuthLocked(_ stored: StoredSession, generation: Int64) -> Bool {
        removeIfTokenMatchesLocked(stored.storageKey, token: stored.token)
        guard machine.isGenerationCurrent(generation: generation) else { return false }
        persistedStorageKey = nil; boundToken = nil; _ = machine.onUnauthorized(); return true
    }
    private func removeIfTokenMatchesLocked(_ key: String, token: String) {
        if let cur = (try? store.load(storageKey: key)) ?? nil, cur.token == token { _ = try? store.remove(storageKey: key) }
    }
}
