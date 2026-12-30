import PhotosUI
import SwiftUI

/// One song's details.
struct EditView: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    private let id: UUID
    @State private var draft: Song

    init(song: QueuedSong) {
        id = song.id
        _draft = State(initialValue: song.song)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    CoverPicker(ids: [id])
                }
                Section {
                    DetailField("Title", text: $draft.title)
                    DetailField("Artist", text: $draft.artist)
                    DetailField("Album", text: $draft.album)
                    DetailField("Album artist", text: $draft.albumArtist, prompt: "Same as artist")
                    DetailField("Genre", text: $draft.genre)
                    DetailField("Composer", text: $draft.composer)
                }
                Section {
                    NumberField("Year", number: $draft.year)
                    NumberField("Track", number: $draft.track)
                    Toggle("Explicit", isOn: $draft.explicit)
                }
                if let song = app.queue[id] {
                    Section {
                        LabeledContent("File", value: song.name)
                        LabeledContent("Sound", value: song.label)
                        LabeledContent("Length", value: song.song.length)
                    }
                }
            }
            .navigationTitle("Song details")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { save() }
                        .disabled(draft.title.trimmed.isEmpty || draft.artist.trimmed.isEmpty)
                }
            }
        }
    }

    private func save() {
        guard let song = app.queue[id] else { return dismiss() }
        draft.title = draft.title.trimmed
        draft.artist = draft.artist.trimmed
        draft.album = draft.album.trimmed
        draft.albumArtist = draft.albumArtist.trimmed
        draft.genre = draft.genre.trimmed
        draft.composer = draft.composer.trimmed
        app.queue.rename(song, to: draft)
        dismiss()
    }
}

/// The same details for every song in the list: handy for an album.
struct EditAllView: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss
    @State private var artist = ""
    @State private var album = ""
    @State private var genre = ""
    @State private var year = 0
    @State private var numbersTracks = false

    private let keep = "Keep as it is"

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    CoverPicker(ids: app.queue.songs.map(\.id))
                }
                Section {
                    DetailField("Artist", text: $artist, prompt: keep)
                    DetailField("Album", text: $album, prompt: keep)
                    DetailField("Genre", text: $genre, prompt: keep)
                    NumberField("Year", number: $year, prompt: keep)
                    Toggle("Number tracks in this order", isOn: $numbersTracks)
                } footer: {
                    Text("What you fill in replaces it for all \(app.queue.songs.count) songs.")
                }
            }
            .navigationTitle("Edit all")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { save() }
                }
            }
        }
    }

    private func save() {
        let songs = app.queue.songs
        for (index, song) in songs.enumerated() {
            var details = song.song
            if !artist.trimmed.isEmpty {
                details.artist = artist.trimmed
                details.albumArtist = ""
            }
            if !album.trimmed.isEmpty { details.album = album.trimmed }
            if !genre.trimmed.isEmpty { details.genre = genre.trimmed }
            if year > 0 { details.year = year }
            if numbersTracks {
                details.track = index + 1
                details.trackCount = songs.count
            }
            app.queue.rename(song, to: details)
        }
        dismiss()
    }
}

/// The cover, with ways to change it.
private struct CoverPicker: View {
    @Environment(AppModel.self) private var app
    var ids: [UUID]
    @State private var photo: PhotosPickerItem?

    var body: some View {
        let song = ids.first.flatMap { app.queue[$0] }
        HStack(spacing: 18) {
            CoverView(song: song, size: 104)
            VStack(alignment: .leading, spacing: 12) {
                PhotosPicker(selection: $photo, matching: .images) {
                    Text(song?.hasCover == true ? "Change cover" : "Choose cover")
                }
                if song?.hasCover == true {
                    Button("Remove cover", role: .destructive) { app.queue.setCover(nil, for: ids) }
                }
            }
            .buttonStyle(.borderless)
        }
        .onChange(of: photo) { _, photo in
            guard let photo else { return }
            Task {
                if let data = try? await photo.loadTransferable(type: Data.self),
                   let cover = UIImage(data: data)?.asCover() {
                    app.queue.setCover(cover, for: ids)
                }
                self.photo = nil
            }
        }
    }
}

private struct DetailField: View {
    var name: String
    @Binding var text: String
    var prompt: String

    init(_ name: String, text: Binding<String>, prompt: String = "") {
        self.name = name
        _text = text
        self.prompt = prompt
    }

    var body: some View {
        LabeledContent(name) {
            TextField(name, text: $text, prompt: Text(prompt))
                .multilineTextAlignment(.trailing)
        }
    }
}

/// A number that can be left empty.
private struct NumberField: View {
    var name: String
    @Binding var number: Int
    var prompt: String

    init(_ name: String, number: Binding<Int>, prompt: String = "") {
        self.name = name
        _number = number
        self.prompt = prompt
    }

    private var text: Binding<String> {
        Binding {
            number == 0 ? "" : String(number)
        } set: { typed in
            number = min(9999, Int(typed.filter(\.isNumber)) ?? 0)
        }
    }

    var body: some View {
        LabeledContent(name) {
            TextField(name, text: text, prompt: Text(prompt))
                .multilineTextAlignment(.trailing)
                .keyboardType(.numberPad)
        }
    }
}

extension String {
    var trimmed: String { trimmingCharacters(in: .whitespacesAndNewlines) }
}
