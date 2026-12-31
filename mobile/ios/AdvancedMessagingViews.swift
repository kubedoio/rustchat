import SwiftUI
import UIKit
import UniformTypeIdentifiers

struct AdvancedSheetPresentation: Identifiable {
    let route: AdvancedSheetRoute
    let channelId: String
    let teamId: String
    var id: String { "\(route.rawValue)-\(channelId)" }

    var title: String {
        switch route {
        case .threads: return "Followed Threads"
        case .search: return "Search"
        case .pinned: return "Pinned Posts"
        case .status: return "Status & Notifications"
        }
    }
}

enum AdvancedFilePicker {
    static var allowedTypes: [UTType] {
        var types: [UTType] = [.png, .jpeg, .gif, .pdf, .plainText]
        if let webp = UTType("org.webmproject.webp") { types.append(webp) }
        if let markdown = UTType("net.daringfireball.markdown") ?? UTType(filenameExtension: "md") { types.append(markdown) }
        if let zip = UTType(filenameExtension: "zip") { types.append(zip) }
        return types
    }
}

private struct AdvancedBannersView: View {
    @ObservedObject var model: AdvancedMessagingModel

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let permission = model.permissionMessage {
                Text(verbatim: MessagingSession.safeDisplay(permission)).font(.caption).foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true).accessibilityIdentifier("advancedPermissionBanner")
            }
            if let error = model.errorMessage {
                Text(verbatim: MessagingSession.safeDisplay(error)).font(.caption).foregroundStyle(.orange)
                    .fixedSize(horizontal: false, vertical: true).accessibilityIdentifier("advancedErrorBanner")
            }
        }
    }
}

struct AdvancedFileChip: View {
    @ObservedObject var model: AdvancedMessagingModel
    let fileId: String

    @State private var previewImage: UIImage?
    @State private var showPreview = false
    @State private var previewLoading = false
    @State private var savedSizeText: String?

    private var info: FileInfoRecord? { model.fileInfos[fileId] }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(verbatim: MessagingSession.safeDisplay(info?.name ?? "Attachment")).font(.caption).lineLimit(2)
            if let info = info {
                Text(verbatim: "\(AdvancedUIFormat.fileSizeLabel(info.size)) • \(MessagingSession.safeDisplay(info.mimeType))")
                    .font(.caption2).foregroundStyle(.secondary)
                Text(AdvancedUIFormat.policyLabel(filePreviewPolicy(mimeType: info.mimeType))).font(.caption2).foregroundStyle(.secondary)
            }
            HStack(spacing: 8) {
                if let info = info, filePreviewPolicy(mimeType: info.mimeType) == "image", model.fileDownloadEnabled {
                    Button("Preview") {
                        previewLoading = true
                        Task {
                            previewImage = await model.boundedPreviewImage(fileId: fileId, targetMaxDim: 1024)
                            previewLoading = false
                            showPreview = true
                        }
                    }
                    .font(.caption).frame(minWidth: 44, minHeight: 44)
                    .disabled(previewLoading)
                    .accessibilityLabel(Text("Preview image"))
                    .accessibilityHint(Text("Shows a bounded downsampled image thumbnail"))
                    .accessibilityIdentifier("previewFile-\(fileId)")
                }
                if model.fileDownloadEnabled {
                    Button("Download") {
                        Task {
                            guard let url = await model.downloadFile(fileId: fileId) else { return }
                            let size = ((try? FileManager.default.attributesOfItem(atPath: url.path))?[.size] as? NSNumber)?.int64Value ?? 0
                            savedSizeText = "Saved locally (\(AdvancedUIFormat.fileSizeLabel(size)))"
                        }
                    }
                    .font(.caption).frame(minWidth: 44, minHeight: 44)
                    .disabled(model.downloadingIds.contains(fileId))
                    .accessibilityLabel(Text("Download file"))
                    .accessibilityHint(Text("Streams the original file to bounded app cache for explicit local access"))
                    .accessibilityIdentifier("downloadFile-\(fileId)")
                }
            }
            if let savedSizeText = savedSizeText {
                Text(verbatim: savedSizeText).font(.caption2).foregroundStyle(.green).accessibilityIdentifier("downloadSize-\(fileId)")
            }
        }
        .padding(8).background(Color.secondary.opacity(0.08)).cornerRadius(8)
        .task { if model.fileInfos[fileId] == nil { await model.loadFileInfo(fileId: fileId) } }
        .sheet(isPresented: $showPreview) {
            VStack(spacing: 12) {
                if let image = previewImage {
                    Image(uiImage: image).resizable().scaledToFit().accessibilityIdentifier("previewImageView-\(fileId)")
                } else {
                    Text("Preview unavailable")
                }
                Button("Close") { showPreview = false }.frame(minWidth: 44, minHeight: 44)
            }
            .padding()
        }
    }
}

