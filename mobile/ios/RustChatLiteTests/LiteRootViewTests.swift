import XCTest
@testable import RustChatLite

final class LiteRootViewTests: XCTestCase {
    private func channel(_ type: String, display: String = "", name: String = "town-square") -> ChannelRecord {
        ChannelRecord(id: "huoo8q3h13ntfy8shhtm5amtwo", teamId: type == "D" ? "" : "yyyyyyyyyyyyyyyyyyyyyyyyyy",
            channelType: type, displayName: display, name: name, header: "", purpose: "", lastPostAt: 0)
    }

    func testChannelTitleAndTypeLabels() {
        XCTAssertEqual(LiteUIFormat.channelTitle(channel("O", display: "Town Square")), "Town Square")
        XCTAssertEqual(LiteUIFormat.channelTitle(channel("O")), "town-square")
        XCTAssertEqual(LiteUIFormat.channelTypeLabel(channel("D")), "Direct")
        XCTAssertEqual(LiteUIFormat.channelTypeLabel(channel("G")), "Group")
        XCTAssertEqual(LiteUIFormat.channelTypeLabel(channel("O")), "Channel")
        XCTAssertEqual(LiteUIFormat.channelTypeLabel(channel("P")), "Channel")
    }

    func testPasswordSubmitValidationTrimsAndRespectsBusy() {
        XCTAssertTrue(LiteUIFormat.canSubmitPassword(server: "https://chat.example.com", user: "alice", password: String(decoding: [112,119] as [UInt8], as: UTF8.self), busy: false))
        XCTAssertFalse(LiteUIFormat.canSubmitPassword(server: "   ", user: "alice", password: String(decoding: [112,119] as [UInt8], as: UTF8.self), busy: false))
        XCTAssertFalse(LiteUIFormat.canSubmitPassword(server: "https://chat.example.com", user: " \n ", password: String(decoding: [112,119] as [UInt8], as: UTF8.self), busy: false))
        XCTAssertFalse(LiteUIFormat.canSubmitPassword(server: "https://chat.example.com", user: "alice", password: "", busy: false))
        XCTAssertFalse(LiteUIFormat.canSubmitPassword(server: "https://chat.example.com", user: "alice", password: String(decoding: [112,119] as [UInt8], as: UTF8.self), busy: true))
        XCTAssertTrue(LiteUIFormat.canSubmitPassword(server: "https://chat.example.com", user: " alice ", password: String(decoding: [32] as [UInt8], as: UTF8.self), busy: false))
    }

    func testComposerSendLimitAndUnreadBadge() {
        XCTAssertFalse(LiteUIFormat.canSend(input: ""))
        XCTAssertFalse(LiteUIFormat.canSend(input: " \n\t "))
        XCTAssertTrue(LiteUIFormat.canSend(input: String(repeating: "x", count: 4000)))
        XCTAssertFalse(LiteUIFormat.canSend(input: String(repeating: "x", count: 4001)))
        XCTAssertNil(LiteUIFormat.unreadBadgeText(0)); XCTAssertNil(LiteUIFormat.unreadBadgeText(-1))
        XCTAssertEqual(LiteUIFormat.unreadBadgeText(1), "1"); XCTAssertEqual(LiteUIFormat.unreadBadgeText(1234), "1234")
    }

    func testServerLabelStripsTrailingSlashesAndKeepsHost() {
        XCTAssertEqual(LiteUIFormat.serverLabel("https://chat.example.com/"), "https://chat.example.com")
        XCTAssertEqual(LiteUIFormat.serverLabel("https://chat.example.com//"), "https://chat.example.com")
        XCTAssertEqual(LiteUIFormat.serverLabel("https://chat.example.com"), "https://chat.example.com")
    }

