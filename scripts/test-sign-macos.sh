#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "test-sign-macos: skipped off macOS"
    exit 0
fi

root=$(cd "$(dirname "$0")/.." && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"

cat > openssl.cnf <<'CNF'
[req]
distinguished_name=dn
x509_extensions=ext
prompt=no
[dn]
CN=headwork-test
[ext]
basicConstraints=critical,CA:false
keyUsage=critical,digitalSignature
extendedKeyUsage=critical,codeSigning
CNF
openssl req -x509 -newkey rsa:2048 -nodes -keyout key.pem -out cert.pem -days 2 -config openssl.cnf 2>/dev/null
openssl pkcs12 -export -inkey key.pem -in cert.pem -out id.p12 -passout pass:pw -legacy 2>/dev/null \
    || openssl pkcs12 -export -inkey key.pem -in cert.pem -out id.p12 -passout pass:pw
openssl req -x509 -newkey rsa:2048 -nodes -keyout k2.pem -out c2.pem -days 2 -subj "/CN=no-code-signing" 2>/dev/null
openssl pkcs12 -export -inkey k2.pem -in c2.pem -out bad.p12 -passout pass:pw -legacy 2>/dev/null \
    || openssl pkcs12 -export -inkey k2.pem -in c2.pem -out bad.p12 -passout pass:pw

fresh() {
    cp /bin/ls "$1"
    codesign --remove-signature "$1" 2>/dev/null || true
}

requirement() {
    codesign -d -r- "$1" 2>&1 | grep '^designated'
}

keychains_before=$(security list-keychains -d user)

fresh a
fresh b
MACOS_SIGNING_P12=$(base64 < id.p12) MACOS_SIGNING_P12_PASSWORD=pw bash "$root/scripts/sign-macos.sh" a > /dev/null
MACOS_SIGNING_P12=$(base64 < id.p12) MACOS_SIGNING_P12_PASSWORD=pw bash "$root/scripts/sign-macos.sh" b > /dev/null
[[ "$(requirement a)" == *'identifier headwork and certificate leaf'* ]] || { echo "no stable requirement" >&2; exit 1; }
[[ "$(requirement a)" == "$(requirement b)" ]] || { echo "requirement differs between builds" >&2; exit 1; }
[[ "$(security list-keychains -d user)" == "$keychains_before" ]] || { echo "keychain list not restored" >&2; exit 1; }

fresh c
env -u MACOS_SIGNING_P12 bash "$root/scripts/sign-macos.sh" c > out.txt
grep -q '::warning::' out.txt || { echo "no warning for the ad hoc branch" >&2; exit 1; }
[[ "$(codesign -dv c 2>&1)" == *$'Identifier=headwork\n'* ]] || { echo "ad hoc identifier not headwork" >&2; exit 1; }

fresh d
if MACOS_SIGNING_P12=$(base64 < bad.p12) MACOS_SIGNING_P12_PASSWORD=pw bash "$root/scripts/sign-macos.sh" d > /dev/null 2>&1; then
    echo "a p12 without a signing identity must fail" >&2
    exit 1
fi
echo "test-sign-macos: ok"
