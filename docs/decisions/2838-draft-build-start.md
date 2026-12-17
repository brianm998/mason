# 2838: count from base_sha when a build's tag is missing

A draft's tag exists only after publishing, so a tag-only start counted all history. We start
from the tag when it resolves, else the record's `base_sha`, and report an error for a start
that resolves to nothing. Alternative rejected: making `commits_range` error, which would
change the release-notes path and an existing test.