struct AdvancedAttachmentsView: View {
    @ObservedObject var model: AdvancedMessagingModel
    let fileIds: [String]

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(fileIds.prefix(10)), id: \.self) { id in
                AdvancedFileChip(model: model, fileId: id)
            }
        }
    }
}

struct AdvancedComposerAttachmentsView: View {
    @ObservedObject var model: AdvancedMessagingModel
    let targetKey: String
    let channelId: String
    @State private var showImporter = false

    private var items: [AdvancedUploadItem] { model.uploadsForTarget(targetKey) }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if model.fileUploadEnabled {
                Button("Add attachment") { showImporter = true }
                    .font(.caption).frame(minWidth: 44, minHeight: 44)
                    .accessibilityLabel(Text("Add attachment"))
                    .accessibilityHint(Text("Choose an image, PDF, text, Markdown, or ZIP file to upload"))
                    .accessibilityIdentifier("addAttachment-\(channelId)")
                    .fileImporter(isPresented: $showImporter, allowedContentTypes: AdvancedFilePicker.allowedTypes, allowsMultipleSelection: true) { result in
                        if case .success(let urls) = result {
                            Task { @MainActor in
                                for url in urls.prefix(10) { model.startUpload(from: url, targetKey: targetKey, channelId: channelId) }
                            }
                        }
                    }
            } else if model.capabilities != nil && !model.fileUploadUnavailable {
                Text("File upload disabled on this server").font(.caption2).foregroundStyle(.secondary)
            }
            if model.fileUploadUnavailable {
                Text("File upload unavailable on this server").font(.caption2).foregroundStyle(.orange)
            }
            if !items.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(items) { item in uploadChip(item) }
                    }
                }
            }
        }
    }

    @ViewBuilder private func uploadChip(_ item: AdvancedUploadItem) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: item.displayName).font(.caption2).lineLimit(1)
            Text(verbatim: item.state == "uploading" ? "\(Int(item.progress * 100))%" : item.state).font(.caption2).foregroundStyle(.secondary)
            Button(item.state == "uploading" ? "Cancel" : "Remove") { model.cancelUpload(id: item.id) }
                .font(.caption2).frame(minWidth: 44, minHeight: 44)
                .accessibilityLabel(Text("\(item.state == "uploading" ? "Cancel" : "Remove") upload"))
                .accessibilityHint(Text("Cancels the transfer and removes this item"))
                .accessibilityIdentifier("cancelUpload-\(item.id.uuidString.lowercased())")
        }
        .padding(6).background(Color.secondary.opacity(0.12)).cornerRadius(6)
    }
}

struct AdvancedMessageExtrasView: View {
    @ObservedObject var model: AdvancedMessagingModel
    let message: MobileMessage
    @State private var threadRoute: AdvancedThreadRoute?

