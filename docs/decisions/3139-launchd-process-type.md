# 3139: launchd jobs set ProcessType=Interactive

Without it launchd throttles children (low priority, background I/O tier), which slowed marmot
jobs on 2026-12-07. The generated plist and the node plist example set it; status warns on old plists.
