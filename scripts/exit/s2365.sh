#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2365 exit test: the Compose top bar labels its add-project buttons "Add Existing Project" and
# "New Project" (the Swift words), not "+" and "Start a new project".
set -euo pipefail
cd "$(dirname "$0")/../.."
t=clients/compose/app/src/main/kotlin/mason/monitor/ui/TopBar.kt
n=clients/compose/core/src/main/kotlin/mason/monitor/NewProject.kt
grep -q '^Summary: ' docs/stages/s2365.md
grep -q '"add-project"' $t
if grep -q 'NavButton("+", "add-project"' $t; then echo "FAIL: add-project still says +" >&2; exit 1; fi
if grep -q 'NavButton(NewProjectWords.pickerEntry, "new-project"' $t; then echo "FAIL: new-project still uses pickerEntry" >&2; exit 1; fi
grep -q 'NavButton(NewProjectWords.addExistingButton, "add-project"' $t
grep -q 'NavButton(NewProjectWords.newProjectButton, "new-project"' $t
grep -q 'addExistingButton = "Add Existing Project"' $n
grep -q 'newProjectButton = "New Project"' $n
