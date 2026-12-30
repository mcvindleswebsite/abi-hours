import SwiftUI
import UniformTypeIdentifiers

/// The Files browser. It hands over copies, because the other way doesn't work for apps signed by a
/// signing service.
struct SongPicker: UIViewControllerRepresentable {
    /// Gets the files, or none if it was cancelled.
    var picked: ([URL]) -> Void

    private static let types: [UTType] = {
        // Not every kind of song is known to iOS as audio.
        let others = ["flac", "opus", "ogg", "oga"].compactMap { UTType(filenameExtension: $0) }
        return [.audio, .movie] + others
    }()

    func makeCoordinator() -> Coordinator { Coordinator(picked) }

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: Self.types, asCopy: true)
        picker.allowsMultipleSelection = true
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: UIDocumentPickerViewController, context: Context) {}

    final class Coordinator: NSObject, UIDocumentPickerDelegate {
        private let picked: ([URL]) -> Void

        init(_ picked: @escaping ([URL]) -> Void) { self.picked = picked }

        func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
            picked(urls)
        }

        func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
            picked([])
        }
    }
}
