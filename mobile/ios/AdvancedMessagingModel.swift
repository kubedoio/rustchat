import Combine
import Foundation
import UIKit

struct AdvancedReactionGroup: Identifiable, Equatable {
    var id: String { emojiName }
    let emojiName: String
    let count: Int
    let reactedByMe: Bool
}

struct AdvancedUploadItem: Identifiable, Equatable {
    let id: UUID
    let targetKey: String
    let channelId: String
    let displayName: String
    let sizeBytes: Int64
    var state: String
    var progress: Double
    var fileIds: [String]
    var errorMessage: String?
}

struct AdvancedThreadRoute: Identifiable {
    let rootId: String
    let channelId: String
    let teamId: String
    var id: String { rootId }
}

enum AdvancedSheetRoute: String, Identifiable {
    case threads, search, pinned, status
    var id: String { rawValue }
}

enum AdvancedUIFormat {
    static func fileSizeLabel(_ bytes: Int64) -> String {
        let value = max(0, bytes)
        if value < 1024 { return "\(value) B" }
        if value < 1024 * 1024 { return String(format: "%.1f KiB", Double(value) / 1024.0) }
        return String(format: "%.1f MiB", Double(value) / (1024.0 * 1024.0))
    }

    static func reactionAccessibilityLabel(emoji: String, count: Int, reactedByMe: Bool) -> String {
        "\(emoji) reaction, \(max(0, count)) \(count == 1 ? "reaction" : "reactions")\(reactedByMe ? ", reacted by you" : "")"
    }

    static func canSendReply(text: String, fileCount: Int, isSending: Bool) -> Bool {
        !isSending && text.count <= 4000 && (!text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || fileCount > 0)
    }

    static func timestampLabel(_ milliseconds: Int64) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd HH:mm"
        return formatter.string(from: Date(timeIntervalSince1970: TimeInterval(milliseconds) / 1000.0))
    }

    static func policyLabel(_ policy: String) -> String {
        switch policy {
        case "image": return "Image preview"
        case "text_metadata": return "Text file (metadata only)"
        default: return "Download only"
        }
    }
}

@MainActor final class AdvancedMessagingModel: ObservableObject {
    let session: AdvancedMessagingSession
    let origin: String
    let userId: String
    let accountKey: String

    @Published var capabilities: AdvancedCapabilityFlagsRecord?
    @Published var teamId = ""
    @Published var permissionMessage: String?
    @Published var errorMessage: String?
    @Published var realtimeHintCounter = 0

    @Published var searchUnavailable = false
    @Published var reactionsUnavailable = false
    @Published var pinsUnavailable = false
    @Published var threadsUnavailable = false
    @Published var statusPrefsUnavailable = false
    @Published var fileUploadUnavailable = false
    @Published var fileDownloadUnavailable = false

    @Published var followedThreads: [ThreadRecord] = []
    @Published var threadsTotal: Int64 = 0
    @Published var threadsPage: Int64 = 0
    @Published var threadsHasMore = false
    @Published var threadsLoading = false
    @Published var totalUnreadThreads: Int64 = 0
    @Published var totalUnreadMentions: Int64 = 0

    @Published var openThreadRootId: String?
    @Published var openThreadChannelId: String?
    @Published var openThreadTeamId: String?
    @Published var threadPosts: [PostRecord] = []
    @Published var threadNextCursor: String?
    @Published var threadIsFollowing = false
    @Published var threadReplyCount: Int64 = 0
    @Published var threadLoading = false
    @Published var threadSending = false
    @Published var replySendFailed = false
    @Published var replyErrorMessage: String?
    @Published private(set) var pendingReplyClientMsgId: String?

    @Published var searchTerms = ""
    @Published var searchResults: [PostRecord] = []
    @Published var searchPage: Int64 = 0
    @Published var searchPerPage: Int64 = 50
    @Published var searchHasMore = false
    @Published var searching = false
    @Published var searchMessage: String?

    @Published var reactionRecordsByPost: [String: [ReactionRecord]] = [:]
    @Published var pinnedPosts: [PostRecord] = []
    @Published var pinnedPostIds: Set<String> = []
    @Published var pinnedChannelId: String?
    @Published var pinnedPage: Int64 = 0
    @Published var pinnedHasMore = false
    @Published var pinnedLoading = false

    @Published var currentStatus = ""
    @Published var pushPreference = "mention"
    @Published var emailEnabled = false
    @Published var desktopEnabled = false
    @Published var desktopRawValue = "default"
    @Published var statusSaving = false

