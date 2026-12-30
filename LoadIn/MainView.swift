import SwiftUI

struct MainView: View {
    @Environment(AppModel.self) private var app
    @State private var isChoosing = false

    var body: some View {
        @Bindable var app = app
        NavigationStack {
            content
                .navigationTitle("Load In")
                .toolbar { toolbar }
                .safeAreaInset(edge: .bottom) {
                    if !app.queue.songs.isEmpty { AddBar() }
                }
        }
        .sheet(isPresented: $isChoosing) {
            SongPicker { files in
                isChoosing = false
                app.queue.add(files)
            }
            .ignoresSafeArea()
        }
        .sheet(item: $app.sheet) { sheet in
            switch sheet {
            case .setup:
                SetupView()
            case .settings:
                SettingsView()
            case .edit(let id):
                if let song = app.queue[id] { EditView(song: song) }
            case .editAll:
                EditAllView()
            }
        }
        .fullScreenCover(isPresented: isAdding) {
            AddingView()
        }
    }

    private var isAdding: Binding<Bool> {
        Binding {
            app.adder.phase != .idle
        } set: { shown in
            if !shown { app.adder.dismiss() }
        }
    }

    @ViewBuilder
    private var content: some View {
        if app.queue.songs.isEmpty {
            ScrollView {
                VStack(spacing: 0) {
                    notices
                        .padding(.horizontal)
                    EmptyQueue { isChoosing = true }
                        .padding(.top, 56)
                }
                .frame(maxWidth: .infinity)
            }
        } else {
            List {
                if app.justAdded != nil || !app.device.isPaired {
                    notices
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                        .listRowSeparator(.hidden)
                }
                ForEach(app.queue.songs) { song in
                    Button {
                        if song.state == .ready || song.state == .inMusic { app.sheet = .edit(song.id) }
                    } label: {
                        SongRow(song: song)
                    }
                    .tint(.primary)
                }
                .onDelete { places in
                    app.queue.remove(Set(places.map { app.queue.songs[$0].id }))
                }
            }
            .listStyle(.plain)
        }
    }

    @ViewBuilder
    private var notices: some View {
        VStack(spacing: 12) {
            if let count = app.justAdded { AddedNotice(count: count) }
            if !app.device.isPaired { SetupNotice() }
        }
        .padding(.vertical, 8)
    }

    @ToolbarContentBuilder
    private var toolbar: some ToolbarContent {
        ToolbarItem(placement: .topBarLeading) {
            Button("Settings", systemImage: "gearshape") { app.sheet = .settings }
        }
        if app.queue.songs.count > 1 {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Edit all", systemImage: "square.and.pencil") { app.sheet = .editAll }
            }
        }
        ToolbarItem(placement: .topBarTrailing) {
            Button("Choose songs", systemImage: "plus") { isChoosing = true }
        }
    }
}

/// An empty slot, and how to fill it.
private struct EmptyQueue: View {
    var choose: () -> Void

    var body: some View {
        VStack(spacing: 28) {
            SlotView(part: 0.3, size: 132, line: .accentColor) {
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(.tertiary, style: StrokeStyle(lineWidth: 2, dash: [7, 6]))
                    .overlay(alignment: .top) {
                        Image(systemName: "music.note")
                            .font(.system(size: 40, weight: .semibold))
                            .foregroundStyle(.tertiary)
                            .padding(.top, 26)
                    }
            }
            .accessibilityHidden(true)
            VStack(spacing: 8) {
                Text("Put your own songs in Music")
                    .font(Look.stencil(.title))
                Text("Choose audio files here, or share them to Load In from another app.")
                    .foregroundStyle(.secondary)
            }
            .multilineTextAlignment(.center)
            Button(action: choose) {
                Text("Choose songs")
                    .fontWeight(.semibold)
                    .padding(.horizontal, 12)
            }
            .buttonStyle(.glassProminent)
            .controlSize(.large)
        }
        .padding(.horizontal, 32)
    }
}

/// Points to the setup while it isn't done.
private struct SetupNotice: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        Button {
            app.sheet = .setup
        } label: {
            HStack(spacing: 14) {
                Image(systemName: "iphone.gen3")
                    .font(.title2)
                    .foregroundStyle(.tint)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Set up your iPhone")
                        .fontWeight(.semibold)
                    Text("Once, about two minutes")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Image(systemName: "chevron.right")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(.tertiary)
            }
            .padding(16)
            .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// After the restart: it worked.
private struct AddedNotice: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    var count: Int

    var body: some View {
        HStack(spacing: 14) {
            VStack(alignment: .leading, spacing: 2) {
                Text(count == 1 ? "1 song added" : "\(count) songs added")
                    .fontWeight(.semibold)
                Text("Look under Recently Added.")
                    .font(.subheadline)
            }
            Spacer()
            Button("Open Music") {
                app.justAdded = nil
                if let music = URL(string: "music://") { openURL(music) }
            }
            .buttonStyle(.bordered)
            .tint(.black)
            Button("Dismiss", systemImage: "xmark") { app.justAdded = nil }
                .labelStyle(.iconOnly)
                .buttonStyle(.plain)
        }
        .foregroundStyle(.black)
        .padding(16)
        .background(Look.spike, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
    }
}

struct SongRow: View {
    var song: QueuedSong

    var body: some View {
        HStack(spacing: 14) {
            CoverView(song: song, size: 52)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 5) {
                    Text(song.displayTitle)
                        .lineLimit(1)
                    if song.song.explicit {
                        Image(systemName: "e.square.fill")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .accessibilityLabel("Explicit")
                    }
                }
                status
                    .font(.subheadline)
            }
            Spacer(minLength: 8)
            switch song.state {
            case .reading, .converting:
                ProgressView()
            case .ready, .inMusic:
                Text(song.song.length)
                    .font(.subheadline.monospacedDigit())
                    .foregroundStyle(.secondary)
            case .problem:
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(.orange)
                    .accessibilityHidden(true)
            }
        }
        .contentShape(Rectangle())
    }

    @ViewBuilder
    private var status: some View {
        switch song.state {
        case .reading:
            Text("Reading").foregroundStyle(.secondary)
        case .converting:
            Text("Converting for Music").foregroundStyle(.secondary)
        case .ready:
            // The artist, then the album a shade lighter.
            HStack(spacing: 8) {
                Text(song.song.artist)
                    .foregroundStyle(.secondary)
                    .layoutPriority(1)
                Text(song.song.album)
                    .foregroundStyle(.tertiary)
            }
            .lineLimit(1)
        case .inMusic:
            Text("Already in Music").foregroundStyle(.secondary)
        case .problem(let why):
            Text(why)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// The one button that does it.
private struct AddBar: View {
    @Environment(AppModel.self) private var app
    @State private var isConfirming = false

    var body: some View {
        let count = app.queue.ready.count
        Button {
            isConfirming = true
        } label: {
            Text(count == 1 ? "Add 1 song to Music" : "Add \(count) songs to Music")
                .fontWeight(.semibold)
                .frame(maxWidth: .infinity)
        }
        .buttonStyle(.glassProminent)
        .controlSize(.large)
        .disabled(count == 0 || app.queue.isBusy)
        .padding(.horizontal, 20)
        .padding(.bottom, 8)
        .confirmationDialog("Your iPhone restarts at the end", isPresented: $isConfirming, titleVisibility: .visible) {
            Button("Add and restart") { app.add() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("That’s how Music notices the new songs. Load In keeps a copy of your library from before, in Settings.")
        }
    }
}
