import Foundation

/// What the core reads out of a song file and writes to the library. The same fields as `Song` in
/// core/src/library.rs.
struct Song: Codable, Equatable {
    var title = ""
    var artist = ""
    var album = ""
    /// Empty when it's the artist.
    var albumArtist = ""
    var genre = ""
    var composer = ""
    var year = 0
    var track = 0
    var trackCount = 0
    var disc = 0
    var discCount = 0
    var compilation = false
    var explicit = false
    var copyright = ""
    var lyrics = ""

    // How the sound is encoded.
    var durationMs = 0
    var samples = 0
    var sampleRate = 0
    var bitRate = 0
    var audioFormat = 0
    var kindID = 0
    var fileSize = 0
    var fileExtension = ""

    enum CodingKeys: String, CodingKey {
        case title, artist, album, genre, composer, year, track, disc, compilation, explicit, copyright, lyrics, samples
        case albumArtist = "album_artist"
        case trackCount = "track_count"
        case discCount = "disc_count"
        case durationMs = "duration_ms"
        case sampleRate = "sample_rate"
        case bitRate = "bit_rate"
        case audioFormat = "audio_format"
        case kindID = "kind_id"
        case fileSize = "file_size"
        case fileExtension = "extension"
    }

    /// Takes how the sound is encoded from another file, and keeps the rest.
    mutating func takeEncoding(from other: Song) {
        durationMs = other.durationMs
        samples = other.samples
        sampleRate = other.sampleRate
        bitRate = other.bitRate
        audioFormat = other.audioFormat
        kindID = other.kindID
        fileSize = other.fileSize
        fileExtension = other.fileExtension
    }

    /// What a song on its own is filed under, as on Apple Music.
    static func single(_ title: String) -> String { "\(title) - Single" }

    /// "3:05"
    var length: String {
        let seconds = Int((Double(durationMs) / 1000).rounded())
        return String(format: "%d:%02d", seconds / 60, seconds % 60)
    }
}

/// A song on its way into Music.
struct QueuedSong: Identifiable, Codable, Equatable {
    enum State: Codable, Equatable {
        case reading
        case converting
        case ready
        case problem(String)
        /// Found in the library already.
        case inMusic
    }

    var id = UUID()
    /// What the file was called when it was picked.
    var name: String
    /// The file's name in this song's folder.
    var audio: String
    var song = Song()
    /// "MP3, 320 kbps"
    var label = ""
    var hasCover = false
    /// Goes up with every new cover, so that views notice.
    var coverVersion = 0
    var state = State.reading

    var folder: URL { Files.songs.appending(path: id.uuidString) }
    var audioFile: URL { folder.appending(path: audio) }
    var coverFile: URL { folder.appending(path: "cover.jpg") }

    var displayTitle: String {
        song.title.isEmpty ? (name as NSString).deletingPathExtension : song.title
    }
}

/// Where this app keeps things.
enum Files {
    static let support: URL = {
        var url = folder(URL.applicationSupportDirectory.appending(path: "Load In"))
        // Nothing here is worth the room in an iCloud backup, and the pairing is for this iPhone only.
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? url.setResourceValues(values)
        return url
    }()
    static let songs = folder(support.appending(path: "Songs"))
    static let work = folder(support.appending(path: "Work"))
    /// Copies of the music library from before songs were added.
    static let backups = folder(support.appending(path: "Earlier libraries"))
    static let pairing = support.appending(path: "pairing.plist")
    static let log = support.appending(path: "Load In log.txt")

    private static func folder(_ url: URL) -> URL {
        try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }
}

extension URL {
    /// As the core wants it.
    var filePath: String { path(percentEncoded: false) }
}
