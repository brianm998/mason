# 2877: set github_only on ios-unit

The parser landed (#3062), so the deferred key is now set in the definition. Decision 2837 stands.
The Makefile guard is unchanged: it must refuse a Mac without CI.
