import Observation
import SwiftUI

@main
struct LoadInApp: App {
    @State private var app = AppModel()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            MainView()
                .environment(app)
                .onOpenURL { app.open($0) }
                .onChange(of: scenePhase) { _, phase in
                    if phase == .active { app.cameBack() }
                }
        }
    }
}

@MainActor
@Observable
final class AppModel {
    enum Sheet: Identifiable, Equatable {
        case setup
        case settings
        case edit(UUID)
        case editAll

        var id: String {
            switch self {
            case .setup: "setup"
            case .settings: "settings"
            case .edit(let id): id.uuidString
            case .editAll: "all"
            }
        }
    }

    let queue = SongQueue()
    let device = Device()
    let pairing = Pairing()
    let adder = Adder()
    var sheet: Sheet?
    /// How many songs the last restart brought.
    var justAdded: Int?

    /// Waiting for LocalDevVPN to come on, to carry on by itself.
    private var addWhenReady = false

    init() {
        Look.setUpTitles()
        Task {
            try? await Core.perform(["do": "log", "path": Files.log.filePath])
            let system = ProcessInfo.processInfo.operatingSystemVersion
            Core.note("Load In \(Self.version) on iOS \(system.majorVersion).\(system.minorVersion).\(system.patchVersion)")
        }
        if let last = LastAdded.take() {
            if !last.restarted {
                adder.remindToRestart()
            } else if last.count > 0 {
                justAdded = last.count
            }
        }
        #if DEBUG
        Demo.setUp(self)
        #endif
    }

    static var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""
    }

    /// A song shared to this app, or LocalDevVPN handing back.
    func open(_ url: URL) {
        if url.isFileURL {
            queue.add([url])
        } else {
            cameBack()
        }
    }

    func cameBack() {
        device.refresh()
        guard addWhenReady else { return }
        Task {
            // The VPN can take a moment to come up.
            for _ in 0..<20 where !device.vpnIsOn {
                try? await Task.sleep(for: .milliseconds(200))
                device.refresh()
            }
            guard addWhenReady else { return }
            addWhenReady = false
            if device.vpnIsOn { add() }
        }
    }

    /// Adds the songs that are ready, after sorting out what's in the way.
    func add() {
        device.refresh()
        guard device.isPaired, device.developerMode != false else {
            show(.setup)
            return
        }
        guard !device.isOnMobileDataOnly else {
            adder.fail(CoreError(kind: "wifi", message: ""))
            return
        }
        guard device.vpnIsOn else {
            if Device.hasLocalDevVPN {
                adder.dismiss()
                addWhenReady = true
                device.turnOnVPN()
            } else {
                show(.setup)
            }
            return
        }
        adder.add(queue.ready, from: queue, device: device)
    }

    func pairAgain() {
        device.forgetPairing()
        show(.setup)
    }

    func restore(_ backup: URL) {
        sheet = nil
        Task {
            await Self.letGo()
            adder.restore(backup, device: device)
        }
    }

    /// Brings up a sheet once the screen for adding is out of the way.
    private func show(_ next: Sheet) {
        let isCovered = adder.phase != .idle
        adder.dismiss()
        Task {
            if isCovered { await Self.letGo() }
            sheet = next
        }
    }

    /// iOS only shows one thing at a time over a screen, and leaves out what comes too soon.
    private static func letGo() async {
        try? await Task.sleep(for: .milliseconds(700))
    }
}
