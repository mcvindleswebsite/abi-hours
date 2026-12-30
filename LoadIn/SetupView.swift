import SwiftUI

/// Three things, once. Only the step that's next asks for something.
struct SetupView: View {
    @Environment(AppModel.self) private var app
    @Environment(\.dismiss) private var dismiss

    private enum Step: Int {
        case developerMode = 1, vpn, pair, done
    }

    private var step: Step {
        if app.device.isPaired { return app.device.vpnIsOn ? .done : .vpn }
        if app.device.developerMode == false { return .developerMode }
        return app.device.vpnIsOn ? .pair : .vpn
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 28) {
                    if ProcessInfo.processInfo.operatingSystemVersion.majorVersion < 27 {
                        Text("This needs iOS 27 or later. Before that, an iPhone can’t pair with itself.")
                            .fontWeight(.semibold)
                    }
                    if step == .done {
                        finished
                    } else {
                        Text("Your iPhone only lets a paired computer add songs. This makes Load In count as one.")
                            .foregroundStyle(.secondary)
                    }
                    SetupStep(number: 1, title: "Developer Mode", isDone: app.device.isPaired || app.device.developerMode == true, isNext: step == .developerMode) {
                        Text("In Settings, open Privacy & Security, then Developer Mode, and turn it on. Your iPhone restarts once.")
                        Button("Open Settings") { Device.openSettings() }
                    }
                    SetupStep(number: 2, title: "LocalDevVPN", isDone: app.device.vpnIsOn, isNext: step == .vpn) {
                        if Device.hasLocalDevVPN {
                            Text("Lets Load In reach this iPhone. Nothing leaves your phone.")
                            Button("Turn on LocalDevVPN") { app.device.turnOnVPN() }
                        } else {
                            Text("Lets Load In reach this iPhone. Open LocalDevVPN, tap Connect and come back. If you don’t have it, install it with Signulous first.")
                        }
                    }
                    SetupStep(number: 3, title: "Pair", isDone: app.device.isPaired, isNext: step == .pair) {
                        PairSteps()
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(24)
            }
            .navigationTitle("Set up your iPhone")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close", systemImage: "xmark") { dismiss() }
                }
            }
        }
        .onDisappear { app.pairing.cancel() }
    }

    private var finished: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Ready")
                .font(Look.stencil(.largeTitle))
            Text("Choose some songs and add them. You won’t need to do this again, only turn LocalDevVPN on, which Load In does for you.")
            Button("Done") { dismiss() }
                .buttonStyle(.glassProminent)
                .controlSize(.large)
        }
    }
}

private struct SetupStep<Content: View>: View {
    var number: Int
    var title: String
    var isDone: Bool
    var isNext: Bool
    @ViewBuilder var content: Content

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 16) {
            Group {
                if isDone {
                    Image(systemName: "checkmark")
                        .fontWeight(.bold)
                        .accessibilityLabel("Done")
                } else {
                    Text("\(number)")
                }
            }
            .font(Look.stencil(.title))
            .foregroundStyle(isNext ? AnyShapeStyle(.tint) : AnyShapeStyle(.tertiary))
            .frame(width: 28)
            VStack(alignment: .leading, spacing: 12) {
                Text(title)
                    .font(Look.stencil(.title))
                    .foregroundStyle(isNext || isDone ? AnyShapeStyle(.primary) : AnyShapeStyle(.tertiary))
                if isNext {
                    content
                        .buttonStyle(.bordered)
                }
            }
        }
    }
}

/// The code, and where to type it.
private struct PairSteps: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        switch app.pairing.phase {
        case .idle, .done:
            if app.device.isOnMobileDataOnly {
                Text("Join a Wi-Fi network first. iOS doesn’t pair over mobile data.")
                    .fontWeight(.semibold)
            }
            Text("You’ll get a six-digit code to type into Settings. iOS asks two things first: local network is needed to pair, and notifications let the code pop up when you need it.")
            startButton("Get a code")
        case .starting:
            ProgressView()
        case .waiting, .asked:
            VStack(alignment: .leading, spacing: 14) {
                Text(app.pairing.spacedCode)
                    .font(Look.stencil(size: 88))
                    .monospacedDigit()
                    .lineLimit(1)
                    .minimumScaleFactor(0.6)
                    .foregroundStyle(.tint)
                    .textSelection(.enabled)
                    .accessibilityLabel("Code \(app.pairing.code.map(String.init).joined(separator: " "))")
                if app.pairing.wrongCode {
                    Text("That code didn’t match. Tap Pair with Load In again and type this one.")
                        .fontWeight(.semibold)
                }
                VStack(alignment: .leading, spacing: 8) {
                    Text("In Settings, open Privacy & Security, then Developer Mode.")
                    Text("Scroll to the bottom and tap **Pair with Load In**.")
                    Text("Enter your passcode, then the code. It pops up as a notification when it’s asked for.")
                    Text("Not there? Turn on Developer Mode on that page first. Your iPhone restarts, and then you can get a new code here.")
                        .foregroundStyle(.secondary)
                }
                Button("Open Settings") { Device.openSettings() }
            }
        case .failed(let why):
            Text(why)
            startButton("Try again")
        }
    }

    private func startButton(_ title: String) -> some View {
        Button(title) {
            app.pairing.start { app.device.refresh() }
        }
    }
}
