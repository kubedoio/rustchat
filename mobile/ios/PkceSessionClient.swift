import CryptoKit
import Foundation
import Security

struct PkcePair: CustomStringConvertible, CustomDebugStringConvertible {
    let verifier: String, challenge: String, state: String
    var description: String { "PkcePair(<redacted>)" }
    var debugDescription: String { description }
}

enum PkceGenerator {
    static func makePair() throws -> PkcePair {
        let verifier = b64url(try random32()), state = b64url(try random32())
        return PkcePair(verifier: verifier, challenge: s256(verifier), state: state)
    }
    static func s256(_ verifier: String) -> String { b64url(Data(SHA256.hash(data: Data(verifier.utf8)))) }
    private static func b64url(_ data: Data) -> String {
        data.base64EncodedString().replacingOccurrences(of: "+", with: "-").replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
    }
    private static func random32() throws -> Data {
        var bytes = [UInt8](repeating: 0, count: 32)
        let status = bytes.withUnsafeMutableBytes { SecRandomCopyBytes(kSecRandomDefault, 32, $0.baseAddress!) }
        guard status == errSecSuccess else { throw PkceClientError(kind: "csprng") }
        return Data(bytes)
    }
}

struct PkceClientError: Error, Equatable, CustomStringConvertible, CustomDebugStringConvertible {
    let kind: String
    var description: String { "pkce error: \(kind)" }
    var debugDescription: String { description }
}

final class PkceSessionClient: CustomStringConvertible {
    private static let maxBody = 65_536
    private struct Pending { let attemptId: Int64; let origin: String; let pair: PkcePair }
    private let store: SessionKeychainStore
    private let machine: FfiSessionMachine
    private let transport: SessionHTTPTransport
    private let allowInsecureLocal: Bool
    private let saveSession: (StoredSession) throws -> Void
    private let lock = NSLock()
    private var pending: Pending?
    private var persistedStorageKey: String?
    var description: String { "PkceSessionClient(pending: \(hasPendingFlow()))" }

    init(store: SessionKeychainStore, machine: FfiSessionMachine = FfiSessionMachine(),
         transport: SessionHTTPTransport = LiteSessionTransport(), allowInsecureLocal: Bool = false,
         storeSaver: ((StoredSession) throws -> Void)? = nil) {
        self.store = store; self.machine = machine; self.transport = transport
        self.allowInsecureLocal = allowInsecureLocal; self.saveSession = storeSaver ?? { try store.save($0) }
    }
    private func locked<T>(_ body: () throws -> T) rethrows -> T { lock.lock(); defer { lock.unlock() }; return try body() }

    func begin(serverUrl: String, providerKey: String) throws -> String {
        guard let origin = try? canonicalServerOrigin(input: serverUrl, allowInsecureLocal: allowInsecureLocal) else { throw PkceClientError(kind: "invalid_origin") }
        let pair = try PkceGenerator.makePair()
        guard let path = try? authMobileOauthLoginPath(providerKey: providerKey, state: pair.state, codeChallenge: pair.challenge), path.hasPrefix("/") else { throw PkceClientError(kind: "invalid_provider") }
        let started = locked { () -> Bool in
            guard let attempt = try? machine.beginLogin(origin: origin, allowInsecureLocal: allowInsecureLocal) else { return false }
            pending = Pending(attemptId: attempt, origin: origin, pair: pair); return true
        }
        guard started else { throw PkceClientError(kind: "begin_failed") }
        return origin + path
    }

    func cancel(attemptId: Int64) {
        lock.lock(); if pending?.attemptId == attemptId { pending = nil }; lock.unlock()
        _ = machine.cancelLogin(attemptId: attemptId)
    }
    func activeAttemptId() -> Int64? { locked { pending?.attemptId } }
    func hasPendingFlow() -> Bool { locked { pending != nil } }