    private var resolvedFileIds: [String] { model.fileIdsByPost[message.id] ?? [] }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if !resolvedFileIds.isEmpty { AdvancedAttachmentsView(model: model, fileIds: resolvedFileIds) }
            HStack(spacing: 6) {
                Button("Thread") { threadRoute = AdvancedThreadRoute(rootId: message.id, channelId: message.channelId, teamId: model.teamId) }
                    .font(.caption2).frame(minWidth: 44, minHeight: 44)
                    .accessibilityLabel(Text("Open thread"))
                    .accessibilityHint(Text("Opens replies for this message"))
                    .accessibilityIdentifier("threadButton-\(message.id)")
                if model.reactionsEnabled {
                    Menu {
                        ForEach(AdvancedMessagingSession.curatedEmojiNames, id: \.self) { emoji in
                            Button(emoji) { Task { await model.toggleReaction(postId: message.id, emojiName: emoji) } }
                        }
                        Divider()
                        Button("Refresh reactions") { Task { await model.loadReactions(postId: message.id) } }
                    } label: { Text("React").font(.caption2) }
                    .frame(minWidth: 44, minHeight: 44)
                    .accessibilityLabel(Text("React to message"))
                    .accessibilityHint(Text("Choose a reaction"))
                    .accessibilityIdentifier("reactButton-\(message.id)")
                }
                if !model.pinsUnavailable {
                    Button(model.isPostPinned(message.id) ? "Unpin" : "Pin") {
                        let next = !model.isPostPinned(message.id)
                        Task {
                            await model.setPinned(postId: message.id, pinned: next, channelId: message.channelId)
                            await model.loadPinned(channelId: message.channelId)
                        }
                    }
                    .font(.caption2).frame(minWidth: 44, minHeight: 44)
                    .accessibilityLabel(Text(model.isPostPinned(message.id) ? "Unpin message" : "Pin message"))
                    .accessibilityHint(Text("Toggles pin on this message in its channel"))
                    .accessibilityIdentifier("pinButton-\(message.id)")
                }
            }
            let groups = model.reactionGroups(for: message.id)
            if !groups.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(groups) { group in
                            Button { Task { await model.toggleReaction(postId: message.id, emojiName: group.emojiName) } } label: {
                                Text(verbatim: "\(group.emojiName) \(group.count)")
                                    .font(.caption).padding(6)
                                    .background(group.reactedByMe ? Color.accentColor.opacity(0.25) : Color.secondary.opacity(0.12))
                                    .clipShape(Capsule())
                            }
                            .frame(minWidth: 44, minHeight: 44)
                            .accessibilityLabel(Text(verbatim: AdvancedUIFormat.reactionAccessibilityLabel(emoji: group.emojiName, count: group.count, reactedByMe: group.reactedByMe)))
                            .accessibilityHint(Text("Tap to toggle your reaction"))
                            .accessibilityIdentifier("reaction-\(message.id)-\(group.emojiName)")
                        }
                    }
                }
            }
        }
        .sheet(item: $threadRoute) { route in
            NavigationView {
                AdvancedThreadDetailView(model: model, route: route)
                    .navigationTitle("Thread").navigationBarTitleDisplayMode(.inline)
            }
        }
    }
}

struct AdvancedThreadsListView: View {
    @ObservedObject var model: AdvancedMessagingModel
    let teamId: String
    @State private var selectedRoute: AdvancedThreadRoute?

    var body: some View {
        VStack(spacing: 0) {
            AdvancedBannersView(model: model).padding(.horizontal)
            List {
                Section {
                    Text(verbatim: "Total threads: \(model.threadsTotal) • Unread: \(model.totalUnreadThreads) • Unread mentions: \(model.totalUnreadMentions)")
                        .font(.caption).foregroundStyle(.secondary)
                }
                ForEach(model.followedThreads, id: \.id) { thread in
                    HStack(alignment: .top, spacing: 8) {
                        Button {
                            selectedRoute = AdvancedThreadRoute(rootId: thread.id, channelId: thread.post.channelId, teamId: teamId)
                        } label: {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(verbatim: MessagingSession.safeDisplay(thread.post.message)).foregroundStyle(.primary)
                                    .fixedSize(horizontal: false, vertical: true)
                                Text(verbatim: "\(thread.replyCount) replies • \(thread.unreadReplies) unread • \(thread.unreadMentions) mentions")
                                    .font(.caption).foregroundStyle(.secondary)
                            }
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(Text("Open thread"))
                        .accessibilityHint(Text("Shows thread root and replies"))
                        .accessibilityIdentifier("followedThread-\(thread.id)")
                    }
                }
                if model.threadsHasMore {
                    Button("Load more threads") { Task { await model.loadMoreFollowedThreads() } }.frame(minWidth: 44, minHeight: 44)
                }
                Button("Refresh threads") { Task { await model.loadFollowedThreads() } }.frame(minWidth: 44, minHeight: 44)
            }
            .listStyle(.plain)
        }
        .task { model.setTeamId(teamId); await model.loadFollowedThreads() }
        .sheet(item: $selectedRoute) { route in
            NavigationView {
                AdvancedThreadDetailView(model: model, route: route)
                    .navigationTitle("Thread").navigationBarTitleDisplayMode(.inline)
            }
        }
    }
}

