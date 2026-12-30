import Foundation
import Observation
import UIKit

/// The songs waiting to be added.
@MainActor
@Observable
final class SongQueue {
    private(set) var songs: [QueuedSong] = []
    private let list = Files.songs.appending(path: "queue.json")

    init() {
        if let data = try? Data(contentsOf: list), let saved = try? JSONDecoder().decode([QueuedSong].self, from: data) {
            songs = saved.filter { FileManager.default.fileExists(atPath: $0.audioFile.filePath) }
        }
        // Whatever was being read when the app closed starts over.
        let unfinished = songs.filter { $0.state == .reading || $0.state == .converting }.map(\.id)
        Task { await prepare(unfinished) }
    }

    /// The ones that can go.
    var ready: [QueuedSong] { songs.filter { $0.state == .ready } }

    var isBusy: Bool { songs.contains { $0.state == .reading || $0.state == .converting } }

    subscript(id: UUID) -> QueuedSong? { songs.first { $0.id == id } }

    // MARK: Coming in

    /// Takes files over: copies made for this app are moved, others copied.
    func add(_ files: [URL]) {
        guard !files.isEmpty else { return }
        var new: [UUID] = []
        for file in files {
            var song = QueuedSong(name: file.lastPathComponent, audio: "original")
            if !file.pathExtension.isEmpty { song.audio += "." + file.pathExtension.lowercased() }
            let access = file.startAccessingSecurityScopedResource()
            defer { if access { file.stopAccessingSecurityScopedResource() } }
            do {
                try FileManager.default.createDirectory(at: song.folder, withIntermediateDirectories: true)
                if FileManager.default.isDeletableFile(atPath: file.filePath) {
                    try FileManager.default.moveItem(at: file, to: song.audioFile)
                } else {
                    try FileManager.default.copyItem(at: file, to: song.audioFile)
                }
                new.append(song.id)
            } catch {
                song.state = .problem("The file couldn’t be opened. If it’s in iCloud Drive, open it in Files first so it downloads.")
            }
            songs.append(song)
        }
        save()
        Task { await prepare(new) }
    }

    /// One after the other, so that a hundred files don't fill the memory.
    private func prepare(_ ids: [UUID]) async {
        for id in ids {
            guard let song = self[id] else { continue }
            await prepare(song)
        }
    }

    private func prepare(_ start: QueuedSong) async {
        do {
            let found = try await Core.inspect(start.audioFile, name: start.name, cover: start.coverFile)
            var song = start
            song.song = found.song
            song.label = found.label
            song.hasCover = found.hasCover
            song.coverVersion += 1
            if let how = found.convert {
                song.state = .converting
                replace(song)
                let file = try await Converter.convert(song.audioFile, how: how, into: song.folder)
                // What it's called comes from the original, how it sounds from the new file.
                let made = try await Core.inspect(file, name: song.name, cover: song.folder.appending(path: "unused.jpg"))
                guard made.convert == nil else { throw Converter.Unreadable() }
                song.song.takeEncoding(from: made.song)
                song.label = made.label
                try? FileManager.default.removeItem(at: song.audioFile)
                song.audio = file.lastPathComponent
            }
            song.state = .ready
            replace(song)
        } catch {
            guard var song = self[start.id] else { return }
            song.state = .problem(error.localizedDescription)
            replace(song)
        }
        save()
    }

    #if DEBUG
    func append(_ song: QueuedSong) { songs.append(song) }
    #endif

    // MARK: Changing

    func replace(_ song: QueuedSong) {
        guard let index = songs.firstIndex(where: { $0.id == song.id }) else { return }
        songs[index] = song
    }

    /// Keeps the album of a song that's its own album in step with its title.
    func rename(_ song: QueuedSong, to details: Song) {
        var song = song
        let old = song.song
        song.song = details
        if details.album == Song.single(old.title) || details.album.isEmpty {
            song.song.album = Song.single(details.title)
        }
        if song.state == .inMusic { song.state = .ready }
        replace(song)
        save()
    }

    /// `nil` takes the cover off.
    func setCover(_ picture: Data?, for ids: [UUID]) {
        for id in ids {
            guard var song = self[id] else { continue }
            if let picture {
                guard (try? picture.write(to: song.coverFile, options: .atomic)) != nil else { continue }
            } else {
                try? FileManager.default.removeItem(at: song.coverFile)
            }
            song.hasCover = picture != nil
            song.coverVersion += 1
            replace(song)
        }
        save()
    }

    func remove(_ ids: Set<UUID>) {
        for song in songs where ids.contains(song.id) {
            try? FileManager.default.removeItem(at: song.folder)
        }
        songs.removeAll { ids.contains($0.id) }
        save()
    }

    func markInMusic(_ ids: Set<UUID>) {
        for index in songs.indices where ids.contains(songs[index].id) {
            songs[index].state = .inMusic
        }
        save()
    }

    private func save() {
        guard let data = try? JSONEncoder().encode(songs) else { return }
        try? data.write(to: list, options: .atomic)
    }
}

extension UIImage {
    /// A picture as a cover: square, no bigger than Music shows it, as a JPEG.
    func asCover() -> Data? {
        let side = min(size.width, size.height)
        guard side > 0 else { return nil }
        let target = min(side * scale, 1200)
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = true
        let zoom = target / side
        let drawn = CGRect(
            x: (side - size.width) / 2 * zoom,
            y: (side - size.height) / 2 * zoom,
            width: size.width * zoom,
            height: size.height * zoom
        )
        let square = CGSize(width: target, height: target)
        return UIGraphicsImageRenderer(size: square, format: format).jpegData(withCompressionQuality: 0.92) { context in
            UIColor.white.setFill()
            context.fill(CGRect(origin: .zero, size: square))
            draw(in: drawn)
        }
    }
}
