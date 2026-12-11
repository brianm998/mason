#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# check-minisign-key.sh accepts a real key and rejects malformed ones.
set -u
cd "$(dirname "$0")/../.."
S=scripts/package/check-minisign-key.sh
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
fails=0
bad() { # name, key
  if MINISIGN_SECRET_KEY="$2" bash $S >"$t/out" 2>&1; then echo "FAIL: $1 accepted"; fails=1;
  elif ! grep -q '^::error::MINISIGN_SECRET_KEY:' "$t/out"; then echo "FAIL: $1 no message"; fails=1; fi
}
# Synthetic keys: 158 bytes with chosen tag.
mk() { python3 -c "
import base64,sys
b=bytes.fromhex(sys.argv[1])+b'\x01'*(158-len(bytes.fromhex(sys.argv[1])))
print('untrusted comment: x');print(base64.b64encode(b).decode())" "$1"; }
good=$(mk 45645363)
MINISIGN_SECRET_KEY="$good" bash $S >/dev/null || { echo "FAIL: synthetic good rejected"; fails=1; }
MINISIGN_SECRET_KEY="$(mk 45640000)" bash $S >/dev/null || { echo "FAIL: zero kdf rejected"; fails=1; }
bad wrong-tag "$(mk 41415363)"
bad wrong-kdf "$(mk 45649999)"
bad one-line "$(printf '%s' "$good" | sed -n 2p)"
bad truncated "$(printf '%s\n%s' "$(printf '%s' "$good" | sed -n 1p)" "$(printf '%s' "$good" | sed -n 2p | cut -c1-100)")"
bad empty ""
bad no-comment "$(printf '%s' "$good" | sed -n 2p; printf '%s' "$good" | sed -n 2p)"
if command -v minisign >/dev/null; then
  (cd "$t" && printf 'pw\npw\n' | minisign -G -p k.pub -s k.key >/dev/null 2>&1)
  # Newer minisign (0.12+) writes a different algorithm tag that the Ubuntu package cannot use; skip then.
  tag=$(sed -n 2p "$t/k.key" | { base64 -d 2>/dev/null || base64 -D 2>/dev/null; } | od -An -tx1 -N2 | tr -d ' \n')
  if [ -f "$t/k.key" ] && [ "$tag" = 4564 ]; then
    MINISIGN_SECRET_KEY="$(cat "$t/k.key")" MINISIGN_PASSWORD=pw bash $S --sign >/dev/null || { echo "FAIL: real key rejected"; fails=1; }
    MINISIGN_SECRET_KEY="$(cat "$t/k.key")" MINISIGN_PASSWORD=wrong bash $S --sign >/dev/null 2>&1 && { echo "FAIL: wrong password accepted"; fails=1; }
    bad public-key "$(cat "$t/k.pub")"
  fi
fi
exit $fails
