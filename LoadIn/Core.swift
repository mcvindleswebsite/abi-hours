import Foundation
import LoadInCore

/// What went wrong, as the core tells it. `kind` decides what the app offers to do about it.
struct CoreError: LocalizedError, Decodable, Equatable {
    var kind: String
    var message: String
    var errorDescription: String? { message }
}

/// The Rust part of this app: reads song files, pairs, and changes the library. Requests and
/// answers are JSON (see core/src/ffi.rs).
enum Core {
    struct Inspected: Decodable {
        var song: Song
        /// How to make a playable file of it, if it isn't one: repack, lossless or lossy.
        var convert: String?
        var label: String
        var hasCover: Bool

        enum CodingKeys: String, CodingKey {
            case song, convert, label
            case hasCover = "has_cover"
        }
    }

    struct Outcome: Decodable {
        var added: Int
        var alreadyThere: [Int]
        var restarting: Bool

        enum CodingKeys: String, CodingKey {
            case added, restarting
            case alreadyThere = "already_there"
        }
    }

    private struct Nothing: Decodable {}

    private struct Answer<Value: Decodable>: Decodable {
        var ok: Value?
        var error: CoreError?
    }

    static func inspect(_ file: URL, name: String, cover: URL) async throws -> Inspected {
        try await ask(["do": "inspect", "path": file.filePath, "name": name, "cover": cover.filePath])
    }

    /// Runs a request that has an answer. `report` gets progress, on any thread.
    static func ask<Value: Decodable>(_ request: [String: Any], report: ((Data) -> Void)? = nil) async throws -> Value {
        let answer = try JSONDecoder().decode(Answer<Value>.self, from: await send(request, report: report))
        if let error = answer.error { throw error }
        guard let value = answer.ok else {
            throw CoreError(kind: "other", message: "Something went wrong inside the app.")
        }
        return value
    }

    /// Runs a request that only works or doesn't.
    static func perform(_ request: [String: Any], report: ((Data) -> Void)? = nil) async throws {
        let answer = try JSONDecoder().decode(Answer<Nothing>.self, from: await send(request, report: report))
        if let error = answer.error { throw error }
    }

    static func cancel() {
        loadin_cancel()
    }

    /// Adds a line to the log. Never anything private.
    static func note(_ line: String) {
        Task { try? await perform(["do": "note", "line": line]) }
    }

    private final class Reporter {
        let handle: (Data) -> Void
        init(_ handle: @escaping (Data) -> Void) { self.handle = handle }
    }

    private static func send(_ request: [String: Any], report: ((Data) -> Void)?) async -> Data {
        let body = (try? JSONSerialization.data(withJSONObject: request)) ?? Data()
        let text = String(decoding: body, as: UTF8.self)
        return await withCheckedContinuation { continuation in
            // These calls take their time, so each gets a thread to itself.
            let thread = Thread {
                let context = Unmanaged.passRetained(Reporter(report ?? { _ in })).toOpaque()
                let answer = loadin_run(text, { context, json in
                    guard let context else { return }
                    let reporter = Unmanaged<Reporter>.fromOpaque(context).takeUnretainedValue()
                    reporter.handle(Data(bytes: json, count: strlen(json)))
                }, context)
                let data = Data(bytes: answer, count: strlen(answer))
                loadin_free(answer)
                Unmanaged<Reporter>.fromOpaque(context).release()
                continuation.resume(returning: data)
            }
            thread.stackSize = 8 << 20
            thread.qualityOfService = .userInitiated
            thread.start()
        }
    }
}
