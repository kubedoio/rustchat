import Combine
import Foundation
import UIKit
import UserNotifications

typealias PushHTTPTransport = (URLRequest, Int) async throws -> HTTPReply

private enum PushWallClockTimeoutError: Error {
    case timedOut
}

func runWithWallClockTimeout(seconds: Double, operation: @escaping () async throws -> Void) async -> Bool {
    do {
        try await withThrowingTaskGroup(of: Void.self) { group in
            defer { group.cancelAll() }
            group.addTask { try await operation() }
            group.addTask {
                try await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
                throw PushWallClockTimeoutError.timedOut
            }
            _ = try await group.next()
        }
        return true
    } catch {
        return false
    }
}

func pushReplyHeaderValue(_ reply: HTTPReply, name: String) -> String? {
    let lower = name.lowercased()
    if let direct = reply.headers[lower] { return direct }
    for (key, value) in reply.headers where key.lowercased() == lower {
        return value
    }
    return nil
}

func pushReplySucceeded(_ reply: HTTPReply) -> Bool {
    (200..<300).contains(reply.status) && classifyHttpStatus(
        status: Int64(reply.status),
        retryAfterHeader: pushReplyHeaderValue(reply, name: "Retry-After"),
        compatHeader: pushReplyHeaderValue(reply, name: "x-mm-compat")
    ).ok
}

enum PushOSPermission: Equatable {
    case notDetermined
    case denied
    case authorized
}

enum PushRegistrationState: Equatable {
    case disabledByUser
    case permissionDenied
    case permissionRequired
    case unsupportedServer
    case registrationFailed
    case registering
    case registered

    var label: String {
        switch self {
        case .disabledByUser: return "Push disabled on this device"
        case .permissionDenied: return "Notifications blocked in system Settings"
        case .permissionRequired: return "Notification permission not granted yet"
        case .unsupportedServer: return "Server does not support native Lite push"
        case .registrationFailed: return "Push registration failed"
        case .registering: return "Registering push with server..."
        case .registered: return "Push registered on this device"
        }
    }
}

struct PushRegistrationDependencies {
    var activeSession: () -> StoredSession?
    var permissionStatus: () async -> PushOSPermission
    var requestAuthorization: () async -> Bool
    var registerForRemoteNotifications: () -> Void
    var unregisterForRemoteNotifications: () -> Void
    var removeAllDeliveredNotifications: () -> Void
    var removeAllPendingNotificationRequests: () -> Void
    var clearPendingTarget: () -> Void
    var http: PushHTTPTransport
    var defaults: UserDefaults
    var dedup: FfiPushDedup
}

@MainActor final class PushRegistrationCoordinator: ObservableObject {
    static let attachPath = "/api/v4/users/sessions/device"
    static let clientConfigPath = "/api/v4/config/client?format=old"
    static let maxResponseBytes = 65_536
    static let maxConfigBytes = 256 * 1024
    static let detachWallClockTimeout: TimeInterval = 2.0
    static let installDefaultsKey = "push.lite.installIdHex.v1"
    static let optInDefaultsPrefix = "push.lite.optIn.v1."

    private let deps: PushRegistrationDependencies
    private var lastTokenHex: String?

    @Published private(set) var state: PushRegistrationState = .disabledByUser
    @Published private(set) var optInEnabled: Bool = true

    init(dependencies: PushRegistrationDependencies) {
        self.deps = dependencies
    }

    static func defaultTransport(client: LiteHTTPClient = LiteHTTPClient()) -> PushHTTPTransport {
        return { request, maxBytes in try await client.fetch(request, maxBytes: maxBytes) }
    }

