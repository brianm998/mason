<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2541: sidebar toggle on the desktop monitors

Status: accepted

The hidden flag is a preference beside the width, so hiding keeps the width. Hidden means the pane and its handle are not drawn at all. Actions that scroll or focus inside the sidebar call `showSidebar()` first; page navigation does not. iPad and iPhone are untouched (`n/a` in features.toml).
