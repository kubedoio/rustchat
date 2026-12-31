import SwiftUI
enum LiteUIFormat {
    static let presenceStatuses: Set<String> = ["online", "away", "dnd", "offline"]
    static func channelTitle(_ ch: ChannelRecord) -> String { MessagingSession.safeDisplay(ch.displayName.isEmpty ? ch.name : ch.displayName) }
    static func channelTypeLabel(_ ch: ChannelRecord) -> String {
        switch ch.channelType {
        case "D": return "Direct"
        case "G": return "Group"
        default: return "Channel"
        }
    }
    static func dmPeerUserId(_ ch: ChannelRecord, currentUserId: String) -> String? {
        guard ch.channelType == "D" else { return nil }
        let parts: [String]
        if ch.name.contains("__") { parts = ch.name.components(separatedBy: "__") }
        else if ch.name.hasPrefix("dm_") { parts = String(ch.name.dropFirst(3)).components(separatedBy: "_") }
        else { return nil }
        guard parts.count == 2, let a = try? normalizeId(id: parts[0]), let b = try? normalizeId(id: parts[1]) else { return nil }
        let selfId = (try? normalizeId(id: currentUserId)) ?? currentUserId
        if a != selfId { return a }; if b != selfId { return b }; return nil
    }
    static func presenceIndicator(_ status: String) -> String {
        switch status { case "online": return "●"; case "away": return "◐"; case "dnd": return "⊘"; case "offline": return "○"; default: return "" }
    }
    static func presenceAccessibilityLabel(_ status: String) -> String? {
        presenceStatuses.contains(status) ? "Presence: \(status)" : nil
    }
    static func mentionBadgeText(_ count: Int64) -> String? { count > 0 ? "@\(count)" : nil }
    static func mentionAccessibilityLabel(_ count: Int64) -> String { "\(max(0, count)) mentions" }
    static func unreadAccessibilityLabel(_ count: Int64) -> String { "\(max(0, count)) unread messages" }
    static func canSubmitPassword(server: String, user: String, password: String, busy: Bool) -> Bool {
        !server.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !user.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !password.isEmpty && !busy
    }
    static func canSend(input: String) -> Bool { !input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && input.count <= 4000 }
    static func unreadBadgeText(_ count: Int64) -> String? { count > 0 ? "\(count)" : nil }
    static func serverLabel(_ origin: String) -> String { var s = origin; while s.hasSuffix("/") { s.removeLast() }; return s }
}

struct LiteRootView: View {
    @ObservedObject var model: LiteAppModel
    @State private var username = ""
    @State private var password = ""
    @State private var draft = ""
    @State private var editingId: String?
    @State private var editDraft = ""
    @State private var advancedSheet: AdvancedSheetPresentation?

    var body: some View {
        Group {
            switch model.screen {
            case "login": loginView
            case "channels": channelsView
            default: messagesView
            }
        }
        .sheet(item: $model.pushThreadRoute) { route in
            if let adv = model.advanced {
                NavigationView {
                    AdvancedThreadDetailView(model: adv, route: route)
                        .navigationTitle("Thread").navigationBarTitleDisplayMode(.inline)
                }
            }
        }
    }

    @ViewBuilder private func mentionBadge(_ count: Int64, id: String = "mentionBadge") -> some View {
        if let badge = LiteUIFormat.mentionBadgeText(count) {
            Text(verbatim: badge).font(.caption).padding(6).background(Color.secondary.opacity(0.2)).clipShape(Capsule())
                .accessibilityLabel(Text(verbatim: LiteUIFormat.mentionAccessibilityLabel(count)))
                .accessibilityIdentifier(id)
        }
    }

    @ViewBuilder private func unreadBadge(_ count: Int64, id: String = "unreadBadge") -> some View {
        if let badge = LiteUIFormat.unreadBadgeText(count) {
            Text(verbatim: badge).font(.caption).padding(6).background(Color.secondary.opacity(0.2)).clipShape(Capsule())
                .accessibilityLabel(Text(verbatim: LiteUIFormat.unreadAccessibilityLabel(count)))
                .accessibilityIdentifier(id)
        }
    }

    @ViewBuilder private func presenceBadge(_ status: String) -> some View {
        if let label = LiteUIFormat.presenceAccessibilityLabel(status) {
            HStack(spacing: 4) {
                Text(verbatim: LiteUIFormat.presenceIndicator(status)).font(.caption).accessibilityHidden(true)
                Text(verbatim: status).font(.caption).foregroundStyle(.secondary)
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text(verbatim: label))
            .accessibilityIdentifier("presence-\(status)")
        }
    }

