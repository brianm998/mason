# 3083: Compare CRLF diff lines without the `\r`

Decision: strip a trailing `\r` in `Haystack::has` rather than in `parse_diff`, so
feedback shows the line as the diff has it. No rule of the audit is loosened.