    @Published var uploads: [AdvancedUploadItem] = []
    @Published var fileInfos: [String: FileInfoRecord] = [:]
    @Published var fileIdsByPost: [String: [String]] = [:]
    @Published var downloadedURLs: [String: URL] = [:]
    @Published var downloadingIds: Set<String> = []

    private let onUnauthorized: () -> Void
    private let onStatusChanged: (String) -> Void
    private var generation: UInt64 = 0
    private var searchSeq: UInt64 = 0
    private var seenSearchIDs: Set<String> = []
    private var tasks: [UUID: Task<Void, Never>] = [:]
    private var uploadCancellations: [UUID: AdvancedRequestCancellation] = [:]
    private var downloadCancellations: [String: AdvancedRequestCancellation] = [:]

    private enum FeatureFlag { case threads, search, reactions, pins, statusPrefs, fileUpload, fileDownload }

    var reactionsEnabled: Bool { capabilities?.reactions == true && !reactionsUnavailable }
    var fileUploadEnabled: Bool { capabilities?.fileUpload == true && !fileUploadUnavailable }
    var fileDownloadEnabled: Bool { capabilities?.fileDownload == true && !fileDownloadUnavailable }
    var userStatusesEnabled: Bool { capabilities?.userStatuses == true && !statusPrefsUnavailable }
    var hasMoreThreadReplies: Bool { threadNextCursor != nil }

    init(session: AdvancedMessagingSession, origin: String, userId: String, accountKey: String,
         onUnauthorized: @escaping () -> Void = {}, onStatusChanged: @escaping (String) -> Void = { _ in }) {
        self.session = session
        self.origin = origin
        self.userId = userId
        self.accountKey = accountKey
        self.onUnauthorized = onUnauthorized
        self.onStatusChanged = onStatusChanged
    }

    func setTeamId(_ value: String) { if !value.isEmpty { teamId = value } }

    func noteRealtimeHint() { realtimeHintCounter &+= 1 }

    func resetForAccountChange() {
        generation &+= 1
        searchSeq &+= 1
        for task in tasks.values { task.cancel() }
        for cancellation in uploadCancellations.values { cancellation.cancel() }
        for cancellation in downloadCancellations.values { cancellation.cancel() }
        tasks.removeAll(); uploadCancellations.removeAll(); downloadCancellations.removeAll()
        session.cancelAllTransfers()
        session.purgeAttachmentCache()
        session.resetSearchAvailability()

        capabilities = nil; permissionMessage = nil; errorMessage = nil; realtimeHintCounter = 0
        searchUnavailable = false; reactionsUnavailable = false; pinsUnavailable = false
        threadsUnavailable = false; statusPrefsUnavailable = false; fileUploadUnavailable = false; fileDownloadUnavailable = false

        followedThreads = []; threadsTotal = 0; threadsPage = 0; threadsHasMore = false; threadsLoading = false
        totalUnreadThreads = 0; totalUnreadMentions = 0
        openThreadRootId = nil; openThreadChannelId = nil; openThreadTeamId = nil; threadPosts = []
        threadNextCursor = nil; threadIsFollowing = false; threadReplyCount = 0; threadLoading = false
        threadSending = false; replySendFailed = false; replyErrorMessage = nil; pendingReplyClientMsgId = nil

        searchTerms = ""; searchResults = []; searchPage = 0; searchPerPage = 50; searchHasMore = false; searching = false; searchMessage = nil
        seenSearchIDs = []
        reactionRecordsByPost = [:]
        pinnedPosts = []; pinnedPostIds = []; pinnedChannelId = nil; pinnedPage = 0; pinnedHasMore = false; pinnedLoading = false
        currentStatus = ""; pushPreference = "mention"; emailEnabled = false; desktopEnabled = false; desktopRawValue = "default"; statusSaving = false
        uploads = []; fileInfos = [:]; fileIdsByPost = [:]; downloadedURLs = [:]; downloadingIds = []
    }

    private func current(_ gen: UInt64, _ key: String) -> Bool { gen == generation && key == accountKey && !Task.isCancelled }

    private func markUnavailable(_ feature: FeatureFlag) {
        switch feature {
        case .threads: threadsUnavailable = true
        case .search: searchUnavailable = true; searchMessage = "Search unavailable on this server"
        case .reactions: reactionsUnavailable = true
        case .pins: pinsUnavailable = true
        case .statusPrefs: statusPrefsUnavailable = true
        case .fileUpload: fileUploadUnavailable = true
        case .fileDownload: fileDownloadUnavailable = true
        }
    }

