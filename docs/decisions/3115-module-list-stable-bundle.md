<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3115: stable_bundle leaves the macOS-only list

Decision: `stable_bundle.rs` runs on every platform, so `MACOS_ONLY` in
`crates/daemon/tests/it/module_list.rs` lists only `bundle_relaunch`. The alternative,
putting the cfg header back, would drop its tests off macOS.
