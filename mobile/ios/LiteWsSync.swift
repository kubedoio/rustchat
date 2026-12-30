import Foundation
struct WsCloseError: Error { let code: Int64 }
protocol WsConnection: AnyObject {
    func receive() async throws -> String
    func close()
    var closeStatusCode: Int64 { get }
}
extension WsConnection { var closeStatusCode: Int64 { 0 } }
final class URLSessionWsConnection: WsConnection {
    private let task: URLSessionWebSocketTask
    var closeStatusCode: Int64 { Int64((task.response as? HTTPURLResponse)?.statusCode ?? 0) }
    init(task: URLSessionWebSocketTask) { self.task = task; task.resume() }
    func receive() async throws -> String {
        while true {
            do {
                switch try await task.receive() {
                case .string(let text): return text
                case .data: continue
                @unknown default: continue
                }
            } catch {
                let code = Int64(task.closeCode.rawValue)
                if code > 0 { throw WsCloseError(code: code) }; throw error
            }
        }
    }
    func close() { task.cancel(with: .normalClosure, reason: nil) }
}
final class LiteWsSync {
    let engine: FfiSyncEngine
    private let tokenProvider: () -> String?, onEventsCb: ([WsEventRecord]) -> Void, onAuthCb: () -> Void
    private let onPhaseCb: (String) -> Void, snapshotLoader: () async throws -> Void
    private let callbacksQueue: DispatchQueue, openSocket: (URLRequest) -> WsConnection, wsBase: String
    private var session: URLSession?, receiveTask: Task<Void, Never>?, timerTask: Task<Void, Never>?, socket: WsConnection?
    private let lock = NSLock()
    private var socketGen: UInt64 = 0, snapshotGen: UInt64 = 0, closed = false, authNotified = false, lastPhase: String

