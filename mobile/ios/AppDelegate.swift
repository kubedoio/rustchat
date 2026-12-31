import Foundation
import UIKit
import UserNotifications

func pushWillPresentOptions(userInfo: [AnyHashable: Any]) -> UNNotificationPresentationOptions {
    let aps = userInfo["aps"] as? [String: Any]
    return aps?["alert"] != nil ? [.banner, .sound] : []
}

private struct PendingColdStartRef {
    let targetRef: String?
}

@MainActor final class IOSPushBridge {
    static let shared = IOSPushBridge()

    private let store = SessionKeychainStore()
    private let dedup = FfiPushDedup()
    private weak var model: LiteAppModel?
    private var pendingColdStart: PendingColdStartRef?

    private lazy var registration: PushRegistrationCoordinator = {
        let deps = PushRegistrationCoordinator.liveDependencies(store: self.store, defaults: .standard, dedup: self.dedup) { [weak self] in
            self?.pendingColdStart = nil
        }
        return PushRegistrationCoordinator(dependencies: deps)
    }()

    private lazy var router: PushTargetRouter = {
        let store = self.store
        return PushTargetRouter(
            dedup: self.dedup,
            activeSession: { (try? store.active()) ?? nil },
            isSessionReady: { [weak self] session in
                guard let self = self, let model = self.model else { return false }
                return model.workspaceReady && model.screen != "login" && model.currentUserId == session.userId
            },
            http: PushRegistrationCoordinator.defaultTransport(),
            channels: { [weak self] in self?.model?.channels ?? [] },
            openChannel: { [weak self] ch in
                guard let self = self, let model = self.model else { return }
                await model.openChannel(ch)
            },
            openThread: { [weak self] rootId, channelId, teamId in
                guard let self = self, let model = self.model else { return }
                model.openPushThread(rootId: rootId, channelId: channelId, teamId: teamId)
            },
            openFallback: { [weak self] banner in
                guard let self = self, let model = self.model else { return }
                model.pushThreadRoute = nil
                await model.backToChannels()
                if let banner = banner { model.statusBanner = banner }
            },
            nowMs: { Int64(Date().timeIntervalSince1970 * 1000) }
        )
    }()

    var registrationCoordinator: PushRegistrationCoordinator { registration }

    private var isUITestMock: Bool {
        ProcessInfo.processInfo.environment["LITE_UI_TEST_MOCK"] == "1"
    }

    func attach(model: LiteAppModel) {
        self.model = model
    }

    func handleAPNsTokenData(_ data: Data) async {
        guard !isUITestMock else { return }
        await registration.handleAPNsTokenData(data)
    }

    func handleRegistrationFailure() {
        guard !isUITestMock else { return }
        registration.markRegistrationFailed()
    }

    func handleNotificationTargetRef(_ targetRef: String?) async {
        guard !isUITestMock else { return }
        if let model = model, model.workspaceReady, model.screen != "login" {
            pendingColdStart = nil
            _ = await router.handleTargetRef(targetRef)
            return
        }
        guard ((try? store.active()) ?? nil) != nil else {
            pendingColdStart = nil
            return
        }
        pendingColdStart = PendingColdStartRef(targetRef: targetRef)
    }

    func workspaceBecameReady() async {
        guard !isUITestMock, let model = model, model.workspaceReady, model.screen != "login" else { return }
        await registration.syncRegistration()
        await consumePendingTarget()
    }

    func sessionRestoreSettled() async {
        guard !isUITestMock, let model = model else { return }
        if model.workspaceReady, model.screen != "login" {
            await consumePendingTarget()
        } else {
            pendingColdStart = nil
        }
    }

    func handleSessionEnding(_ session: StoredSession?) async {
        pendingColdStart = nil
        guard !isUITestMock else { return }
        await registration.cleanupOnSessionEnd(session)
    }

    private func consumePendingTarget() async {
        guard let pending = pendingColdStart else { return }
        pendingColdStart = nil
        guard let model = model, model.workspaceReady, model.screen != "login" else { return }
        _ = await router.handleTargetRef(pending.targetRef)
    }
}

final class AppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        if let userInfo = launchOptions?[.remoteNotification] as? [AnyHashable: Any] {
            let ref = PushTargetRouter.extractTargetRef(fromUserInfo: userInfo)
            Task { @MainActor in
                await IOSPushBridge.shared.handleNotificationTargetRef(ref)
            }
        }
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        Task { @MainActor in
            await IOSPushBridge.shared.handleAPNsTokenData(deviceToken)
        }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        Task { @MainActor in
            IOSPushBridge.shared.handleRegistrationFailure()
        }
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification,
                                withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void) {
        completionHandler(pushWillPresentOptions(userInfo: notification.request.content.userInfo))
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                withCompletionHandler completionHandler: @escaping () -> Void) {
        let ref = PushTargetRouter.extractTargetRef(fromUserInfo: response.notification.request.content.userInfo)
        Task { @MainActor in
            await IOSPushBridge.shared.handleNotificationTargetRef(ref)
        }
        completionHandler()
    }
}
