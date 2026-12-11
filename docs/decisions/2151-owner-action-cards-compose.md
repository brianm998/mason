# 2151: Compose owner-action cards mirror the Swift ones; icons are drawn, not a library

Status: accepted.

The Compose page now draws the same cards as the Swift monitor (decision 2150), with decisions made in
core `OwnerAction`. Every copy button is one component with the Material copy icon. Alternative:
add material-icons-extended; rejected because it is several MB for two glyphs, so the two icons are
path data in `CopyIcons`. Inline-code text uses a flow row, giving up task links inside those lines.
