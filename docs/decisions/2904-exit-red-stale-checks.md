# 2904: fix stale exit checks, not product code

Both reds were stale checks. The count in s2053 is updated; the vacuous `--lib timeline_view`
line in s2619 is deleted because `it timeline::` already covers the view.
