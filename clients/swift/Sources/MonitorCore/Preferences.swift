// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Per-device memory: which sidebar sections the user collapsed, the text
/// scale, mute. (UserDefaults on a device; a dictionary in tests.)
public protocol Preferences: AnyObject {
    func bool(_ key: String) -> Bool?
    func setBool(_ value: Bool, for key: String)
    func double(_ key: String) -> Double?
    func setDouble(_ value: Double, for key: String)
    func string(_ key: String) -> String?
    func setString(_ value: String, for key: String)
}

public final class MemoryPreferences: Preferences {
    private var values: [String: Any] = [:]
    public init() {}
    public func bool(_ key: String) -> Bool? { values[key] as? Bool }
    public func setBool(_ value: Bool, for key: String) { values[key] = value }
    public func double(_ key: String) -> Double? { values[key] as? Double }
    public func setDouble(_ value: Double, for key: String) { values[key] = value }
    public func string(_ key: String) -> String? { values[key] as? String }
    public func setString(_ value: String, for key: String) { values[key] = value }
}

public final class DefaultsPreferences: Preferences {
    private let defaults: UserDefaults
    public init(_ defaults: UserDefaults = .standard) { self.defaults = defaults }
    public func bool(_ key: String) -> Bool? { defaults.object(forKey: key) as? Bool }
    public func setBool(_ value: Bool, for key: String) { defaults.set(value, forKey: key) }
    public func double(_ key: String) -> Double? { defaults.object(forKey: key) as? Double }
    public func setDouble(_ value: Double, for key: String) { defaults.set(value, forKey: key) }
    public func string(_ key: String) -> String? { defaults.string(forKey: key) }
    public func setString(_ value: String, for key: String) { defaults.set(value, forKey: key) }
}

/// The preferences one window sees (task 3058). The primary window reads and writes the shared
/// store as before. A secondary window keeps what is its own (sidebar width and visibility, card
/// widths) in memory, starting from the shared values, so two windows never overwrite each
/// other's choices; text scale, mute, voice and the rest stay shared.
public final class WindowPreferences: Preferences {
    private let shared: Preferences
    private let own: MemoryPreferences?
    private let perWindow: (String) -> Bool

    public init(shared: Preferences, primary: Bool, perWindow: @escaping (String) -> Bool = MonitorModel.Keys.isPerWindow) {
        self.shared = shared
        self.own = primary ? nil : MemoryPreferences()
        self.perWindow = perWindow
    }

    private func store(_ key: String) -> Preferences? { perWindow(key) ? own : nil }
    public func bool(_ key: String) -> Bool? { store(key)?.bool(key) ?? shared.bool(key) }
    public func setBool(_ value: Bool, for key: String) { (store(key) ?? shared).setBool(value, for: key) }
    public func double(_ key: String) -> Double? { store(key)?.double(key) ?? shared.double(key) }
    public func setDouble(_ value: Double, for key: String) { (store(key) ?? shared).setDouble(value, for: key) }
    public func string(_ key: String) -> String? { store(key)?.string(key) ?? shared.string(key) }
    public func setString(_ value: String, for key: String) { (store(key) ?? shared).setString(value, for: key) }
}