    func handleRedirect(_ redirectUrl: String) async throws -> AuthLoginResult {
        guard let p = locked({ pending }) else { throw PkceClientError(kind: "no_pending_flow") }
        guard var code = try? authParseMobileOauthCallback(redirectUrl: redirectUrl, expectedOrigin: p.origin, allowInsecureLocal: allowInsecureLocal) else { throw PkceClientError(kind: "invalid_callback") }
        defer { code = "" }
        guard locked({ () -> Bool in guard pending?.attemptId == p.attemptId else { return false }; pending = nil; return true }) else { throw PkceClientError(kind: "superseded_attempt") }
        do {
            guard let body = try? authSsoExchangeBody(loginCode: code, codeVerifier: p.pair.verifier, state: p.pair.state) else { throw PkceClientError(kind: "invalid_request") }
            let res = try await transport.postJSON("\(p.origin)/api/v4/users/login/sso/code-exchange", token: nil, body: body, maxBytes: Self.maxBody)
            let hs = classifyHttpStatus(status: Int64(res.status), retryAfterHeader: res.header("Retry-After"), compatHeader: res.header("x-mm-compat"))
            guard hs.ok else { throw PkceClientError(kind: hs.kind) }
            guard let token = try? authSsoTokenFromResponse(bytes: res.body) else { throw PkceClientError(kind: "malformed_response") }
            let me: HTTPReply
            do { me = try await transport.get("\(p.origin)/api/v4/users/me", token: token, maxBytes: Self.maxBody) }
            catch { if error is CancellationError { throw error }; throw PkceClientError(kind: "network") }
            let meHs = classifyHttpStatus(status: Int64(me.status), retryAfterHeader: me.header("Retry-After"), compatHeader: me.header("x-mm-compat"))
            guard meHs.ok else { throw PkceClientError(kind: meHs.kind) }
            guard let user = try? parseUser(bytes: me.body) else { throw PkceClientError(kind: "malformed_response") }
            return try locked { () throws -> AuthLoginResult in
                guard let ns = try? machine.completeLogin(attemptId: p.attemptId, userId: user.id) else { throw PkceClientError(kind: "cancelled") }
                let genAfter = machine.snapshot().generation
                do { try saveSession(StoredSession(storageKey: ns.storageKey, origin: ns.origin, userId: user.id, token: token)) }
                catch {
                    _ = machine.logout(serverRevocationConfirmed: false); persistedStorageKey = nil
                    throw PkceClientError(kind: "storage_unavailable")
                }
                persistedStorageKey = ns.storageKey
                if machine.snapshot().phase != "active" || !machine.isGenerationCurrent(generation: genAfter) {
                    if ((try? store.load(storageKey: ns.storageKey)) ?? nil)?.token == token { try? store.remove(storageKey: ns.storageKey) }
                    persistedStorageKey = nil; _ = machine.logout(serverRevocationConfirmed: false)
                    throw PkceClientError(kind: "cancelled")
                }
                return AuthLoginResult(userId: user.id, username: user.username, storageKey: ns.storageKey)
            }
        } catch {
            _ = machine.cancelLogin(attemptId: p.attemptId)
            if error is CancellationError || Task.isCancelled { throw CancellationError() }
            throw (error as? PkceClientError) ?? PkceClientError(kind: "network")
        }
    }

    func logout() async -> AuthLogoutResult {
        let captured = locked { () -> (StoredSession?, Int64) in ((try? store.active()) ?? nil, machine.snapshot().generation) }
        var confirmed = false
        if let saved = captured.0, let origin = try? canonicalServerOrigin(input: saved.origin, allowInsecureLocal: allowInsecureLocal),
           let r = try? await transport.postJSON("\(origin)/api/v4/users/logout", token: saved.token, body: Data("{}".utf8), maxBytes: Self.maxBody) {
            confirmed = classifyHttpStatus(status: Int64(r.status), retryAfterHeader: r.header("Retry-After"), compatHeader: r.header("x-mm-compat")).ok
        }
        // localCleared verifies the captured token is absent (or superseded by a newer token); remove/load errors report false.
        let cleared = locked { () -> Bool in
            var ok = false
            do {
                if let saved = captured.0 {
                    if (try store.load(storageKey: saved.storageKey))?.token == saved.token { try store.remove(storageKey: saved.storageKey) }
                    ok = try store.load(storageKey: saved.storageKey)?.token != saved.token
                } else { ok = try store.active() == nil }
            } catch { ok = false }
            if machine.isGenerationCurrent(generation: captured.1) { persistedStorageKey = nil; pending = nil; _ = machine.logout(serverRevocationConfirmed: confirmed) }
            return ok
        }
        return AuthLogoutResult(localCleared: cleared, serverRevocationConfirmed: confirmed)
    }
}
