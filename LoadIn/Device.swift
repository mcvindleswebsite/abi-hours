import Foundation
import Network
import Observation
import UIKit

/// The iPhone, as far as setting up goes.
@MainActor
@Observable
final class Device {
    private(set) var vpnIsOn = false
    /// `nil` if iOS won't say.
    private(set) var developerMode: Bool?
    private(set) var isPaired = false
    private var hasWiFi = true
    private var hasMobileData = false

    private let wifi = NWPathMonitor(requiredInterfaceType: .wifi)
    private let mobileData = NWPathMonitor(requiredInterfaceType: .cellular)
    private let finder = PortFinder()

    init() {
        refresh()
        wifi.pathUpdateHandler = { [weak self] path in
            let there = path.status == .satisfied
            Task { @MainActor in self?.hasWiFi = there }
        }
        mobileData.pathUpdateHandler = { [weak self] path in
            let there = path.status == .satisfied
            Task { @MainActor in self?.hasMobileData = there }
        }
        wifi.start(queue: .global(qos: .utility))
        mobileData.start(queue: .global(qos: .utility))
    }

    /// iOS doesn't let anything pair or connect then. In Airplane Mode it does.
    var isOnMobileDataOnly: Bool { hasMobileData && !hasWiFi }

    var isReady: Bool { isPaired && vpnIsOn && developerMode != false }

    func refresh() {
        vpnIsOn = Self.findsVPN()
        developerMode = Self.readDeveloperMode()
        isPaired = FileManager.default.fileExists(atPath: Files.pairing.filePath)
        if isPaired { finder.start() }
    }

    /// Ports the pairing service says it's on. Usually it's where it always is, so this is a hint.
    var ports: [Int] { finder.ports }

    func forgetPairing() {
        try? FileManager.default.removeItem(at: Files.pairing)
        refresh()
    }

    /// Turns LocalDevVPN on. It comes back here by itself.
    func turnOnVPN() {
        guard let link = URL(string: "localdevvpn://enable?scheme=loadin") else { return }
        UIApplication.shared.open(link) { opened in
            if !opened { Core.note("LocalDevVPN didn't open") }
        }
    }

    static var hasLocalDevVPN: Bool {
        URL(string: "localdevvpn://").map { UIApplication.shared.canOpenURL($0) } ?? false
    }

    /// Opens Settings, on the Developer Mode page if iOS goes along with it.
    static func openSettings() {
        let page = URL(string: "App-prefs:root=Privacy&path=DEVELOPER_MODE")
        let ours = URL(string: UIApplication.openSettingsURLString)
        guard let page else { return }
        UIApplication.shared.open(page) { opened in
            if !opened, let ours { UIApplication.shared.open(ours) }
        }
    }

    /// LocalDevVPN gives the phone an address that starts with 10.7.
    private static func findsVPN() -> Bool {
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0 else { return false }
        defer { freeifaddrs(list) }
        var next = list
        while let entry = next {
            next = entry.pointee.ifa_next
            guard let address = entry.pointee.ifa_addr,
                  address.pointee.sa_family == UInt8(AF_INET),
                  String(cString: entry.pointee.ifa_name).hasPrefix("utun") else { continue }
            let ip = address.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
                UInt32(bigEndian: $0.pointee.sin_addr.s_addr)
            }
            if ip >> 16 == 0x0A07 { return true }
        }
        return false
    }

    private static func readDeveloperMode() -> Bool? {
        var value: Int32 = 0
        var size = MemoryLayout<Int32>.size
        guard sysctlbyname("security.mac.amfi.developer_mode_status", &value, &size, nil, 0) == 0 else { return nil }
        return value != 0
    }
}

/// Listens for the port this iPhone's pairing service advertises.
private final class PortFinder: NSObject, NetServiceBrowserDelegate, NetServiceDelegate {
    private let browser = NetServiceBrowser()
    private var services: [NetService] = []
    private var started = false

    var ports: [Int] { services.map(\.port).filter { $0 > 0 } }

    func start() {
        guard !started else { return }
        started = true
        browser.delegate = self
        browser.searchForServices(ofType: "_remotepairing._tcp.", inDomain: "local.")
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        services.append(service)
        service.delegate = self
        service.resolve(withTimeout: 5)
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) {
        services.removeAll { $0 == service }
    }
}
