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
}
