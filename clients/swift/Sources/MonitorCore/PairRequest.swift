// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Phone-initiated pairing. A phone asks (`POST /pair/request`); the daemon shows a
/// `pair_request` banner on the owner's monitors, whose Owner, Viewer and Deny buttons send the
/// commands below. Pure.
public enum PairRequest {
    /// The banner kind.
    public static let kind = "pair_request"
    /// The banner's `target` is `mason://pair-request/<id>`.
    public static let targetPrefix = "mason://pair-request/"
    /// The phone waits this long for the owner (the daemon holds a request 120 s).
    public static let waitSeconds: TimeInterval = 130
    public static let waitingText = "Waiting for the owner to allow this on the Mac…"

    /// The request id in a banner's target; nil for any other banner.
    public static func id(target: String) -> UInt64? {
        guard target.hasPrefix(targetPrefix) else { return nil }
        return UInt64(target.dropFirst(targetPrefix.count))
    }

    /// The name of the phone, as the banner text shows it: `Allow '<name>' to pair a phone?`.
    /// Plain text, control characters removed, at most 60 characters.
    public static func cleanName(_ s: String) -> String {
        let kept = String(String.UnicodeScalarView(s.unicodeScalars.filter { !CharacterSet.controlCharacters.contains($0) }))
        let cut = String(kept.trimmingCharacters(in: .whitespaces).prefix(60))
        return cut.isEmpty ? "device" : cut
    }

    public static func allowPath(_ id: UInt64) -> String { "/pair/requests/\(id)/allow" }
    public static func denyPath(_ id: UInt64) -> String { "/pair/requests/\(id)/deny" }
    /// `role` is `owner` or `viewer`.
    public static func allowBody(role: String) -> String { "{\"role\":\"\(role == "owner" ? "owner" : "viewer")\"}" }

    /// What the phone shows when the request did not end in a code.
    public static func message(_ e: Error) -> String {
        if let p = e as? PairingError, case .refused(let status, let said) = p {
            switch status {
            case 403: return "The owner declined this request."
            case 410: return "The request expired before the owner answered. Try again."
            case 429: return "Another request is waiting. Try again in a moment."
            default: return PairingMessage.text(status: status, daemon: said)
            }
        }
        return PairingMessage.text(e)
    }
}

extension MonitorModel {
    /// Allow a waiting phone, as `owner` or `viewer`. Every owner monitor's banner clears when the
    /// daemon ends the request.
    public func allowPairRequest(id: UInt64, role: String) {
        raw("POST", PairRequest.allowPath(id), json: PairRequest.allowBody(role: role))
    }

    public func denyPairRequest(id: UInt64) {
        raw("POST", PairRequest.denyPath(id), json: "{}")
    }
}
