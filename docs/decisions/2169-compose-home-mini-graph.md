# 2169: Compose desktop Home shows the mini task graph

Status: accepted. Copies decision 2132 (xs cards, 180 dp high times text scale, always horizontal, opens
on the first running card, never writes the page's size, orientation or scroll state). The whole-strip
click was dropped so it does not fight scrolling. `clients/features.toml` (protected, client parity)
changed only in the description and platform_reason, because Compose desktop no longer draws the strip.
