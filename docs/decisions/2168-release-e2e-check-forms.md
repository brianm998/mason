# 2168: Release e2e checks tolerate dpkg rc state and trailing backslashes

Status: accepted.

Removal is checked with `dpkg-query -W -f='${db:Status-Abbrev}'` (must not start `ii`), not `dpkg -L`.
PATH entries are compared with `TrimEnd('\')` on both sides, in install and uninstall checks.
Alternative: `dpkg -P` purge; rejected, the status check keeps the removal path under test.
Alternative: change the wxs PATH value; rejected until a printed PATH shows the entry missing.
