import Foundation

enum PushRouteOutcome: Equatable {
    case openInboxFallback
    case ignoredDuplicate
    case openedChannel
    case openedThread
    case droppedUnauthenticated
}

@MainActor final class PushTargetRouter {
    static let unavailableBanner = "Notification unavailable — showing channels"
    static let channelFetchMaxBytes = 256 * 1024
    static let resolveMaxBytes = 65_536

    private let dedup: FfiPushDedup
    private let activeSession: @MainActor () -> StoredSession?
    private let isSessionReady: @MainActor (StoredSession) -> Bool
    private let http: PushHTTPTransport
    private let channels: @MainActor () -> [ChannelRecord]
    private let openChannel: @MainActor (ChannelRecord) async -> Void
    private let openThread: @MainActor (String, String, String) async -> Void
    private let openFallback: @MainActor (String?) async -> Void
    private let nowMs: @MainActor () -> Int64

    init(dedup: FfiPushDedup,
         activeSession: @escaping @MainActor () -> StoredSession?,
         isSessionReady: @escaping @MainActor (StoredSession) -> Bool,
         http: @escaping PushHTTPTransport,
         channels: @escaping @MainActor () -> [ChannelRecord],
         openChannel: @escaping @MainActor (ChannelRecord) async -> Void,
         openThread: @escaping @MainActor (String, String, String) async -> Void,
         openFallback: @escaping @MainActor (String?) async -> Void,
         nowMs: @escaping @MainActor () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) }) {
        self.dedup = dedup
        self.activeSession = activeSession
        self.isSessionReady = isSessionReady
        self.http = http
        self.channels = channels
        self.openChannel = openChannel
        self.openThread = openThread
        self.openFallback = openFallback
        self.nowMs = nowMs
    }

    // Local buildPushTargetResolveBody validation runs BEFORE markIfNew so malformed refs never enter dedup.
    // Once markIfNew succeeds (single-flight slot held), every non-navigating failure/drop calls dedup.unmark
    // so a later tap can retry; .ignoredDuplicate never unmarks (it did not mark). Once openChannel runs,
    // the ref stays marked so repeat taps after navigation do not re-open.
    @discardableResult
    func handleTargetRef(_ targetRef: String?) async -> PushRouteOutcome {
        guard let session = activeSession(), isSessionReady(session) else { return .droppedUnauthenticated }
        guard let ref = targetRef, !ref.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            await openFallback(nil)
            return .openInboxFallback
        }
        guard let bodyString = try? buildPushTargetResolveBody(targetRef: ref) else {
            await openFallback(Self.unavailableBanner)
            return .openInboxFallback
        }
        guard dedup.markIfNew(targetRef: ref) else { return .ignoredDuplicate }

        let origin = session.origin, userId = session.userId
        guard let resolveURL = URL(string: origin + pushTargetResolvePath()) else {
            dedup.unmark(targetRef: ref)
            await openFallback(Self.unavailableBanner)
            return .openInboxFallback
        }
        var req = URLRequest(url: resolveURL, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        req.httpMethod = "POST"
        req.httpBody = Data(bodyString.utf8)
        req.setValue("Bearer \(session.token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("application/json", forHTTPHeaderField: "Accept")

        guard let reply = try? await http(req, Self.resolveMaxBytes), pushReplySucceeded(reply),
              let resolved = try? parseResolvedPushTarget(bytes: reply.body) else {
            dedup.unmark(targetRef: ref)
            await openFallback(Self.unavailableBanner)
            return .openInboxFallback
        }
        let now = nowMs()
        let decision = gatePushTarget(candidate: ref, expectedServerOrigin: origin, targetServerOrigin: origin,
                                      expectedAccountId: userId, targetAccountId: userId,
                                      nowMs: now, expiresAtMs: resolved.expiresAtMs)
        guard decision.resolveAfterAuth else {
            dedup.unmark(targetRef: ref)
            await openFallback(Self.unavailableBanner)
            return .openInboxFallback
        }
        guard isSameSession(session) else {
            dedup.unmark(targetRef: ref)
            return .droppedUnauthenticated
        }

        var channel = findLoadedChannel(resolved.channelId)
        if channel == nil {
            channel = await fetchChannel(resolved.channelId, session: session)
            guard channel != nil else {
                dedup.unmark(targetRef: ref)
                await openFallback(Self.unavailableBanner)
                return .openInboxFallback
            }
        }
        guard isSameSession(session) else {
            dedup.unmark(targetRef: ref)
            return .droppedUnauthenticated
        }
        guard let ch = channel else {
            dedup.unmark(targetRef: ref)
            await openFallback(Self.unavailableBanner)
            return .openInboxFallback
        }
        await openChannel(ch)
        guard isSameSession(session) else { return .droppedUnauthenticated }
        if !resolved.postId.isEmpty {
            let teamId = resolved.teamId.isEmpty ? ch.teamId : resolved.teamId
            await openThread(resolved.postId, ch.id, teamId)
            return .openedThread
        }
        return .openedChannel
    }

    nonisolated static func extractTargetRef(fromUserInfo userInfo: [AnyHashable: Any]) -> String? {
        guard let raw = userInfo["target_ref"], let text = raw as? String else { return nil }
        return text
    }

    private func findLoadedChannel(_ channelId: String) -> ChannelRecord? {
        channels().first { $0.id == channelId || (try? normalizeId(id: $0.id)) == channelId }
    }

    private func fetchChannel(_ channelId: String, session: StoredSession) async -> ChannelRecord? {
        guard let url = URL(string: session.origin + "/api/v4/channels/" + channelId) else { return nil }
        var req = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        req.httpMethod = "GET"
        req.setValue("Bearer \(session.token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        guard let reply = try? await http(req, Self.channelFetchMaxBytes), pushReplySucceeded(reply),
              let ch = try? parseChannel(bytes: reply.body) else { return nil }
        guard ch.id == channelId || (try? normalizeId(id: ch.id)) == channelId else { return nil }
        return ch
    }

    private func isSameSession(_ session: StoredSession) -> Bool {
        guard let now = activeSession(), isSessionReady(now) else { return false }
        return now.origin == session.origin && now.userId == session.userId && now.token == session.token
    }
}
