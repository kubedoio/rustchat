import Foundation
import XCTest
@testable import RustChatLite

final class BackendTransportProbeTests: XCTestCase {
    private let fixtureToken = "fixture.token\"with\\chars"

    func testChallengeRoundtripEscapesTokenAndUsesActionKey() throws {
        let data = try WSSmokeProtocol.authenticationChallenge(seq: 7, token: fixtureToken)
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(json["action"] as? String, "authentication_challenge")
        XCTAssertEqual(json["seq"] as? Int, 7)
        XCTAssertEqual((json["data"] as? [String: Any])?["token"] as? String, fixtureToken)
        let raw = try XCTUnwrap(String(data: data, encoding: .utf8))
        XCTAssertTrue(raw.contains("\"action\""))
        XCTAssertFalse(raw.contains(fixtureToken))
    }

    func testClassifyServerFramesAndNeverLeakTokenInDescriptions() throws {
        XCTAssertEqual(WSSmokeProtocol.classify("{\"status\":\"OK\",\"seq_reply\":7}"), .authOk(seqReply: 7))
        XCTAssertEqual(
            WSSmokeProtocol.classify("{\"status\":\"FAIL\",\"seq_reply\":7,\"error\":\"Invalid token\"}"),
            .authFail(seqReply: 7)
        )
        XCTAssertEqual(WSSmokeProtocol.classify("{\"event\":\"hello\",\"seq\":0,\"extra\":[1,2]}"), .hello)
        XCTAssertEqual(WSSmokeProtocol.classify("not json"), .other)
        XCTAssertEqual(WSSmokeProtocol.classify("[1,2,3]"), .other)
        XCTAssertEqual(WSSmokeProtocol.classify("{\"action\":\"authentication_challenge\"}"), .other)
        XCTAssertEqual(WSSmokeProtocol.classify("{\"event\":\"typing\"}"), .other)
        XCTAssertEqual(WSSmokeProtocol.classify("{\"status\":\"MAYBE\",\"seq_reply\":1}"), .other)
        XCTAssertEqual(WSSmokeProtocol.classify("{\"status\":\"OK\",\"seq_reply\":null}"), .authOk(seqReply: -1))
        XCTAssertFalse(String(describing: WSSmokeProtocol.Frame.authFail(seqReply: 7)).contains(fixtureToken))
        XCTAssertFalse(String(describing: WSSmokeProtocol.self).contains(fixtureToken))
        let nonChallenge = try JSONSerialization.data(withJSONObject: ["status": "OK", "seq_reply": 7])
        XCTAssertFalse(String(decoding: nonChallenge, as: UTF8.self).contains(fixtureToken))
    }

    func testBearerRequestAndURLConstruction() throws {
        let base = "https://example.invalid:8443/"
        let usersReq = WSSmokeProtocol.bearerRequest(
            try WSSmokeProtocol.httpURL(from: base, path: "/api/v4/users/me"), token: fixtureToken
        )
        XCTAssertEqual(usersReq.value(forHTTPHeaderField: "Authorization"), "Bearer \(fixtureToken)")
        XCTAssertNil(usersReq.url?.query)
        XCTAssertFalse(usersReq.url?.absoluteString.contains(fixtureToken) ?? true)

        let configURL = try WSSmokeProtocol.httpURL(
            from: base, path: "/api/v4/config/client", queryItems: [URLQueryItem(name: "format", value: "old")]
        )
        let configReq = WSSmokeProtocol.bearerRequest(configURL, token: fixtureToken)
        XCTAssertEqual(configReq.value(forHTTPHeaderField: "Authorization"), "Bearer \(fixtureToken)")
        XCTAssertEqual(configReq.url?.query, "format=old")
        XCTAssertFalse(configReq.url?.absoluteString.contains(fixtureToken) ?? true)

        let wsHTTPS = try WSSmokeProtocol.webSocketURL(from: "https://example.invalid:8443/base/")
        XCTAssertEqual(wsHTTPS.absoluteString, "wss://example.invalid:8443/base/api/v4/websocket")
        let wsHTTP = try WSSmokeProtocol.webSocketURL(from: "http://127.0.0.1:8065")
        XCTAssertEqual(wsHTTP.absoluteString, "ws://127.0.0.1:8065/api/v4/websocket")
        XCTAssertThrowsError(try WSSmokeProtocol.webSocketURL(from: "https://user:pw@example.invalid"))
        XCTAssertThrowsError(try WSSmokeProtocol.webSocketURL(from: "ftp://example.invalid"))
    }

