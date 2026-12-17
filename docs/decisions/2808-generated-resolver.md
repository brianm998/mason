# 2808: regenerate generated files at landing instead of merging them

Decision: files written from the tree by a script (the config census) are resolved by running
the script on the merged tree, not by a row-wise merge. Its `read at` column depends on the whole
tree, so a merge of the two sides can be wrong. Alternative rejected: `sorted_rows` (the census is
not sorted by its first column). The audit skips these files because the rewrite is intended.