struct AdvancedThreadDetailView: View {
    @ObservedObject var model: AdvancedMessagingModel
    let route: AdvancedThreadRoute
    @Environment(\.dismiss) private var dismiss
    @State private var replyDraft = ""

    private var targetKey: String { "thread:\(route.rootId)" }
    private var readyFiles: [String] { model.readyFileIds(forTarget: targetKey) }

    var body: some View {
        VStack(spacing: 0) {
            AdvancedBannersView(model: model).padding(.horizontal)
            List {
                Section("Replies") {
                    ForEach(model.threadPosts, id: \.id) { post in
                        VStack(alignment: .leading, spacing: 4) {
                            Text(verbatim: MessagingSession.safeDisplay(post.message)).textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                            Text(verbatim: AdvancedUIFormat.timestampLabel(post.createAt)).font(.caption2).foregroundStyle(.secondary)
                            let files = post.fileIds.isEmpty ? (model.fileIdsByPost[post.id] ?? []) : post.fileIds
                            if !files.isEmpty { AdvancedAttachmentsView(model: model, fileIds: files) }
                        }
                    }
                    if model.threadNextCursor != nil {
                        Button("Load more replies") { Task { await model.loadMoreThreadReplies() } }
                            .frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("loadMoreRepliesButton")
                    }
                }
                Section {
                    HStack(spacing: 8) {
                        Button(model.threadIsFollowing ? "Unfollow" : "Follow") { Task { await model.setThreadFollowing(!model.threadIsFollowing) } }
                            .frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("threadFollowButton")
                        Button("Mark read") { Task { await model.markOpenThreadRead() } }.frame(minWidth: 44, minHeight: 44)
                        Button("Refresh") { Task { await model.refreshOpenThread() } }.frame(minWidth: 44, minHeight: 44)
                    }
                    if model.threadsUnavailable {
                        Text("Threads unavailable on this server").font(.caption).foregroundStyle(.orange)
                    }
                }
                Section("Reply") {
                    TextField("Write a reply", text: $replyDraft).textFieldStyle(.roundedBorder).frame(minHeight: 44)
                        .accessibilityIdentifier("threadReplyInput")
                    Text(verbatim: "\(replyDraft.count)/4000").font(.caption2).foregroundStyle(.secondary)
                    AdvancedComposerAttachmentsView(model: model, targetKey: targetKey, channelId: route.channelId)
                    if model.replySendFailed {
                        Text(verbatim: MessagingSession.safeDisplay(model.replyErrorMessage ?? "Reply not sent")).font(.caption).foregroundStyle(.red)
                        Button("Retry reply") { submitReply() }.frame(minWidth: 44, minHeight: 44)
                            .accessibilityHint(Text("Retries with the same client message ID"))
                            .accessibilityIdentifier("retryReplyButton")
                    }
                    Button(model.threadSending ? "Sending…" : "Send reply") { submitReply() }
                        .frame(minWidth: 44, minHeight: 44)
                        .disabled(!AdvancedUIFormat.canSendReply(text: replyDraft, fileCount: readyFiles.count, isSending: model.threadSending))
                        .accessibilityIdentifier("sendReplyButton")
                }
            }
            .listStyle(.plain)
        }
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                Button("Close") { dismiss() }.accessibilityIdentifier("closeThreadButton")
            }
        }
        .task {
            await model.openThread(rootId: route.rootId, channelId: route.channelId, teamId: route.teamId)
            await model.markOpenThreadRead()
        }
    }

    private func submitReply() {
        let text = replyDraft
        Task {
            if await model.sendReply(message: text) { replyDraft = "" }
        }
    }
}

struct AdvancedSearchView: View {
    @ObservedObject var model: AdvancedMessagingModel
    let teamId: String
    @State private var terms = ""
    @State private var threadRoute: AdvancedThreadRoute?

