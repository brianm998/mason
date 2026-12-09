# 1951: Swift Landed page

Decision: a double click on the landed tile always opens the Landed page, even with one landed task; other tiles keep opening a lone task. Landed is history, so the page is what the owner wants.

- Column widths are kept under `landed:<project>`, apart from the Landing page's.
- Relative times reuse `DeviceList.lastSeenText`.

Trust: `clients/features.toml` gains a new `landed-page` entry (owner approval needed). Not verified: no build or test ran here.
