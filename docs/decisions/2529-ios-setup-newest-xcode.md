<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2529: ios-setup selects the newest release Xcode 26 or later

Status: accepted

The glob `Xcode_26*` never reaches Xcode 27. The action now takes the highest numeric
`Xcode_<version>.app` with major >= 26, so CI and TestFlight follow the runner image. Never older
than 26 (decision 2300). The SDK below 27 only warns for now; failing is a later decision.