    private func handleError(_ error: Error, feature: FeatureFlag? = nil, forbiddenBanner: String = "You do not have permission to perform this action", failureBanner: String = "Operation failed") {
        if error is CancellationError || (error as? AdvancedSessionError)?.kind == .cancelled || Task.isCancelled { return }
        if let e = error as? AdvancedSessionError {
            switch e.kind {
            case .unauthorized:
                onUnauthorized()
                return
            case .forbidden:
                permissionMessage = forbiddenBanner
                return
            case .unsupported:
                if let feature = feature { markUnavailable(feature) }
                errorMessage = "Feature unavailable on this server"
                return
            default: break
            }
        }
        errorMessage = failureBanner
    }

    private func cacheFileIDs(_ posts: [PostRecord]) {
        for post in posts where !post.fileIds.isEmpty { fileIdsByPost[post.id] = Array(post.fileIds.prefix(20)) }
        if fileIdsByPost.count > 500 {
            let keep = Set(fileIdsByPost.keys.sorted().prefix(500))
            fileIdsByPost = fileIdsByPost.filter { keep.contains($0.key) }
        }
    }

    private func cacheFileInfos(_ infos: [FileInfoRecord]) {
        for info in infos { fileInfos[info.id] = info }
    }

    private static func dedupe(_ posts: [PostRecord]) -> [PostRecord] {
        var seen = Set<String>(), out: [PostRecord] = []
        for post in posts where seen.insert(post.id).inserted { out.append(post) }
        return out
    }

    func loadCapabilities(force: Bool = false) async {
        if capabilities != nil && !force { return }
        let gen = generation, key = accountKey
        do {
            let caps = try await session.fetchCapabilities()
            guard current(gen, key) else { return }
            capabilities = caps; errorMessage = nil
        } catch {
            guard current(gen, key) else { return }
            handleError(error, forbiddenBanner: "Permission denied reading server configuration", failureBanner: "Server capabilities unavailable")
        }
    }

    // MARK: Threads

    func loadFollowedThreads(teamId explicitTeam: String? = nil, page: Int64 = 0, append: Bool = false) async {
        let tid = explicitTeam ?? teamId
        guard !tid.isEmpty else { return }
        if let explicit = explicitTeam, !explicit.isEmpty { teamId = explicit }
        if append, threadsLoading { return }
        let gen = generation, key = accountKey
        threadsLoading = true
        do {
            let list = try await session.fetchFollowedThreads(teamId: tid, page: max(0, page), perPage: 25, unread: false)
            guard current(gen, key) else { return }
            if append {
                var existing = Set(followedThreads.map { $0.id })
                followedThreads += list.threads.filter { existing.insert($0.id).inserted }
            } else { followedThreads = list.threads }
            threadsTotal = list.total; threadsPage = max(0, page)
            threadsHasMore = list.threads.count == 25
            totalUnreadThreads = list.totalUnreadThreads; totalUnreadMentions = list.totalUnreadMentions
            threadsLoading = false; threadsUnavailable = false
        } catch {
            guard current(gen, key) else { return }
            threadsLoading = false
            handleError(error, feature: .threads, forbiddenBanner: "You do not have permission to view followed threads", failureBanner: "Could not load followed threads")
        }
    }

    func loadMoreFollowedThreads() async {
        guard threadsHasMore, !threadsLoading else { return }
        await loadFollowedThreads(page: threadsPage + 1, append: true)
    }

    func openThread(rootId: String, channelId: String, teamId explicitTeam: String, limit: Int64 = 60) async {
        let tid = explicitTeam.isEmpty ? teamId : explicitTeam
        if !tid.isEmpty { teamId = tid }
        openThreadRootId = rootId; openThreadChannelId = channelId; openThreadTeamId = tid
        threadPosts = []; threadNextCursor = nil; threadLoading = true
        replySendFailed = false; replyErrorMessage = nil; pendingReplyClientMsgId = nil
        threadIsFollowing = followedThreads.contains { $0.id == rootId && $0.isFollowing }
        await fetchFirstThreadPage(rootId: rootId, limit: limit)
    }

    func refreshOpenThread(limit: Int64 = 60) async {
        guard let root = openThreadRootId else { return }
        threadLoading = true
        await fetchFirstThreadPage(rootId: root, limit: limit)
    }

