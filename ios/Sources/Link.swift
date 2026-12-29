import Foundation
import Network
import os

/// Connection with the PC. USB: the PC calls us on loopback. Wi-Fi: we call the PC.
final class Link {
    enum Event {
        case ready(via: String)
        case message([String: Any])
        case closed(via: String)
    }

    /// Called on the main queue.
    var onEvent: ((Event) -> Void)?
    /// While true, USB calls are refused (the user pressed Stop).
    var paused = false

    private let queue = DispatchQueue(label: "lucarne.link")
    private var listener: NWListener?
    private var connection: NWConnection?
    private var via = ""
    private var accepted = false
    private struct Flight {
        var queued = 0
        var sent = 0
        var acked = 0
    }

    private let flight = OSAllocatedUnfairLock(initialState: Flight())

    /// The PC is late: skip pictures before encoding them, so the delay cannot pile up.
    /// An older PC app never acknowledges: then only our own queue counts.
    func congested(window: Int) -> Bool {
        flight.withLock { $0.queued > 2 || ($0.acked > 0 && $0.sent - $0.acked >= window) }
    }

    func listenUSB() {
        queue.async {
            guard self.listener == nil else { return }
            let tcp = NWProtocolTCP.Options()
            // Otherwise the end of each picture waits for the PC to answer.
            tcp.noDelay = true
            let parameters = NWParameters(tls: nil, tcp: tcp)
            // usbmux connections arrive on loopback; nobody on the network can reach this port.
            parameters.requiredInterfaceType = .loopback
            parameters.allowLocalEndpointReuse = true
            guard let listener = try? NWListener(using: parameters, on: 47801) else { return }
            listener.newConnectionHandler = { [weak self] new in
                guard let self, self.connection == nil, !self.paused else { return new.cancel() }
                self.adopt(new, via: "USB", hello: ["t": "hello"])
            }
            listener.start(queue: self.queue)
            self.listener = listener
        }
    }

    func connect(host: String, port: UInt16, code: String) {
        queue.async {
            guard let port = NWEndpoint.Port(rawValue: port) else { return }
            self.connection?.cancel()
            let tcp = NWProtocolTCP.Options()
            tcp.noDelay = true
            tcp.connectionTimeout = 5
            let new = NWConnection(host: NWEndpoint.Host(host), port: port, using: NWParameters(tls: nil, tcp: tcp))
            self.adopt(new, via: "Wi-Fi", hello: ["t": "hello", "code": code])
        }
    }

    func close() {
        queue.async { self.connection?.cancel() }
    }

    /// Everything off, when the app goes to the background.
    func shutDown() {
        queue.async {
            self.connection?.cancel()
            self.listener?.cancel()
            self.listener = nil
        }
    }

    func send(json: [String: Any]) {
        guard let data = try? JSONSerialization.data(withJSONObject: json) else { return }
        queue.async { if self.accepted { self.write(2, data) } }
    }

    func send(video: Data) {
        queue.async {
            guard self.accepted else { return }
            self.flight.withLock { $0.sent += 1 }
            self.write(1, video)
        }
    }

    private func write(_ kind: UInt8, _ data: Data) {
        guard let connection else { return }
        var message = Data([kind])
        withUnsafeBytes(of: UInt32(data.count).bigEndian) { message.append(contentsOf: $0) }
        message.append(data)
        flight.withLock { $0.queued += 1 }
        connection.send(content: message, completion: .contentProcessed { [flight] _ in
            flight.withLock { $0.queued -= 1 }
        })
    }

    private func adopt(_ new: NWConnection, via: String, hello: [String: Any]) {
        connection = new
        self.via = via
        accepted = false
        flight.withLock { $0.sent = 0; $0.acked = 0 }
        new.stateUpdateHandler = { [weak self, weak new] state in
            guard let self, let new else { return }
            switch state {
            case .ready:
                if let data = try? JSONSerialization.data(withJSONObject: hello) { self.write(2, data) }
                self.read(new)
            case .waiting, .failed:
                new.cancel()
            case .cancelled:
                guard self.connection === new else { return }
                self.connection = nil
                self.accepted = false
                self.emit(.closed(via: via))
            default:
                break
            }
        }
        new.start(queue: queue)
    }

    private func read(_ from: NWConnection) {
        receive(from, 5) { [weak self] head in
            let length = head.dropFirst().reduce(0) { $0 << 8 | Int($1) }
            // The PC only sends short commands.
            guard length > 0, length <= 65_536 else { return from.cancel() }
            self?.receive(from, length) { body in
                guard let self else { return }
                if let message = try? JSONSerialization.jsonObject(with: body) as? [String: Any] {
                    if message["t"] as? String == "ack" {
                        self.flight.withLock { $0.acked += 1 }
                    } else if message["t"] as? String == "ok" {
                        self.accepted = true
                        self.emit(.ready(via: self.via))
                    } else {
                        self.emit(.message(message))
                    }
                }
                self.read(from)
            }
        }
    }

    private func receive(_ from: NWConnection, _ count: Int, then: @escaping (Data) -> Void) {
        from.receive(minimumIncompleteLength: count, maximumLength: count) { data, _, _, error in
            guard error == nil, let data, data.count == count else { return from.cancel() }
            then(data)
        }
    }

    private func emit(_ event: Event) {
        DispatchQueue.main.async { self.onEvent?(event) }
    }
}
