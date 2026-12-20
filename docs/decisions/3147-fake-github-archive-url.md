# 3147: The fake GitHub fills in `archive_download_url`

Decision: fix the shared fake, not the reader. The reader needs `archive_download_url` because
real GitHub always lists it; the fake's `artifacts-N.json` route returned entries without it.
The fake adds the url when an entry has none, so all callers agree and s2044 keeps its checks.
Not verified: only s2044 was run against it.