    private func fetchFirstThreadPage(rootId: String, limit: Int64) async {
        let gen = generation, key = accountKey
        do {
            let page = try await session.fetchThreadPage(rootId: rootId, limit: limit, cursor: nil)
            guard current(gen, key), openThreadRootId == rootId else { return }
            threadPosts = Self.dedupe(page.orderedPosts)
            cacheFileIDs(threadPosts)
            threadNextCursor = page.nextCursor; threadReplyCount = Int64(max(0, page.replies.count))
            threadLoading = false; threadsUnavailable = false
        } catch {
            guard current(gen, key), openThreadRootId == rootId else { return }
            threadLoading = false
            handleError(error, feature: .threads, forbiddenBanner: "You do not have permission to view this thread", failureBanner: "Could not load thread replies")
        }
    }

    func loadMoreThreadReplies(limit: Int64 = 60) async {
        guard let root = openThreadRootId, let cursor = threadNextCursor, !threadLoading else { return }
        let gen = generation, key = accountKey
        threadLoading = true
        do {
            let page = try await session.fetchThreadPage(rootId: root, limit: limit, cursor: cursor)
            guard current(gen, key), openThreadRootId == root else { return }
            var seen = Set(threadPosts.map { $0.id })
            let fresh = page.orderedPosts.filter { seen.insert($0.id).inserted }
            threadPosts += fresh
            cacheFileIDs(fresh)
            threadNextCursor = page.nextCursor; threadLoading = false
        } catch {
            guard current(gen, key) else { return }
            threadLoading = false
            handleError(error, feature: .threads, forbiddenBanner: "You do not have permission to view this thread", failureBanner: "Could not load more replies")
        }
    }

    func setThreadFollowing(_ follow: Bool) async {
        guard let root = openThreadRootId, let tid = openThreadTeamId, !tid.isEmpty else { return }
        let gen = generation, key = accountKey
        do {
            let thread = try await session.setThreadFollowing(userId: userId, teamId: tid, threadId: root, follow: follow)
            guard current(gen, key), openThreadRootId == root else { return }
            threadIsFollowing = thread.isFollowing; threadReplyCount = thread.replyCount
            if !follow { followedThreads.removeAll { $0.id == root } }
        } catch {
            guard current(gen, key) else { return }
            handleError(error, feature: .threads, forbiddenBanner: "You do not have permission to update thread membership", failureBanner: "Could not update thread following")
        }
    }

    func markOpenThreadRead() async {
        guard let root = openThreadRootId, let tid = openThreadTeamId, !tid.isEmpty else { return }
        let gen = generation, key = accountKey
        do {
            let thread = try await session.markThreadRead(userId: userId, teamId: tid, threadId: root, timestampMs: Int64(Date().timeIntervalSince1970 * 1000))
            guard current(gen, key), openThreadRootId == root else { return }
            threadReplyCount = thread.replyCount
        } catch {
            guard current(gen, key) else { return }
            handleError(error, feature: .threads, forbiddenBanner: "You do not have permission to update this thread", failureBanner: "Could not mark thread read")
        }
    }

    @discardableResult
    func sendReply(message: String, fileIds: [String] = []) async -> Bool {
        guard let root = openThreadRootId, let channel = openThreadChannelId else { return false }
        let targetKey = "thread:\(root)"
        let effectiveFiles = fileIds.isEmpty ? readyFileIds(forTarget: targetKey) : fileIds
        guard AdvancedUIFormat.canSendReply(text: message, fileCount: effectiveFiles.count, isSending: threadSending) else { return false }
        let keyMsg = pendingReplyClientMsgId ?? UUID().uuidString.lowercased()
        pendingReplyClientMsgId = keyMsg
        let gen = generation, key = accountKey
        threadSending = true; replyErrorMessage = nil; errorMessage = nil
        do {
            let post = try await session.sendReply(channelId: channel, message: message, rootId: root, fileIds: effectiveFiles, clientMsgId: keyMsg)
            guard current(gen, key), openThreadRootId == root else { return false }
            if !threadPosts.contains(where: { $0.id == post.id }) { threadPosts.append(post) }
            threadSending = false; replySendFailed = false; replyErrorMessage = nil; errorMessage = nil; pendingReplyClientMsgId = nil
            clearDoneUploads(forTarget: targetKey)
            return true
        } catch {
            guard current(gen, key) else { return false }
            threadSending = false; replySendFailed = true
            handleError(error, feature: nil, forbiddenBanner: "You do not have permission to reply in this channel", failureBanner: "Reply not sent")
            replyErrorMessage = errorMessage ?? "Reply not sent"
            return false
        }
    }

    // MARK: Search

