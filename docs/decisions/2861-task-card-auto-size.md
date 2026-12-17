# 2861: Auto is the default task-card size

Decision: card lists on Home and the stage pages default to an Auto size, picked by
`TaskCardGrid.autoSize(count:width:height:)` (largest size whose columns x rows hold the
cards; XS and a scroll when none does). `-` / `+` switch a list to a fixed size starting from
the size Auto shows; `A` returns to Auto. A kept fixed size stays. Landed and the landing
project cards keep their own sizing. Rejected: timers for the anti-flicker rule (inputs are
compared instead: two passes, or a new count).
