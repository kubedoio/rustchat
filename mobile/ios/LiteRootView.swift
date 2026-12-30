import SwiftUI
enum LiteUIFormat {
    static func channelTitle(_ ch: ChannelRecord) -> String { ch.displayName.isEmpty ? ch.name : ch.displayName }
    static func channelTypeLabel(_ ch: ChannelRecord) -> String {
        switch ch.channelType {
        case "D": return "Direct"
        case "G": return "Group"
        default: return "Channel"
        }
    }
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

    var body: some View {
        Group {
            switch model.screen {
            case "login": loginView
            case "channels": channelsView
            default: messagesView
            }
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
                    .textFieldStyle(.roundedBorder).accessibilityIdentifier("serverInput")
                TextField("Username or email", text: $username)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .textFieldStyle(.roundedBorder).accessibilityIdentifier("loginIdInput")
                SecureField("Password", text: $password).textFieldStyle(.roundedBorder).accessibilityIdentifier("passwordInput")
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
            HStack {
                Text(verbatim: model.username).font(.headline)
                Spacer()
                if let badge = LiteUIFormat.unreadBadgeText(model.teamUnread) { Text(verbatim: badge).font(.caption).padding(6).background(Color.secondary.opacity(0.2)).clipShape(Capsule()) }
                Button("Sign out") { Task { await model.logout() } }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("logoutButton")
            }
            .padding(.horizontal)
            banners
            List {
                ForEach(model.channels, id: \.id) { ch in
                    Button { Task { await model.openChannel(ch) } } label: {
                        HStack {
                            VStack(alignment: .leading) {
                                Text(verbatim: LiteUIFormat.channelTitle(ch)).foregroundStyle(.primary)
                                Text(LiteUIFormat.channelTypeLabel(ch)).font(.caption).foregroundStyle(.secondary)
                            }
                            Spacer()
                        }
                        .frame(minHeight: 44)
                    }
                    .buttonStyle(.plain).accessibilityIdentifier("channel-\(ch.id)")
                }
            }
            .listStyle(.plain)
            Button("Refresh channels") { Task { await model.loadChannels() } }.frame(minWidth: 44, minHeight: 44)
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
            banners
            if model.hasMore { Button("Load older messages") { Task { await model.loadOlder() } }.frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("loadOlderButton") }
            List {
                ForEach(model.messages, id: \.id) { m in
                    VStack(alignment: .leading, spacing: 4) {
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
                        if editingId == m.id {
                            HStack {
                                TextField("Edit message", text: $editDraft).textFieldStyle(.roundedBorder)
                                Button("Save") { Task { await model.edit(m, newText: editDraft); editingId = nil } }.frame(minWidth: 44, minHeight: 44)
                                Button("Cancel") { editingId = nil }.frame(minWidth: 44, minHeight: 44)
                            }
                        }
                    }
                }
            }
            .listStyle(.plain)
            HStack {
                TextField("Message", text: $draft).textFieldStyle(.roundedBorder).accessibilityIdentifier("composerInput")
                Button("Send") { let text = draft; draft = ""; Task { await model.send(text) } }
                    .disabled(!LiteUIFormat.canSend(input: draft)).frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("sendButton")
            }
            .padding(8)
        }
    }
}
