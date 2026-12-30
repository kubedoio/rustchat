import Foundation
import XCTest
@testable import RustChatLite

private final class FakeWsConn: WsConnection {
    private var iterator: AsyncThrowingStream<String, Error>.AsyncIterator
    private let cont: AsyncThrowingStream<String, Error>.Continuation
    var closeStatusCode: Int64 = 0, closeCount = 0
    init(status: Int64 = 0) {
        var c: AsyncThrowingStream<String, Error>.Continuation?
        let s = AsyncThrowingStream<String, Error> { c = $0 }; cont = c!; closeStatusCode = status
        iterator = s.makeAsyncIterator()
    }
    func receive() async throws -> String { if let n = try await iterator.next() { return n }; throw CancellationError() }
    func close() { closeCount += 1; cont.finish() }
    func feed(_ s: String) { cont.yield(s) }
    func fail(_ e: Error) { cont.finish(throwing: e) }
}
private final class SocketHub {
    private let lock = NSLock()
    private var reqs: [URLRequest] = [], socks: [FakeWsConn] = []
    func open(_ r: URLRequest) -> WsConnection { lock.lock(); let s = FakeWsConn(); reqs.append(r); socks.append(s); lock.unlock(); return s }
    var requests: [URLRequest] { lock.lock(); defer { lock.unlock() }; return reqs }
    var all: [FakeWsConn] { lock.lock(); defer { lock.unlock() }; return socks }
}
private final class WsRec {
    private let lock = NSLock()
    private var ids: [String] = [], authN = 0
    func events(_ evs: [WsEventRecord]) { lock.lock(); ids += evs.compactMap { $0.post?.id }; lock.unlock() }
    func auth() { lock.lock(); authN += 1; lock.unlock() }
    var posted: [String] { lock.lock(); defer { lock.unlock() }; return ids }
    var authCount: Int { lock.lock(); defer { lock.unlock() }; return authN }
}
private final class Counter {
    private let lock = NSLock(); private var n = 0
    func inc() -> Int { lock.lock(); defer { lock.unlock() }; n += 1; return n }
    func value() -> Int { lock.lock(); defer { lock.unlock() }; return n }
}
private func awaitTrue(_ cond: @escaping () -> Bool, seconds: Double = 5) async -> Bool {
    let end = Date().addingTimeInterval(seconds)
    while Date() < end { if cond() { return true }; try? await Task.sleep(nanoseconds: 20_000_000) }
    return cond()
}

final class LiteWsSyncTests: XCTestCase {
    private let origin = "https://chat.example.com", token = ["fixture", "ws", "token"].joined(separator: "-"), cid = "11111111-2222-3333-4444-555555555555"
    private let chA = "huoo8q3h13ntfy8shhtm5amtwo", user = "q5ozsccp1jyotk5sg8izac69cc"
    private func pid(_ n: Int) -> String { try! normalizeId(id: UUID(uuidString: String(format: "00000000-0000-0000-0000-%012d", n))!.uuidString) }
    private func hello(_ seq: Int = 0) -> String { "{\"seq\":\(seq),\"event\":\"hello\",\"data\":{\"connection_id\":\"\(cid)\",\"server_version\":\"9.5.0\"}}" }
    private func posted(_ seq: Int, _ id: String) -> String {
        let p = "{\"id\":\"\(id)\",\"channel_id\":\"\(chA)\",\"user_id\":\"\(user)\",\"root_id\":\"\",\"message\":\"m\(seq)\",\"type\":\"\",\"create_at\":\(seq),\"update_at\":\(seq),\"delete_at\":0,\"is_pinned\":false}".replacingOccurrences(of: "\"", with: "\\\"")
        return "{\"seq\":\(seq),\"event\":\"posted\",\"data\":{\"post\":\"\(p)\",\"channel_type\":\"O\",\"sender_name\":\"u\"}}"
    }
    private func resync(_ seq: Int) -> String { "{\"event\":\"resync_required\",\"seq\":\(seq),\"data\":{\"reason\":\"queue_full\",\"connection_id\":\"\(cid)\"}}" }
    private func makeBridge(_ hub: SocketHub, _ rec: WsRec, loader: @escaping () async throws -> Void = {}) throws -> LiteWsSync {
        let eng = try FfiSyncEngine(origin: origin, userId: user, allowInsecureLocal: false)
        return try LiteWsSync(origin: origin, engine: eng, tokenProvider: { self.token }, onEvents: { rec.events($0) },
            onAuthRequired: { rec.auth() }, snapshotLoader: loader, openSocket: { hub.open($0) })
    }

    func testHeaderBearerAndHelloDedupPosted() async throws {
        let hub = SocketHub(), rec = WsRec(), b = try makeBridge(hub, rec); defer { b.close() }; b.startForeground()
        let opened = await awaitTrue { hub.all.count == 1 }; XCTAssertTrue(opened)
        let req = try XCTUnwrap(hub.requests.first); XCTAssertEqual(req.value(forHTTPHeaderField: "Authorization"), "Bearer \(token)"); XCTAssertEqual(req.url?.scheme, "wss")
        XCTAssertFalse(req.url?.absoluteString.contains(token) ?? true); XCTAssertNil(req.url?.query)
        hub.all[0].feed(hello())
        let connected = await awaitTrue { b.engine.phase() == "connected" }; XCTAssertTrue(connected)
        hub.all[0].feed(posted(2, pid(2))); hub.all[0].feed(posted(2, pid(2))); hub.all[0].feed(posted(3, pid(3)))
        let done = await awaitTrue { rec.posted.count == 2 }; XCTAssertTrue(done)
        XCTAssertEqual(rec.posted, [pid(2), pid(3)]); XCTAssertEqual(b.engine.cursorSeq(), 3)
    }

