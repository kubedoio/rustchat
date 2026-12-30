import Foundation
import XCTest
@testable import RustChatLite

final class ProtocolFfiSmokeTests: XCTestCase {
    private let userA = "q5ozsccp1jyotk5sg8izac69cc"
    private let userB = "6ri3pmiusb8wfk44gpicmqb9oc"
    private let channelO = "huoo8q3h13ntfy8shhtm5amtwo"
    private let post1 = "ne9rk39eucjp8jnsejubef4yyy"
    private let post2 = "b1698bmuqtr9jbi58mo5u1y4ao"
    private let teamId = "yyyyyyyyyyyyyyyyyyyyyyyyyy"
    private let chanDId = "rrrrrrrrrrrrrrrrrrrrrrrrrr"
    private let sessionId = "eeeeeeeeeeeeeeeeeeeeeeeeee"
    private let uuid = "123e4567-e89b-12d3-a456-426614174000"

    private func utf8(_ s: String) -> Data { Data(s.utf8) }
    private func channelJson(_ id: String? = nil, _ type: String = "O", _ team: String? = nil) -> String {
        let cid = id ?? channelO, tid = team ?? teamId
        return #"{"id":"\#(cid)","team_id":"\#(tid)","type":"\#(type)","display_name":"Disp \#(type)","name":"name-\#(type)","header":"Header H","purpose":"Purpose P","last_post_at":77}"#
    }
    private func postJson(_ id: String, _ created: Int64) -> String {
        #"{"id":"\#(id)","channel_id":"\#(channelO)","user_id":"\#(uuid)","root_id":"\#(post2)","message":"hello \#(id)","type":"custom","create_at":\#(created),"update_at":202,"delete_at":0,"is_pinned":true}"#
    }
    private func expectFfi(_ expected: FfiError, _ block: () throws -> Void) {
        XCTAssertThrowsError(try block()) { XCTAssertEqual($0 as? FfiError, expected) }
    }

