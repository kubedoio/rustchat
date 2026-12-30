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
    @Published var currentUserId = ""
    private let store: SessionKeychainStore, session: SessionController, pkce: PkceSessionClient
    private let allowInsecureLocal: Bool, messagingTransport: MessagingHTTPTransport
    private let wsOpenSocket: ((URLRequest) -> WsConnection)?, presenter = LiteWebAuthPresenter()
    private var msg: MessagingSession?, bridge: LiteWsSync?
    private var workspaceGen = 0
    init(store: SessionKeychainStore = SessionKeychainStore(), sessionTransport: SessionHTTPTransport = LiteSessionTransport(), machine: FfiSessionMachine? = nil, allowInsecureLocal: Bool = false, messagingTransport: MessagingHTTPTransport = LiteMessagingTransport(), wsOpenSocket: ((URLRequest) -> WsConnection)? = nil) {
        let m = machine ?? FfiSessionMachine()
        self.store = store; self.session = SessionController(store: store, machine: m, transport: sessionTransport, allowInsecureLocal: allowInsecureLocal)
        self.pkce = PkceSessionClient(store: store, machine: m, transport: sessionTransport, allowInsecureLocal: allowInsecureLocal)
        self.allowInsecureLocal = allowInsecureLocal; self.messagingTransport = messagingTransport; self.wsOpenSocket = wsOpenSocket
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
        do { let r = try await session.loginPassword(serverUrl: server, loginId: loginId, password: password); await setupWorkspace(baseUrl: storedSession()?.origin ?? server, userId: r.userId, username: r.username) }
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
            let r = try await pkce.handleRedirect(url.absoluteString); _ = try? await session.restore()
            guard let origin = storedSession()?.origin else { statusBanner = "SSO sign-in failed"; return }
            await setupWorkspace(baseUrl: origin, userId: r.userId, username: r.username)
        } catch { statusBanner = "SSO sign-in failed" }
    }
    private func setupWorkspace(baseUrl: String, userId: String, username: String) async {
        workspaceGen += 1; let gen = workspaceGen; bridge?.close(); bridge = nil; let origin = (try? canonicalServerOrigin(input: baseUrl, allowInsecureLocal: allowInsecureLocal)) ?? baseUrl
        self.username = username; self.currentUserId = userId; offline = false; statusBanner = nil
        let provider: () -> String? = { [store] in guard let s = try? store.active() else { return nil }; return s.token }
        let m = MessagingSession(baseUrl: origin, tokenProvider: provider, transport: messagingTransport, selfUserId: userId)
        msg = m; screen = "channels"
        do {
            let engine = try FfiSyncEngine(origin: origin, userId: userId, allowInsecureLocal: allowInsecureLocal)
            let ws = try LiteWsSync(origin: origin, engine: engine, tokenProvider: provider, allowInsecureLocal: allowInsecureLocal,
                onEvents: { [weak self] evs in Task { [weak self] in guard let self = self, gen == self.workspaceGen else { return }; await self.handleWsEvents(evs) } },
                onAuthRequired: { [weak self] in Task { [weak self] in guard let self = self, gen == self.workspaceGen else { return }; await self.handleSessionEnded(expectedGen: gen) } },
                snapshotLoader: { [weak self] in guard let self = self else { return }; try await self.refreshSnapshotOnMain(expectedGen: gen) }, openSocket: wsOpenSocket)
            bridge = ws; ws.startForeground()
        } catch { statusBanner = "Live sync unavailable — messages still load over HTTP" }
        await loadChannels()
    }
    private func handleWsEvents(_ events: [WsEventRecord]) async {
        guard let m = msg else { return }
        let gen = workspaceGen
        for ev in events { if let p = ev.post { m.applyIncomingPost(p) } }
        // Backend buffers hub events only on connected sockets; `initial_load` after hello/replay is the
        // reconnect snapshot hint (ADR-009), so reload channels/unread/open page authoritatively over HTTP.
        if events.contains(where: { $0.eventName == "initial_load" }) { try? await refreshSnapshotOnMain(expectedGen: gen) }
        guard gen == workspaceGen, msg === m else { return }
        if let ch = activeChannelId { messages = m.snapshotMessages(channelId: ch) }
    }
    private func refreshSnapshotOnMain(expectedGen: Int) async throws {
        let gen = expectedGen; guard gen == workspaceGen, let m = msg else { return }
        let list = try await m.listChannels()
        guard !Task.isCancelled, gen == workspaceGen, msg === m else { return }; channels = list; offline = false
        if let tid = list.first(where: { !$0.teamId.isEmpty })?.teamId, let u = try? await m.fetchTeamUnread(teamId: tid), gen == workspaceGen, msg === m { teamUnread = u.msgCount }; guard let ch = activeChannelId else { return }
        let page = try await m.loadChannelPage(channelId: ch, beforeId: nil, perPage: 60)
        if !Task.isCancelled, activeChannelId == ch, gen == workspaceGen, msg === m { messages = page; hasMore = m.hasMore(channelId: ch) }
    }
    func loadChannels() async {
        guard let m = msg else { return }
        do {
            let list = try await m.listChannels(); channels = list; offline = false
            if let tid = list.first(where: { !$0.teamId.isEmpty })?.teamId, let u = try? await m.fetchTeamUnread(teamId: tid) { teamUnread = u.msgCount }
        } catch { offline = true; statusBanner = "Could not load channels" }
    }
    func openChannel(_ ch: ChannelRecord) async {
        guard let m = msg else { return }
        activeChannelId = ch.id; activeChannelName = ch.displayName.isEmpty ? ch.name : ch.displayName
        do {
            let page = try await m.loadChannelPage(channelId: ch.id, beforeId: nil, perPage: 60)
            guard activeChannelId == ch.id else { return }
            messages = page; screen = "messages"; hasMore = m.hasMore(channelId: ch.id)
            _ = try? await m.markViewed(channelId: ch.id, teamId: ch.teamId)
            if !ch.teamId.isEmpty, let u = try? await m.fetchTeamUnread(teamId: ch.teamId) { teamUnread = u.msgCount }
        } catch { statusBanner = "Could not load messages" }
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
    func backToChannels() async { activeChannelId = nil; activeChannelName = ""; messages = []; screen = "channels"; await loadChannels() }
    func setForeground(_ foreground: Bool) { bridge?.setForeground(foreground) }
    func handleSessionEnded(expectedGen: Int? = nil) async {
        guard expectedGen == nil || expectedGen == workspaceGen else { return }; teardownWorkspace(); session.onHttpUnauthorized()
        if let cur = storedSession() { try? store.remove(storageKey: cur.storageKey) }
        screen = "login"; statusBanner = "Session ended — please sign in again."
    }
    func logout() async {
        teardownWorkspace(); let r = await session.logout()
        screen = "login"; statusBanner = nil; offline = false
        offlineNotice = r.serverRevocationConfirmed ? nil : "Signed out locally — server session revocation was not confirmed while offline."
    }
    private func teardownWorkspace() { workspaceGen += 1; currentUserId = ""; bridge?.close(); bridge = nil; msg = nil; channels = []; messages = []; activeChannelId = nil; activeChannelName = "" }
}
