#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s669: the lint suite (as .mason/mason.toml defines it, with its cargo checks skipped) refuses a script
# without SPDX, a PCRE `grep -E` and two cargo test names; the changed-script selector prints scripts
# that the daemon's selection file names, and none for a selection that holds none (decision 1658
# replaced the word rules the selector used here with the daemon's measured coverage map).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
git init -q .
git config user.email t@example.com; git config user.name t
mkdir -p scripts/exit .mason docs .github/workflows templates/github
# The exit-script guard reads the workspace's package names.
mkdir -p crates/x; printf '# SPDX-License-Identifier: GPL-3.0-or-later\n[package]\nname = "x"\n' > crates/x/Cargo.toml
# The lint parses workflow files; one of each kind so its globs match.
printf '# SPDX-License-Identifier: GPL-3.0-or-later\non: push\n' > .github/workflows/a.yml
printf '# SPDX-License-Identifier: MIT\non: push\n' > templates/github/a.yml
# The census refuses a name with no reason (#4421): these two scripts state the reasons for the names
# they read, and the baseline lists the older names that have none.
cp "$root"/scripts/run-exit-scripts.sh "$root"/scripts/cargo-only.sh scripts/
cp "$root"/scripts/check-spdx.sh "$root"/scripts/check-workflows.sh "$root"/scripts/check-exit-guards.sh "$root"/scripts/check-exit-portability.sh \
   "$root"/scripts/check-stage-notes.sh "$root"/scripts/select-exit-scripts.sh "$root"/scripts/run-changed-exit-scripts.sh scripts/
cp "$root"/.mason/mason.toml .mason/
# The lint's census step needs the census script and a census of the tree it checks.
mkdir -p docs/config && cp "$root"/docs/config/config-census.py "$root"/docs/config/census-baseline.txt docs/config/
python3 -I docs/config/config-census.py >/dev/null
# The lint command, as defined (a multi-line TOML string). Its cargo checks (fmt, clippy,
# conformance) need a workspace, so the skip variables the landing daemon sets turn them off.
cat > "$tmp.py" <<'PY'
import re, sys
text = open(sys.argv[1]).read()
try:
    import tomllib  # Python 3.11+; an older interpreter reads the section text instead.
    print(tomllib.loads(text)["suite"]["lint"]["command"])
except ImportError:
    sec = text.split("[suite.lint]", 1)[1]
    m = re.search(r"^command = ('''(.*?)'''|\"(.*)\")$", sec, re.S | re.M)
    print(m.group(2) or m.group(3))
PY
cmd=$(python3 -I "$tmp.py" .mason/mason.toml)
rm -f "$tmp.py"
export MASON_LINT_SKIP_FMT=1 MASON_LINT_SKIP_CLIPPY=1 MASON_LINT_SKIP_CONFORMANCE=1
case "$cmd" in *check-spdx.sh*check-exit-portability.sh*) ;; *) echo "FAIL lint does not run spdx+portability: $cmd"; exit 1 ;; esac
printf '#!/usr/bin/env bash\n# SPDX-License-Identifier: GPL-3.0-or-later\necho ok\n' > scripts/exit/s1.sh
printf '#!/usr/bin/env bash\n# SPDX-License-Identifier: GPL-3.0-or-later\nbash scripts/check-spdx.sh >/dev/null\n' > scripts/exit/s2.sh
echo docs > docs/a.md
git add -A; git commit -qm base
base=$(git rev-parse HEAD)
bash -c "$cmd" || { echo "FAIL clean tree refused"; exit 1; }

expect_refused() { # LABEL FILE CONTENT
  printf '%b' "$3" > "$2"
  if out=$(bash -c "$cmd" 2>&1); then echo "FAIL $1 was not refused"; exit 1; fi
  case "$out" in *"$2"*) ;; *) echo "FAIL $1: refusal does not name $2: $out"; exit 1 ;; esac
  rm -f "$2"
  echo "ok: $1 refused"
}
expect_refused "missing SPDX" scripts/exit/s3.sh '#!/usr/bin/env bash\necho hi\n'
# The fixtures are built from pieces so this script does not trip the lint it tests.
pcre='(?'; empty="''"
expect_refused "PCRE grep -E" scripts/exit/s4.sh "#!/usr/bin/env bash\n# SPDX-License-Identifier: GPL-3.0-or-later\necho a | grep -E '${pcre}:a)'\n"
expect_refused "two cargo test names" scripts/exit/s5.sh '#!/usr/bin/env bash\n# SPDX-License-Identifier: GPL-3.0-or-later\ncargo test -p x --test it a:: b::\n' # guard-ok: fixture package
expect_refused "sed -i empty suffix" scripts/exit/s6.sh "#!/usr/bin/env bash\n# SPDX-License-Identifier: GPL-3.0-or-later\nsed -i $empty x f\n"
bash -c "$cmd" || { echo "FAIL tree not clean again"; exit 1; }

# Selector: it prints what the daemon's selection file names (here s2) and nothing for a selection
# that holds no script, such as a docs-only change's.
printf '# exit-scripts: 1 of 2 scripts selected\nscripts/exit/s2.sh\n' > "$tmp/sel"
sel=$(MASON_EXIT_SELECTION_FILE="$tmp/sel" bash scripts/select-exit-scripts.sh 2>/dev/null)
[ "$sel" = "scripts/exit/s2.sh" ] || { echo "FAIL selector picked: $sel"; exit 1; }
printf '# exit-scripts: 0 of 2 scripts selected\n' > "$tmp/sel"
sel=$(MASON_EXIT_SELECTION_FILE="$tmp/sel" bash scripts/select-exit-scripts.sh 2>/dev/null)
[ -z "$sel" ] || { echo "FAIL empty selection picked: $sel"; exit 1; }
echo "s669 OK"