    func testChannelsPostsAndPages() throws {
        for id in [userA, userB, channelO, post1, post2, teamId, chanDId, sessionId] {
            XCTAssertEqual(id, try normalizeId(id: id))
        }
        XCTAssertEqual(post1, try normalizeId(id: uuid))
        let ch = try parseChannel(bytes: utf8(channelJson(channelO.uppercased())))
        XCTAssertEqual(ch.id, channelO); XCTAssertEqual(ch.teamId, teamId); XCTAssertFalse(ch.teamId.isEmpty)
        XCTAssertEqual(ch.channelType, "O"); XCTAssertEqual(ch.displayName, "Disp O"); XCTAssertEqual(ch.name, "name-O")
        XCTAssertEqual(ch.header, "Header H"); XCTAssertEqual(ch.purpose, "Purpose P"); XCTAssertEqual(ch.lastPostAt, 77)
        let p = try parsePost(bytes: utf8(postJson(post1, 101)))
        XCTAssertEqual(p.id, post1); XCTAssertEqual(p.channelId, channelO); XCTAssertEqual(p.userId, post1)
        XCTAssertEqual(p.rootId, post2); XCTAssertNotEqual(p.channelId, p.rootId); XCTAssertEqual(p.postType, "custom")
        XCTAssertEqual(p.createAt, 101); XCTAssertEqual(p.updateAt, 202); XCTAssertTrue(p.isPinned)
        for order in [[post1, post2], [post2, post1]] {
            let map = [post1: postJson(post1, 200), post2: postJson(post2, 100)]
            let postsObj = "{" + map.map { "\"\($0.key)\":" + $0.value }.joined(separator: ",") + "}"
            let ordArr = "[" + order.map { "\"\($0)\"" }.joined(separator: ",") + "]"
            let page = try parsePostPage(bytes: utf8(#"{"order":"# + ordArr + #","posts":"# + postsObj + "}"))
            XCTAssertEqual(page.order, order); XCTAssertEqual(page.posts.map { $0.id }, order)
            for (i, post) in page.posts.enumerated() { XCTAssertEqual(page.order[i], post.id) }
            XCTAssertEqual(page.oldestPostId, post2); XCTAssertEqual(page.newestPostId, post1)
        }
        let channels = try parseChannelList(bytes: utf8("[\(channelJson()),\(channelJson(chanDId, "D", ""))]"))
        XCTAssertEqual(channels.count, 2); XCTAssertEqual(channels[0].teamId, teamId)
        XCTAssertEqual(channels[1].channelType, "D"); XCTAssertEqual(channels[1].teamId, "")
        expectFfi(.InvalidInput) { _ = try parseChannel(bytes: utf8(channelJson(nil, "X"))) }
    }

    func testTeamsUnreadStatusesAndSessions() throws {
        let teams = try parseTeamList(bytes: utf8(#"[{"id":"\#(teamId)","name":"team-name","display_name":"Team Disp","type":"O"}]"#))
        XCTAssertEqual(teams.count, 1); XCTAssertEqual(teams[0].id, teamId); XCTAssertEqual(teams[0].teamType, "O")
        XCTAssertEqual(teams[0].name, "team-name"); XCTAssertEqual(teams[0].displayName, "Team Disp")
        let unread = try parseTeamUnread(bytes: utf8(#"{"team_id":"\#(teamId)","msg_count":7,"mention_count":3}"#))
        XCTAssertEqual(unread.teamId, teamId); XCTAssertEqual(unread.msgCount, 7); XCTAssertEqual(unread.mentionCount, 3)
        let st = try parseStatusList(bytes: utf8(#"[{"user_id":"\#(userA)","status":"dnd","manual":true,"last_activity_at":12345}]"#))
        XCTAssertEqual(st[0].userId, userA); XCTAssertEqual(st[0].status, "dnd"); XCTAssertTrue(st[0].manual); XCTAssertEqual(st[0].lastActivityAt, 12345)
        func sJson(_ oauth: Bool) -> String { #"{"id":"\#(sessionId)","user_id":"\#(userA)","device_id":"dev-1","create_at":10,"expires_at":20,"last_activity_at":15,"is_oauth":\#(oauth),"token":""}"# }
        let sessions = try parseSessionList(bytes: utf8("[" + sJson(false) + "," + sJson(true) + "]"))
        XCTAssertEqual(sessions.count, 2); let s = sessions[1]
        XCTAssertEqual(s.id, sessionId); XCTAssertEqual(s.userId, userA); XCTAssertNotEqual(s.id, s.userId)
        XCTAssertEqual(s.deviceId, "dev-1"); XCTAssertEqual(s.createAt, 10); XCTAssertEqual(s.expiresAt, 20); XCTAssertEqual(s.lastActivityAt, 15)
        XCTAssertFalse(sessions[0].isOauth); XCTAssertTrue(s.isOauth)
        expectFfi(.InvalidInput) { _ = try parseSessionList(bytes: utf8(#"[{"id":"\#(self.sessionId)","user_id":"\#(self.userA)","device_id":"d","create_at":1,"expires_at":2,"last_activity_at":3,"is_oauth":false,"token":"nonempty-token"}]"#)) }
    }

    func testCapabilitiesAndHttpStatus() throws {
        let cap = try parseClientCapabilities(bytes: utf8(#"{"Version":"9.5.0","OpenId":"true","GoogleOAuth":"false","Office365OAuth":"false"}"#))
        XCTAssertEqual(cap.mmVersion, "9.5.0"); XCTAssertTrue(cap.oidc); XCTAssertFalse(cap.googleOauth); XCTAssertFalse(cap.office365Oauth)
        expectFfi(.InvalidInput) { _ = try parseClientCapabilities(bytes: utf8(#"{"Version":"9.4.0","OpenId":"true"}"#)) }
        XCTAssertTrue(classifyHttpStatus(status: 200, retryAfterHeader: nil, compatHeader: "1").ok)
        let un = classifyHttpStatus(status: 200, retryAfterHeader: nil, compatHeader: "unsupported")
        XCTAssertFalse(un.ok); XCTAssertEqual(un.kind, "unsupported"); XCTAssertFalse(un.retryable)
        let rl = classifyHttpStatus(status: 429, retryAfterHeader: "30", compatHeader: nil)
        XCTAssertTrue(rl.retryable); XCTAssertEqual(rl.retryAfterMs, 30000)
        XCTAssertEqual(classifyHttpStatus(status: 501, retryAfterHeader: nil, compatHeader: nil).kind, "unsupported")
        let srv = classifyHttpStatus(status: 503, retryAfterHeader: nil, compatHeader: nil)
        XCTAssertEqual(srv.kind, "server"); XCTAssertTrue(srv.retryable)
        let bad = classifyHttpStatus(status: -1, retryAfterHeader: nil, compatHeader: nil)
        XCTAssertFalse(bad.ok); XCTAssertEqual(bad.kind, "malformed_response"); XCTAssertFalse(bad.retryable)
    }

    func testWsEventsQueriesAndErrorVariants() throws {
        let hello = try parseWsEvent(bytes: utf8(#"{"event":"hello","seq":0,"data":{"connection_id":"conn-1","server_version":"9.5.0"}}"#))
        XCTAssertEqual(hello.kind, "hello"); XCTAssertEqual(hello.connectionId, "conn-1"); XCTAssertEqual(hello.seq, Int64(0)); XCTAssertFalse(hello.isSnapshotRefresh)
        let inner = postJson(post1, 200).replacingOccurrences(of: "\"", with: "\\\"")
        let posted = try parseWsEvent(bytes: utf8(#"{"event":"posted","seq":5,"data":{"post":"\#(inner)","channel_type":"O","sender_name":"alice"}}"#))
        XCTAssertEqual(posted.kind, "posted"); XCTAssertEqual(posted.post?.id, post1); XCTAssertFalse(posted.isSnapshotRefresh)
        let resync = try parseWsEvent(bytes: utf8(#"{"event":"resync_required","seq":9,"data":{"reason":"session_expired","connection_id":"conn-1","last_seq":8}}"#))
        XCTAssertEqual(resync.kind, "resync_required"); XCTAssertTrue(resync.isSnapshotRefresh); XCTAssertEqual(resync.reason, "session_expired")
        let other = try parseWsEvent(bytes: utf8(#"{"event":"future_event","seq":10}"#))
        XCTAssertEqual(other.kind, "other"); XCTAssertEqual(other.eventName, "future_event")
        XCTAssertEqual(try postsPageQuery(beforeId: nil, afterId: nil, perPage: 60), "?per_page=60")
        XCTAssertEqual(try postsPageQuery(beforeId: post1, afterId: nil, perPage: 500), "?per_page=200&before=\(post1)")
        XCTAssertEqual(shrinkPerPageOnOversize(current: 60), 30)
        expectFfi(.InvalidInput) { _ = try postsPageQuery(beforeId: self.post1, afterId: self.post2, perPage: 60) }
        expectFfi(.InvalidId) { _ = try parseChannel(bytes: utf8(self.channelJson("bad"))) }
        expectFfi(.InputTooLarge) { _ = try parseClientCapabilities(bytes: Data(count: 65537)) }
        expectFfi(.InvalidJson) { _ = try parseChannel(bytes: utf8("{broken")) }
    }
}
