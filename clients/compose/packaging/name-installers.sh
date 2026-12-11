#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Rename Compose's installers to the names in docs/RELEASING.md.
#   name-installers.sh VERSION [SRC_DIR] [OUT_DIR]
# SRC_DIR defaults to desktop/build/compose/binaries, OUT_DIR to dist.
set -euo pipefail
cd "$(dirname "$0")/.."
ver=${1:?usage: name-installers.sh VERSION [SRC_DIR] [OUT_DIR]}
src=${2:-desktop/build/compose/binaries}; out=${3:-dist}
mkdir -p "$out"; n=0

# jpackage's maintainer scripts run `xdg-desktop-menu` / `xdg-icon-resource` and fail the whole
# install ("No writable system menu directory found", exit 3) on a machine without the menu
# directories (minimal, headless, CI). Make those calls best-effort and repack the .deb.
patch_deb() {
  local deb=$1 d s
  d=$(mktemp -d)
  dpkg-deb -R "$deb" "$d"
  for s in postinst prerm postrm; do
    [ -f "$d/DEBIAN/$s" ] || continue
    # A continued line cannot be wrapped on one line: refuse rather than ship it.
    if grep -E '^[[:space:]]*xdg-.*\\$' "$d/DEBIAN/$s" >/dev/null; then
      echo "name-installers: $s has a continued xdg line" >&2; exit 1
    fi
    sed -E -i.bak '/^[[:space:]]*(xdg-desktop-menu|xdg-icon-resource|xdg-desktop-icon|xdg-mime)[[:space:]]/{
s/^([[:space:]]*)(.*)$/\1if ! \2; then echo "name-installers: menu registration skipped" >\&2; fi/
}' "$d/DEBIAN/$s"
    rm -f "$d/DEBIAN/$s.bak"
  done
  dpkg-deb --root-owner-group -b "$d" "$deb.new" >/dev/null
  mv "$deb.new" "$deb"; rm -rf "$d"
}
for f in $(find "$src" -name '*.deb' -o -name '*.msi'); do
  case $f in
    *.deb) arch=$(dpkg --print-architecture 2>/dev/null || echo amd64)
           to="mason-monitor_${ver}_${arch}.deb" ;;
    *.msi) to="MASON-Monitor-${ver}-windows.msi" ;;
  esac
  cp "$f" "$out/$to"
  case $f in *.deb) patch_deb "$out/$to" ;; esac
  echo "$out/$to"; n=$((n+1))
done
[ "$n" -gt 0 ] || { echo "no installers under $src" >&2; exit 1; }