    func testBackgroundPausesAndForegroundResumesWithCursor() async throws {
        let hub = SocketHub(), rec = WsRec(), b = try makeBridge(hub, rec); defer { b.close() }; b.startForeground()
        let opened = await awaitTrue { hub.all.count == 1 }; XCTAssertTrue(opened)
        hub.all[0].feed(hello()); _ = await awaitTrue { b.engine.phase() == "connected" }
        hub.all[0].feed(posted(2, pid(2))); let c2 = await awaitTrue { b.engine.cursorSeq() == 2 }; XCTAssertTrue(c2)
        b.setForeground(false)
        let paused = await awaitTrue { b.engine.phase() == "paused" && hub.all[0].closeCount >= 1 }; XCTAssertTrue(paused)
        try await Task.sleep(nanoseconds: 250_000_000); XCTAssertEqual(hub.all.count, 1)
        b.setForeground(true)
        let reopened = await awaitTrue { hub.all.count == 2 }; XCTAssertTrue(reopened)
        let url = try XCTUnwrap(hub.requests.last?.url); let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        XCTAssertEqual(items.first(where: { $0.name == "sequence_number" })?.value, "2")
        XCTAssertEqual(items.first(where: { $0.name == "connection_id" })?.value, cid); XCTAssertNil(items.first(where: { $0.name == "token" }))
        hub.all[1].feed(hello(2)); _ = await awaitTrue { b.engine.phase() == "connected" }
        hub.all[1].feed(posted(2, pid(2))); hub.all[1].feed(posted(3, pid(3)))
        let done = await awaitTrue { rec.posted.count == 2 }; XCTAssertTrue(done)
        XCTAssertEqual(rec.posted, [pid(2), pid(3)]); XCTAssertEqual(b.engine.cursorSeq(), 3)
    }

    func testMissingTokenTerminal4001NeverReconnectBut1012Does() async throws {
        let hubNil = SocketHub(), recNil = WsRec()
        let engNil = try FfiSyncEngine(origin: origin, userId: user, allowInsecureLocal: false)
        let bNil = try LiteWsSync(origin: origin, engine: engNil, tokenProvider: { nil }, onAuthRequired: { recNil.auth() }, openSocket: { hubNil.open($0) })
        defer { bNil.close() }; bNil.startForeground()
        let nilAuth = await awaitTrue { recNil.authCount == 1 }; XCTAssertTrue(nilAuth)
        XCTAssertTrue(hubNil.requests.isEmpty); XCTAssertTrue(engNil.needsReauth()); XCTAssertEqual(engNil.phase(), "terminal_auth")

        let hub = SocketHub(), rec = WsRec(), b = try makeBridge(hub, rec); defer { b.close() }; b.startForeground()
        let op = await awaitTrue { hub.all.count == 1 }; XCTAssertTrue(op); hub.all[0].feed(hello()); _ = await awaitTrue { b.engine.phase() == "connected" }
        hub.all[0].fail(WsCloseError(code: 4001))
        let term = await awaitTrue { b.engine.needsReauth() && rec.authCount == 1 }; XCTAssertTrue(term); b.setForeground(false); b.setForeground(true); b.retryNow(); try await Task.sleep(nanoseconds: 450_000_000)
        XCTAssertEqual(hub.all.count, 1); XCTAssertEqual(rec.authCount, 1); XCTAssertEqual(b.engine.phase(), "terminal_auth")

        let hub2 = SocketHub(), rec2 = WsRec(), b2 = try makeBridge(hub2, rec2); defer { b2.close() }; b2.startForeground()
        let op2 = await awaitTrue { hub2.all.count == 1 }; XCTAssertTrue(op2)
        hub2.all[0].feed(hello()); _ = await awaitTrue { b2.engine.phase() == "connected" }
        hub2.all[0].fail(WsCloseError(code: 1012))
        let reconn = await awaitTrue { hub2.all.count == 2 }; XCTAssertTrue(reconn)
    }

    func testSnapshotThrowCoalesceAndBackgroundInterruptionClearsFlag() async throws {
        let hub = SocketHub(), rec = WsRec(), counter = Counter(), mode = Counter()
        let b = try makeBridge(hub, rec) {
            let n = counter.inc()
            if n == 1 { throw URLError(.cancelled) }
            if mode.value() == 0 { _ = mode.inc(); try await Task.sleep(nanoseconds: 350_000_000) }
        }
        defer { b.close() }; b.startForeground()
        let op = await awaitTrue { hub.all.count == 1 }; XCTAssertTrue(op); hub.all[0].feed(hello()); _ = await awaitTrue { b.engine.phase() == "connected" }
        hub.all[0].feed(resync(1)); let firstCleared = await awaitTrue { counter.value() == 1 && !b.engine.snapshotInFlight() }; XCTAssertTrue(firstCleared)
        hub.all[0].feed(resync(2))
        let secondStarted = await awaitTrue { counter.value() == 2 && b.engine.snapshotInFlight() }; XCTAssertTrue(secondStarted)
        hub.all[0].feed(resync(3)); b.setForeground(false)
        let bgCleared = await awaitTrue { !b.engine.snapshotInFlight() }; XCTAssertTrue(bgCleared); b.setForeground(true)
        let reopened = await awaitTrue { hub.all.count == 2 }; XCTAssertTrue(reopened); hub.all[1].feed(hello(3))
        let settled = await awaitTrue { counter.value() >= 3 && !b.engine.snapshotInFlight() && b.engine.phase() == "connected" }
        XCTAssertTrue(settled); XCTAssertFalse(b.engine.needsReauth())
    }
}
