# 3007: test grants hold their units

Decision: `Grant::test()` holds 64 `gha` and `gha-macos` units with no giver, so a test push is
not refused by #3116. About 60 `remote::tests` failed with that refusal, not only the two named.
Production code and assertions are unchanged.
