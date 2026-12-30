#if DEBUG
import SwiftUI

/// Puts the app in a certain state, for screenshots: `-demo songs`.
enum Demo {
    static var name: String? { UserDefaults.standard.string(forKey: "demo") }

    @MainActor
    static func setUp(_ app: AppModel) {
        guard let name else { return }
        let songs: [(String, String, String, Int, UIColor)] = [
            ("Late Night Demo", "Vindle", "Tapes", 185_000, .systemIndigo),
            ("Parking Lot, 2 AM", "Vindle", "Tapes", 214_000, .systemTeal),
            ("Encore (Board Mix)", "Vindle & The Load-Outs", "Live at the Arena", 341_000, .systemOrange),
        ]
        app.queue.remove(Set(app.queue.songs.map(\.id)))
        if name != "empty" {
            for (index, (title, artist, album, length, colour)) in songs.enumerated() {
                var song = QueuedSong(name: "\(title).mp3", audio: "original.mp3")
                song.song = Song(title: title, artist: artist, album: album, genre: "Hip-Hop/Rap", year: 2026, track: index + 1, explicit: index == 1, durationMs: length)
                song.label = "MP3, 320 kbps"
                song.state = .ready
                song.hasCover = true
                try? FileManager.default.createDirectory(at: song.folder, withIntermediateDirectories: true)
                try? Data("x".utf8).write(to: song.audioFile)
                let cover = UIGraphicsImageRenderer(size: CGSize(width: 600, height: 600)).image { context in
                    colour.setFill()
                    context.fill(CGRect(x: 0, y: 0, width: 600, height: 600))
                    UIColor.white.withAlphaComponent(0.85).setFill()
                    context.cgContext.fillEllipse(in: CGRect(x: 150, y: 150, width: 300, height: 300))
                }
                try? cover.jpegData(compressionQuality: 0.9)?.write(to: song.coverFile)
                app.queue.append(song)
            }
            var broken = QueuedSong(name: "voice memo.xyz", audio: "original.xyz")
            broken.state = .problem(Converter.Unreadable().localizedDescription)
            if name == "songs" { app.queue.append(broken) }
        }
        switch name {
        case "added": app.justAdded = 3
        case "setup": app.sheet = .setup
        case "settings": app.sheet = .settings
        case "edit": app.sheet = .edit(app.queue.songs[0].id)
        case "all": app.sheet = .editAll
        case "copying", "restarting", "offline", "again": app.adder.pretend(name, songs: app.queue.songs)
        default: break
        }
    }
}
#endif