    func testSeparateMentionAndUnreadBadgeLabels() {
        XCTAssertNil(LiteUIFormat.mentionBadgeText(0)); XCTAssertNil(LiteUIFormat.mentionBadgeText(-3))
        XCTAssertEqual(LiteUIFormat.mentionBadgeText(1), "@1"); XCTAssertEqual(LiteUIFormat.mentionBadgeText(12), "@12")
        XCTAssertEqual(LiteUIFormat.mentionAccessibilityLabel(12), "12 mentions")
        XCTAssertEqual(LiteUIFormat.mentionAccessibilityLabel(0), "0 mentions")
        XCTAssertEqual(LiteUIFormat.unreadBadgeText(5), "5")
        XCTAssertEqual(LiteUIFormat.unreadAccessibilityLabel(5), "5 unread messages")
        XCTAssertEqual(LiteUIFormat.unreadAccessibilityLabel(-1), "0 unread messages")
    }

    func testPresenceLabelsIndicatorsAndDMPeerIDs() throws {
        let indicators = ["online", "away", "dnd", "offline"].map { LiteUIFormat.presenceIndicator($0) }
        XCTAssertFalse(indicators.contains("")); XCTAssertEqual(Set(indicators).count, 4)
        for status in ["online", "away", "dnd", "offline"] {
            XCTAssertEqual(LiteUIFormat.presenceAccessibilityLabel(status), "Presence: \(status)")
            XCTAssertTrue(LiteUIFormat.presenceStatuses.contains(status))
        }
        let u1 = "11111111-1111-4111-8111-111111111111", u2 = "22222222-2222-4222-8222-222222222222"
        let mm1 = try normalizeId(id: u1), mm2 = try normalizeId(id: u2)
        let selfId = mm1, peer = mm2
        let canon = ChannelRecord(id: "huoo8q3h13ntfy8shhtm5amtwo", teamId: "", channelType: "D", displayName: "Bob", name: "\(u1)__\(u2)", header: "", purpose: "", lastPostAt: 0)
        XCTAssertEqual(LiteUIFormat.dmPeerUserId(canon, currentUserId: selfId), peer)
        let legacy = ChannelRecord(id: canon.id, teamId: "", channelType: "D", displayName: "Bob", name: "dm_\(u2)_\(u1)", header: "", purpose: "", lastPostAt: 0)
        XCTAssertEqual(LiteUIFormat.dmPeerUserId(legacy, currentUserId: selfId), peer)
        let mmNamed = ChannelRecord(id: canon.id, teamId: "", channelType: "D", displayName: "Bob", name: "\(mm2)__\(mm1)", header: "", purpose: "", lastPostAt: 0)
        XCTAssertEqual(LiteUIFormat.dmPeerUserId(mmNamed, currentUserId: selfId), peer)
        XCTAssertNil(LiteUIFormat.dmPeerUserId(channel("O"), currentUserId: selfId))
        let bad = ChannelRecord(id: canon.id, teamId: "", channelType: "D", displayName: "Bob", name: "not-a-peer", header: "", purpose: "", lastPostAt: 0)
        XCTAssertNil(LiteUIFormat.dmPeerUserId(bad, currentUserId: selfId))
    }

    func testHostileAndControlCharacterTextSafety() {
        XCTAssertNil(LiteUIFormat.presenceAccessibilityLabel("online\u{0}\n"))
        XCTAssertNil(LiteUIFormat.presenceAccessibilityLabel("Online"))
        XCTAssertNil(LiteUIFormat.presenceAccessibilityLabel(""))
        XCTAssertEqual(LiteUIFormat.presenceIndicator("admin\u{7}"), "")
        XCTAssertEqual(LiteUIFormat.channelTitle(channel("O", display: "Team\u{0}\u{7}\u{1b}Chat")), "TeamChat")
        XCTAssertEqual(LiteUIFormat.channelTitle(channel("O", display: "<b>@all</b> *hi*")), "<b>@all</b> *hi*")
        XCTAssertEqual(LiteUIFormat.mentionBadgeText(Int64.max), "@\(Int64.max)")
    }
}
