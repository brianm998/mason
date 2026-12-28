// SPDX-License-Identifier: GPL-3.0-or-later

import SwiftUI

// Task #3777: small sections that open in place. The click runs with motion, what opens fades in
// (`.transition(.opacity)`) and its section clips it while the space opens.

extension Motion {
    /// Opens or closes a section the user clicked.
    public func toggle(_ flag: Binding<Bool>) { run(normal) { flag.wrappedValue.toggle() } }
}

/// One chevron that turns, pointing down when open.
struct DisclosureChevron: View {
    let open: Bool

    var body: some View {
        // Sized for both directions, so the section's clip never cuts the turned chevron.
        ZStack {
            Image(systemName: "chevron.down").hidden()
            Image(systemName: "chevron.right").rotationEffect(.degrees(open ? 90 : 0))
        }
        // VoiceOver hears the same symbol as when the two were swapped.
        .accessibilityRepresentation { Image(systemName: open ? "chevron.down" : "chevron.right") }
    }
}
