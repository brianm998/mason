# 1559: guide a health session on a hung step

Decision: `stuck:host` findings get the same action guidance as `stuck:long`, and refusals
are recorded as refused, because two sessions chose `retry` on a hung testing task and the
second read the first (refused) attempt as having acted. No gate or limit changes.
