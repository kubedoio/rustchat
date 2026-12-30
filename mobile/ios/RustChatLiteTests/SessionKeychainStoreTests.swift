import Foundation
import Security
import XCTest
@testable import RustChatLite

final class SessionKeychainStoreTests: XCTestCase {
    private var store: SessionKeychainStore!
    private var service = ""
    private var metaService = ""

    override func setUp() {
        super.setUp()
        let id = UUID().uuidString
        service = "io.rustchat.lite.tests.session.\(id)"
        metaService = "io.rustchat.lite.tests.meta.\(id)"
        store = SessionKeychainStore(service: service, metaService: metaService)
    }

    override func tearDown() {
        try? store.deleteAll()
        store = nil
        super.tearDown()
    }

    private func withToken(_ token: String, key: String = "account-a") -> StoredSession {
        StoredSession(storageKey: key, origin: "https://one.example", userId: "user-1", token: token)
    }

    private func assertThrows(_ expected: SessionStoreError, _ body: () throws -> Void) {
        XCTAssertThrowsError(try body()) { XCTAssertEqual($0 as? SessionStoreError, expected) }
    }

    private func rawInsert(account: String, data: Data) -> OSStatus {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: store.service,
            kSecAttrAccount as String: account,
            kSecAttrSynchronizable as String: kCFBooleanFalse as Any,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            kSecValueData as String: data,
        ]
        return SecItemAdd(query as CFDictionary, nil)
    }

    func testRoundTripAndRestorationAcrossInstances() throws {
        let token = "test-keychain-jwt-\(UUID().uuidString)"
        let a = withToken(token)
        try store.save(a)
        let reopened = SessionKeychainStore(service: service, metaService: metaService)
        let loaded = try XCTUnwrap(reopened.load(storageKey: a.storageKey))
        XCTAssertEqual(loaded, a)
        XCTAssertEqual(try reopened.active(), a)
        for rendered in ["\(loaded)", String(describing: loaded), String(reflecting: loaded)] {
            XCTAssertFalse(rendered.contains(token))
        }
        let updated = withToken("test-keychain-jwt-\(UUID().uuidString)")
        try store.save(updated)
        XCTAssertEqual(try reopened.load(storageKey: a.storageKey), updated)
    }

    func testAccountServerIsolationAndScopedRemoval() throws {
        let a = withToken("test-keychain-jwt-\(UUID().uuidString)", key: "user1@server1")
        let b = StoredSession(storageKey: "user2@server2", origin: "https://two.example",
                              userId: "user-2", token: "test-keychain-jwt-\(UUID().uuidString)")
        try store.save(a)
        try store.save(b)
        XCTAssertEqual(try store.load(storageKey: a.storageKey), a)
        XCTAssertEqual(try store.load(storageKey: b.storageKey), b)
        XCTAssertEqual(try store.active(), b)
        try store.remove(storageKey: a.storageKey)
        XCTAssertNil(try store.load(storageKey: a.storageKey))
        XCTAssertEqual(try store.active(), b)
        try store.remove(storageKey: b.storageKey)
        XCTAssertNil(try store.active())
        try store.remove(storageKey: b.storageKey)
        XCTAssertNil(try store.load(storageKey: b.storageKey))
    }

    func testKeychainAttributesThisDeviceOnlyNonSync() throws {
        let a = withToken("test-keychain-jwt-\(UUID().uuidString)")
        try store.save(a)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: store.service,
            kSecAttrAccount as String: a.storageKey,
            kSecAttrSynchronizable as String: kCFBooleanFalse as Any,
            kSecReturnAttributes as String: kCFBooleanTrue as Any,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: CFTypeRef? = nil
        XCTAssertEqual(SecItemCopyMatching(query as CFDictionary, &result), errSecSuccess)
        let attrs = try XCTUnwrap(result as? [String: Any])
        XCTAssertEqual(attrs[kSecAttrAccessible as String] as? String,
                       kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String)
        XCTAssertFalse(try XCTUnwrap(attrs[kSecAttrSynchronizable as String] as? NSNumber).boolValue)
    }

    func testOfflineClearAndDeleteAllWipeAllNamespaces() throws {
        let a = withToken("test-keychain-jwt-\(UUID().uuidString)", key: "wipe-a")
        let b = withToken("test-keychain-jwt-\(UUID().uuidString)", key: "wipe-b")
        try store.save(a)
        try store.save(b)
        try store.deleteAll()
        XCTAssertNil(try store.load(storageKey: a.storageKey))
        XCTAssertNil(try store.load(storageKey: b.storageKey))
        XCTAssertNil(try store.active())
        try store.deleteAll()
    }

    func testInputBoundsAndCorruptStoredPayloadRejected() throws {
        assertThrows(.invalidInput) { try store.save(withToken("")) }
        assertThrows(.invalidInput) { try store.save(withToken(" bad")) }
        assertThrows(.invalidInput) { try store.save(withToken("bad\r\n")) }
        assertThrows(.invalidInput) { try store.save(withToken(String(repeating: "a", count: 40_000))) }
        assertThrows(.invalidInput) { try store.save(withToken("ok", key: "")) }
        XCTAssertEqual(rawInsert(account: "corrupt-json", data: Data("not-json".utf8)), errSecSuccess)
        assertThrows(.corruptedPayload) { _ = try store.load(storageKey: "corrupt-json") }
        try store.remove(storageKey: "corrupt-json")
        XCTAssertNil(try store.load(storageKey: "corrupt-json"))
        let injected = try JSONSerialization.data(withJSONObject: [
            "version": 1, "storageKey": "account-a", "origin": "https://one.example",
            "userId": "user-1", "token": "test-keychain-jwt-injected",
        ])
        XCTAssertEqual(rawInsert(account: "account-b", data: injected), errSecSuccess)
        assertThrows(.corruptedPayload) { _ = try store.load(storageKey: "account-b") }
    }
}
