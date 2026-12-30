import SwiftUI

struct SettingsView: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State private var backups: [Backup] = []
    @State private var chosen: Backup?

    /// The library from before songs were added.
    private struct Backup: Identifiable {
        var file: URL
        var date: Date
        var id: URL { file }

        static func all() -> [Backup] {
            let files = (try? FileManager.default.contentsOfDirectory(at: Files.backups, includingPropertiesForKeys: nil)) ?? []
            return files
                .compactMap { file in
                    // Named after the second they were made in.
                    TimeInterval(file.deletingPathExtension().lastPathComponent)
                        .map { Backup(file: file, date: Date(timeIntervalSince1970: $0)) }
                }
                .sorted { $0.date > $1.date }
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Button(app.device.isPaired ? "Set up again" : "Set up your iPhone") {
                        if app.device.isPaired { app.device.forgetPairing() }
                        app.sheet = .setup
                    }
                } footer: {
                    Text(app.device.isPaired ? "Paired with this iPhone." : "Not paired yet.")
                }
                Section {
                    if backups.isEmpty {
                        Text("None yet").foregroundStyle(.secondary)
                    }
                    ForEach(backups) { backup in
                        Button(backup.date.formatted(date: .abbreviated, time: .shortened)) { chosen = backup }
                    }
                } header: {
                    Text("Earlier libraries")
                } footer: {
                    Text("Before adding songs, Load In keeps a copy of Music’s library: the list of your songs, not the songs themselves. If something looks wrong in Music, go back to one of these.")
                }
                Section {
                    ShareLink("Share the log", item: Files.log)
                } footer: {
                    Text("Says what happened step by step, without song names or codes.")
                }
                Section {
                    NavigationLink("Licences") { LicencesView() }
                    LabeledContent("Version", value: AppModel.version)
                } footer: {
                    Text("Load In changes Music’s library directly, which Apple doesn’t support. To take a song out again, delete it in Music like any other.")
                }
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .confirmationDialog(
                "Go back to this library?",
                isPresented: Binding { chosen != nil } set: { if !$0 { chosen = nil } },
                titleVisibility: .visible,
                presenting: chosen
            ) { backup in
                Button("Go back and restart", role: .destructive) {
                    dismiss()
                    app.adder.restore(backup.file, device: app.device)
                }
                Button("Cancel", role: .cancel) {}
            } message: { _ in
                Text("Songs you added since then leave Music, and playlist changes since then may be lost. Your iPhone restarts.")
            }
        }
        .onAppear { backups = Backup.all() }
    }
}

private struct LicencesView: View {
    /// In pieces, because all of it at once is a lot of text to lay out.
    private let parts: [String] = {
        guard let file = Bundle.main.url(forResource: "THIRD_PARTY", withExtension: "txt"),
              let text = try? String(contentsOf: file, encoding: .utf8) else { return [] }
        return text.components(separatedBy: "\n" + String(repeating: "-", count: 40) + "\n")
    }()

    var body: some View {
        List(Array(parts.enumerated()), id: \.offset) { _, part in
            Text(part.trimmed)
                .font(.footnote)
                .textSelection(.enabled)
        }
        .listStyle(.plain)
        .navigationTitle("Licences")
        .navigationBarTitleDisplayMode(.inline)
    }
}