    func search(terms: String, teamId explicitTeam: String? = nil, perPage: Int64 = 50) async {
        guard !searchUnavailable else { searchMessage = "Search unavailable on this server"; return }
        let tid = explicitTeam ?? teamId
        guard !tid.isEmpty else { searchMessage = "Select a team channel to search"; return }
        if let explicit = explicitTeam, !explicit.isEmpty { teamId = explicit }
        searchSeq &+= 1
        let seq = searchSeq, gen = generation, key = accountKey
        searching = true; searchMessage = nil; permissionMessage = nil; errorMessage = nil
        let pp = min(200, max(1, perPage))
        do {
            let page = try await session.searchTeam(teamId: tid, terms: terms, page: 0, perPage: pp)
            guard seq == searchSeq, current(gen, key) else { return }
            searchTerms = terms; searchResults = Self.dedupe(page.posts); searchPage = 0; searchPerPage = pp
            seenSearchIDs = Set(searchResults.map { $0.id })
            searchHasMore = page.hasMore; searching = false; cacheFileIDs(searchResults)
        } catch {
            guard seq == searchSeq, current(gen, key) else { return }
            searching = false
            if (error as? AdvancedSessionError)?.kind == .unsupported || session.searchUnavailable {
                searchUnavailable = true; searchMessage = "Search unavailable on this server"
                searchHasMore = false; searchResults = []; seenSearchIDs = []
            } else if (error as? AdvancedSessionError)?.kind == .forbidden {
                permissionMessage = "You do not have permission to search posts on this server"
            } else if (error as? AdvancedSessionError)?.kind == .unauthorized {
                onUnauthorized()
            } else { searchMessage = "Search failed" }
        }
    }

    func loadMoreSearch() async {
        guard searchHasMore, !searchUnavailable, !searching, !teamId.isEmpty else { return }
        searchSeq &+= 1
        let seq = searchSeq, gen = generation, key = accountKey
        let next = searchPage + 1, terms = searchTerms, pp = searchPerPage, tid = teamId
        searching = true; searchMessage = nil
        do {
            let page = try await session.searchTeam(teamId: tid, terms: terms, page: next, perPage: pp)
            guard seq == searchSeq, current(gen, key) else { return }
            var seen = seenSearchIDs
            let fresh = page.posts.filter { seen.insert($0.id).inserted }
            searchResults += fresh; seenSearchIDs = seen
            searchPage = next; searchHasMore = page.hasMore; searching = false; cacheFileIDs(fresh)
        } catch {
            guard seq == searchSeq, current(gen, key) else { return }
            searching = false
            if (error as? AdvancedSessionError)?.kind == .unsupported || session.searchUnavailable {
                searchUnavailable = true; searchMessage = "Search unavailable on this server"; searchHasMore = false
            } else if (error as? AdvancedSessionError)?.kind == .forbidden {
                permissionMessage = "You do not have permission to search posts on this server"
            } else { searchMessage = "Search failed" }
        }
    }

    // MARK: Reactions & pins

    func reactionGroups(for postId: String) -> [AdvancedReactionGroup] {
        let records = (reactionRecordsByPost[postId] ?? []).filter { $0.deleteAt <= 0 }
        let grouped = Dictionary(grouping: records, by: { $0.emojiName })
        return grouped.map { name, items in
            AdvancedReactionGroup(emojiName: name, count: items.count, reactedByMe: items.contains { $0.userId == userId })
        }.sorted { a, b in
            let ai = AdvancedMessagingSession.curatedEmojiNames.firstIndex(of: a.emojiName) ?? Int.max
            let bi = AdvancedMessagingSession.curatedEmojiNames.firstIndex(of: b.emojiName) ?? Int.max
            return ai != bi ? ai < bi : a.emojiName < b.emojiName
        }
    }

    func loadReactions(postId: String) async {
        let gen = generation, key = accountKey
        do {
            let list = try await session.listReactions(postId: postId)
            guard current(gen, key) else { return }
            reactionRecordsByPost[postId] = list.filter { $0.deleteAt <= 0 }
            reactionsUnavailable = false
        } catch {
            guard current(gen, key) else { return }
            handleError(error, feature: .reactions, forbiddenBanner: "You do not have permission to view reactions", failureBanner: "Could not load reactions")
        }
    }

