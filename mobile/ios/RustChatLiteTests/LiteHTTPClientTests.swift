import Foundation
import XCTest
@testable import RustChatLite

final class LiteHTTPClientTests: XCTestCase {
    override func setUp() { super.setUp(); Self.resetMock() }
    override func tearDown() { Self.resetMock(); super.tearDown() }

    func testBearerHeaderNotInURLAndCookiesCacheDisabledAndSetCookieStripped() async throws {
        let base = URLSessionConfiguration.ephemeral
        let client = Self.makeMockClient(extraConfig: base)
        MockHTTPProtocol.handler = { _ in MockSpec(status: 200, headers: ["Set-Cookie": "session=secret", "X-Test": "yes", "Authorization": "echo"], body: Data("{\"ok\":true}".utf8)) }
        let reply = try await client.get("https://example.com/api/v4/config/client?format=old", token: "jwt-marker-abc", maxBytes: 65_536)
        XCTAssertEqual(reply.status, 200)
        XCTAssertNil(reply.header("set-cookie")); XCTAssertNil(reply.header("AUTHORIZATION"))
        XCTAssertEqual(reply.header("X-Test"), "yes")
        XCTAssertEqual(String(data: reply.body, encoding: .utf8), "{\"ok\":true}")
        XCTAssertFalse(String(describing: reply).contains("jwt-marker"))
        let sent = try XCTUnwrap(MockHTTPProtocol.snapshot().first)
        XCTAssertEqual(sent.value(forHTTPHeaderField: "Authorization"), "Bearer jwt-marker-abc")
        XCTAssertFalse(sent.url?.absoluteString.contains("jwt-marker-abc") ?? true)
        XCTAssertNil(sent.value(forHTTPHeaderField: "Cookie"))
        let cfg = client.session.configuration
        XCTAssertNil(cfg.httpCookieStorage); XCTAssertNil(cfg.urlCache)
        XCTAssertFalse(cfg.httpShouldSetCookies); XCTAssertFalse(cfg.waitsForConnectivity)
        XCTAssertEqual(cfg.timeoutIntervalForRequest, 15)
        XCTAssertEqual(cfg.timeoutIntervalForResource, 45)
        XCTAssertEqual(cfg.httpMaximumConnectionsPerHost, 6)
        XCTAssertNotNil(base.urlCache, "caller's configuration must not be mutated")
        XCTAssertTrue(cfg.protocolClasses?.contains(where: { $0 is MockHTTPProtocol.Type }) ?? false)
        XCTAssertNil(client.session.delegate)
    }

    func testRedirectNotFollowedAndCompletionHandlerReturnsNil() async throws {
        let client = Self.makeMockClient()
        let origin = "https://example.com/api/v4/users/me"
        MockHTTPProtocol.handler = { request in
            request.url?.absoluteString == origin
                ? MockSpec(status: 302, headers: ["Location": "https://example.com/redirected"], body: Data("moved".utf8))
                : MockSpec(status: 200, body: Data("followed".utf8))
        }
        let reply = try await client.get(origin, maxBytes: 1024)
        XCTAssertEqual(reply.status, 302)
        XCTAssertEqual(reply.body, Data("moved".utf8))
        XCTAssertEqual(MockHTTPProtocol.snapshot().count, 1)
        let session = URLSession(configuration: .ephemeral)
        defer { session.finishTasksAndInvalidate() }
        let url = try XCTUnwrap(URL(string: origin))
        let http = try XCTUnwrap(HTTPURLResponse(url: url, statusCode: 302, httpVersion: nil, headerFields: nil))
        var called = false
        var nextRequest: URLRequest? = URLRequest(url: url)
        let blocker = LiteRedirectBlocker()
        blocker.urlSession(session, task: session.dataTask(with: url), willPerformHTTPRedirection: http, newRequest: URLRequest(url: url)) {
            called = true; nextRequest = $0
        }
        XCTAssertTrue(called)
        XCTAssertNil(nextRequest)
    }

    func testExactBodyCapAndOverCapAndGlobalCeiling() async throws {
        let client = Self.makeMockClient()
        MockHTTPProtocol.handler = { _ in MockSpec(status: 200, body: Data(count: 65_536)) }
        let exact = try await client.get("https://example.com/a", maxBytes: 65_536)
        XCTAssertEqual(exact.body.count, 65_536)
        MockHTTPProtocol.handler = { _ in MockSpec(status: 200, body: Data(count: 65_537)) }
        await Self.assertHTTPError(.bodyTooLarge) { _ = try await client.get("https://example.com/a", maxBytes: 65_536) }
        let before = MockHTTPProtocol.snapshot().count
        for bad in [0, -1, LiteHTTPClient.maxResponseBytes + 1] {
            await Self.assertHTTPError(.invalidLimit) { _ = try await client.get("https://example.com/a", maxBytes: bad) }
        }
        await Self.assertHTTPError(.bodyTooLarge) {
            _ = try await client.postJSON("https://example.com/a", body: Data(count: 8 * 1024 * 1024 + 1), maxBytes: 1024)
        }
        await Self.assertHTTPError(.invalidURL) { _ = try await client.get("https://u:p@example.com/x", maxBytes: 100) }
        await Self.assertHTTPError(.invalidURL) { _ = try await client.get("ftp://example.com/x", maxBytes: 100) }
        var streamReq = URLRequest(url: try XCTUnwrap(URL(string: "https://example.com/s"))); streamReq.httpBodyStream = InputStream(data: Data("{}".utf8))
        await Self.assertHTTPError(.invalidURL) { _ = try await client.fetch(streamReq, maxBytes: 1024) }
        XCTAssertEqual(MockHTTPProtocol.snapshot().count, before)
    }