    var body: some View {
        VStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 6) {
                TextField("Search messages (plain text)", text: $terms)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .textFieldStyle(.roundedBorder).frame(minHeight: 44)
                    .accessibilityLabel(Text("Search messages"))
                    .accessibilityHint(Text("Plain substring search without in: or from: operators"))
                    .accessibilityIdentifier("advancedSearchInput")
                Text("Plain substring only — in: and from: operators are matched literally.").font(.caption2).foregroundStyle(.secondary)
                HStack(spacing: 12) {
                    Button("Search") { model.setTeamId(teamId); Task { await model.search(terms: terms) } }
                        .frame(minWidth: 44, minHeight: 44)
                        .disabled(terms.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.searchUnavailable)
                        .accessibilityIdentifier("advSearchRunButton")
                    if model.searchHasMore {
                        Button("Load more") { Task { await model.loadMoreSearch() } }
                            .frame(minWidth: 44, minHeight: 44).accessibilityIdentifier("advSearchMoreButton")
                    }
                    if model.searching { ProgressView().frame(minWidth: 44, minHeight: 44) }
                }
                if model.searchUnavailable {
                    Text("Search unavailable on this server").font(.caption).foregroundStyle(.orange)
                        .accessibilityIdentifier("searchUnavailableBanner")
                } else if let message = model.searchMessage {
                    Text(verbatim: MessagingSession.safeDisplay(message)).font(.caption).foregroundStyle(.orange)
                }
            }
            .padding(.horizontal)
            AdvancedBannersView(model: model).padding(.horizontal)
            List(model.searchResults, id: \.id) { post in
                VStack(alignment: .leading, spacing: 4) {
                    Text(verbatim: MessagingSession.safeDisplay(post.message)).textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                    Text(verbatim: "Channel \(MessagingSession.safeDisplay(post.channelId)) • \(AdvancedUIFormat.timestampLabel(post.createAt))")
                        .font(.caption).foregroundStyle(.secondary)
                    Button("Open thread") {
                        threadRoute = AdvancedThreadRoute(rootId: post.rootId.isEmpty ? post.id : post.rootId, channelId: post.channelId, teamId: teamId)
                    }
                    .font(.caption).frame(minWidth: 44, minHeight: 44)
                }
            }
            .listStyle(.plain)
        }
        .task { model.setTeamId(teamId); await model.loadCapabilities() }
        .sheet(item: $threadRoute) { route in
            NavigationView {
                AdvancedThreadDetailView(model: model, route: route)
                    .navigationTitle("Thread").navigationBarTitleDisplayMode(.inline)
            }
        }
    }
}

struct AdvancedPinnedPostsView: View {
    @ObservedObject var model: AdvancedMessagingModel
    let channelId: String

    var body: some View {
        VStack(spacing: 0) {
            AdvancedBannersView(model: model).padding(.horizontal)
            List {
                ForEach(model.pinnedPosts, id: \.id) { post in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: MessagingSession.safeDisplay(post.message)).fixedSize(horizontal: false, vertical: true)
                        let files = post.fileIds.isEmpty ? (model.fileIdsByPost[post.id] ?? []) : post.fileIds
                        if !files.isEmpty { AdvancedAttachmentsView(model: model, fileIds: files) }
                        Button("Unpin") {
                            Task { await model.setPinned(postId: post.id, pinned: false, channelId: channelId) }
                        }
                        .frame(minWidth: 44, minHeight: 44)
                        .accessibilityLabel(Text("Unpin post"))
                        .accessibilityHint(Text("Removes this post from channel pinned items"))
                        .accessibilityIdentifier("unpinPost-\(post.id)")
                    }
                }
                if model.pinnedHasMore {
                    Button("Load more pinned") { Task { await model.loadMorePinned() } }.frame(minWidth: 44, minHeight: 44)
                }
                Button("Refresh pinned") { Task { await model.loadPinned(channelId: channelId) } }.frame(minWidth: 44, minHeight: 44)
            }
            .listStyle(.plain)
        }
        .task { await model.loadPinned(channelId: channelId) }
    }
}

struct AdvancedStatusNotificationsView: View {
    @ObservedObject var model: AdvancedMessagingModel
    var pushCoordinator: PushRegistrationCoordinator? = nil
    @Environment(\.openURL) private var openURL
    @State private var statusChoice = "online"
    @State private var pushChoice = "mention"
    @State private var emailChoice = false
    @State private var desktopChoice = false

