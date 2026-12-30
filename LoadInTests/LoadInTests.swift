import AVFoundation
import UIKit
import XCTest
@testable import LoadIn

/// What only iOS can check: its converters, and the way files come in.
@MainActor
final class LoadInTests: XCTestCase {
    private var folder: URL!

    override func setUp() async throws {
        folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    private func audio(_ name: String) throws -> URL {
        let bundled = try XCTUnwrap(Bundle(for: Self.self).resourceURL).appending(path: "audio").appending(path: name)
        let copy = folder.appending(path: name)
        try FileManager.default.copyItem(at: bundled, to: copy)
        return copy
    }

    /// Each kind of file that Music can't take comes out as one it can.
    func testConverts() async throws {
        for (name, how, format) in [
            ("float.wav", "lossless", 601),
            ("adts.aac", "repack", 502),
            ("fragmented.m4a", "repack", 502),
            ("video.mp4", "repack", 502),
            ("opus.opus", "lossy", 502),
        ] {
            let file = try audio(name)
            let found = try await Core.inspect(file, name: name, cover: folder.appending(path: "cover.jpg"))
            XCTAssertEqual(found.convert, how, name)
            do {
                let made = try await Converter.convert(file, how: how, into: folder)
                let again = try await Core.inspect(made, name: name, cover: folder.appending(path: "cover.jpg"))
                XCTAssertNil(again.convert, name)
                XCTAssertEqual(again.song.audioFormat, format, name)
                XCTAssertGreaterThan(again.song.durationMs, 150, name)
                let player = try AVAudioPlayer(contentsOf: made)
                XCTAssertGreaterThan(player.duration, 0.15, name)
                print("CONVERTED \(name): \(again.label), \(again.song.durationMs) ms")
            } catch {
                XCTFail("\(name): \(error)")
            }
        }
    }

    /// Files come in, get read, and leave the list with everything they brought.
    func testQueue() async throws {
        let queue = SongQueue()
        queue.remove(Set(queue.songs.map(\.id)))
        queue.add([try audio("full.mp3"), try audio("float.wav"), folder.appending(path: "missing.mp3")])
        for _ in 0..<100 where queue.isBusy { try await Task.sleep(for: .milliseconds(100)) }

        XCTAssertEqual(queue.ready.count, 2)
        let first = queue.songs[0]
        XCTAssertEqual(first.song.title, "Late Night")
        XCTAssertTrue(first.hasCover)
        XCTAssertTrue(FileManager.default.fileExists(atPath: first.coverFile.filePath))
        XCTAssertEqual(queue.songs[1].song.audioFormat, 601)
        XCTAssertEqual(queue.songs[1].displayTitle, "float")
        guard case .problem = queue.songs[2].state else { return XCTFail("a missing file has to say so") }

        // A song that's its own album stays that when it's renamed.
        var details = queue.songs[1].song
        details.title = "Demo"
        queue.rename(queue.songs[1], to: details)
        XCTAssertEqual(queue.songs[1].song.album, "Demo - Single")

        // It's all there the next time the app opens.
        XCTAssertEqual(SongQueue().songs.map(\.displayTitle), queue.songs.filter { $0.state == .ready }.map(\.displayTitle))

        queue.remove(Set(queue.songs.map(\.id)))
        XCTAssertFalse(FileManager.default.fileExists(atPath: first.folder.filePath))
    }

    func testCoversAreSquare() throws {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 3
        let wide = UIGraphicsImageRenderer(size: CGSize(width: 1000, height: 500), format: format).image { context in
            UIColor.red.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 1000, height: 500))
        }
        let cover = try XCTUnwrap(wide.asCover().flatMap(UIImage.init(data:)))
        XCTAssertEqual(cover.size, CGSize(width: 1200, height: 1200))
    }

    /// Without a VPN, the attempt has to end by itself and say what's missing.
    func testSaysWhenTheresNoWayIn() async throws {
        do {
            let _: Core.Outcome = try await Core.ask(["do": "add", "pairing": "/nowhere", "work": "/tmp", "backups": "/tmp", "songs": [Int]()])
            XCTFail("it can't have worked")
        } catch let error as CoreError {
            XCTAssertEqual(error.kind, "pairing")
        }
    }

    /// The code is there right away, and pairing can be called off.
    func testPairingShowsACode() async throws {
        let pairing = Pairing()
        pairing.start {}
        for _ in 0..<50 where pairing.code.isEmpty { try await Task.sleep(for: .milliseconds(100)) }
        XCTAssertEqual(pairing.code.count, 6)
        XCTAssertEqual(pairing.phase, .waiting)
        pairing.cancel()
        for _ in 0..<50 where pairing.isRunning { try await Task.sleep(for: .milliseconds(100)) }
        XCTAssertEqual(pairing.phase, .idle)
    }
}
