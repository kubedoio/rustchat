import Foundation
import Security

enum SessionStoreError: Error, Equatable {
    case invalidInput
    case keychainStatus(OSStatus)
    case corruptedPayload
    case oversizedPayload
}

struct StoredSession: CustomStringConvertible, CustomDebugStringConvertible, Equatable {
    let storageKey: String
    let origin: String
    let userId: String
    let token: String
    var description: String { "StoredSession(origin: \(origin), userId: \(userId), token: <redacted>)" }
    var debugDescription: String { description }
}

final class SessionKeychainStore {
    let service: String
    let metaService: String
    private let activeAccount = "active_key"

    init(service: String = "io.rustchat.lite.session.v1",
         metaService: String = "io.rustchat.lite.session.meta.v1") {
        self.service = service
        self.metaService = metaService
    }
    func save(_ session: StoredSession) throws {
        guard Self.validFields(session) else { throw SessionStoreError.invalidInput }
        let payload: [String: Any] = [
            "version": 1, "storageKey": session.storageKey, "origin": session.origin,
            "userId": session.userId, "token": session.token,
        ]
        let data = try JSONSerialization.data(withJSONObject: payload, options: [])
        guard data.count <= 32_768 else { throw SessionStoreError.oversizedPayload }
        try upsert(query: baseQuery(account: session.storageKey), data: data)
        try upsert(query: metaQuery(), data: Data(session.storageKey.utf8))
    }

    func load(storageKey: String) throws -> StoredSession? {
        guard Self.validStorageKey(storageKey) else { throw SessionStoreError.invalidInput }
        guard let data = try readData(query: baseQuery(account: storageKey)) else { return nil }
        guard data.count <= 65_536 else { throw SessionStoreError.oversizedPayload }
        guard let object = try? JSONSerialization.jsonObject(with: data, options: []),
              let dict = object as? [String: Any],
              (dict["version"] as? NSNumber)?.intValue == 1,
              let embeddedKey = dict["storageKey"] as? String, embeddedKey == storageKey,
              let origin = dict["origin"] as? String, let userId = dict["userId"] as? String,
              let token = dict["token"] as? String else {
            throw SessionStoreError.corruptedPayload
        }
        let session = StoredSession(storageKey: embeddedKey, origin: origin, userId: userId, token: token)
        guard Self.validFields(session) else { throw SessionStoreError.corruptedPayload }
        return session
    }

    func active() throws -> StoredSession? {
        guard let data = try readData(query: metaQuery()),
              let key = String(data: data, encoding: .utf8) else { return nil }
        return try load(storageKey: key)
    }

    func remove(storageKey: String) throws {
        try deleteItems(query: baseQuery(account: storageKey))
        if let data = try readData(query: metaQuery()),
           let activeKey = String(data: data, encoding: .utf8), activeKey == storageKey {
            try deleteItems(query: metaQuery())
        }
    }

    func deleteAll() throws {
        try deleteItems(query: baseQuery())
        try deleteItems(query: metaQuery())
    }

    private static func validStorageKey(_ key: String) -> Bool {
        !key.isEmpty && key.utf8.count <= 512
            && key.unicodeScalars.allSatisfy { $0.value >= 0x20 && !($0.value >= 0x7f && $0.value <= 0x9f) }
    }

    private static func validFields(_ s: StoredSession) -> Bool {
        validStorageKey(s.storageKey) && !s.origin.isEmpty && s.origin.utf8.count <= 2048
            && !s.userId.isEmpty && s.userId.utf8.count <= 128
            && !s.token.isEmpty && s.token.count <= 4096
            && s.token == s.token.trimmingCharacters(in: .whitespacesAndNewlines)
            && s.token.unicodeScalars.allSatisfy { $0.value >= 0x21 && $0.value <= 0x7e }
    }

    private func baseQuery(account: String? = nil) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
            kSecAttrSynchronizable as String: kCFBooleanFalse as Any,
        ]
        if let account = account { query[kSecAttrAccount as String] = account }
        return query
    }

    private func metaQuery() -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: metaService,
            kSecAttrAccount as String: activeAccount,
            kSecAttrSynchronizable as String: kCFBooleanFalse as Any,
        ]
    }

    private func upsert(query: [String: Any], data: Data) throws {
        var add = query
        add[kSecValueData as String] = data
        add[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        let status = SecItemAdd(add as CFDictionary, nil)
        if status == errSecDuplicateItem {
            let attrs: [String: Any] = [kSecValueData as String: data]
            let updateStatus = SecItemUpdate(query as CFDictionary, attrs as CFDictionary)
            if updateStatus != errSecSuccess { throw SessionStoreError.keychainStatus(updateStatus) }
        } else if status != errSecSuccess {
            throw SessionStoreError.keychainStatus(status)
        }
    }

    private func readData(query: [String: Any]) throws -> Data? {
        var query = query
        query[kSecReturnData as String] = kCFBooleanTrue as Any
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef? = nil
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw SessionStoreError.keychainStatus(status) }
        guard let data = result as? Data else { throw SessionStoreError.corruptedPayload }
        return data
    }

    private func deleteItems(query: [String: Any]) throws {
        let status = SecItemDelete(query as CFDictionary)
        if status != errSecSuccess && status != errSecItemNotFound {
            throw SessionStoreError.keychainStatus(status)
        }
    }
}