    static func liveDependencies(store: SessionKeychainStore = SessionKeychainStore(),
                                 defaults: UserDefaults = .standard,
                                 dedup: FfiPushDedup = FfiPushDedup(),
                                 clearPendingTarget: @escaping () -> Void = {}) -> PushRegistrationDependencies {
        let transport = defaultTransport()
        return PushRegistrationDependencies(
            activeSession: { (try? store.active()) ?? nil },
            permissionStatus: {
                let settings = await UNUserNotificationCenter.current().notificationSettings()
                switch settings.authorizationStatus {
                case .notDetermined: return .notDetermined
                case .denied: return .denied
                case .authorized, .provisional, .ephemeral: return .authorized
                @unknown default: return .notDetermined
                }
            },
            requestAuthorization: {
                (try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound])) ?? false
            },
            registerForRemoteNotifications: {
                DispatchQueue.main.async { UIApplication.shared.registerForRemoteNotifications() }
            },
            unregisterForRemoteNotifications: {
                DispatchQueue.main.async { UIApplication.shared.unregisterForRemoteNotifications() }
            },
            removeAllDeliveredNotifications: {
                UNUserNotificationCenter.current().removeAllDeliveredNotifications()
            },
            removeAllPendingNotificationRequests: {
                UNUserNotificationCenter.current().removeAllPendingNotificationRequests()
            },
            clearPendingTarget: clearPendingTarget,
            http: transport,
            defaults: defaults,
            dedup: dedup
        )
    }

    func installIdHex() -> String {
        if let saved = deps.defaults.string(forKey: Self.installDefaultsKey), saved.count == 32 {
            return saved.lowercased()
        }
        let fresh = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        deps.defaults.set(fresh, forKey: Self.installDefaultsKey)
        return fresh
    }

    func syncRegistration() async {
        guard let session = deps.activeSession() else {
            optInEnabled = false
            state = .disabledByUser
            return
        }
        let enabled = readOptIn(session)
        optInEnabled = enabled
        guard enabled else { state = .disabledByUser; return }
        if let token = lastTokenHex {
            await attachWithGates(hexToken: token, session: session)
            return
        }
        guard await isCapabilitySupported(session), isCurrentSession(session) else {
            if isCurrentSession(session) { state = .unsupportedServer }
            return
        }
        let perm = await deps.permissionStatus()
        guard isCurrentSession(session) else { return }
        switch perm {
        case .denied: state = .permissionDenied
        case .notDetermined: state = .permissionRequired
        case .authorized:
            state = .registering
            deps.registerForRemoteNotifications()
        }
    }

    func enableFromUserAction() async {
        guard let session = deps.activeSession() else { state = .disabledByUser; return }
        setOptIn(true, session: session)
        optInEnabled = true
        var perm = await deps.permissionStatus()
        if perm == .notDetermined {
            let granted = await deps.requestAuthorization()
            let after = await deps.permissionStatus()
            perm = after == .notDetermined ? (granted ? .authorized : .denied) : after
        }
        guard isCurrentSession(session) else { return }
        guard perm == .authorized else {
            state = perm == .denied ? .permissionDenied : .permissionRequired
            return
        }
        if let token = lastTokenHex {
            await attachWithGates(hexToken: token, session: session)
        } else {
            await syncRegistration()
        }
    }

    func setDevicePushEnabled(_ enabled: Bool) async {
        guard let session = deps.activeSession() else { state = .disabledByUser; return }
        if enabled {
            await enableFromUserAction()
        } else {
            setOptIn(false, session: session)
            optInEnabled = false
            await cleanup(unregisterAPNs: true, session: session)
        }
    }

    func handleAPNsTokenData(_ data: Data) async {
        let hex = Self.hexString(data)
        guard !hex.isEmpty, hex.utf8.count <= 255 else {
            state = .registrationFailed
            return
        }
        lastTokenHex = hex
        await syncRegistration()
    }

    func markRegistrationFailed() {
        state = .registrationFailed
    }

    func cleanupOnSessionEnd(_ session: StoredSession?) async {
        await cleanup(unregisterAPNs: false, session: session)
    }

    private func cleanup(unregisterAPNs: Bool, session: StoredSession?) async {
        lastTokenHex = nil
        state = .disabledByUser
        optInEnabled = false
        deps.clearPendingTarget()
        deps.dedup.clear()
        deps.removeAllDeliveredNotifications()
        deps.removeAllPendingNotificationRequests()
        if unregisterAPNs { deps.unregisterForRemoteNotifications() }
        guard let session,
              let deviceId = try? liteDeviceIdForInstall(platform: "ios", installIdHex: installIdHex()),
              let body = try? buildLiteDeviceDetachBody(deviceId: deviceId),
              let url = URL(string: session.origin + pushDeviceAttachPath()) else { return }
        var req = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 5)
        req.httpMethod = "DELETE"
        req.httpBody = Data(body.utf8)
        req.setValue("Bearer \(session.token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        let http = deps.http
        _ = await runWithWallClockTimeout(seconds: Self.detachWallClockTimeout) {
            _ = try? await http(req, Self.maxResponseBytes)
        }
    }

    private func attachWithGates(hexToken: String, session: StoredSession) async {
        guard await isCapabilitySupported(session) else {
            if isCurrentSession(session) { state = .unsupportedServer }
            return
        }
        guard isCurrentSession(session) else { return }
        let perm = await deps.permissionStatus()
        guard isCurrentSession(session) else { return }
        guard perm == .authorized else {
            state = perm == .denied ? .permissionDenied : .permissionRequired
            return
        }
        state = .registering
        guard let deviceId = try? liteDeviceIdForInstall(platform: "ios", installIdHex: installIdHex()),
              let body = try? buildLiteDeviceAttachBody(deviceId: deviceId, token: hexToken),
              let url = URL(string: session.origin + pushDeviceAttachPath()) else {
            state = .registrationFailed
            return
        }
        var req = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        req.httpMethod = "PUT"
        req.httpBody = Data(body.utf8)
        req.setValue("Bearer \(session.token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        do {
            let reply = try await deps.http(req, Self.maxResponseBytes)
            guard isCurrentSession(session) else { return }
            state = pushReplySucceeded(reply) ? .registered : .registrationFailed
        } catch {
            if isCurrentSession(session) { state = .registrationFailed }
        }
    }

    private func isCapabilitySupported(_ session: StoredSession) async -> Bool {
        guard let url = URL(string: session.origin + Self.clientConfigPath) else { return false }
        var req = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        req.httpMethod = "GET"
        req.setValue("Bearer \(session.token)", forHTTPHeaderField: "Authorization")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        guard let reply = try? await deps.http(req, Self.maxConfigBytes), pushReplySucceeded(reply) else { return false }
        return nativePushProfileSupported(configBytes: reply.body)
    }

    private func isCurrentSession(_ session: StoredSession) -> Bool {
        guard let now = deps.activeSession() else { return false }
        return now.origin == session.origin && now.userId == session.userId && now.token == session.token
    }

    private func optInKey(_ session: StoredSession) -> String {
        let raw = session.origin + "|" + session.userId
        var suffix = ""
        for scalar in raw.unicodeScalars {
            if suffix.utf8.count >= 180 { break }
            let v = scalar.value
            let alnum = (v >= 48 && v <= 57) || (v >= 65 && v <= 90) || (v >= 97 && v <= 122)
            suffix.append(alnum ? Character(scalar) : "_")
        }
        return Self.optInDefaultsPrefix + suffix
    }

    private func readOptIn(_ session: StoredSession) -> Bool {
        deps.defaults.object(forKey: optInKey(session)) as? Bool ?? true
    }

    private func setOptIn(_ value: Bool, session: StoredSession) {
        deps.defaults.set(value, forKey: optInKey(session))
    }

    static func hexString(_ data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
    }
}
