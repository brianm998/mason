#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Validates the shape of a minisign secret key without printing it.
# Usage: MINISIGN_SECRET_KEY=... check-minisign-key.sh [--sign]
#   --sign also signs a throwaway file with the key and MINISIGN_PASSWORD (needs minisign).
# Errors name the failed check with lengths and tags only, never key bytes.
set -u
key="${MINISIGN_SECRET_KEY:-}"
fail() { echo "::error::MINISIGN_SECRET_KEY: $1"; exit 1; }

# Strip trailing CRs and newlines, then split into lines.
key=$(printf '%s' "$key" | tr -d '\r')
while [ "${key%$'\n'}" != "$key" ]; do key=${key%$'\n'}; done
[ -n "$key" ] || fail "empty"
lines=$(printf '%s\n' "$key" | wc -l | tr -d ' ')
[ "$lines" = 2 ] || fail "has $lines lines, expected 2"
line1=$(printf '%s\n' "$key" | sed -n 1p)
line2=$(printf '%s\n' "$key" | sed -n 2p)
case "$line1" in
  "untrusted comment:"*) ;;
  *) fail "line 1 does not start with 'untrusted comment:'" ;;
esac
hex=$(printf '%s' "$line2" | { base64 -d 2>/dev/null || base64 -D 2>/dev/null; } | od -An -v -tx1 | tr -d ' \n')
n=$(( ${#hex} / 2 ))
slh="this is a minisign 2 SLH-DSA key; make an Ed25519 key with \`minisign -G -E\` and set the secret again"
case "$line1" in *minisign2*) fail "$slh" ;; esac
[ "${hex:0:4}" = 534c ] && fail "$slh"
[ "$n" = 158 ] || fail "line 2 decodes to $n bytes, expected 158"
alg=${hex:0:4}
[ "$alg" = 4564 ] || fail "algorithm tag is 0x$alg, expected 0x4564 (Ed)"
kdf=${hex:4:4}
case "$kdf" in
  5363|0000) ;;
  *) fail "kdf tag is 0x$kdf, expected 0x5363 (Sc) or 0x0000" ;;
esac

if [ "${1:-}" = --sign ]; then
  command -v minisign >/dev/null || fail "minisign is not installed, cannot test signing"
  d=$(mktemp -d); trap 'rm -rf "$d"' EXIT
  umask 077
  printf '%s\n' "$key" > "$d/k"
  echo probe > "$d/f"
  printf '%s\n' "${MINISIGN_PASSWORD:-}" | minisign -S -s "$d/k" -m "$d/f" -x "$d/f.sig" >/dev/null 2>"$d/err" \
    || fail "test signing failed (wrong MINISIGN_PASSWORD or unusable key): $(head -c 200 "$d/err")"
fi
echo "MINISIGN_SECRET_KEY: shape ok"
