# 2801: scope semantic struct matches by crate

Decision: superseded. Develop resolves literal sites by module path (715d529bd8), which covers
a same-named struct in another crate. This task's crate-scope matching was dropped in the merge
rather than kept beside it.
