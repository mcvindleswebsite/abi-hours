import Foundation
import Observation
import UIKit
import UserNotifications

/// Pairs this app with the iPhone it runs on. iOS starts it: "Pair with Load In" shows up in
/// Settings while this app is waiting, and asks for the code shown here.
@MainActor
@Observable
final class Pairing {
    enum Phase: Equatable {
        case idle
        case starting
        /// Waiting for the person to find it in Settings.
        case waiting
        /// Settings is asking for the code.
        case asked
        case done
        case failed(String)
    }

    private(set) var phase = Phase.idle
    /// "123456"
    private(set) var code = ""
    private(set) var wrongCode = false

    private let keepAlive = KeepAlive()
    private var advert: Advert?

    var isRunning: Bool {
        phase == .starting || phase == .waiting || phase == .asked
    }

    /// "123 456"
    var spacedCode: String {
        code.count == 6 ? "\(code.prefix(3)) \(code.suffix(3))" : code
    }

    func start(paired: @escaping @MainActor () -> Void) {
        guard !isRunning else { return }
        phase = .starting
        code = ""
        wrongCode = false
        keepAlive.start()
        // The code shows up as a notification over Settings, when it's asked for.
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in }
        Task {
            do {
                let request = ["do": "pair", "name": "Load In", "save": Files.pairing.filePath]
                try await Core.perform(request) { event in
                    Task { @MainActor in self.handle(event) }
                }
                phase = .done
                paired()
            } catch let error as CoreError where error.kind == "cancelled" {
                // Unless it was this app that gave up, which has been told already.
                if isRunning { phase = .idle }
            } catch {
                phase = .failed(error.localizedDescription)
            }
            advert?.stop()
            advert = nil
            keepAlive.stop()
            UNUserNotificationCenter.current().removeAllDeliveredNotifications()
        }
    }

    func cancel() {
        if isRunning { Core.cancel() } else { phase = .idle }
    }

    private struct Event: Decodable {
        var event: String
        var code: String?
        var service: String?
        var port: Int?
        var txt: [String: String]?
    }

    private func handle(_ data: Data) {
        guard isRunning, let event = try? JSONDecoder().decode(Event.self, from: data) else { return }
        switch event.event {
        case "ready":
            code = event.code ?? ""
            phase = .waiting
            advert = Advert(name: event.service ?? "", port: event.port ?? 0, txt: event.txt ?? [:]) { [weak self] error in
                self?.advertFailed(error)
            }
        case "connected":
            phase = .asked
            showCode()
        case "wrong_code":
            wrongCode = true
            phase = .waiting
        default:
            break
        }
    }

    private func advertFailed(_ error: Int) {
        Core.note("couldn't advertise: \(error)")
        Core.cancel()
        phase = .failed("Load In needs Local Network access to pair. Turn it on in Settings › Apps › Load In, then try again.")
    }

    private func showCode() {
        guard UIApplication.shared.applicationState != .active else { return }
        let content = UNMutableNotificationContent()
        content.title = spacedCode
        content.body = "Type this code into Settings to pair with Load In."
        content.sound = .default
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: "code", content: content, trigger: nil))
    }
}

/// Tells the local network, and so Settings, that this app can be paired with.
private final class Advert: NSObject, NetServiceDelegate {
    private let service: NetService
    private let failed: (Int) -> Void

    init(name: String, port: Int, txt: [String: String], failed: @escaping (Int) -> Void) {
        service = NetService(domain: "", type: "_remotepairing-pairable-host._tcp.", name: name, port: Int32(port))
        self.failed = failed
        super.init()
        service.delegate = self
        service.setTXTRecord(NetService.data(fromTXTRecord: txt.mapValues { Data($0.utf8) }))
        service.publish()
    }

    func stop() {
        service.stop()
    }

    func netService(_ sender: NetService, didNotPublish errorDict: [String: NSNumber]) {
        failed(errorDict[NetService.errorCode]?.intValue ?? 0)
    }
}