    func toggleReaction(postId: String, emojiName: String) async {
        guard !reactionsUnavailable else { return }
        let existing = (reactionRecordsByPost[postId] ?? []).contains { $0.emojiName == emojiName && $0.userId == userId && $0.deleteAt <= 0 }
        let gen = generation, key = accountKey
        do {
            if existing {
                try await session.removeReaction(postId: postId, emojiName: emojiName)
                guard current(gen, key) else { return }
                reactionRecordsByPost[postId] = (reactionRecordsByPost[postId] ?? []).filter { !($0.emojiName == emojiName && $0.userId == userId) }
            } else {
                let record = try await session.addReaction(postId: postId, emojiName: emojiName, userId: userId)
                guard current(gen, key) else { return }
                let filtered = (reactionRecordsByPost[postId] ?? []).filter { !($0.emojiName == emojiName && $0.userId == userId) }
                reactionRecordsByPost[postId] = filtered + [record]
            }
            permissionMessage = nil
        } catch {
            guard current(gen, key) else { return }
            handleError(error, feature: .reactions, forbiddenBanner: "You do not have permission to react in this channel", failureBanner: "Could not update reaction")
        }
    }

    func isPostPinned(_ postId: String) -> Bool { pinnedPostIds.contains(postId) }

    func loadPinned(channelId: String, page: Int64 = 0, append: Bool = false) async {
        if append, pinnedLoading { return }
        let gen = generation, key = accountKey
        pinnedLoading = true
        do {
            let result = try await session.fetchPinnedPosts(channelId: channelId, page: max(0, page), perPage: 50)
            guard current(gen, key) else { return }
            pinnedChannelId = channelId
            if append {
                let fresh = Self.dedupe(pinnedPosts + result.posts)
                pinnedPosts = fresh
            } else { pinnedPosts = result.posts }
            pinnedPostIds = Set(pinnedPosts.map { $0.id })
            pinnedPage = max(0, page); pinnedHasMore = result.hasMore; pinnedLoading = false
            cacheFileIDs(result.posts)
        } catch {
            guard current(gen, key) else { return }
            pinnedLoading = false
            handleError(error, feature: .pins, forbiddenBanner: "You do not have permission to view pinned posts", failureBanner: "Could not load pinned posts")
        }
    }

    func loadMorePinned() async {
        guard let channel = pinnedChannelId, pinnedHasMore, !pinnedLoading else { return }
        await loadPinned(channelId: channel, page: pinnedPage + 1, append: true)
    }

    func setPinned(postId: String, pinned: Bool, channelId: String) async {
        guard !pinsUnavailable else { return }
        let gen = generation, key = accountKey
        do {
            try await session.setPin(postId: postId, pinned: pinned)
            guard current(gen, key) else { return }
            if pinned { pinnedPostIds.insert(postId) } else {
                pinnedPostIds.remove(postId)
                pinnedPosts.removeAll { $0.id == postId }
            }
            permissionMessage = nil
        } catch {
            guard current(gen, key) else { return }
            handleError(error, feature: .pins, forbiddenBanner: "You do not have permission to pin or unpin posts in this channel", failureBanner: "Could not update pin")
        }
    }

    // MARK: Status and preferences

