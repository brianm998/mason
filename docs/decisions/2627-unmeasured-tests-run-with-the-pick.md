# 2627: tests the map never measured run with the pick of their binary

Status: accepted (testing audit 2026-12-14, item A2).

A test added after the coverage map was made is in no list selection reads, so a task that changes
other code in the same binary never ran it. Selection now scans the checkout's sources for the
tests of each covered binary it already picks from and adds the ones the map does not hold. It only
adds tests, so no gate is weakened. They bypass the budget (they are cheap checks and a miss is a
red on develop). Sources the scanner cannot name exactly are left to the next map refresh.