    func testSmokeClientConfigOldFormat() async throws {
        let (base, token) = try smokeEnvironment()
        let session = makeEphemeralSession()
        defer { session.finishTasksAndInvalidate() }
        let url = try WSSmokeProtocol.httpURL(
            from: base, path: "/api/v4/config/client", queryItems: [URLQueryItem(name: "format", value: "old")]
        )
        let (data, response) = try await session.data(for: WSSmokeProtocol.bearerRequest(url, token: token))
        let http = try XCTUnwrap(response as? HTTPURLResponse)
        guard http.statusCode == 200 else {
            XCTFail("config/client returned HTTP \(http.statusCode)")
            return
        }
        let dict = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        XCTAssertFalse(dict?.isEmpty ?? true)
    }

    func testSmokeUsersMeParsesThroughRustFFI() async throws {
        let (base, token) = try smokeEnvironment()
        let session = makeEphemeralSession()
        defer { session.finishTasksAndInvalidate() }
        let url = try WSSmokeProtocol.httpURL(from: base, path: "/api/v4/users/me")
        let (data, response) = try await session.data(for: WSSmokeProtocol.bearerRequest(url, token: token))
        let http = try XCTUnwrap(response as? HTTPURLResponse)
        guard http.statusCode == 200 else {
            XCTFail("users/me returned HTTP \(http.statusCode)")
            return
        }
        let user = try parseUser(bytes: data)
        XCTAssertFalse(user.id.isEmpty)
        XCTAssertFalse(user.username.isEmpty)
        XCTAssertEqual(user.id, user.id.lowercased())
    }

    func testSmokeWebSocketHeaderAuthReceivesHello() async throws {
        let (base, token) = try smokeEnvironment()
        let session = makeEphemeralSession()
        defer { session.finishTasksAndInvalidate() }
        let wsURL = try WSSmokeProtocol.webSocketURL(from: base)
        let task = session.webSocketTask(with: WSSmokeProtocol.bearerRequest(wsURL, token: token))
        defer { task.cancel(with: .normalClosure, reason: nil) }
        task.resume()
        let text = try await receiveText(task, seconds: 10)
        XCTAssertEqual(WSSmokeProtocol.classify(text), .hello)
    }

    func testSmokeWebSocketChallengeAuthReceivesHello() async throws {
        let (base, token) = try smokeEnvironment()
        let session = makeEphemeralSession()
        defer { session.finishTasksAndInvalidate() }
        let wsURL = try WSSmokeProtocol.webSocketURL(from: base)
        let request = URLRequest(url: wsURL)
        XCTAssertNil(request.value(forHTTPHeaderField: "Authorization"))
        let task = session.webSocketTask(with: request)
        defer { task.cancel(with: .normalClosure, reason: nil) }
        task.resume()
        let challengeData = try WSSmokeProtocol.authenticationChallenge(seq: 7, token: token)
        let challenge = try XCTUnwrap(String(data: challengeData, encoding: .utf8))
        try await withTimeout(seconds: 15, onTimeout: { task.cancel(with: .normalClosure, reason: nil) }) {
            try await task.send(.string(challenge))
            for _ in 0..<5 {
                let frame = try await task.receive()
                guard case .string(let text) = frame else { continue }
                switch WSSmokeProtocol.classify(text) {
                case .authOk(let seqReply):
                    if seqReply != 7 { throw SmokeProbeError.unexpectedFrame }
                case .hello:
                    return
                case .authFail:
                    throw SmokeProbeError.authRejected
                case .other:
                    continue
                }
            }
            throw SmokeProbeError.helloNotReceived
        }
    }

