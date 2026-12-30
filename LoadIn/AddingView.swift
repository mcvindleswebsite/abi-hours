import SwiftUI

/// Songs going in: the cover sinks into the slot as its file is copied.
struct AddingView: View {
    @Environment(AppModel.self) private var app
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            Look.blackout.ignoresSafeArea()
            VStack(spacing: 0) {
                Spacer()
                SlotView(part: cover, size: 220, line: isIn ? Look.spike : .white.opacity(0.85)) {
                    CoverView(song: app.adder.current, size: 220)
                }
                .animation(reduceMotion ? nil : .smooth(duration: 0.4), value: cover)
                // Each song comes in from the top, instead of the last one coming back up.
                .id(app.adder.current?.id)
                .accessibilityHidden(true)
                VStack(spacing: 10) {
                    words
                }
                .multilineTextAlignment(.center)
                .padding(.top, 36)
                .padding(.horizontal, 28)
                .frame(maxWidth: 480)
                Spacer()
                VStack(spacing: 12) {
                    buttons
                }
                .controlSize(.large)
                .padding(.horizontal, 28)
                .padding(.bottom, 12)
            }
        }
        .environment(\.colorScheme, .dark)
        .interactiveDismissDisabled()
    }

    /// How far in the cover is.
    private var cover: Double {
        switch app.adder.phase {
        case .running: app.adder.currentPart
        case .restarting, .needsRestart: 1
        default: 0
        }
    }

    private var isIn: Bool {
        app.adder.phase == .restarting || app.adder.phase == .needsRestart
    }

    @ViewBuilder
    private var words: some View {
        switch app.adder.phase {
        case .idle:
            EmptyView()
        case .running:
            title(app.adder.title)
            if !app.adder.detail.isEmpty {
                Text(app.adder.detail).foregroundStyle(.secondary)
            }
            ProgressView(value: app.adder.part)
                .tint(.white)
                .frame(maxWidth: 220)
                .padding(.top, 8)
        case .restarting:
            title("Restarting your iPhone")
            Text("When it’s back, your songs are in Music under Recently Added.")
                .foregroundStyle(.secondary)
        case .needsRestart:
            title("Restart your iPhone now")
            Text("The songs are in, but Music only sees them after a restart. Hold the side button and a volume button, slide to power off, then turn it on again.")
                .foregroundStyle(.secondary)
        case .nothingNew:
            title("Already in Music")
            Text("Every one of these songs is in your library, so nothing was changed.")
                .foregroundStyle(.secondary)
        case .failed(let error):
            let advice = Advice(error)
            title(advice.title)
            Text(advice.text)
                .foregroundStyle(.secondary)
        }
    }

    private func title(_ text: String) -> some View {
        Text(text)
            .font(Look.stencil(.largeTitle))
            .foregroundStyle(.white)
            .lineLimit(3)
            .minimumScaleFactor(0.7)
    }

    @ViewBuilder
    private var buttons: some View {
        switch app.adder.phase {
        case .running:
            Button {
                app.adder.cancel()
            } label: {
                Text("Cancel").frame(maxWidth: .infinity)
            }
            .buttonStyle(.glass)
            .disabled(!app.adder.canCancel)
        case .needsRestart:
            main("Try restarting again") { app.adder.restart(device: app.device) }
            other("Close") { app.adder.dismiss() }
        case .nothingNew:
            main("Done") { app.adder.dismiss() }
        case .failed(let error):
            switch error.kind {
            case "pairing":
                main("Pair again") { app.pairAgain() }
            case "restart":
                main("Try restarting it from here") { app.adder.restart(device: app.device) }
            default:
                main("Try again") { app.add() }
            }
            if error.kind == "closed" {
                other("Pair again") { app.pairAgain() }
            }
            ShareLink("Share the log", item: Files.log)
                .buttonStyle(.plain)
                .padding(.vertical, 6)
            other("Close") { app.adder.dismiss() }
        case .idle, .restarting:
            EmptyView()
        }
    }

    private func main(_ title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .fontWeight(.semibold)
                .frame(maxWidth: .infinity)
        }
        .buttonStyle(.glassProminent)
    }

    private func other(_ title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title).frame(maxWidth: .infinity)
        }
        .buttonStyle(.glass)
    }
}

/// What to do about each kind of trouble.
private struct Advice {
    var title: String
    var text: String

    init(_ error: CoreError) {
        switch error.kind {
        case "vpn":
            title = "LocalDevVPN isn’t connected"
            text = "Load In reaches your iPhone through it. If another VPN is on, turn that off first, then try again."
        case "wifi":
            title = "Join a Wi-Fi network"
            text = "iOS closes this door while your iPhone is only on mobile data. Any Wi-Fi will do. So does Airplane Mode, until the songs are in."
        case "closed":
            title = "Your iPhone didn’t answer"
            text = "Check that you’re on Wi-Fi and that Developer Mode is on. If they are, pair again, which usually wakes it up. A restart also helps."
        case "pairing":
            title = "Pair again"
            text = error.message
        case "restart":
            title = "Restart your iPhone now"
            text = "The connection dropped at the very last step. After the restart either all of the songs are in Music, or none are and you can add them again."
        case "space":
            title = "Not enough storage"
            text = error.message
        default:
            title = "That didn’t work"
            text = error.message
        }
    }
}
