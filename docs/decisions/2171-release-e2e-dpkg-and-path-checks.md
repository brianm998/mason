# 2171: Release e2e checks: dpkg status and PATH trailing backslash

Decision 2137 and stage s2362 said the release/upload red had no remaining cause. That was wrong: the pipefail and `--data-dir` fixes were right but not the whole story (decision 2137 is left as written).

- `dpkg -L` succeeds after `dpkg -r` while config files remain, so "package still installed" fired. The check now reads `dpkg-query -W -f='${Status}'` and fails only on `install ok installed`.
- The MSI adds `[INSTALLFOLDER]` to PATH; Windows Installer directories end in a backslash, so exact comparison with `$root` failed. Both checks now trim trailing backslashes, and a failure prints the PATH entries and msi log. Unverified until a dry run.
