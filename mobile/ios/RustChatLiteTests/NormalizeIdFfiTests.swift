import XCTest
@testable import RustChatLite

final class NormalizeIdFfiTests: XCTestCase {
    func testNormalizesIdThroughRustFfi() throws {
        XCTAssertEqual(
            try normalizeId(id: "123e4567-e89b-12d3-a456-426614174000"),
            "ne9rk39eucjp8jnsejubef4yyy"
        )
    }

    func testRejectsInvalidIdThroughRustFfi() {
        XCTAssertThrowsError(try normalizeId(id: "bad id"))
    }
}
