# 2023: one ProviderLevel in the Swift client

Decision: `ProviderLevel` is declared once, in `ProviderLevel.swift`, with `ProviderTone`
(ok, caution, error, neutral) and the s2235 symbol/glyph table, which matches the Compose table.
Views map `ProviderTone` to theme colours. A second enum for the same daemon word is not allowed.
