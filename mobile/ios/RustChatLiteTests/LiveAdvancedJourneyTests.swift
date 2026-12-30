import Foundation
import UIKit
import XCTest
@testable import RustChatLite

final class LiveAdvancedJourneyTests: XCTestCase {
    private struct LiveIdentity {
        let token: String
        let userId: String
        let origin: String
        let allowInsecure: Bool
        let controller: SessionController
        let store: SessionKeychainStore
    }

    override func setUp() async throws {
        try await super.setUp()
        let env = ProcessInfo.processInfo.environment
        guard let base = env["LITE_LIVE_BASE_URL"], !base.isEmpty else {
            throw XCTSkip("LITE_LIVE_BASE_URL not set")
        }
    }

    private func login(_ userEnv: String, _ passEnv: String) async throws -> LiveIdentity {
        let env = ProcessInfo.processInfo.environment
        let base = try XCTUnwrap(env["LITE_LIVE_BASE_URL"])
        let allowInsecure = base.lowercased().hasPrefix("http://")
        let loginId = try XCTUnwrap(env[userEnv])
        let password = try XCTUnwrap(env[passEnv])
        let origin = try canonicalServerOrigin(input: base, allowInsecureLocal: allowInsecure)
        for attempt in 1...3 {
            let service = "io.rustchat.lite.adv-live.\(UUID().uuidString.lowercased())"
            let store = SessionKeychainStore(service: service, metaService: "\(service).meta")
            let controller = SessionController(store: store, allowInsecureLocal: allowInsecure)
            do {
                let result = try await controller.loginPassword(serverUrl: base, loginId: loginId, password: password)
                let token = try XCTUnwrap(try store.load(storageKey: result.storageKey)?.token)
                return LiveIdentity(token: token, userId: result.userId, origin: origin, allowInsecure: allowInsecure, controller: controller, store: store)
            } catch let failure as AuthFailure where failure.kind == "network" {
                // Transient loopback TCP reset on stale keep-alive socket after server restart suites only;
                // HTTP auth failures (401 etc.) rethrow immediately via non-matching catch.
                if attempt == 3 { throw failure }
                try await Task.sleep(nanoseconds: UInt64(attempt) * 400_000_000)
            }
        }
        throw AuthFailure(kind: "network")
    }

    private func makeSession(_ identity: LiveIdentity) throws -> AdvancedMessagingSession {
        let token = identity.token
        let provider: () -> String? = { token }
        let client = try AdvancedURLSessionClient(baseUrl: identity.origin, tokenProvider: provider, allowInsecureLocal: identity.allowInsecure)
        return try AdvancedMessagingSession(baseUrl: identity.origin, tokenProvider: provider, client: client,
                                            accountKey: "\(identity.origin)|\(identity.userId)", allowInsecureLocal: identity.allowInsecure)
    }

