# 1516: narrow by star's coverage map, file by file

Decision: `narrow_map` is a per-suite opt-in key; the map decides only for a changed file it can vouch
for, and every other file keeps the name-based stem rule. A file is vouched for when it is in the map,
the map's commit has the same content of it as the change's base (`git diff --name-only <commit> <base>`),
the map was made from a clean checkout, and every old-side line the change touches is in a range.

Why per file, not all-or-nothing: one unmapped file (docs, a new file) would otherwise discard the map for
the whole change. Why the old side: the map's line numbers are those of its commit (star's rule 1); a pure
insertion looks up the line it follows. Classes in the map's `incomplete` list and units the map does not
list are always picked when any file was mapped (star's rule 2). A mapped class that matches no unit sends
its file to the stem rule. The landing batch still runs the suite whole; narrowed runs are not evidence.
