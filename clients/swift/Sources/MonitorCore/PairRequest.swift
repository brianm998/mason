// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Phone-initiated pairing. A phone asks (`POST /pair/request`); the daemon shows a
/// `pair_request` banner on the owner's monitors, whose Owner, Viewer, Deny and Mute buttons send
/// the commands below. Allow is a doorbell: the daemon sends the phone no code, and the monitor
/// that clicked it opens the "Pair a device" sheet for the phone to scan. Pure.
/// What a held pairing request ended in when the daemon answered 200.
public enum PairRequestAnswer: Equatable, Sendable {
    /// The owner allowed it: scan the QR code now showing on the Mac.
    case allowed(role: String)
    /// An older daemon sent a code. It is not used: it came over a link pinned only to the
    /// mDNS fingerprint.
    case updateNeeded
}

public enum PairRequest {
    /// Read a 200 answer. A `code` anywhere wins over `allowed`: it is never used to pair.
    public static func answer(_ obj: [String: Any]) -> PairRequestAnswer? {
        if obj["code"] != nil { return .updateNeeded }
        guard obj["allowed"] as? Bool == true, obj["scan"] as? Bool == true else { return nil }
        return .allowed(role: obj["role"] as? String ?? "viewer")
    }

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
    public static let mutePath = "/pair/requests/mute"
    public static func muteBody(minutes: Int) -> String { "{\"minutes\":\(max(0, minutes))}" }
    /// What the Mute button does: one hour.
    public static let muteMinutes = 60
    public static let mutedNotice = "Pairing requests are paused for 1 hour."
    /// The command id of an Allow, so the monitor that clicked it opens the sheet.
    public static func allowCommandID(role: String) -> String { "pair-allow:\(role == "owner" ? "owner" : "viewer")" }
    /// `role` is `owner` or `viewer`.
    public static func allowBody(role: String) -> String { "{\"role\":\"\(role == "owner" ? "owner" : "viewer")\"}" }

    /// What the phone shows once the owner allowed the request: the code is on the Mac's screen.
    public static let allowedText = "Allowed. Scan the QR code now showing on your Mac."
    /// What the phone shows when an older daemon answers with a code: it is never used.
    public static let updateText = "Update MASON on the Mac, then scan the QR code from Settings > Devices > Pair a device…"

    /// What the phone shows when the request did not end in an allow.
    public static func message(_ e: Error) -> String {
        if let p = e as? PairingError, case .refused(let status, let said) = p {
            switch status {
            case 403: return "The owner declined this request."
            case 410: return "The request expired before the owner answered. Try again."
            case 429: return said.isEmpty ? "Too many requests. Try again later." : "\(said.prefix(1).uppercased())\(said.dropFirst())."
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
        raw("POST", PairRequest.allowPath(id), json: PairRequest.allowBody(role: role), id: PairRequest.allowCommandID(role: role))
    }

    /// "Mute 1 h": the daemon refuses new pairing requests for an hour.
    public func mutePairRequests() {
        raw("POST", PairRequest.mutePath, json: PairRequest.muteBody(minutes: PairRequest.muteMinutes), id: "pair-mute")
    }

    public func denyPairRequest(id: UInt64) {
        raw("POST", PairRequest.denyPath(id), json: "{}")
    }
}
