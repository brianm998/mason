# 2734: a held-back list on BatchLine

Decision: add `repeated uint64 held_back = 26` to `BatchLine` rather than have clients parse the "sent back: ..." standing text. An older daemon leaves it empty, so clients keep the old behaviour there.
