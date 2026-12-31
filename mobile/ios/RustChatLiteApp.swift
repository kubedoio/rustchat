import Dispatch
import Foundation
import SwiftUI
import os
import UIKit

struct LiteStartupMarkerRecord {
    let marker: String
    let launchId: String
    let monotonicNanoseconds: UInt64
}

@MainActor
enum LiteStartupLog {
    private static let logger = Logger(
        subsystem: Bundle.main.bundleIdentifier ?? "io.rustchat.lite.ios",
        category: "startup"
    )
    private(set) static var launchId: String?
    private(set) static var records: [LiteStartupMarkerRecord] = []
    private static var didEmitFirstInteractive = false

    static func coldStart() {
        let processStartNanoseconds = DispatchTime.now().uptimeNanoseconds
        launchId = UUID().uuidString.lowercased()
        records = []
        didEmitFirstInteractive = false
        emit("LITE_COLD_START_BEGIN", monotonicNanoseconds: processStartNanoseconds)
    }

    static func firstInteractive(monotonicNanoseconds: UInt64) {
        guard !didEmitFirstInteractive else { return }
        didEmitFirstInteractive = true
        emit("LITE_FIRST_INTERACTIVE", monotonicNanoseconds: monotonicNanoseconds)
    }

    private static func emit(_ marker: String, monotonicNanoseconds: UInt64) {
        guard let launchId else { return }
        records.append(
            LiteStartupMarkerRecord(
                marker: marker,
                launchId: launchId,
                monotonicNanoseconds: monotonicNanoseconds
            )
        )
        let message = "\(marker) launch_id=\(launchId) monotonic_ns=\(monotonicNanoseconds)"
        logger.info("\(message, privacy: .public)")
    }
}

@main
struct RustChatLiteApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate

    init() {
        LiteStartupLog.coldStart()
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
        }
    }
}

struct ContentView: View {
    var body: some View {
        #if DEBUG
        if ProcessInfo.processInfo.environment["LITE_UI_TEST_MOCK"] == "1" {
            LiteUITestRootView()
        } else {
            LiteDefaultRootView()
        }
        #else
        LiteDefaultRootView()
        #endif
    }
}

#if DEBUG
private let liteDefaultAllowInsecureLocal = true
#else
private let liteDefaultAllowInsecureLocal = false
#endif

private struct LiteDefaultRootView: View {
    @Environment(\.scenePhase) private var scenePhase
    @StateObject private var model: LiteAppModel

    @MainActor init() {
        let m = LiteAppModel(allowInsecureLocal: liteDefaultAllowInsecureLocal,
                             pushSessionEnding: { session in await IOSPushBridge.shared.handleSessionEnding(session) },
                             pushWorkspaceReady: { await IOSPushBridge.shared.workspaceBecameReady() })
        _model = StateObject(wrappedValue: m)
    }

    var body: some View {
        LiteRootView(model: model)
            .task {
                await IOSPushBridge.shared.attach(model: model)
                await model.tryRestore()
                await IOSPushBridge.shared.sessionRestoreSettled()
            }
            .onChange(of: scenePhase) { phase in
                Task { await model.setForeground(phase == .active) }
            }
            .background {
                FirstInteractiveFrameMarker()
                    .accessibilityHidden(true)
            }
    }
}

#if DEBUG
private struct LiteUITestRootView: View {
    @Environment(\.scenePhase) private var scenePhase
    @StateObject private var model = LiteAppModel.makeUITestModel()

    var body: some View {
        LiteRootView(model: model)
            .task { await model.bootstrapUITestScreen() }
            .onChange(of: scenePhase) { phase in
                Task { await model.setForeground(phase == .active) }
            }
            .background {
                FirstInteractiveFrameMarker()
                    .accessibilityHidden(true)
            }
    }
}
#endif

private struct FirstInteractiveFrameMarker: UIViewRepresentable {
    func makeUIView(context: Context) -> MarkerView {
        MarkerView()
    }

    func updateUIView(_ uiView: MarkerView, context: Context) {}
}

@MainActor
private final class MarkerView: UIView {
    private var displayLink: CADisplayLink?
    private var displayTicks = 0

    override func didMoveToWindow() {
        super.didMoveToWindow()
        guard window != nil else {
            displayLink?.invalidate()
            displayLink = nil
            displayTicks = 0
            return
        }
        guard displayLink == nil else { return }
        let link = CADisplayLink(target: self, selector: #selector(displayLinkDidFire))
        link.add(to: .main, forMode: .common)
        displayLink = link
    }

    @objc private func displayLinkDidFire() {
        // CADisplayLink fires before its target refresh. Wait one additional refresh
        // after attachment, then use the last displayed frame timestamp. Android's
        // frame-commit callback marks render submission, so compare budgets per platform.
        displayTicks += 1
        guard displayTicks >= 2 else { return }
        guard let displayLink else { return }
        let lastDisplayedFrameNanoseconds = UInt64(displayLink.timestamp * 1_000_000_000)
        displayLink.invalidate()
        self.displayLink = nil
        LiteStartupLog.firstInteractive(monotonicNanoseconds: lastDisplayedFrameNanoseconds)
    }
}
