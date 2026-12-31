import AuthenticationServices
import Combine
import Foundation
import UIKit
final class LiteWebAuthPresenter: NSObject, ASWebAuthenticationPresentationContextProviding {
    private var active: ASWebAuthenticationSession?
    func start(url: URL, completion: @escaping (URL?) -> Void) {
        let s = ASWebAuthenticationSession(url: url, callbackURLScheme: "mmauth") { [weak self] cb, _ in DispatchQueue.main.async { self?.active = nil; completion(cb) } }
        s.presentationContextProvider = self; s.prefersEphemeralWebBrowserSession = true; active = s
        if !s.start() { active = nil; completion(nil) }
    }
    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap { $0.windows }.first { $0.isKeyWindow } ?? UIWindow()
    }
}
@MainActor final class LiteAppModel: ObservableObject {
    @Published var screen = "login"
    @Published var serverInput = ""
    @Published var username = ""
    @Published var activeChannelName = ""
    @Published var statusBanner: String?
    @Published var offlineNotice: String?
    @Published var offline = false
    @Published var busy = false
    @Published var hasMore = false
    @Published var channels: [ChannelRecord] = []
    @Published var messages: [MobileMessage] = []
    @Published var activeChannelId: String?
    @Published var teamUnread: Int64 = 0
    @Published var mentionCount: Int64 = 0
    @Published var channelMentionCounts: [String: Int64] = [:]
    @Published var channelUnreadCounts: [String: Int64] = [:]
    @Published var presence: [String: String] = [:]
    @Published var currentUserId = ""
    @Published var advanced: AdvancedMessagingModel?
    @Published var workspaceReady = false
    @Published var pushThreadRoute: AdvancedThreadRoute?
    static let maxPresenceUsers = 500, maxStatusFetchIds = 100
    private let store: SessionKeychainStore, session: SessionController, pkce: PkceSessionClient
    private let allowInsecureLocal: Bool, messagingTransport: MessagingHTTPTransport
    private let advancedClient: AdvancedHTTPClient?
    private let wsOpenSocket: ((URLRequest) -> WsConnection)?, presenter = LiteWebAuthPresenter()
    private let pushSessionEnding: ((StoredSession?) async -> Void)?
    private let pushWorkspaceReady: (() async -> Void)?
    private var msg: MessagingSession?, bridge: LiteWsSync?
    private var workspaceGen = 0
    init(store: SessionKeychainStore = SessionKeychainStore(), sessionTransport: SessionHTTPTransport = LiteSessionTransport(), machine: FfiSessionMachine? = nil, allowInsecureLocal: Bool = false, messagingTransport: MessagingHTTPTransport = LiteMessagingTransport(), wsOpenSocket: ((URLRequest) -> WsConnection)? = nil, advancedClient: AdvancedHTTPClient? = nil, pushSessionEnding: ((StoredSession?) async -> Void)? = nil, pushWorkspaceReady: (() async -> Void)? = nil) {
        let m = machine ?? FfiSessionMachine()
        self.store = store; self.session = SessionController(store: store, machine: m, transport: sessionTransport, allowInsecureLocal: allowInsecureLocal)
        self.pkce = PkceSessionClient(store: store, machine: m, transport: sessionTransport, allowInsecureLocal: allowInsecureLocal)
        self.allowInsecureLocal = allowInsecureLocal; self.messagingTransport = messagingTransport; self.wsOpenSocket = wsOpenSocket
        self.advancedClient = advancedClient
        self.pushSessionEnding = pushSessionEnding; self.pushWorkspaceReady = pushWorkspaceReady
    }
    private func storedSession() -> StoredSession? { (try? store.active()) ?? nil }
    func tryRestore() async {
        busy = true; defer { busy = false }
        guard let outcome = try? await session.restore() else { statusBanner = "Session restore failed — please sign in again"; return }
        switch outcome {
        case .restored(let userId, let name, _):
            if let origin = storedSession()?.origin { await setupWorkspace(baseUrl: origin, userId: userId, username: name) }
        case .offlineCredentialsKept: offline = true; statusBanner = "Server unreachable — credentials kept on device"
        case .none: screen = "login"
        }
    }
    func loginPassword(server: String, loginId: String, password: String) async {
        busy = true; statusBanner = nil; defer { busy = false }
        do { let prev = storedSession(); let r = try await session.loginPassword(serverUrl: server, loginId: loginId, password: password); let now = storedSession(); if let prev = prev, prev.token != now?.token, let cb = pushSessionEnding { await cb(prev) }; await setupWorkspace(baseUrl: now?.origin ?? server, userId: r.userId, username: r.username) }
        catch { statusBanner = "Sign-in failed — check server and credentials" }
    }
    func beginSsoUrl(providerKey: String = "oidc") throws -> URL {
        let s = try pkce.begin(serverUrl: serverInput, providerKey: providerKey)
        guard let url = URL(string: s) else { throw PkceClientError(kind: "invalid_origin") }; return url
    }
    func startSsoBrowserFlow() {
        statusBanner = nil
        do {
            let url = try beginSsoUrl()
            presenter.start(url: url) { [weak self] cb in
                Task { [weak self] in
                    guard let self = self else { return }
                    if let cb = cb { await self.completeSsoCallback(url: cb) } else { await self.setSsoCancelBanner() }
                }
            }
        } catch { statusBanner = "SSO unavailable for this server" }
    }
    private func setSsoCancelBanner() { statusBanner = "SSO cancelled or failed" }
    func completeSsoCallback(url: URL) async {
        busy = true; defer { busy = false }
        do {
            let prev = storedSession()
            let r = try await pkce.handleRedirect(url.absoluteString); _ = try? await session.restore()
            guard let origin = storedSession()?.origin else { statusBanner = "SSO sign-in failed"; return }
            let now = storedSession()
            if let prev = prev, prev.token != now?.token, let cb = pushSessionEnding { await cb(prev) }
            await setupWorkspace(baseUrl: origin, userId: r.userId, username: r.username)
        } catch { statusBanner = "SSO sign-in failed" }
    }
    private func setupWorkspace(baseUrl: String, userId: String, username: String) async {
        workspaceGen += 1; workspaceReady = false; pushThreadRoute = nil; let gen = workspaceGen; bridge?.close(); bridge = nil; advanced?.resetForAccountChange(); let origin = (try? canonicalServerOrigin(input: baseUrl, allowInsecureLocal: allowInsecureLocal)) ?? baseUrl
        self.username = username; self.currentUserId = userId; offline = false; statusBanner = nil
        teamUnread = 0; mentionCount = 0; channelMentionCounts = [:]; channelUnreadCounts = [:]; presence = [:]
        let provider: () -> String? = { [store] in guard let s = try? store.active() else { return nil }; return s.token }
        let m = MessagingSession(baseUrl: origin, tokenProvider: provider, transport: messagingTransport, selfUserId: userId)
        msg = m; screen = "channels"
        let accountKey = "\(origin)|\(userId)"
        var resolvedAdvancedClient = advancedClient
        if resolvedAdvancedClient == nil { resolvedAdvancedClient = try? AdvancedURLSessionClient(baseUrl: origin, tokenProvider: provider, allowInsecureLocal: allowInsecureLocal) }
        if let advClient = resolvedAdvancedClient, let advSession = try? AdvancedMessagingSession(baseUrl: origin, tokenProvider: provider, client: advClient, accountKey: accountKey, allowInsecureLocal: allowInsecureLocal) {
            advanced = AdvancedMessagingModel(session: advSession, origin: origin, userId: userId, accountKey: accountKey,
                onUnauthorized: { [weak self] in Task { @MainActor [weak self] in guard let self = self, gen == self.workspaceGen else { return }; await self.handleSessionEnded(expectedGen: gen) } },
                onStatusChanged: { [weak self] status in Task { @MainActor [weak self] in guard let self = self, gen == self.workspaceGen else { return }; self.applyPresenceStatus(userId: userId, status: status) } })
        } else { advanced = nil }
        do {
            let engine = try FfiSyncEngine(origin: origin, userId: userId, allowInsecureLocal: allowInsecureLocal)
            let ws = try LiteWsSync(origin: origin, engine: engine, tokenProvider: provider, allowInsecureLocal: allowInsecureLocal,
                onEvents: { [weak self] evs in Task { [weak self] in guard let self = self, gen == self.workspaceGen else { return }; await self.handleWsEvents(evs) } },
                onAuthRequired: { [weak self] in Task { [weak self] in guard let self = self, gen == self.workspaceGen else { return }; await self.handleSessionEnded(expectedGen: gen) } },
                snapshotLoader: { [weak self] in guard let self = self else { return }; try await self.refreshSnapshotOnMain(expectedGen: gen) }, openSocket: wsOpenSocket)
            bridge = ws; ws.startForeground()
        } catch { statusBanner = "Live sync unavailable — messages still load over HTTP" }
        await loadChannels()
        guard gen == workspaceGen else { return }
        workspaceReady = true
        if let cb = pushWorkspaceReady { await cb() }
    }
    func handleWsEvents(_ events: [WsEventRecord]) async {
        guard let m = msg else { return }
        let gen = workspaceGen
        for ev in events {
            if let p = ev.post { m.applyIncomingPost(p) }
            switch ev.kind {
            case "status_change":
                if let uid = ev.userId, let status = ev.status { applyPresenceStatus(userId: uid, status: status) }
            case "post_unread":
                if let cid = ev.channelId {
                    if let mc = ev.mentionCount, mc >= 0 { channelMentionCounts[cid] = mc }
                    if let uc = ev.msgCount, uc >= 0 { channelUnreadCounts[cid] = uc }
                }
            case "channel_viewed":
                if let cid = ev.channelId {
                    let mc = channelMentionCounts.removeValue(forKey: cid) ?? 0, uc = channelUnreadCounts.removeValue(forKey: cid) ?? 0
                    if mc > 0 { mentionCount = max(0, mentionCount - mc) }; if uc > 0 { teamUnread = max(0, teamUnread - uc) }
                }
            default: break
            }
        }
        // Backend buffers hub events only on connected sockets; `initial_load` after hello/replay is the
        // reconnect snapshot hint (ADR-009), so reload channels/unread/open page authoritatively over HTTP.
        if events.contains(where: { $0.eventName == "initial_load" }) { try? await refreshSnapshotOnMain(expectedGen: gen) }
        guard gen == workspaceGen, msg === m else { return }
        if let ch = activeChannelId { messages = m.snapshotMessages(channelId: ch) }
    }
    func applyPresenceStatus(userId: String, status: String) {
        guard let id = try? normalizeId(id: userId), LiteUIFormat.presenceStatuses.contains(status) else { return }
        var next = presence
        if next.count >= Self.maxPresenceUsers, next[id] == nil, let evict = next.keys.sorted().first { next.removeValue(forKey: evict) }
        next[id] = status; presence = next
    }
    private func applyPresence(_ records: [UserStatusRecord]) {
        var next = presence
        for r in records {
            guard let id = try? normalizeId(id: r.userId), LiteUIFormat.presenceStatuses.contains(r.status) else { continue }
            if next.count >= Self.maxPresenceUsers, next[id] == nil, let evict = next.keys.sorted().first { next.removeValue(forKey: evict) }
            next[id] = r.status
        }
        presence = next
    }
    private func knownPresenceUserIds() -> [String] {
        let dmPeers = channels.compactMap { LiteUIFormat.dmPeerUserId($0, currentUserId: currentUserId) }
        let senders = messages.compactMap { try? normalizeId(id: $0.senderId) }
        var seen = Set<String>(), ordered: [String] = []
        for id in dmPeers + senders {
            if ordered.count >= Self.maxStatusFetchIds { break }
            if seen.insert(id).inserted { ordered.append(id) }
        }
        return ordered
    }
    private func refreshKnownPresence(using m: MessagingSession, expectedGen: Int) async {
        let ids = knownPresenceUserIds(); guard !ids.isEmpty else { return }
        guard let list = try? await m.fetchStatuses(userIds: ids), !Task.isCancelled, expectedGen == workspaceGen, msg === m else { return }
        applyPresence(list)
    }
    private func applyTeamUnread(_ u: TeamUnreadRecord) { teamUnread = u.msgCount; mentionCount = u.mentionCount }
    private func refreshSnapshotOnMain(expectedGen: Int) async throws {
        let gen = expectedGen; guard gen == workspaceGen, let m = msg else { return }
        let list = try await m.listChannels()
        guard !Task.isCancelled, gen == workspaceGen, msg === m else { return }; channels = list; offline = false
        if let tid = list.first(where: { !$0.teamId.isEmpty })?.teamId, let u = try? await m.fetchTeamUnread(teamId: tid), gen == workspaceGen, msg === m {
            // TeamUnread carries no per-channel breakdown: drop stale per-channel badges on reconnect snapshot
            // so only fresh post_unread / openChannel events repopulate them.
            applyTeamUnread(u); channelMentionCounts = [:]; channelUnreadCounts = [:]
        }
        if let ch = activeChannelId {
            let page = try await m.loadChannelPage(channelId: ch, beforeId: nil, perPage: 60)
            if !Task.isCancelled, activeChannelId == ch, gen == workspaceGen, msg === m { messages = page; hasMore = m.hasMore(channelId: ch) }
        }
        await refreshKnownPresence(using: m, expectedGen: gen)
    }
    func loadChannels() async {
        guard let m = msg else { return }; let gen = workspaceGen
        do {
            let list = try await m.listChannels()
            guard gen == workspaceGen, msg === m else { return }
            channels = list; offline = false
            if let tid = list.first(where: { !$0.teamId.isEmpty })?.teamId, let u = try? await m.fetchTeamUnread(teamId: tid), gen == workspaceGen, msg === m { applyTeamUnread(u) }
            await refreshKnownPresence(using: m, expectedGen: gen)
        } catch { if gen == workspaceGen, msg === m { offline = true; statusBanner = "Could not load channels" } }
    }
    func openChannel(_ ch: ChannelRecord) async {
        guard let m = msg else { return }; let gen = workspaceGen
        pushThreadRoute = nil; activeChannelId = ch.id; activeChannelName = ch.displayName.isEmpty ? ch.name : ch.displayName
        do {
            let page = try await m.loadChannelPage(channelId: ch.id, beforeId: nil, perPage: 60)
            guard activeChannelId == ch.id, gen == workspaceGen, msg === m else { return }
            messages = page; screen = "messages"; hasMore = m.hasMore(channelId: ch.id)
            let viewed = (try? await m.markViewed(channelId: ch.id, teamId: ch.teamId)) ?? false
            guard activeChannelId == ch.id, gen == workspaceGen, msg === m else { return }
            if viewed { channelMentionCounts[ch.id] = 0; channelUnreadCounts[ch.id] = 0 }
            if !ch.teamId.isEmpty, let u = try? await m.fetchTeamUnread(teamId: ch.teamId), gen == workspaceGen, msg === m { applyTeamUnread(u) }
            await refreshKnownPresence(using: m, expectedGen: gen)
        } catch { if gen == workspaceGen, msg === m { statusBanner = "Could not load messages" } }
    }
    func loadOlder() async {
        guard let m = msg, let ch = activeChannelId, let cursor = m.oldestCursor(channelId: ch) else { return }
        if let page = try? await m.loadChannelPage(channelId: ch, beforeId: cursor, perPage: 60) { messages = page; hasMore = m.hasMore(channelId: ch) }
    }
    func send(_ text: String) async {
        guard let m = msg, let ch = activeChannelId else { return }
        do { _ = try await m.sendMessage(channelId: ch, text: text); statusBanner = nil } catch { statusBanner = "Message not sent — failed bubble can be retried" }; messages = m.snapshotMessages(channelId: ch)
    }
    func retry(_ item: MobileMessage) async {
        guard let m = msg, let ch = activeChannelId, let key = item.clientMsgId else { return }
        do { try await m.retryMessage(clientMsgId: key); statusBanner = nil } catch { statusBanner = "Retry failed — message still not sent" }; messages = m.snapshotMessages(channelId: ch)
    }
    func edit(_ item: MobileMessage, newText: String) async {
        guard let m = msg, let ch = activeChannelId else { return }
        do { _ = try await m.editMessage(postId: item.id, newText: newText) } catch { statusBanner = "Edit failed" }; messages = m.snapshotMessages(channelId: ch)
    }
    func delete(_ item: MobileMessage) async {
        guard let m = msg, let ch = activeChannelId else { return }
        do { _ = try await m.deleteMessage(postId: item.id) } catch { statusBanner = "Delete failed" }; messages = m.snapshotMessages(channelId: ch)
    }
    func backToChannels() async { pushThreadRoute = nil; activeChannelId = nil; activeChannelName = ""; messages = []; screen = "channels"; await loadChannels() }
    func openPushThread(rootId: String, channelId: String, teamId: String) { advanced?.setTeamId(teamId); pushThreadRoute = AdvancedThreadRoute(rootId: rootId, channelId: channelId, teamId: teamId) }
    func setForeground(_ foreground: Bool) { bridge?.setForeground(foreground) }
    func handleSessionEnded(expectedGen: Int? = nil) async {
        guard expectedGen == nil || expectedGen == workspaceGen else { return }
        let cur = storedSession()
        if let cb = pushSessionEnding { await cb(cur) }
        teardownWorkspace(); session.onHttpUnauthorized()
        if let cur = cur { try? store.remove(storageKey: cur.storageKey) }
        screen = "login"; statusBanner = "Session ended — please sign in again."
    }
    func logout() async {
        let ending = storedSession()
        if let cb = pushSessionEnding { await cb(ending) }
        teardownWorkspace(); let r = await session.logout()
        screen = "login"; statusBanner = nil; offline = false
        offlineNotice = r.serverRevocationConfirmed ? nil : "Signed out locally — server session revocation was not confirmed while offline."
    }
    private func teardownWorkspace() { workspaceGen += 1; workspaceReady = false; pushThreadRoute = nil; currentUserId = ""; bridge?.close(); bridge = nil; advanced?.resetForAccountChange(); advanced = nil; msg = nil; channels = []; messages = []; activeChannelId = nil; activeChannelName = ""; teamUnread = 0; mentionCount = 0; channelMentionCounts = [:]; channelUnreadCounts = [:]; presence = [:] }
}
