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
    @State private var input = ""
    @State private var output: String?
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section("Mattermost ID") {
                    TextField("26-character ID or UUID", text: $input)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("idInput")

                    Button("Normalize ID", action: normalize)
                        .accessibilityIdentifier("normalizeButton")
                }

                if let output {
                    Section("Normalized") {
                        Text(output)
                            .textSelection(.enabled)
                            .accessibilityIdentifier("normalizedID")
                    }
                }

                if let error {
                    Section("Input error") {
                        Text(error)
                            .foregroundStyle(.red)
                    }
                }
            }
            .navigationTitle("RustChat Lite")
            .background {
                FirstInteractiveFrameMarker()
                    .accessibilityHidden(true)
            }
        }
    }

    private func normalize() {
        do {
            output = try normalizeId(id: input)
            error = nil
        } catch {
            output = nil
            self.error = error.localizedDescription
        }
    }
}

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
