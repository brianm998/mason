# 1524: a node that never answers its first poll is given up on

A node run that gets no 200 within `lost_after_polls` polls (plus a 30 s slack) of starting fails as Environmental and falls back, rather than waiting for the run limit. Node runs are included in silence checks so health sees them. Neither is a gate or verdict change beyond failing a run earlier that would otherwise hang.
