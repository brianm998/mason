#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Validates the Developer ID .p12 secret so macOS `security import` will accept it.
# Usage: APPLE_CERTIFICATE_P12_BASE64=... APPLE_CERTIFICATE_PASSWORD=... APPLE_TEAM_ID=... check-p12.sh
# Prints subjects, algorithms and sizes only, never key material.
set -u
fail() { echo "::error::APPLE_CERTIFICATE_P12_BASE64: $1"; exit 1; }
b64d() { base64 -d 2>/dev/null || base64 -D 2>/dev/null; }

val="${APPLE_CERTIFICATE_P12_BASE64:-}"
team="${APPLE_TEAM_ID:-}"
[ -n "$val" ] || fail "empty"
command -v openssl >/dev/null || fail "openssl is not installed, cannot check the .p12"
d=$(mktemp -d); trap 'rm -rf "$d"' EXIT
umask 077
p12="$d/c.p12"

printf '%s' "$val" | tr -d ' \r\n\t' | b64d > "$p12"
[ -s "$p12" ] || fail "is not base64 (decodes to nothing)"
size=$(wc -c < "$p12" | tr -d ' ')
first=$(od -An -N1 -tx1 "$p12" | tr -d ' \n')
if [ "$first" != 30 ]; then
  head -c 11 "$p12" | grep -q -- '-----BEGIN' \
    && fail "decodes to a PEM file, not a PKCS#12; export a .p12 from Keychain Access"
  if tr -d ' \r\n\t' < "$p12" | grep -Eq '^[A-Za-z0-9+/=]+$'; then
    fail "decodes to more base64 (encoded twice); run base64 once, on the .p12 file"
  fi
  fail "decodes to $size bytes starting 0x$first, not an ASN.1 SEQUENCE (0x30): not a PKCS#12"
fi

pass="${APPLE_CERTIFICATE_PASSWORD:-}"
export APPLE_CERTIFICATE_PASSWORD="$pass"
legacy=""
if ! openssl pkcs12 -info -noout -in "$p12" -passin env:APPLE_CERTIFICATE_PASSWORD >"$d/info" 2>&1; then
  if openssl pkcs12 -legacy -info -noout -in "$p12" -passin env:APPLE_CERTIFICATE_PASSWORD >"$d/info" 2>&1; then
    legacy="-legacy"
  else
    fail "wrong APPLE_CERTIFICATE_PASSWORD or not a PKCS#12"
  fi
fi
algs=$(grep -Eio 'PBES2|PBKDF2|AES-[0-9]+-CBC|pbeWithSHA1And[A-Za-z0-9-]+|hmac-SHA[0-9]+' "$d/info" | sort -u | tr '\n' ' ')
echo "APPLE_CERTIFICATE_P12_BASE64: $size bytes, algorithms: ${algs:-none reported}"
if grep -Eiq 'PBES2|AES' "$d/info"; then
  fail "uses PBES2/AES encryption, which macOS security import refuses: re-export from Keychain Access, or add -legacy / -certpbe PBE-SHA1-3DES -keypbe PBE-SHA1-3DES -macalg sha1 to openssl pkcs12 -export"
fi

openssl pkcs12 $legacy -nokeys -in "$p12" -passin env:APPLE_CERTIFICATE_PASSWORD 2>/dev/null \
  | openssl crl2pkcs7 -nocrl -certfile /dev/stdin 2>/dev/null \
  | openssl pkcs7 -print_certs -noout 2>/dev/null | grep '^subject' > "$d/subjects"
echo "certificates:"; sed 's/^/  /' "$d/subjects"
for kind in Application Installer; do
  grep -F "Developer ID $kind: " "$d/subjects" | grep -qF "($team)" \
    || fail "no 'Developer ID $kind:' certificate for APPLE_TEAM_ID ($team)"
done
echo "APPLE_CERTIFICATE_P12_BASE64: ok"