    /// LITE_SMOKE_TOKEN must be a JWT session access token (WS validate_auth_token rejects PATs).
    /// Run via SIMCTL_CHILD_ so xcodebuild forwards env into the simulator test runner:
    /// SIMCTL_CHILD_LITE_SMOKE_BASE_URL=http://127.0.0.1:8065 SIMCTL_CHILD_LITE_SMOKE_TOKEN=<jwt> \
    /// xcodebuild -project RustChatLite.xcodeproj -scheme RustChatLite \
    /// -destination 'platform=iOS Simulator,id=<sim-id>' CODE_SIGNING_ALLOWED=NO test
    /// Use https:// or http://127.0.0.1 / http://localhost to avoid ATS cleartext blocks.
    private func smokeEnvironment() throws -> (base: String, token: String) {
        let env = ProcessInfo.processInfo.environment
        let base = (env["LITE_SMOKE_BASE_URL"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let token = (env["LITE_SMOKE_TOKEN"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !base.isEmpty, !token.isEmpty else { throw XCTSkip("LITE_SMOKE_* not set") }
        return (base, token)
    }

    private func makeEphemeralSession() -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 10
        config.timeoutIntervalForResource = 20
        config.urlCache = nil
        config.httpCookieStorage = nil
        return URLSession(configuration: config)
    }

    private func receiveText(_ task: URLSessionWebSocketTask, seconds: UInt64) async throws -> String {
        try await withTimeout(seconds: seconds, onTimeout: { task.cancel(with: .normalClosure, reason: nil) }) {
            let message = try await task.receive()
            guard case .string(let text) = message else { throw SmokeProbeError.unexpectedFrame }
            return text
        }
    }
}

private struct SmokeTimeoutError: Error {}

private enum SmokeProbeError: Error {
    case invalidBaseURL, unexpectedFrame, authRejected, helloNotReceived
}

private func withTimeout<T: Sendable>(
    seconds: UInt64,
    onTimeout: @escaping @Sendable () -> Void = {},
    _ operation: @escaping @Sendable () async throws -> T
) async throws -> T {
    return try await withThrowingTaskGroup(of: T.self) { group in
        group.addTask { try await operation() }
        group.addTask {
            try await Task.sleep(nanoseconds: seconds * 1_000_000_000)
            onTimeout()
            throw SmokeTimeoutError()
        }
        defer { group.cancelAll() }
        guard let value = try await group.next() else { throw SmokeTimeoutError() }
        return value
    }
}

private enum WSSmokeProtocol {
    enum Frame: Equatable {
        case authOk(seqReply: Int), authFail(seqReply: Int), hello, other
    }

    static func authenticationChallenge(seq: Int, token: String) throws -> Data {
        try JSONSerialization.data(withJSONObject: [
            "action": "authentication_challenge", "seq": seq, "data": ["token": token],
        ])
    }

    static func classify(_ text: String) -> Frame {
        guard let data = text.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data),
              let dict = object as? [String: Any]
        else { return .other }
        let seqReply = (dict["seq_reply"] as? Int) ?? -1
        if let status = dict["status"] as? String {
            switch status {
            case "OK": return .authOk(seqReply: seqReply)
            case "FAIL": return .authFail(seqReply: seqReply)
            default: return .other
            }
        }
        return dict["event"] as? String == "hello" ? .hello : .other
    }

    static func bearerRequest(_ url: URL, token: String) -> URLRequest {
        var request = URLRequest(url: url)
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        return request
    }

    static func httpURL(from base: String, path: String, queryItems: [URLQueryItem]? = nil) throws -> URL {
        var comps = try validatedComponents(base)
        comps.path = trimmedPath(comps.path) + path
        comps.queryItems = queryItems
        return try finalizedURL(comps)
    }

    static func webSocketURL(from base: String) throws -> URL {
        var comps = try validatedComponents(base)
        comps.scheme = comps.scheme?.lowercased() == "https" ? "wss" : "ws"
        comps.path = trimmedPath(comps.path) + "/api/v4/websocket"
        return try finalizedURL(comps)
    }

    private static func validatedComponents(_ base: String) throws -> URLComponents {
        guard let comps = URLComponents(string: base),
              let scheme = comps.scheme?.lowercased(),
              scheme == "http" || scheme == "https", comps.host != nil,
              comps.user == nil, comps.password == nil
        else { throw SmokeProbeError.invalidBaseURL }
        return comps
    }

    private static func trimmedPath(_ path: String) -> String {
        path.hasSuffix("/") ? String(path.dropLast()) : path
    }

    private static func finalizedURL(_ comps: URLComponents) throws -> URL {
        var copy = comps
        copy.fragment = nil
        guard let url = copy.url else { throw SmokeProbeError.invalidBaseURL }
        return url
    }
}
