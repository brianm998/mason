# 2189: the weakening scan is advisory

The scan reads a diff; it cannot know intent or logic. We harden the cheap gaps (renames, text,
per-hunk counting, exit scripts) and call it advisory everywhere. Under `holds = "review"` a
finding still sends the change back and under `owner` it still blocks the advance approval, but
review and tests are the control. Consequence: the diff hash changes once, so earlier approved
holds ask again. Protected files touched: `protect.rs`, `selfguard.rs` (owner approval).
