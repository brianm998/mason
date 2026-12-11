#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# check-p12.sh accepts a good Developer ID .p12 and names each way one is broken.
set -u
cd "$(dirname "$0")/../.."
command -v openssl >/dev/null || { echo "skip: no openssl"; exit 0; }
S=$PWD/scripts/package/check-p12.sh
d=$(mktemp -d); trap 'rm -rf "$d"' EXIT
cd "$d"
T=TEAM123456
mk() { openssl req -x509 -newkey rsa:2048 -nodes -keyout "$1.key" -out "$1.crt" -days 2 -subj "/CN=$2: Test ($T)/OU=$T" >/dev/null 2>&1; }
mk app "Developer ID Application"; mk inst "Developer ID Installer"
LEG="-certpbe PBE-SHA1-3DES -keypbe PBE-SHA1-3DES -macalg sha1"
AES="-certpbe AES-256-CBC -keypbe AES-256-CBC"
exp() { out=$1; shift; openssl pkcs12 -export -inkey app.key -in app.crt -certfile inst.crt -passout pass:pw "$@" -out "$out" 2>/dev/null; }
exp legacy.p12 $LEG || { echo "skip: openssl cannot make legacy p12"; exit 0; }
exp aes.p12 $AES || { echo "skip: openssl cannot make AES p12"; exit 0; }
openssl pkcs12 -export -inkey app.key -in app.crt -passout pass:pw $LEG -out noinst.p12 2>/dev/null
b() { base64 < "$1" | tr -d '\n'; }
fails=0
run() { # name b64 password team expect-status expect-text
  out=$(APPLE_CERTIFICATE_P12_BASE64="$2" APPLE_CERTIFICATE_PASSWORD="$3" APPLE_TEAM_ID="$4" bash "$S" 2>&1); st=$?
  [ "$st" = "$5" ] || { echo "FAIL $1: status $st: $out"; fails=1; return; }
  case "$out" in *"$6"*) ;; *) echo "FAIL $1: missing '$6': $out"; fails=1 ;; esac
}
run good "$(b legacy.p12)" pw $T 0 "ok"
# LibreSSL ignores -certpbe AES and prints no algorithms: only test AES where openssl shows it.
if openssl pkcs12 -info -noout -in aes.p12 -passin pass:pw 2>&1 | grep -Eiq 'PBES2|AES'; then
  run aes "$(b aes.p12)" pw $T 1 "PBES2/AES"
fi
run notb64 '!!!not base64!!!' pw $T 1 "not"
cat app.crt app.key > pem.txt
run pem "$(b pem.txt)" pw $T 1 "PEM"
run twice "$(base64 < legacy.p12 | tr -d '\n' | base64 | tr -d '\n')" pw $T 1 "encoded twice"
run badpw "$(b legacy.p12)" wrong $T 1 "wrong APPLE_CERTIFICATE_PASSWORD"
run noinst "$(b noinst.p12)" pw $T 1 "Developer ID Installer"
run wrongteam "$(b legacy.p12)" pw OTHER00000 1 "Developer ID Application"
exit $fails
