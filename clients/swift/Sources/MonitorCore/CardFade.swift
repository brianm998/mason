// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Task #3057: a card whose task waits (for another task to land, for a resource) is drawn in its
/// usual background colour at reduced saturation. One pure function, so both themes and every
/// card use the same rule: the hue and the lightness stay, only the saturation drops, so the text
/// on the card keeps its contrast.
public enum CardFade {
    /// The share of the saturation a waiting card keeps.
    public static let keep = 0.45

    /// What `TaskRow.waiting_on` says, for a card's cue in words ("" when the task is not waiting).
    public static func phrase(waitingOn: String) -> String {
        switch waitingOn {
        case "": return ""
        case "landing": return "waiting: for another task to land"
        case "resource": return "waiting: for a resource"
        default: return "waiting"
        }
    }

    /// `#RRGGBB` at `keep` of its saturation when `waiting`, else unchanged.
    public static func hex(_ hex: String, waiting: Bool) -> String {
        guard waiting, let (r, g, b) = rgb(hex) else { return hex }
        let (h, s, l) = hsl(r, g, b)
        let (r2, g2, b2) = fromHSL(h, s * keep, l)
        func byte(_ v: Double) -> Int { Int((min(max(v, 0), 1) * 255).rounded()) }
        return String(format: "#%02X%02X%02X", byte(r2), byte(g2), byte(b2))
    }

    /// 0...1 components of `#RRGGBB`; nil when it is not one.
    public static func rgb(_ hex: String) -> (Double, Double, Double)? {
        let s = hex.trimmingCharacters(in: CharacterSet(charactersIn: "#"))
        guard s.count == 6, let v = UInt64(s, radix: 16) else { return nil }
        return (Double((v >> 16) & 0xFF) / 255, Double((v >> 8) & 0xFF) / 255, Double(v & 0xFF) / 255)
    }

    /// Hue in 0..<1, saturation and lightness in 0...1.
    public static func hsl(_ r: Double, _ g: Double, _ b: Double) -> (Double, Double, Double) {
        let mx = max(r, g, b), mn = min(r, g, b)
        let l = (mx + mn) / 2
        let d = mx - mn
        if d == 0 { return (0, 0, l) }
        let s = l > 0.5 ? d / (2 - mx - mn) : d / (mx + mn)
        var h: Double
        if mx == r { h = (g - b) / d + (g < b ? 6 : 0) } else if mx == g { h = (b - r) / d + 2 } else { h = (r - g) / d + 4 }
        h /= 6
        return (h, s, l)
    }

    public static func fromHSL(_ h: Double, _ s: Double, _ l: Double) -> (Double, Double, Double) {
        if s == 0 { return (l, l, l) }
        let q = l < 0.5 ? l * (1 + s) : l + s - l * s
        let p = 2 * l - q
        func channel(_ tIn: Double) -> Double {
            var t = tIn
            if t < 0 { t += 1 }
            if t > 1 { t -= 1 }
            if t < 1.0 / 6 { return p + (q - p) * 6 * t }
            if t < 0.5 { return q }
            if t < 2.0 / 3 { return p + (q - p) * (2.0 / 3 - t) * 6 }
            return p
        }
        return (channel(h + 1.0 / 3), channel(h), channel(h - 1.0 / 3))
    }
}