    func testTokenValidationAndURLSafety() async throws {
        let client = Self.makeMockClient()
        MockHTTPProtocol.handler = { _ in MockSpec(status: 201, body: Data("{\"id\":\"ok\"}".utf8)) }
        for bad in ["", "bad token", "\n", String(repeating: "a", count: 4097)] {
            await Self.assertHTTPError(.invalidToken) { _ = try await client.get("https://example.com/x", token: bad, maxBytes: 1024) }
        }
        XCTAssertEqual(MockHTTPProtocol.snapshot().count, 0)
        let reply = try await client.postJSON("https://example.com/api/v4/posts", token: "tok-123", body: Data("{}".utf8), maxBytes: 4096)
        XCTAssertEqual(reply.status, 201)
        let sent = try XCTUnwrap(MockHTTPProtocol.snapshot().first)
        XCTAssertEqual(sent.httpMethod, "POST")
        XCTAssertEqual(sent.value(forHTTPHeaderField: "Content-Type"), "application/json; charset=utf-8")
        XCTAssertEqual(sent.value(forHTTPHeaderField: "Authorization"), "Bearer tok-123")
        XCTAssertEqual(sent.httpBody, Data("{}".utf8))
        MockHTTPProtocol.handler = { _ in throw URLError(.notConnectedToInternet) }
        do { _ = try await client.get("https://example.com/offline", maxBytes: 1024); XCTFail("Expected URLError") } catch let error as URLError {
            XCTAssertEqual(error.code, .notConnectedToInternet)
        } catch { XCTFail("Unexpected error") }
    }

    func testOptInLiveBackendSmoke() async throws {
        let env = ProcessInfo.processInfo.environment
        let base = (env["LITE_SMOKE_BASE_URL"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let token = (env["LITE_SMOKE_TOKEN"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !base.isEmpty, !token.isEmpty else { throw XCTSkip("LITE_SMOKE_* not set") }
        let root = base.hasSuffix("/") ? String(base.dropLast()) : base
        let client = LiteHTTPClient()
        let config = try await client.get("\(root)/api/v4/config/client?format=old", token: token, maxBytes: 65_536)
        XCTAssertEqual(config.status, 200)
        let dict = try JSONSerialization.jsonObject(with: config.body) as? [String: Any]
        XCTAssertFalse(dict?.isEmpty ?? true)
        let me = try await client.get("\(root)/api/v4/users/me", token: token, maxBytes: 65_536)
        XCTAssertEqual(me.status, 200)
        let user = try parseUser(bytes: me.body)
        XCTAssertEqual(user.id.count, 26)
        XCTAssertEqual(user.id, user.id.lowercased())
    }

    private static func makeMockClient(extraConfig: URLSessionConfiguration? = nil) -> LiteHTTPClient {
        let config = extraConfig ?? .ephemeral; config.protocolClasses = [MockHTTPProtocol.self]
        return LiteHTTPClient(configuration: config)
    }

    private static func resetMock() {
        MockHTTPProtocol.lock.lock(); MockHTTPProtocol.handler = nil; MockHTTPProtocol.requests = []; MockHTTPProtocol.lock.unlock()
    }

    private static func assertHTTPError(_ expected: HTTPClientError, _ body: () async throws -> Void) async {
        do { try await body(); XCTFail("Expected \(expected)") } catch let error as HTTPClientError {
            XCTAssertEqual(error, expected)
        } catch { XCTFail("Unexpected error: \(error)") }
    }
}

struct MockSpec { let status: Int; var headers: [String: String] = [:]; let body: Data }

final class MockHTTPProtocol: URLProtocol {
    static let lock = NSLock()
    static var handler: ((URLRequest) throws -> MockSpec)?
    static var requests: [URLRequest] = []

    static func snapshot() -> [URLRequest] { lock.lock(); defer { lock.unlock() }; return requests }
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        var recorded = request
        if recorded.httpBody == nil, let stream = request.httpBodyStream {
            stream.open()
            defer { stream.close() }
            var data = Data()
            var buffer = [UInt8](repeating: 0, count: 4096)
            for _ in 0..<2_048 {
                let n = stream.read(&buffer, maxLength: buffer.count)
                if n <= 0 { break }
                data.append(&buffer, count: n)
            }
            recorded.httpBody = data
        }
        Self.lock.lock(); Self.requests.append(recorded); let handler = Self.handler; Self.lock.unlock()
        do {
            guard let handler = handler else { throw URLError(.cancelled) }
            let spec = try handler(recorded)
            guard let url = request.url,
                  let response = HTTPURLResponse(url: url, statusCode: spec.status, httpVersion: "HTTP/1.1", headerFields: spec.headers)
            else { throw URLError(.badURL) }
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            var offset = 0
            while offset < spec.body.count {
                let end = min(offset + 16_384, spec.body.count)
                client?.urlProtocol(self, didLoad: spec.body.subdata(in: offset..<end))
                offset = end
            }
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }
}
