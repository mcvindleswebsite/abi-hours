import Foundation
import Observation
import UIKit

/// Runs what changes the library, and tells how it's going.
@MainActor
@Observable
final class Adder {
    enum Phase: Equatable {
        case idle
        case running
        /// The songs are in, and the iPhone is on its way down.
        case restarting
        /// The songs are in, but the iPhone didn't restart by itself.
        case needsRestart
        /// Every song was there already.
        case nothingNew
        case failed(CoreError)
    }

    private(set) var phase = Phase.idle
    private(set) var title = ""
    private(set) var detail = ""
    /// How far along it is, 0 to 1.
    private(set) var part = 0.0
    private(set) var canCancel = true
    /// The song being copied, and how much of it is there.
    private(set) var current: QueuedSong?
    private(set) var currentPart = 0.0

    private let keepAlive = KeepAlive()
    private var songs: [QueuedSong] = []
    private var queue: SongQueue?

    private struct Step: Decodable {
        var step: String
        var index: Int?
        var count: Int?
        var done: Double?
        var song: Double?
    }

    func add(_ songs: [QueuedSong], from queue: SongQueue, device: Device) {
        guard phase != .running, !songs.isEmpty else { return }
        self.songs = songs
        self.queue = queue
        var request = reach(device)
        request["do"] = "add"
        request["songs"] = songs.map { song -> [String: Any] in
            [
                "song": Self.json(song.song),
                "audio": song.audioFile.filePath,
                "cover": song.hasCover ? song.coverFile.filePath as Any : NSNull(),
            ]
        }
        run(request) { outcome in
            if outcome.added == 0 {
                queue.markInMusic(Set(songs.map(\.id)))
                self.phase = .nothingNew
            } else {
                self.finish(outcome)
            }
        }
    }

    /// Goes back to a library from before songs were added.
    func restore(_ backup: URL, device: Device) {
        guard phase != .running else { return }
        songs = []
        queue = nil
        var request = reach(device)
        request["do"] = "restore"
        request["backup"] = backup.filePath
        run(request) { self.finish($0) }
    }

    func restart(device: Device) {
        var request = reach(device)
        request["do"] = "restart"
        waitForRestart()
        Task {
            do {
                try await Core.perform(request)
            } catch {
                phase = .needsRestart
            }
        }
    }

    private func finish(_ outcome: Core.Outcome) {
        if outcome.restarting { waitForRestart() } else { phase = .needsRestart }
    }

    /// The iPhone said it would, so it should be off within seconds. If this app is still here a
    /// while later, it isn't happening.
    private func waitForRestart() {
        phase = .restarting
        Task {
            try? await Task.sleep(for: .seconds(45))
            if phase == .restarting { phase = .needsRestart }
        }
    }

    func cancel() {
        guard canCancel else { return }
        canCancel = false
        title = "Cancelling"
        detail = "Taking back what was copied"
        Core.cancel()
    }

    /// The library was changed before this app closed, and the iPhone hasn't restarted since.
    func remindToRestart() {
        phase = .needsRestart
    }

    func fail(_ error: CoreError) {
        phase = .failed(error)
    }

    func dismiss() {
        guard phase != .running else { return }
        phase = .idle
    }

    // MARK: Running

    private func reach(_ device: Device) -> [String: Any] {
        [
            "pairing": Files.pairing.filePath,
            "ports": device.ports,
            "work": Files.work.filePath,
            "backups": Files.backups.filePath,
        ]
    }

    private func run(_ request: [String: Any], done: @escaping @MainActor (Core.Outcome) -> Void) {
        phase = .running
        title = "Connecting to your iPhone"
        detail = ""
        part = 0
        canCancel = true
        current = songs.first
        currentPart = 0
        keepAlive.start()
        UIApplication.shared.isIdleTimerDisabled = true
        Task {
            do {
                let outcome: Core.Outcome = try await Core.ask(request) { step in
                    Task { @MainActor in self.handle(step) }
                }
                done(outcome)
            } catch let error as CoreError where error.kind == "cancelled" {
                phase = .idle
            } catch {
                phase = .failed((error as? CoreError) ?? CoreError(kind: "other", message: error.localizedDescription))
            }
            keepAlive.stop()
            UIApplication.shared.isIdleTimerDisabled = false
        }
    }

    private func handle(_ data: Data) {
        guard phase == .running, let step = try? JSONDecoder().decode(Step.self, from: data) else { return }
        switch step.step {
        case "connecting":
            show("Connecting to your iPhone", part: 0.02)
        case "reading":
            show("Reading your library", part: 0.06)
        case "copying":
            let index = step.index ?? 0
            let count = step.count ?? songs.count
            if songs.indices.contains(index), current?.id != songs[index].id { current = songs[index] }
            currentPart = step.song ?? 0
            show(
                "Copying “\(current?.displayTitle ?? "")”",
                detail: count > 1 ? "\(index + 1) of \(count)" : "",
                part: 0.1 + 0.6 * (step.done ?? 0)
            )
        case "adding":
            currentPart = 1
            show("Adding to your library", part: 0.74)
        case "saving":
            show("Checking the new library", part: 0.84)
        case "swapping":
            show("Putting it in place", part: 0.96)
            canCancel = false
        case "restarting":
            // From here on the iPhone can go down any moment, so this is where the songs leave the list.
            show("Restarting your iPhone", part: 1)
            canCancel = false
            LastAdded.save(songs.count)
            queue?.remove(Set(songs.map(\.id)))
        default:
            break
        }
    }

    private func show(_ title: String, detail: String = "", part: Double) {
        // "Cancelling" stays up until it's done.
        guard canCancel || part > 0.9 else { return }
        self.title = title
        self.detail = detail
        self.part = max(self.part, part)
    }

    #if DEBUG
    /// For screenshots.
    func pretend(_ name: String, songs: [QueuedSong]) {
        self.songs = songs
        current = songs.first
        switch name {
        case "copying":
            phase = .running
            handle(Data(#"{"step":"copying","index":1,"count":3,"song":0.45,"done":0.5}"#.utf8))
        case "restarting":
            phase = .restarting
        case "again":
            phase = .failed(CoreError(kind: "closed", message: ""))
        default:
            phase = .failed(CoreError(kind: "vpn", message: ""))
        }
    }
    #endif

    private static func json(_ song: Song) -> [String: Any] {
        guard let data = try? JSONEncoder().encode(song),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return [:] }
        return object
    }
}

/// What was added last, for a word about it after the restart.
enum LastAdded {
    static func save(_ count: Int) {
        UserDefaults.standard.set(count, forKey: "addedCount")
        UserDefaults.standard.set(Date.now, forKey: "addedAt")
    }

    /// How many songs were added, and whether the iPhone has restarted since. Tells it once.
    static func take() -> (count: Int, restarted: Bool)? {
        guard let date = UserDefaults.standard.object(forKey: "addedAt") as? Date else { return nil }
        let count = UserDefaults.standard.integer(forKey: "addedCount")
        let restarted = startedAt.map { $0 > date } ?? true
        if restarted {
            UserDefaults.standard.removeObject(forKey: "addedAt")
        }
        return (count, restarted)
    }

    /// When the iPhone started up.
    private static var startedAt: Date? {
        var time = timeval()
        var size = MemoryLayout<timeval>.size
        guard sysctlbyname("kern.boottime", &time, &size, nil, 0) == 0, time.tv_sec > 0 else { return nil }
        return Date(timeIntervalSince1970: TimeInterval(time.tv_sec))
    }
}