    var body: some View {
        Form {
            Section("Presence") {
                Picker("Status", selection: $statusChoice) {
                    Text("Online").tag("online")
                    Text("Away").tag("away")
                    Text("Do not disturb").tag("dnd")
                    Text("Offline").tag("offline")
                }
                .frame(minHeight: 44)
                .disabled(!model.userStatusesEnabled)
                .accessibilityLabel(Text("Current status"))
                .accessibilityHint(Text("Sets your server presence status"))
                .accessibilityIdentifier("statusPicker")
                if !model.userStatusesEnabled { Text("Status updates disabled by server configuration").font(.caption) }
            }
            Section("Server notification preferences") {
                Picker("Push preference (server preference)", selection: $pushChoice) {
                    Text("All messages").tag("all")
                    Text("Mentions only").tag("mention")
                    Text("None").tag("none")
                }
                .frame(minHeight: 44)
                .accessibilityLabel(Text("Push notification server preference"))
                .accessibilityHint(Text("Stored as a server-side push preference for your account"))
                .accessibilityIdentifier("pushPreferencePicker")
                Text("Push preference is stored as a server preference on this account.").font(.caption2).foregroundStyle(.secondary)
                Toggle("Email notifications", isOn: $emailChoice).frame(minHeight: 44).accessibilityIdentifier("emailNotifyToggle")
                Toggle("Desktop notifications", isOn: $desktopChoice).frame(minHeight: 44).accessibilityIdentifier("desktopNotifyToggle")
                Text("Profile patches merge existing notify_props keys so untouched settings are preserved.").font(.caption2).foregroundStyle(.secondary)
            }
            if let pushCoordinator = pushCoordinator {
                Section("Notifications on this device") {
                    Text(verbatim: pushCoordinator.state.label).font(.caption).accessibilityIdentifier("devicePushStateLabel")
                    Toggle("Push enabled on this device", isOn: Binding(
                        get: { pushCoordinator.optInEnabled },
                        set: { on in Task { await pushCoordinator.setDevicePushEnabled(on) } }
                    ))
                    .accessibilityIdentifier("devicePushLocalToggle")
                    if pushCoordinator.state == .permissionRequired {
                        Button("Enable notifications") { Task { await pushCoordinator.enableFromUserAction() } }
                            .frame(minWidth: 44, minHeight: 44)
                            .accessibilityIdentifier("devicePushEnableButton")
                    } else if pushCoordinator.state == .permissionDenied {
                        Button("Open system Settings") {
                            if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                        }
                        .frame(minWidth: 44, minHeight: 44)
                        .accessibilityIdentifier("devicePushOpenSettingsButton")
                    }
                    Button("Refresh push status") { Task { await pushCoordinator.syncRegistration() } }
                        .frame(minWidth: 44, minHeight: 44)
                        .accessibilityIdentifier("devicePushRefreshButton")
                    Text("Generic alerts only (no message previews). Remote APNs delivery requires a physical device; simulator tests use mocked registration.")
                        .font(.caption2).foregroundStyle(.secondary)
                }
            }
            Section {
                Button("Save preferences") {
                    Task {
                        await model.saveNotificationSettings(status: model.userStatusesEnabled ? statusChoice : nil, push: pushChoice, email: emailChoice, desktop: desktopChoice)
                        statusChoice = model.currentStatus.isEmpty ? statusChoice : model.currentStatus
                        pushChoice = model.pushPreference
                    }
                }
                .frame(minWidth: 44, minHeight: 44).disabled(model.statusSaving)
                .accessibilityHint(Text("Saves status, push preference, and profile notification flags"))
                .accessibilityIdentifier("saveNotifyPrefsButton")
                Button("Reload settings") { Task { await reload() } }.frame(minWidth: 44, minHeight: 44)
            }
        }
        .task { await reload() }
    }

    private func reload() async {
        await model.loadStatusAndPreferences()
        if !model.currentStatus.isEmpty { statusChoice = model.currentStatus }
        pushChoice = model.pushPreference
        emailChoice = model.emailEnabled
        desktopChoice = model.desktopEnabled
    }
}

struct AdvancedFeatureSheetContent: View {
    @ObservedObject var model: AdvancedMessagingModel
    let presentation: AdvancedSheetPresentation

    var body: some View {
        switch presentation.route {
        case .threads: AdvancedThreadsListView(model: model, teamId: presentation.teamId)
        case .search: AdvancedSearchView(model: model, teamId: presentation.teamId)
        case .pinned: AdvancedPinnedPostsView(model: model, channelId: presentation.channelId)
        case .status: AdvancedStatusNotificationsView(model: model, pushCoordinator: IOSPushBridge.shared.registrationCoordinator)
        }
    }
}
