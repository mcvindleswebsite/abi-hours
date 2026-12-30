import AVFoundation

/// iOS pauses apps that aren't on screen. Playing silence keeps this one going while the code is
/// typed into Settings, or while songs are being copied. It doesn't interrupt other music.
final class KeepAlive {
    private var engine: AVAudioEngine?

    func start() {
        guard engine == nil else { return }
        guard let format = AVAudioFormat(standardFormatWithSampleRate: 44_100, channels: 1),
              let silence = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 44_100) else { return }
        silence.frameLength = silence.frameCapacity
        let engine = AVAudioEngine()
        let player = AVAudioPlayerNode()
        do {
            try AVAudioSession.sharedInstance().setCategory(.playback, options: [.mixWithOthers])
            try AVAudioSession.sharedInstance().setActive(true)
            engine.attach(player)
            engine.connect(player, to: engine.mainMixerNode, format: format)
            try engine.start()
            player.scheduleBuffer(silence, at: nil, options: .loops)
            player.play()
            self.engine = engine
        } catch {
            Core.note("can't stay awake in the background: \(error.localizedDescription)")
        }
    }

    func stop() {
        engine?.stop()
        engine = nil
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
}
