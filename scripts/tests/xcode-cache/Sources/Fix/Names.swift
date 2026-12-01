// SPDX-License-Identifier: GPL-3.0-or-later
import Foundation

public struct Names {
    public init() {}
    public func fresh() -> String { UUID().uuidString }
}
