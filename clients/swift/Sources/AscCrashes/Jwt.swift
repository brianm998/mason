// SPDX-License-Identifier: GPL-3.0-or-later
//
// The App Store Connect API token: an ES256 JWT, valid for at most 20 minutes.

import CryptoKit
import Foundation

public enum AscError: Error, CustomStringConvertible {
    case badKey
    case missingCredential(String)
    case http(status: Int, detail: String)
    case badResponse(String)

    public var description: String {
        switch self {
        case .badKey: return "the App Store Connect key is not a valid P-256 PEM private key"
        case .missingCredential(let name): return "missing credential \(name)"
        case .http(let status, let detail): return "App Store Connect answered \(status): \(detail)"
        case .badResponse(let why): return "unexpected response: \(why)"
        }
    }
}

public func base64URL(_ data: Data) -> String {
    data.base64EncodedString()
        .replacingOccurrences(of: "+", with: "-")
        .replacingOccurrences(of: "/", with: "_")
        .replacingOccurrences(of: "=", with: "")
}

public func base64URLDecode(_ s: String) -> Data? {
    var t = s.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
    while t.count % 4 != 0 { t += "=" }
    return Data(base64Encoded: t)
}

/// Makes the bearer token. `lifetime` is capped at 20 minutes, which is what Apple accepts.
public func makeToken(keyID: String, issuerID: String, keyPEM: String, now: Date = Date(),
                      lifetime: TimeInterval = 15 * 60) throws -> String {
    guard let key = try? P256.Signing.PrivateKey(pemRepresentation: keyPEM) else { throw AscError.badKey }
    let header: [String: Any] = ["alg": "ES256", "kid": keyID, "typ": "JWT"]
    let iat = Int(now.timeIntervalSince1970)
    let claims: [String: Any] = [
        "iss": issuerID, "iat": iat, "exp": iat + Int(min(lifetime, 20 * 60)), "aud": "appstoreconnect-v1",
    ]
    let h = try JSONSerialization.data(withJSONObject: header, options: [.sortedKeys])
    let c = try JSONSerialization.data(withJSONObject: claims, options: [.sortedKeys])
    let signing = base64URL(h) + "." + base64URL(c)
    let sig = try key.signature(for: Data(signing.utf8))
    return signing + "." + base64URL(sig.rawRepresentation)
}
