import Foundation

struct HTTPReply: CustomStringConvertible {
    let status: Int
    let body: Data
    let headers: [String: String]
    var description: String { "HTTPReply(status: \(status), bytes: \(body.count))" }
    func header(_ name: String) -> String? { headers[name.lowercased()] }
}

enum HTTPClientError: Error, Equatable {
    case invalidURL, invalidLimit, bodyTooLarge, invalidResponse, invalidToken
}

final class LiteRedirectBlocker: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

final class LiteHTTPClient {
    static let maxResponseBytes = 4 * 1024 * 1024
    static let maxRequestBytes = 8 * 1024 * 1024
    let session: URLSession
    private let redirectBlocker = LiteRedirectBlocker()

    init(configuration: URLSessionConfiguration = .ephemeral) {
        let config = (configuration.copy(with: nil) as? URLSessionConfiguration) ?? .ephemeral
        config.protocolClasses = configuration.protocolClasses
        config.urlCache = nil
        config.httpCookieStorage = nil
        config.httpShouldSetCookies = false
        config.timeoutIntervalForRequest = 15
        config.timeoutIntervalForResource = 45
        config.httpMaximumConnectionsPerHost = 6
        config.waitsForConnectivity = false
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        session = URLSession(configuration: config, delegate: nil, delegateQueue: nil)
    }

    deinit { session.finishTasksAndInvalidate() }

    func fetch(_ request: URLRequest, maxBytes: Int) async throws -> HTTPReply {
        guard maxBytes > 0, maxBytes <= Self.maxResponseBytes else { throw HTTPClientError.invalidLimit }
        guard (request.httpBody?.count ?? 0) <= Self.maxRequestBytes else { throw HTTPClientError.bodyTooLarge }
        guard request.httpBodyStream == nil else { throw HTTPClientError.invalidURL } // stream bodies unsupported; use httpBody
        guard let url = request.url, let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https",
              url.host != nil, url.user == nil, url.password == nil else { throw HTTPClientError.invalidURL }
        var safeRequest = request
        safeRequest.setValue(nil, forHTTPHeaderField: "Cookie")
        let (stream, response) = try await session.bytes(for: safeRequest, delegate: redirectBlocker)
        guard let http = response as? HTTPURLResponse else { throw HTTPClientError.invalidResponse }
        var body = Data()
        body.reserveCapacity(min(maxBytes, 65_536))
        for try await byte in stream {
            if body.count >= maxBytes { throw HTTPClientError.bodyTooLarge }
            body.append(byte)
        }
        var headers: [String: String] = [:]
        for (key, value) in http.allHeaderFields {
            guard let name = (key as? String)?.lowercased(), name != "set-cookie", name != "authorization", name != "cookie",
                  let text = value as? String else { continue }
            headers[name] = text
        }
        return HTTPReply(status: http.statusCode, body: body, headers: headers)
    }

    func get(_ urlString: String, token: String? = nil, maxBytes: Int) async throws -> HTTPReply {
        var request = try Self.request(urlString: urlString, token: token)
        request.httpMethod = "GET"
        return try await fetch(request, maxBytes: maxBytes)
    }

    func postJSON(_ urlString: String, token: String? = nil, body: Data, maxBytes: Int) async throws -> HTTPReply {
        var request = try Self.request(urlString: urlString, token: token)
        request.httpMethod = "POST"
        request.httpBody = body
        request.setValue("application/json; charset=utf-8", forHTTPHeaderField: "Content-Type")
        return try await fetch(request, maxBytes: maxBytes)
    }

    private static func request(urlString: String, token: String?) throws -> URLRequest {
        guard let url = URL(string: urlString) else { throw HTTPClientError.invalidURL }
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let token = token {
            guard !token.isEmpty, token.count <= 4096,
                  token.unicodeScalars.allSatisfy({ $0.value >= 0x21 && $0.value <= 0x7E }) else { throw HTTPClientError.invalidToken }
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        return request
    }
}
