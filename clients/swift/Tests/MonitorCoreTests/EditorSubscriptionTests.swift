// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest
import MasonProtocol
@testable import MonitorCore

/// The daemon keeps the subscription that arrives last, so subscriptions must reach the socket in the
/// order they were made (#4635: the pipeline editor stayed empty).
final class EditorSubscriptionTests: XCTestCase {
    /// A socket where the subscription that has a step but no editor view (`selectStep`'s, sent from
    /// the page before) is slow to go out, so a send started beside it gets there first.
    @MainActor
    private final class SlowSocket: MonitorSocket {
        var delivered: [Mason_V1_Subscribe] = []
        private var waiter: CheckedContinuation<String, Error>?
        private var closed = false

        func open(port: UInt16) {}
        func send(_ text: String) async throws {
            let m = try Mason_V1_ClientMessage(jsonString: text)
            guard case .subscribe(let s)? = m.body else { return }
            if !s.editorStep.isEmpty, !s.views.contains(.editor) {
                for _ in 0..<1000 { await Task.yield() }
            }
            delivered.append(s)
        }
        func receive() async throws -> String {
            if closed { throw URLError(.networkConnectionLost) }
            return try await withCheckedThrowingContinuation { waiter = $0 }
        }
        func close() {
            closed = true
            waiter?.resume(throwing: URLError(.networkConnectionLost))
            waiter = nil
        }
    }

    @MainActor
    func testTheNewestSubscriptionArrivesLast() async throws {
        let model = MonitorModel()
        let socket = SlowSocket()
        let c = MonitorConnection(model: model, discover: { DaemonInfo(port: 7423) }, makeSocket: { socket })
        c.start()
        defer { c.stop() }
        try await wait(for: 1, on: socket)

        model.project = "web"
        model.selectStep("test")
        model.go(.pipeline)
        try await wait(for: 4, on: socket)

        XCTAssertEqual(socket.delivered.map { $0.views.contains(.editor) }, [false, false, false, true])
        XCTAssertEqual(socket.delivered.last?.editorStep, "test")
    }

    @MainActor
    private func wait(for count: Int, on socket: SlowSocket) async throws {
        for _ in 0..<1000 where socket.delivered.count < count {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(socket.delivered.count, count)
    }
}
