import AVFoundation

/// Makes files Music can play out of ones it can't, with iOS's own converters.
enum Converter {
    struct Unreadable: LocalizedError {
        var errorDescription: String? {
            "iOS can’t read this kind of file. Convert it to MP3 or M4A first."
        }
    }

    /// `how` is what the core said: repack, lossless or lossy.
    static func convert(_ file: URL, how: String, into folder: URL) async throws -> URL {
        let result = folder.appending(path: "converted.m4a")
        if how == "repack", await repack(file, to: result) {
            return result
        }
        do {
            try? FileManager.default.removeItem(at: result)
            try await Task.detached { try transcode(file, to: result, lossless: how == "lossless") }.value
            return result
        } catch {
            Core.note("conversion failed: \((error as NSError).domain) \((error as NSError).code)")
        }
        if how != "repack", await repack(file, to: result) {
            return result
        }
        throw Unreadable()
    }

    /// Takes the sound out of a video or a streaming file, unchanged if possible, else as AAC.
    private static func repack(_ file: URL, to result: URL) async -> Bool {
        let source = AVURLAsset(url: file)
        guard let sound = try? await source.loadTracks(withMediaType: .audio).first,
              let range = try? await sound.load(.timeRange) else { return false }
        let composition = AVMutableComposition()
        guard let track = composition.addMutableTrack(withMediaType: .audio, preferredTrackID: kCMPersistentTrackID_Invalid),
              (try? track.insertTimeRange(range, of: sound, at: .zero)) != nil else { return false }
        for preset in [AVAssetExportPresetPassthrough, AVAssetExportPresetAppleM4A] {
            guard let export = AVAssetExportSession(asset: composition, presetName: preset) else { continue }
            try? FileManager.default.removeItem(at: result)
            do {
                try await export.export(to: result, as: .m4a)
                return true
            } catch {
                Core.note("export (\(preset)) failed: \((error as NSError).code)")
            }
        }
        return false
    }

    /// Reads any file iOS can play, and writes it as Apple Lossless or AAC.
    private static func transcode(_ file: URL, to result: URL, lossless: Bool) throws {
        let input = try AVAudioFile(forReading: file)
        let format = input.processingFormat
        var settings: [String: Any] = [
            AVSampleRateKey: format.sampleRate,
            AVNumberOfChannelsKey: Int(format.channelCount),
        ]
        // AAC stops at 48 kHz.
        if lossless || format.sampleRate > 48_000 {
            settings[AVFormatIDKey] = Int(kAudioFormatAppleLossless)
            settings[AVEncoderBitDepthHintKey] = 24
        } else {
            settings[AVFormatIDKey] = Int(kAudioFormatMPEG4AAC)
            if format.sampleRate >= 44_100, format.channelCount <= 2 {
                settings[AVEncoderBitRateKey] = 128_000 * Int(format.channelCount)
            }
        }
        let output = try AVAudioFile(forWriting: result, settings: settings, commonFormat: .pcmFormatFloat32, interleaved: false)
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 65_536) else { throw Unreadable() }
        while input.framePosition < input.length {
            try input.read(into: buffer)
            if buffer.frameLength == 0 { break }
            try output.write(from: buffer)
        }
        output.close()
    }
}