    private var banners: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let banner = model.statusBanner { Text(verbatim: banner).font(.caption).foregroundStyle(.red).accessibilityIdentifier("statusBanner") }
            if let notice = model.offlineNotice { Text(verbatim: notice).font(.caption).foregroundStyle(.orange).accessibilityIdentifier("offlineNotice") }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal)
    }

    private var loginView: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("RustChat Lite").font(.largeTitle).accessibilityIdentifier("loginTitle")
                Text("Connect to your server with password or browser SSO.").font(.subheadline).foregroundStyle(.secondary)
                TextField("Server URL (https://...)", text: $model.serverInput)
                    .textInputAutocapitalization(.never).autocorrectionDisabled().textContentType(.URL)
                    .textFieldStyle(.roundedBorder).frame(minHeight: 44).accessibilityIdentifier("serverInput")
                TextField("Username or email", text: $username)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .textFieldStyle(.roundedBorder).frame(minHeight: 44).accessibilityIdentifier("loginIdInput")
                SecureField("Password", text: $password).textFieldStyle(.roundedBorder).frame(minHeight: 44).accessibilityIdentifier("passwordInput")
                banners
                if model.busy { ProgressView().accessibilityIdentifier("busySpinner") }
                Button("Sign in") {
                    let pw = password; password = ""
                    Task { await model.loginPassword(server: model.serverInput, loginId: username, password: pw) }
                }
                .buttonStyle(.borderedProminent).frame(minWidth: 44, minHeight: 44)
                .disabled(!LiteUIFormat.canSubmitPassword(server: model.serverInput, user: username, password: password, busy: model.busy))
                .accessibilityIdentifier("passwordLoginButton")
                Button("Sign in with SSO") { model.startSsoBrowserFlow() }
                    .buttonStyle(.bordered).frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("ssoLoginButton")
                Text(verbatim: LiteUIFormat.serverLabel(model.serverInput)).font(.caption2).foregroundStyle(.secondary)
            }
            .padding()
        }
    }

    private var channelsView: some View {
        VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text(verbatim: model.username).font(.headline)
                    Spacer()
                    Button("Sign out") { Task { await model.logout() } }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("logoutButton")
                }
                HStack(spacing: 12) {
                    unreadBadge(model.teamUnread, id: "teamUnreadBadge")
                    mentionBadge(model.mentionCount, id: "teamMentionBadge")
                    Spacer()
                }
            }
            .padding(.horizontal)
            banners
            List {
                ForEach(model.channels, id: \.id) { ch in
                    HStack(spacing: 8) {
                        Button { Task { await model.openChannel(ch) } } label: {
                            HStack(alignment: .top, spacing: 8) {
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(verbatim: LiteUIFormat.channelTitle(ch)).foregroundStyle(.primary).fixedSize(horizontal: false, vertical: true)
                                    Text(LiteUIFormat.channelTypeLabel(ch)).font(.caption).foregroundStyle(.secondary)
                                }
                                Spacer()
                                VStack(alignment: .trailing, spacing: 4) {
                                    mentionBadge(model.channelMentionCounts[ch.id] ?? 0, id: "channelMention-\(ch.id)")
                                    unreadBadge(model.channelUnreadCounts[ch.id] ?? 0, id: "channelUnread-\(ch.id)")
                                }
                            }
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain).accessibilityIdentifier("channel-\(ch.id)")
                        if ch.channelType == "D", let peer = LiteUIFormat.dmPeerUserId(ch, currentUserId: model.currentUserId), let status = model.presence[peer] {
                            presenceBadge(status)
                        }
                    }
                }
            }
            .listStyle(.plain)
            Button("Refresh channels") { Task { await model.loadChannels() } }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("refreshChannelsButton")
        }
    }

    private var messagesView: some View {
        VStack(spacing: 0) {
            HStack {
                Button("Back") { Task { await model.backToChannels() } }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("backButton")
                Text(verbatim: model.activeChannelName).font(.headline).lineLimit(1)
                Spacer()
            }
            .padding(.horizontal)
            if model.advanced != nil {
                HStack(spacing: 4) {
                    Button("Threads") { openAdvancedSheet(.threads) }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("advancedThreadsButton")
                    Button("Search") { openAdvancedSheet(.search) }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("advancedSearchButton")
                    Button("Pinned") { openAdvancedSheet(.pinned) }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("advancedPinnedButton")
                    Button("Status") { openAdvancedSheet(.status) }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("advancedStatusButton")
                    Spacer(minLength: 0)
                }
                .font(.caption)
                .padding(.horizontal, 8)
            }
            banners
            if model.hasMore { Button("Load older messages") { Task { await model.loadOlder() } }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("loadOlderButton") }
            List {
                ForEach(model.messages, id: \.id) { m in
                    VStack(alignment: .leading, spacing: 4) {
                        if let status = model.presence[m.senderId] { presenceBadge(status) }
                        Text(verbatim: m.text).textSelection(.enabled).accessibilityIdentifier("messageText-\(m.id)")
                        HStack {
                            Text(verbatim: m.sendState).font(.caption2).foregroundStyle(m.sendState == "failed" ? Color.red : Color.secondary)
                            if m.sendState == "failed" {
                                Button("Retry") { Task { await model.retry(m) } }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("retry-\(m.clientMsgId ?? m.id)")
                            }
                            if m.sendState == "sent" && (model.currentUserId.isEmpty || m.senderId == model.currentUserId) {
                                Button("Edit") { editingId = m.id; editDraft = m.text }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("edit-\(m.id)")
                                Button("Delete") { Task { await model.delete(m) } }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("delete-\(m.id)")
                            }
                        }
                        if let adv = model.advanced { AdvancedMessageExtrasView(model: adv, message: m) }
                        if editingId == m.id {
                            HStack {
                                TextField("Edit message", text: $editDraft).textFieldStyle(.roundedBorder).frame(minHeight: 44)
                                Button("Save") { Task { await model.edit(m, newText: editDraft); editingId = nil } }.frame(minWidth: 44, minHeight: 44)
                                Button("Cancel") { editingId = nil }.frame(minWidth: 44, minHeight: 44)
                            }
                        }
                    }
                }
            }
            .listStyle(.plain)
            if let adv = model.advanced, let chId = model.activeChannelId {
                AdvancedComposerAttachmentsView(model: adv, targetKey: "channel:\(chId)", channelId: chId).padding(.horizontal, 8)
            }
            HStack {
                TextField("Message", text: $draft).textFieldStyle(.roundedBorder).frame(minHeight: 44).accessibilityIdentifier("composerInput")
                Button(action: {
                    let text = draft
                    if let adv = model.advanced, let chId = model.activeChannelId {
                        let ids = adv.readyFileIds(forTarget: "channel:\(chId)")
                        if !ids.isEmpty {
                            draft = ""
                            Task {
                                if await adv.sendChannelPost(channelId: chId, text: text, fileIds: ids),
                                   let ch = model.channels.first(where: { $0.id == chId }) { await model.openChannel(ch) }
                            }
                            return
                        }
                    }
                    draft = ""; Task { await model.send(text) }
                }) {
                    Text("Send").frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(.bordered)
                .disabled(!canSendCurrentDraft)
                .frame(minWidth: 44, minHeight: 44)
                .accessibilityIdentifier("sendButton")
            }
            .padding(8)
        }
        .sheet(item: $advancedSheet) { item in
            if let adv = model.advanced {
                NavigationView {
                    AdvancedFeatureSheetContent(model: adv, presentation: item)
                        .navigationTitle(item.title).navigationBarTitleDisplayMode(.inline)
                }
            }
        }
        .task(id: model.activeChannelId) {
            if let adv = model.advanced, let chId = model.activeChannelId {
                adv.setTeamId(model.channels.first(where: { $0.id == chId })?.teamId ?? "")
                await adv.loadCapabilities()
                await adv.loadChannelAttachmentInfo(channelId: chId)
            }
        }
    }

    private var readyChannelFiles: [String] {
        guard let adv = model.advanced, let chId = model.activeChannelId else { return [] }
        return adv.readyFileIds(forTarget: "channel:\(chId)")
    }

    private var canSendCurrentDraft: Bool {
        AdvancedUIFormat.canSendReply(text: draft, fileCount: readyChannelFiles.count, isSending: false)
    }

    private func openAdvancedSheet(_ route: AdvancedSheetRoute) {
        guard let adv = model.advanced, let chId = model.activeChannelId else { return }
        let teamId = model.channels.first(where: { $0.id == chId })?.teamId ?? adv.teamId
        adv.setTeamId(teamId)
        advancedSheet = AdvancedSheetPresentation(route: route, channelId: chId, teamId: teamId)
    }
}
