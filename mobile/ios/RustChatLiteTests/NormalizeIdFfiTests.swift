import XCTest
@testable import RustChatLite

final class NormalizeIdFfiTests: XCTestCase {
    @MainActor
    func testColdStartAndFirstInteractiveMarkersBelongToOneLaunch() async throws {
        let deadline = Date().addingTimeInterval(5)
        while !LiteStartupLog.records.contains(where: { $0.marker == "LITE_FIRST_INTERACTIVE" }),
              Date() < deadline {
            try await Task.sleep(nanoseconds: 50_000_000)
        }

        let records = LiteStartupLog.records
        let coldStart = try XCTUnwrap(records.first { $0.marker == "LITE_COLD_START_BEGIN" })
        let firstInteractive = try XCTUnwrap(
            records.first { $0.marker == "LITE_FIRST_INTERACTIVE" }
        )
        LiteStartupLog.firstInteractive(
            monotonicNanoseconds: firstInteractive.monotonicNanoseconds
        )
        XCTAssertEqual(
            LiteStartupLog.records.filter { $0.marker == "LITE_COLD_START_BEGIN" }.count,
            1
        )
        XCTAssertEqual(
            LiteStartupLog.records.filter { $0.marker == "LITE_FIRST_INTERACTIVE" }.count,
            1
        )
        XCTAssertEqual(coldStart.launchId, firstInteractive.launchId)
        XCTAssertGreaterThan(
            firstInteractive.monotonicNanoseconds,
            coldStart.monotonicNanoseconds
        )
    }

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