    private static func propsDictionary(_ json: String) -> [String: Any] {
        guard let data = json.data(using: .utf8), let dict = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return [:] }
        return dict
    }

    func loadStatusAndPreferences() async {
        let gen = generation, key = accountKey
        do {
            let status = try await session.fetchMyStatus()
            guard current(gen, key) else { return }
            currentStatus = status.status
        } catch { if current(gen, key) { handleError(error, feature: .statusPrefs, forbiddenBanner: "Permission denied reading status", failureBanner: "Could not load status") } }

        guard current(gen, key) else { return }
        do {
            let push = try await session.fetchPushPreference()
            guard current(gen, key) else { return }
            if let push = push { pushPreference = push }
        } catch { if current(gen, key) { handleError(error, feature: .statusPrefs, forbiddenBanner: "Permission denied reading preferences", failureBanner: "Could not load push preference") } }

        guard current(gen, key) else { return }
        do {
            let json = try await session.fetchCurrentNotifyPropsJSON()
            guard current(gen, key) else { return }
            applyNotifyProps(json)
            statusPrefsUnavailable = false
        } catch { if current(gen, key) { handleError(error, feature: .statusPrefs, forbiddenBanner: "Permission denied reading notification settings", failureBanner: "Could not load notification settings") } }
    }

    private func applyNotifyProps(_ json: String) {
        let dict = Self.propsDictionary(json)
        if let push = dict["push"] as? String, ["all", "mention", "none"].contains(push) { pushPreference = push }
        if let email = dict["email"] as? String { emailEnabled = email == "true" }
        if let desktop = dict["desktop"] as? String {
            desktopRawValue = desktop
            desktopEnabled = desktop != "none"
        } else { desktopEnabled = false }
    }

    func setStatus(_ status: String) async {
        let gen = generation, key = accountKey
        do {
            let record = try await session.updateStatus(status, userId: userId)
            guard current(gen, key) else { return }
            currentStatus = record.status
            onStatusChanged(record.status)
        } catch { if current(gen, key) { handleError(error, feature: .statusPrefs, forbiddenBanner: "Permission denied updating status", failureBanner: "Could not update status") } }
    }

    func setPushPreference(_ value: String) async {
        let gen = generation, key = accountKey
        do {
            try await session.updatePushPreference(userId: userId, value: value)
            guard current(gen, key) else { return }
            pushPreference = value
        } catch { if current(gen, key) { handleError(error, feature: .statusPrefs, forbiddenBanner: "Permission denied updating push preference", failureBanner: "Could not update push preference") } }
    }

    func updateProfileNotifyProps(push: String? = nil, email: Bool? = nil, desktop: Bool? = nil) async {
        let gen = generation, key = accountKey
        do {
            let currentJSON = try await session.fetchCurrentNotifyPropsJSON()
            guard current(gen, key) else { return }
            let emailValue = email.map { $0 ? "true" : "false" }
            let desktopValue = desktop.map { $0 ? "all" : "none" }
            let merged = try await session.updateProfileNotifyProps(currentJson: currentJSON, push: push, email: emailValue, desktop: desktopValue)
            guard current(gen, key) else { return }
            applyNotifyProps(merged)
        } catch { if current(gen, key) { handleError(error, feature: .statusPrefs, forbiddenBanner: "Permission denied updating notification settings", failureBanner: "Could not update notification settings") } }
    }

    func saveNotificationSettings(status: String?, push: String, email: Bool, desktop: Bool) async {
        statusSaving = true
        if let status = status, userStatusesEnabled, status != currentStatus { await setStatus(status) }
        if push != pushPreference { await setPushPreference(push) }
        await updateProfileNotifyProps(push: push, email: email, desktop: desktop)
        statusSaving = false
    }

    // MARK: Channel attachment discovery

    func loadChannelAttachmentInfo(channelId: String) async {
        let gen = generation, key = accountKey
        do {
            let page = try await session.fetchChannelPostPage(channelId: channelId, perPage: 60)
            guard current(gen, key) else { return }
            cacheFileIDs(page.posts)
        } catch { }
    }

    // MARK: Uploads, downloads, previews

    func uploadsForTarget(_ targetKey: String) -> [AdvancedUploadItem] { uploads.filter { $0.targetKey == targetKey } }

    func readyFileIds(forTarget targetKey: String) -> [String] {
        uploads.filter { $0.targetKey == targetKey && $0.state == "done" }.flatMap { $0.fileIds }
    }

    func clearDoneUploads(forTarget targetKey: String) {
        uploads.removeAll { $0.targetKey == targetKey && $0.state == "done" }
    }

    @discardableResult
    func startUpload(from fileURL: URL, targetKey: String, channelId: String) -> UUID {
        let id = UUID()
        let attrs = try? FileManager.default.attributesOfItem(atPath: fileURL.path)
        let size = (attrs?[.size] as? NSNumber)?.int64Value ?? 0
        let item = AdvancedUploadItem(id: id, targetKey: targetKey, channelId: channelId,
                                      displayName: MessagingSession.safeDisplay(fileURL.lastPathComponent), sizeBytes: size,
                                      state: "pending", progress: 0, fileIds: [], errorMessage: nil)
        uploads.append(item)
        let cancellation = AdvancedRequestCancellation()
        uploadCancellations[id] = cancellation
        let gen = generation, key = accountKey
        tasks[id] = Task { [weak self] in
            guard let self = self else { return }
            await self.runUpload(id: id, fileURL: fileURL, channelId: channelId, cancellation: cancellation, gen: gen, accountKey: key)
        }
        return id
    }

    private func updateUploadItem(_ item: AdvancedUploadItem) {
        if let index = uploads.firstIndex(where: { $0.id == item.id }) { uploads[index] = item }
    }

    private func runUpload(id: UUID, fileURL: URL, channelId: String, cancellation: AdvancedRequestCancellation, gen: UInt64, accountKey expectedKey: String) async {
        guard var item = uploads.first(where: { $0.id == id }), current(gen, expectedKey) else { return }
        item.state = "uploading"; updateUploadItem(item)
        do {
            let result = try await session.uploadAttachment(fileURL: fileURL, channelId: channelId, cancellation: cancellation, onProgress: { [weak self] progress in
                Task { @MainActor in
                    guard let self = self, gen == self.generation, let current = self.uploads.first(where: { $0.id == id }) else { return }
                    var next = current; next.progress = progress; self.updateUploadItem(next)
                }
            })
            guard current(gen, expectedKey) else { return }
            if var latest = uploads.first(where: { $0.id == id }) {
                latest.state = "done"; latest.progress = 1; latest.fileIds = result.fileInfos.map { $0.id }
                updateUploadItem(latest)
            }
            cacheFileInfos(result.fileInfos)
            tasks[id] = nil; uploadCancellations[id] = nil
        } catch {
            guard current(gen, expectedKey) else { return }
            if cancellation.isCancelled || Task.isCancelled || (error as? AdvancedSessionError)?.kind == .cancelled || error is CancellationError {
                tasks[id] = nil; uploadCancellations[id] = nil
                return
            }
            if let currentItem = uploads.first(where: { $0.id == id }) {
                var failed = currentItem; failed.state = "failed"
                failed.errorMessage = (error is FfiError) ? "Unsupported file name or size" : "Attachment upload failed"
                updateUploadItem(failed)
            }
            handleError(error, feature: .fileUpload, forbiddenBanner: "You do not have permission to upload files to this channel", failureBanner: "Attachment upload failed")
            tasks[id] = nil; uploadCancellations[id] = nil
        }
    }

    func cancelUpload(id: UUID) {
        uploadCancellations[id]?.cancel()
        tasks[id]?.cancel()
        uploadCancellations[id] = nil; tasks[id] = nil
        uploads.removeAll { $0.id == id }
    }

    func loadFileInfo(fileId: String) async {
        if fileInfos[fileId] != nil { return }
        do {
            let info = try await session.fetchFileInfo(fileId: fileId)
            fileInfos[fileId] = info
        } catch { }
    }

    func downloadFile(fileId: String) async -> URL? {
        let gen = generation, key = accountKey
        let cancellation = AdvancedRequestCancellation()
        downloadCancellations[fileId] = cancellation
        downloadingIds.insert(fileId)
        do {
            let info: FileInfoRecord
            if let cached = fileInfos[fileId] { info = cached } else { info = try await session.fetchFileInfo(fileId: fileId) }
            guard current(gen, key) else { return nil }
            fileInfos[fileId] = info
            let url = try await session.downloadOriginal(fileId: fileId, fileInfo: info, cancellation: cancellation)
            guard current(gen, key), !cancellation.isCancelled else { return nil }
            downloadedURLs[fileId] = url; downloadingIds.remove(fileId); downloadCancellations[fileId] = nil
            return url
        } catch {
            downloadingIds.remove(fileId); downloadCancellations[fileId] = nil
            if current(gen, key) {
                handleError(error, feature: .fileDownload, forbiddenBanner: "You do not have permission to download this file", failureBanner: "Could not download file")
            }
            return nil
        }
    }

    @discardableResult
    func sendChannelPost(channelId: String, text: String, fileIds: [String]) async -> Bool {
        let gen = generation, key = accountKey
        do {
            let post = try await session.createPost(channelId: channelId, message: text, rootId: "", fileIds: fileIds, clientMsgId: UUID().uuidString.lowercased())
            guard current(gen, key) else { return false }
            clearDoneUploads(forTarget: "channel:\(channelId)")
            cacheFileIDs([post])
            return true
        } catch {
            if current(gen, key) { handleError(error, feature: .fileUpload, forbiddenBanner: "You do not have permission to post files in this channel", failureBanner: "Could not send message") }
            return false
        }
    }

    func boundedPreviewImage(fileId: String, thumbnail: Bool = false, targetMaxDim: Int64? = nil) async -> UIImage? {
        var resolved = fileInfos[fileId]
        if resolved == nil { resolved = try? await session.fetchFileInfo(fileId: fileId) }
        guard let info = resolved else { return nil }
        guard filePreviewPolicy(mimeType: info.mimeType) == "image" else { return nil }
        let gen = generation, key = accountKey
        fileInfos[fileId] = info
        if info.width > 0, info.height > 0 {
            guard let plan = try? previewDecodePlan(width: info.width, height: info.height, targetMaxDim: targetMaxDim ?? (thumbnail ? 400 : 1024)), plan.canDecode else { return nil }
        }
        do {
            let data = try await session.fetchPreviewBytes(fileId: fileId, thumbnail: thumbnail)
            guard current(gen, key) else { return nil }
            return AdvancedPreviewDecoder.image(from: data, targetMaxDim: targetMaxDim ?? (thumbnail ? 400 : 1024))
        } catch { return nil }
    }
}
