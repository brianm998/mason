# 2132: Home shows a mini task graph

Status: accepted. Home's strip was unreadable, so Home now embeds the real graph at `.xs` (64x28),
always horizontal, in a two-way scroll view 180 pt high (times text scale). At xs the canvas is
8 margin + 56 heading row + 28 + 20 + 28 + 8 = 148 pt, so 180 pt shows two lanes of cards, the zone
headings and the horizontal scroll bar. Cards open their task; no controls are added; the mini graph
never writes the page's size, orientation or scroll history. Compose desktop and Android keep the strip
until their tasks land. `clients/features.toml` (protected, client parity) changed only in the
description and a platform_reason. Pages.swift's protect.rs entry was not checked in detail.
