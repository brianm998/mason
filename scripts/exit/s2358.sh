#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2358 exit test: the Swift top bar has two labelled buttons, Add Existing Project and New
# Project, and no "+" icon or chevron picker menu for adding a project.
set -euo pipefail
cd "$(dirname "$0")/../.."
top=clients/swift/Sources/MonitorUI/TopBar.swift
grep -q 'NewProjectWords.addExistingButton' "$top"
grep -q 'NewProjectWords.newProjectButton' "$top"
grep -q 'public static let addExistingButton = "Add Existing Project"' clients/swift/Sources/MonitorCore/NewProject.swift
grep -q 'public static let newProjectButton = "New Project"' clients/swift/Sources/MonitorCore/NewProject.swift
if grep -B4 'add-project"' "$top" | grep -q 'Image(systemName: "plus")'; then
  echo "add-project still uses the + icon" >&2
  exit 1
fi
if grep -rq 'NewProjectPickerMenu\|new-project-menu' clients/swift/Sources; then
  echo "NewProjectPickerMenu still exists" >&2
  exit 1
fi