    private func waitUntil(_ seconds: TimeInterval, _ condition: () async -> Bool) async -> Bool {
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            if await condition() { return true }
            try? await Task.sleep(nanoseconds: 200_000_000)
        }
        return await condition()
    }

    private func assertLiveForbidden(_ label: String, _ work: () async throws -> Void) async {
        do {
            try await work()
            XCTFail("\(label): expected HTTP 403 forbidden")
        } catch let error as AdvancedSessionError {
            XCTAssertEqual(error.kind, .forbidden, "\(label): got \(error.description)")
        } catch {
            XCTFail("\(label): expected AdvancedSessionError.forbidden, got \(type(of: error))")
        }
    }

    private func makeTempDir() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("adv-live-\(UUID().uuidString.lowercased())", isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true, attributes: nil)
        return url
    }

    private func notifyPropsDict(_ json: String) throws -> [String: Any] {
        let obj = try JSONSerialization.jsonObject(with: Data(json.utf8))
        return try XCTUnwrap(obj as? [String: Any])
    }

    private func jsonValueEqual(_ lhs: Any?, _ rhs: Any?) -> Bool {
        guard let lhs = lhs, let rhs = rhs else { return lhs == nil && rhs == nil }
        if let lData = try? JSONSerialization.data(withJSONObject: [lhs], options: [.sortedKeys]),
           let rData = try? JSONSerialization.data(withJSONObject: [rhs], options: [.sortedKeys]) { return lData == rData }
        return String(describing: lhs) == String(describing: rhs)
    }

    @MainActor
    func test01AdvancedMessagingFullJourneyOnLiveBackend() async throws {
        let env = ProcessInfo.processInfo.environment
        let teamId = try normalizeId(id: try XCTUnwrap(env["LITE_TEAM_ID"]))
        let publicChannelId = try normalizeId(id: try XCTUnwrap(env["LITE_PUBLIC_CHANNEL_ID"]))
        let a = try await login("LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        let b = try await login("LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        defer { try? a.store.deleteAll(); try? b.store.deleteAll() }
        let sessionA = try makeSession(a), sessionB = try makeSession(b)
        var unauthorizedFired = false
        let modelA = AdvancedMessagingModel(session: sessionA, origin: a.origin, userId: a.userId, accountKey: "\(a.origin)|\(a.userId)",
                                            onUnauthorized: { unauthorizedFired = true })
        defer { sessionA.purgeAttachmentCache(); sessionB.purgeAttachmentCache() }

        let caps = try await sessionA.fetchCapabilities()
        XCTAssertFalse(caps.postSearchNegotiated)
        XCTAssertFalse(isUnsupportedApiError(status: 200, compatHeader: nil))

        let marker = "ADV579LIVE\(UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(12))"
        let rootPost = try await sessionA.createPost(channelId: publicChannelId, message: "root \(marker)", rootId: "", clientMsgId: UUID().uuidString.lowercased())
        XCTAssertTrue(rootPost.rootId.isEmpty)
        var replyIds: [String] = []
        for index in 1...3 {
            let reply = try await sessionA.sendReply(channelId: publicChannelId, message: "reply \(index) \(marker)", rootId: rootPost.id,
                                                     fileIds: [], clientMsgId: UUID().uuidString.lowercased())
            XCTAssertEqual(reply.rootId, rootPost.id)
            replyIds.append(reply.id)
        }

        let firstPage = try await sessionA.fetchThreadPage(rootId: rootPost.id, limit: 2, cursor: nil)
        XCTAssertEqual(firstPage.root.id, rootPost.id)
        let cursor = try XCTUnwrap(firstPage.nextCursor, "Three replies with limit=2 must produce nextCursor")
        let secondPage = try await sessionA.fetchThreadPage(rootId: rootPost.id, limit: 2, cursor: cursor)
        var combined: [String] = []
        for post in (firstPage.orderedPosts + secondPage.orderedPosts) where !combined.contains(post.id) { combined.append(post.id) }
        XCTAssertEqual(combined.count, Set(combined).count)
        XCTAssertEqual(Set(combined), Set([rootPost.id] + replyIds))

        await modelA.openThread(rootId: rootPost.id, channelId: publicChannelId, teamId: teamId, limit: 2)
        await modelA.loadMoreThreadReplies(limit: 2)
        XCTAssertEqual(Set(modelA.threadPosts.map { $0.id }), Set([rootPost.id] + replyIds))
        XCTAssertEqual(modelA.threadPosts.count, 4)

        let followResult = try await sessionB.setThreadFollowing(userId: "me", teamId: teamId, threadId: rootPost.id, follow: true)
        XCTAssertEqual(followResult.id, rootPost.id)
        let appearedInFollowed = await waitUntil(5) {
            guard let list = try? await sessionB.fetchFollowedThreads(userId: "me", teamId: teamId, page: 0, perPage: 100, unread: false) else { return false }
            return list.threads.contains { $0.id == rootPost.id }
        }
        XCTAssertTrue(appearedInFollowed)

        let readThread = try await sessionB.markThreadRead(userId: "me", teamId: teamId, threadId: rootPost.id, timestampMs: Int64(Date().timeIntervalSince1970 * 1000))
        XCTAssertEqual(readThread.id, rootPost.id)
        let unfollowResult = try await sessionB.setThreadFollowing(userId: "me", teamId: teamId, threadId: rootPost.id, follow: false)
        XCTAssertFalse(unfollowResult.isFollowing)
        let disappearedFromFollowed = await waitUntil(5) {
            guard let list = try? await sessionB.fetchFollowedThreads(userId: "me", teamId: teamId, page: 0, perPage: 100, unread: false) else { return false }
            return !list.threads.contains { $0.id == rootPost.id }
        }
        XCTAssertTrue(disappearedFromFollowed)

        let searchMarker = "ADVSEARCH\(UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(12))"
        var seededIDs: [String] = []
        for index in 0..<8 {
            let seeded = try await sessionA.createPost(channelId: publicChannelId, message: "\(searchMarker) seed \(index)", rootId: "")
            seededIDs.append(seeded.id)
        }
        modelA.setTeamId(teamId)
        await modelA.search(terms: searchMarker, teamId: teamId, perPage: 3)
        XCTAssertFalse(modelA.searchUnavailable)
        XCTAssertEqual(modelA.searchResults.count, 3)
        XCTAssertTrue(modelA.searchHasMore)
        await modelA.loadMoreSearch()
        XCTAssertEqual(modelA.searchPage, 1)
        XCTAssertEqual(modelA.searchResults.count, 6)
        XCTAssertEqual(Set(modelA.searchResults.map { $0.id }).count, 6)
        XCTAssertTrue(modelA.searchResults.allSatisfy { seededIDs.contains($0.id) })
        XCTAssertEqual(Set(modelA.searchResults.map { $0.id }).count, 6)

        let page0 = try await sessionA.searchTeam(teamId: teamId, terms: searchMarker, page: 0, perPage: 3)
        let page1 = try await sessionA.searchTeam(teamId: teamId, terms: searchMarker, page: 1, perPage: 3)
        let page2 = try await sessionA.searchTeam(teamId: teamId, terms: searchMarker, page: 2, perPage: 3)
        let allIDs = (page0.posts + page1.posts).map { $0.id }
        XCTAssertEqual(Set(allIDs).count, allIDs.count)
        XCTAssertEqual(page0.posts.count, 3); XCTAssertTrue(page0.hasMore)
        XCTAssertEqual(page1.posts.count, 3); XCTAssertTrue(page1.hasMore)
        XCTAssertFalse(page2.hasMore)
        let allEight = Set((page0.posts + page1.posts + page2.posts).map { $0.id })
        XCTAssertEqual(allEight, Set(seededIDs))

        let added = try await sessionA.addReaction(postId: rootPost.id, emojiName: "thumbsup", userId: a.userId)
        XCTAssertEqual(added.emojiName, "thumbsup")
        XCTAssertEqual(added.userId, a.userId)
        let reactionsSeenByB = try await sessionB.listReactions(postId: rootPost.id)
        XCTAssertTrue(reactionsSeenByB.contains { $0.userId == a.userId && $0.emojiName == "thumbsup" })
        await modelA.loadReactions(postId: rootPost.id)
        XCTAssertTrue(modelA.reactionGroups(for: rootPost.id).contains { $0.emojiName == "thumbsup" && $0.count >= 1 })
        try await sessionA.removeReaction(postId: rootPost.id, emojiName: "thumbsup")
        let removedOnServer = await waitUntil(5) {
            guard let list = try? await sessionB.listReactions(postId: rootPost.id) else { return false }
            return !list.contains { $0.userId == a.userId && $0.emojiName == "thumbsup" }
        }
        XCTAssertTrue(removedOnServer)

        try await sessionB.setPin(postId: rootPost.id, pinned: true)
        let pinnedByB = try await sessionB.fetchPinnedPosts(channelId: publicChannelId, page: 0, perPage: 50)
        XCTAssertTrue(pinnedByB.posts.contains { $0.id == rootPost.id })
        await modelA.loadPinned(channelId: publicChannelId)
        XCTAssertTrue(modelA.isPostPinned(rootPost.id))
        try await sessionB.setPin(postId: rootPost.id, pinned: false)
        let afterUnpin = try await sessionB.fetchPinnedPosts(channelId: publicChannelId, page: 0, perPage: 50)
        XCTAssertFalse(afterUnpin.posts.contains { $0.id == rootPost.id })

        let originalStatus = try await sessionA.fetchMyStatus()
        await modelA.setStatus("away")
        let statusOnServer = try await sessionA.fetchMyStatus()
        XCTAssertEqual(statusOnServer.status, "away")
        _ = try await sessionA.updateStatus(originalStatus.status, userId: a.userId)
        let restoredStatus = try await sessionA.fetchMyStatus()
        XCTAssertEqual(restoredStatus.status, originalStatus.status)

        let originalPush = try? await sessionA.fetchPushPreference()
        let tempPush = originalPush == "mention" ? "all" : "mention"
        try await sessionA.updatePushPreference(userId: a.userId, value: tempPush)
        let pushNow = try await sessionA.fetchPushPreference()
        XCTAssertEqual(pushNow, tempPush)
        try await sessionA.updatePushPreference(userId: a.userId, value: originalPush ?? "mention")

        let currentJSON = try await sessionA.fetchCurrentNotifyPropsJSON()
        let originalProps = try notifyPropsDict(currentJSON)
        let mergedJSON = try await sessionA.updateProfileNotifyProps(currentJson: currentJSON, push: "none", email: nil, desktop: nil)
        let mergedProps = try notifyPropsDict(mergedJSON)
        XCTAssertEqual(mergedProps["push"] as? String, "none")
        for (key, value) in originalProps where key != "push" {
            XCTAssertTrue(jsonValueEqual(mergedProps[key], value), "notify_props key \(key) changed during merge")
        }
        let persistedProps = try notifyPropsDict(try await sessionA.fetchCurrentNotifyPropsJSON())
        XCTAssertEqual(persistedProps["push"] as? String, "none")
        if let restoreBody = try? JSONSerialization.data(withJSONObject: ["notify_props": originalProps]) {
            _ = try? await sessionA.sendAPI(method: "PUT", path: "/api/v4/users/me/patch", body: restoreBody)
        }

        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4))
        let pngData = renderer.pngData { context in
            context.cgContext.setFillColor(UIColor.systemGreen.cgColor)
            context.cgContext.fill(CGRect(x: 0, y: 0, width: 4, height: 4))
        }
        let txtData = Data("advanced live attachment text \(marker)".utf8)
        let localDir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: localDir) }
        let pngURL = localDir.appendingPathComponent("tiny.png")
        let txtURL = localDir.appendingPathComponent("note.txt")
        try pngData.write(to: pngURL); try txtData.write(to: txtURL)

        let pngUpload = try await sessionA.uploadAttachment(fileURL: pngURL, channelId: publicChannelId)
        let txtUpload = try await sessionA.uploadAttachment(fileURL: txtURL, channelId: publicChannelId)
        let pngInfo = try XCTUnwrap(pngUpload.fileInfos.first)
        let txtInfo = try XCTUnwrap(txtUpload.fileInfos.first)
        XCTAssertEqual(pngInfo.size, Int64(pngData.count))
        XCTAssertEqual(txtInfo.size, Int64(txtData.count))

        let filePost = try await sessionA.createPost(channelId: publicChannelId, message: "with files \(marker)", rootId: "", fileIds: [pngInfo.id, txtInfo.id])
        let pngInfoLinked = try await sessionA.fetchFileInfo(fileId: pngInfo.id)
        XCTAssertTrue(filePost.fileIds.contains(pngInfo.id) || pngInfoLinked.postId == filePost.id)
        XCTAssertEqual(pngInfoLinked.id, pngInfo.id)

        let downloadedPNGURL = try await sessionA.downloadOriginal(fileId: pngInfo.id, fileInfo: pngInfo)
        let downloadedPNG = try Data(contentsOf: downloadedPNGURL)
        XCTAssertEqual(downloadedPNG, pngData)
        let downloadedTXTURL = try await sessionA.downloadOriginal(fileId: txtInfo.id, fileInfo: txtInfo)
        XCTAssertEqual(try Data(contentsOf: downloadedTXTURL), txtData)

        let width = max(pngInfoLinked.width, 4), height = max(pngInfoLinked.height, 4)
        let previewPlan = try previewDecodePlan(width: width, height: height, targetMaxDim: 1024)
        XCTAssertTrue(previewPlan.canDecode)
        XCTAssertLessThanOrEqual(previewPlan.targetWidth, 1024)
        let thumbPlan = try previewDecodePlan(width: width, height: height, targetMaxDim: 400)
        XCTAssertTrue(thumbPlan.canDecode)
        if let previewBytes = try? await sessionA.fetchPreviewBytes(fileId: pngInfo.id, thumbnail: false), !previewBytes.isEmpty {
            if let decoded = AdvancedPreviewDecoder.image(from: previewBytes, targetMaxDim: 1024) {
                XCTAssertLessThanOrEqual(decoded.cgImage?.width ?? 0, 1024)
                XCTAssertLessThanOrEqual(decoded.cgImage?.height ?? 0, 1024)
            }
        }
        XCTAssertNotNil(AdvancedPreviewDecoder.image(from: pngData, targetMaxDim: 1024))

        let fakeSVG = localDir.appendingPathComponent("fake.svg")
        try Data("<svg onload=\"alert(1)\"></svg>".utf8).write(to: fakeSVG)
        do {
            _ = try await sessionA.uploadAttachment(fileURL: fakeSVG, channelId: publicChannelId)
            XCTFail("Fake SVG upload must be rejected locally")
        } catch { XCTAssertTrue(error is FfiError) }

        let cancelToken = AdvancedRequestCancellation()
        let downloadTask = Task {
            try await sessionA.downloadOriginal(fileId: txtInfo.id, fileInfo: txtInfo, cancellation: cancelToken)
        }
        cancelToken.cancel()
        downloadTask.cancel()
        _ = try? await downloadTask.value
        try? await Task.sleep(nanoseconds: 300_000_000)
        let partialsAfterCancel = ((try? FileManager.default.contentsOfDirectory(at: sessionA.accountCacheDirectory, includingPropertiesForKeys: nil, options: [])) ?? [])
            .filter { $0.pathExtension == "partial" }
        XCTAssertTrue(partialsAfterCancel.isEmpty)

        modelA.fileInfos[pngInfo.id] = pngInfo
        _ = await modelA.downloadFile(fileId: pngInfo.id)
        XCTAssertNotNil(modelA.downloadedURLs[pngInfo.id])
        XCTAssertTrue(FileManager.default.fileExists(atPath: sessionA.accountCacheDirectory.path))
        modelA.resetForAccountChange()
        XCTAssertFalse(FileManager.default.fileExists(atPath: sessionA.accountCacheDirectory.path))
        XCTAssertTrue(modelA.downloadedURLs.isEmpty && modelA.uploads.isEmpty)
        XCTAssertTrue(modelA.searchResults.isEmpty && modelA.threadPosts.isEmpty && modelA.followedThreads.isEmpty)
        XCTAssertFalse(unauthorizedFired)

        _ = await a.controller.logout()
        _ = await b.controller.logout()
    }

    @MainActor
    func test02UnauthorizedIsolationAndTeamScopeOnLiveBackend() async throws {
        let env = ProcessInfo.processInfo.environment
        let teamId = try normalizeId(id: try XCTUnwrap(env["LITE_TEAM_ID"]))
        let publicChannelId = try normalizeId(id: try XCTUnwrap(env["LITE_PUBLIC_CHANNEL_ID"]))
        let a = try await login("LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        let b = try await login("LITE_LIVE_USER_B", "LITE_LIVE_PASS_B")
        defer { try? a.store.deleteAll(); try? b.store.deleteAll() }
        let sessionA = try makeSession(a), sessionB = try makeSession(b)
        defer { sessionA.purgeAttachmentCache(); sessionB.purgeAttachmentCache() }

        let suffix = UUID().uuidString.lowercased().replacingOccurrences(of: "-", with: "").prefix(12)
        let channelBody = try JSONSerialization.data(withJSONObject: [
            "team_id": teamId, "name": "advsec-\(suffix)", "display_name": "AdvSec \(suffix)", "type": "P",
        ])
        let channelData = try await sessionB.sendAPI(method: "POST", path: "/api/v4/channels", body: channelBody)
        let privateChannel = try parseChannel(bytes: channelData)
        XCTAssertEqual(privateChannel.channelType, "P")
        let privateChannelId = privateChannel.id

        let secretMarker = "ADVSECRET\(suffix)"
        let publicMarker = "ADVPUBLIC\(suffix)"
        _ = try await sessionA.createPost(channelId: publicChannelId, message: "public \(publicMarker)", rootId: "")
        let secretPost = try await sessionB.createPost(channelId: privateChannelId, message: "secret \(secretMarker)", rootId: "")

        let localDir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: localDir) }
        let secretTxtURL = localDir.appendingPathComponent("secret.txt")
        let secretBytes = Data("secret file \(secretMarker)".utf8)
        try secretBytes.write(to: secretTxtURL)
        let secretUpload = try await sessionB.uploadAttachment(fileURL: secretTxtURL, channelId: privateChannelId)
        let secretFile = try XCTUnwrap(secretUpload.fileInfos.first)

        let publicTxtURL = localDir.appendingPathComponent("public.txt")
        try Data("public upload".utf8).write(to: publicTxtURL)
        let publicUpload = try await sessionA.uploadAttachment(fileURL: publicTxtURL, channelId: publicChannelId)
        let publicFile = try XCTUnwrap(publicUpload.fileInfos.first)

        let searchA = try await sessionA.searchTeam(teamId: teamId, terms: secretMarker, page: 0, perPage: 50)
        XCTAssertFalse(searchA.posts.contains { $0.id == secretPost.id || $0.message.contains(secretMarker) })

        await assertLiveForbidden("A thread posts") { _ = try await sessionA.fetchThreadPage(rootId: secretPost.id) }
        await assertLiveForbidden("A list reactions") { _ = try await sessionA.listReactions(postId: secretPost.id) }
        await assertLiveForbidden("A download file") { _ = try await sessionA.downloadOriginal(fileId: secretFile.id, fileInfo: secretFile) }
        await assertLiveForbidden("A file info") { _ = try await sessionA.fetchFileInfo(fileId: secretFile.id) }
        await assertLiveForbidden("A upload to private channel") { _ = try await sessionA.uploadAttachment(fileURL: publicTxtURL, channelId: privateChannelId) }
        await assertLiveForbidden("A channel posts in private channel") { _ = try await sessionA.fetchChannelPostPage(channelId: privateChannelId) }
        await assertLiveForbidden("A team search endpoint with private channel ID") { _ = try await sessionA.searchTeam(teamId: privateChannelId, terms: secretMarker, page: 0, perPage: 20) }

        let globalSearchBody = try buildSearchBody(terms: secretMarker, page: 0, perPage: 50)
        let globalSearchData = try? await sessionA.sendAPI(method: "POST", path: "/api/v4/posts/search", body: Data(globalSearchBody.utf8), maxBytes: AdvancedMessagingSession.maxPageBytes)
        if let data = globalSearchData, let page = try? parseSearchPostsPage(bytes: data, perPage: 50) {
            XCTAssertFalse(page.posts.contains { $0.id == secretPost.id })
        }

        let bPosts = try await sessionB.fetchChannelPostPage(channelId: privateChannelId, perPage: 20)
        XCTAssertTrue(bPosts.posts.contains { $0.id == secretPost.id })
        let bFileURL = try await sessionB.downloadOriginal(fileId: secretFile.id, fileInfo: secretFile)
        XCTAssertEqual(try Data(contentsOf: bFileURL), secretBytes)
        _ = try await sessionB.createPost(channelId: privateChannelId, message: "B still active after A attempts", rootId: "")

        let modelA = AdvancedMessagingModel(session: sessionA, origin: a.origin, userId: a.userId, accountKey: "\(a.origin)|\(a.userId)")
        modelA.setTeamId(teamId)
        await modelA.search(terms: publicMarker, teamId: teamId, perPage: 20)
        XCTAssertTrue(modelA.searchResults.contains { $0.message.contains(publicMarker) })
        modelA.fileInfos[publicFile.id] = publicFile
        _ = await modelA.downloadFile(fileId: publicFile.id)
        XCTAssertTrue(modelA.downloadedURLs[publicFile.id] != nil)
        modelA.resetForAccountChange()
        XCTAssertTrue(modelA.searchResults.isEmpty && modelA.downloadedURLs.isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: sessionA.accountCacheDirectory.path))

        _ = await a.controller.logout()
        XCTAssertNil(try? a.store.active())

        let a2 = try await login("LITE_LIVE_USER_A", "LITE_LIVE_PASS_A")
        defer { try? a2.store.deleteAll() }
        let sessionA2 = try makeSession(a2)
        defer { sessionA2.purgeAttachmentCache() }
        let modelA2 = AdvancedMessagingModel(session: sessionA2, origin: a2.origin, userId: a2.userId, accountKey: "\(a2.origin)|\(a2.userId)")
        XCTAssertTrue(modelA2.searchResults.isEmpty && modelA2.downloadedURLs.isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: sessionA2.accountCacheDirectory.path))
        let postReloginSearch = try await sessionA2.searchTeam(teamId: teamId, terms: secretMarker, page: 0, perPage: 50)
        XCTAssertFalse(postReloginSearch.posts.contains { $0.id == secretPost.id })
        await assertLiveForbidden("A re-login thread posts still forbidden") { _ = try await sessionA2.fetchThreadPage(rootId: secretPost.id) }

        _ = try? await sessionB.sendAPI(method: "DELETE", path: "/api/v4/channels/\(privateChannelId)")
        _ = await a2.controller.logout()
        _ = await b.controller.logout()
    }
}
