import SwiftUI

/// The app's own colours and type. "Load-in" is when the gear goes into the venue, so they come from
/// backstage: Congo blue is the gel for the lights that stay on in the dark, and spike yellow the
/// tape that marks where things go.
enum Look {
    static let spike = Color(red: 1, green: 0.83, blue: 0.15)
    /// Behind the slot, whatever the phone's appearance.
    static let blackout = Color(red: 0.075, green: 0.045, blue: 0.235)

    /// Tall and heavy, like the stencils on road cases. For the few words that matter most.
    static func stencil(_ style: Font.TextStyle) -> Font {
        .system(style, weight: .black).width(.compressed)
    }

    static func stencil(size: CGFloat) -> Font {
        .system(size: size, weight: .black).width(.compressed)
    }

    /// The navigation title, in the same type.
    @MainActor
    static func setUpTitles() {
        let font = UIFont.systemFont(ofSize: 40, weight: .black, width: .compressed)
        UINavigationBar.appearance().largeTitleTextAttributes = [
            .font: UIFontMetrics(forTextStyle: .largeTitle).scaledFont(for: font),
        ]
    }
}

/// A song's cover, or a note where there's none.
struct CoverView: View {
    var song: QueuedSong?
    var size: CGFloat
    @State private var picture: UIImage?

    var body: some View {
        ZStack {
            Rectangle().fill(.quaternary)
            if let picture {
                Image(uiImage: picture)
                    .resizable()
                    .scaledToFill()
            } else {
                Image(systemName: "music.note")
                    .font(.system(size: size * 0.36, weight: .semibold))
                    .foregroundStyle(.secondary)
            }
        }
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: max(4, size * 0.06), style: .continuous))
        .task(id: key) { await load() }
        .accessibilityHidden(true)
    }

    private var key: String {
        guard let song, song.hasCover else { return "" }
        return "\(song.id) \(song.coverVersion) \(size)"
    }

    private func load() async {
        guard let song, song.hasCover, let full = UIImage(contentsOfFile: song.coverFile.filePath) else {
            picture = nil
            return
        }
        // Small enough to scroll past quickly, big enough to fill the square.
        let zoom = size * 3 / max(1, min(full.size.width, full.size.height))
        let target = CGSize(width: full.size.width * zoom, height: full.size.height * zoom)
        picture = zoom < 1 ? await full.byPreparingThumbnail(ofSize: target) : full
    }
}

/// The picture of what this app does: a cover on its way into a slot. `part` is how far in it is.
struct SlotView<Cover: View>: View {
    var part: Double
    var size: CGFloat
    var line: Color
    @ViewBuilder var cover: Cover

    /// Floats this far above the slot before it goes in.
    private var rest: CGFloat { size * 0.14 }

    var body: some View {
        VStack(spacing: 0) {
            cover
                .frame(width: size, height: size)
                .offset(y: part * (size + rest))
                .frame(width: size * 1.3, height: size + rest, alignment: .top)
                .clipped()
            Capsule()
                .fill(line)
                .frame(width: size * 1.3, height: max(5, size * 0.035))
        }
    }
}
