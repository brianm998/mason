# 2124: the phone has its own platform features

The phone root set no features and inherited `.mac`. It now sets `.phone`; the iPad keeps `.iPad`.
Two flags were added with defaults (`releaseActions`, `ownerChat`) so existing literals compile.
Links need no new routing: the roots already follow `mason://` URLs via `Page.from`.
