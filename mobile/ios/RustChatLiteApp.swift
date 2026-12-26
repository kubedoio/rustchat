import SwiftUI
import os
import UIKit

struct LiteStartupMarkerRecord {
    let marker: String
    let launchId: String
    let uptimeSeconds: TimeInterval
}

@MainActor
enum LiteStartupLog {
    private static let logger = Logger(
        subsystem: Bundle.main.bundleIdentifier ?? "io.rustchat.lite.ios",
        category: "startup"
    )
    private(set) static var launchId: String?
    private(set) static var records: [LiteStartupMarkerRecord] = []

    static func coldStart() {
        launchId = UUID().uuidString.lowercased()
        records = []
        emit("LITE_COLD_START_BEGIN")
    }

    static func firstInteractive() {
        guard records.allSatisfy({ $0.marker != "LITE_FIRST_INTERACTIVE" }) else { return }
        emit("LITE_FIRST_INTERACTIVE")
    }

    private static func emit(_ marker: String) {
        guard let launchId else { return }
        let uptime = ProcessInfo.processInfo.systemUptime
        records.append(
            LiteStartupMarkerRecord(marker: marker, launchId: launchId, uptimeSeconds: uptime)
        )
        logger.info(
            "\(marker, privacy: .public) launch_id=\(launchId, privacy: .public) uptime_s=\(uptime, format: .fixed(precision: 9))"
        )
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
    private var didScheduleMarker = false

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { setNeedsDisplay() }
    }

    override func draw(_ rect: CGRect) {
        super.draw(rect)
        guard !didScheduleMarker else { return }
        didScheduleMarker = true

        CATransaction.begin()
        CATransaction.setCompletionBlock {
            DispatchQueue.main.async {
                LiteStartupLog.firstInteractive()
            }
        }
        CATransaction.commit()
    }
}
