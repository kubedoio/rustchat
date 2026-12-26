import SwiftUI

@main
struct RustChatLiteApp: App {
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