    init(origin: String, engine: FfiSyncEngine, tokenProvider: @escaping () -> String?, allowInsecureLocal: Bool = false,
         onEvents: @escaping ([WsEventRecord]) -> Void = { _ in }, onAuthRequired: @escaping () -> Void = {}, onPhase: @escaping (String) -> Void = { _ in },
         snapshotLoader: @escaping () async throws -> Void = {}, callbacksQueue: DispatchQueue = .main, openSocket: ((URLRequest) -> WsConnection)? = nil) throws {
        let canonical = try canonicalServerOrigin(input: origin, allowInsecureLocal: allowInsecureLocal)
        guard canonical.hasPrefix("https://") || canonical.hasPrefix("http://") else { throw FfiError.InvalidInput }
        wsBase = canonical.hasPrefix("https://") ? "wss://" + String(canonical.dropFirst(8)) : "ws://" + String(canonical.dropFirst(7))
        self.engine = engine; self.tokenProvider = tokenProvider; self.onEventsCb = onEvents; self.onAuthCb = onAuthRequired
        self.onPhaseCb = onPhase; self.snapshotLoader = snapshotLoader; self.callbacksQueue = callbacksQueue; self.lastPhase = engine.phase()
        if let openSocket = openSocket { self.openSocket = openSocket; session = nil }
        else {
            let cfg = URLSessionConfiguration.ephemeral
            cfg.urlCache = nil; cfg.httpCookieStorage = nil; cfg.httpShouldSetCookies = false
            let s = URLSession(configuration: cfg); session = s
            self.openSocket = { URLSessionWsConnection(task: s.webSocketTask(with: $0)) }
        }
    }
    private func locked<T>(_ body: () -> T) -> T { lock.lock(); defer { lock.unlock() }; return body() }
    func startForeground() { runEngine { engine.start() } }
    func retryNow() { runEngine { engine.retryNow() } }
    func stop() { runEngine { engine.stop() } }
    func setForeground(_ foreground: Bool) { if !foreground { locked { cancelTimerLocked() } }; runEngine { engine.setForeground(foreground: foreground) } }
    func close() {
        let s: URLSession? = locked {
            guard !closed else { return nil }; closed = true; _ = engine.stop(); cancelTimerLocked(); closeSocketLocked()
            let old = session; session = nil; return old
        }
        s?.finishTasksAndInvalidate()
    }
    private func cancelTimerLocked() { timerTask?.cancel(); timerTask = nil }
    private func closeSocketLocked() {
        socketGen += 1; snapshotGen += 1; receiveTask?.cancel(); receiveTask = nil; socket?.close(); socket = nil
    }
    private func openSocketLocked() -> FfiSyncBatch? {
        socketGen += 1; receiveTask?.cancel(); socket?.close(); socket = nil
        guard let token = tokenProvider(), !token.isEmpty, let url = URL(string: wsBase + engine.connectPath()) else { return engine.onUnauthorized() }
        var req = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        let conn = openSocket(req), gen = socketGen; socket = conn
        receiveTask = Task { [weak self] in await self?.receiveLoop(conn: conn, gen: gen) }
        return nil
    }
    private func runEngine(gen: UInt64? = nil, expectedSnap: UInt64? = nil, clearSocket: Bool = false, _ block: () -> FfiSyncBatch) {
        var events: [WsEventRecord] = [], phase: String?, auth = false
        locked {
            guard !closed, gen == nil || gen == socketGen, expectedSnap == nil || expectedSnap == snapshotGen else { return }
            if clearSocket { socket = nil; receiveTask?.cancel(); receiveTask = nil; snapshotGen += 1 }
            var queue = [block()], idx = 0
            while idx < queue.count {
                let b = queue[idx]; idx += 1; events.append(contentsOf: b.events)
                if b.effects.contains(where: { $0.kind == "auth_required" }) && !authNotified { authNotified = true; auth = true }
                for e in b.effects {
                    switch e.kind {
                    case "connect": if let more = openSocketLocked() { queue.append(more) }
                    case "disconnect", "auth_required":
                        cancelTimerLocked(); closeSocketLocked()
                        if engine.snapshotInFlight() { _ = engine.onClosed(code: 1000) }
                    case "schedule_reconnect":
                        cancelTimerLocked()
                        if let epoch = e.epoch {
                            let ns = UInt64(max(0, e.delayMs ?? 500)) * 1_000_000
                            timerTask = Task { [weak self] in
                                try? await Task.sleep(nanoseconds: ns); guard !Task.isCancelled, let self = self else { return }
                                self.runEngine { self.engine.onReconnectTimer(epoch: epoch) }
                            }
                        }
                    case "refresh_snapshot":
                        snapshotGen += 1; let snap = snapshotGen
                        Task { [weak self] in
                            guard let self = self else { return }
                            do { try await self.snapshotLoader() } catch { }
                            self.runEngine(expectedSnap: snap) { self.engine.onSnapshotComplete() }
                        }
                    default: break
                    }
                }
            }
            let p = engine.phase(); if p != lastPhase { lastPhase = p; phase = p }
            let evCb = onEventsCb, phCb = onPhaseCb, authCb = onAuthCb
            callbacksQueue.async {
                if !events.isEmpty { evCb(events) }; if let phase = phase { phCb(phase) }; if auth { authCb() }
            }
        }
    }
    private func receiveLoop(conn: WsConnection, gen: UInt64) async {
        do {
            while !Task.isCancelled {
                let text = try await conn.receive(); if Task.isCancelled { return }; handleText(text, gen: gen)
            }
        } catch {
            if Task.isCancelled || error is CancellationError { return }
            runEngine(gen: gen, clearSocket: true) {
                if let wsErr = error as? WsCloseError { return engine.onClosed(code: wsErr.code > 0 ? wsErr.code : 1006) }
                if conn.closeStatusCode == 401 { return engine.onUnauthorized() }
                return engine.onAbnormalDisconnect()
            }
        }
    }
    private func handleText(_ text: String, gen: UInt64) {
        let data = Data(text.utf8); guard data.count <= 4 * 1024 * 1024 else { return }
        runEngine(gen: gen) { (try? engine.onWsFrame(frame: data)) ?? FfiSyncBatch(effects: [], events: []) }
    }
}
