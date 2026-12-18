# 2834: each desktop window has its own model and connection

A new window is a separate model with its own connection (one more daemon subscriber), not a mirror of the first. Per-window state (sidebar width and visibility, card sizes) is kept in memory for secondary windows and in the existing keys for the primary; text scale, mute and voice stay shared. Only the oldest open window speaks and installs updates; the next oldest takes over when it closes. Menus act on the focused window.
