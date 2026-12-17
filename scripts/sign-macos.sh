#!/usr/bin/env bash
set -euo pipefail

binary="${1:?usage: sign-macos.sh <binary>}"
identifier="${HEADWORK_SIGN_IDENTIFIER:-headwork}"

if [[ -z "${MACOS_SIGNING_P12:-}" ]]; then
    echo "no MACOS_SIGNING_P12: signing ad hoc with identifier ${identifier}"
    codesign --force --sign - --identifier "$identifier" "$binary"
    codesign --verify --verbose=2 "$binary"
    echo "::warning::MACOS_SIGNING_P12 is not set: the macOS binary is ad hoc signed and privacy grants will not survive an update"
    exit 0
fi

work="$(mktemp -d)"
keychain="${work}/signing.keychain-db"
password="$(uuidgen)"
previous=()
restore_keychains() {
    if [[ ${#previous[@]} -gt 0 ]]; then
        security list-keychains -d user -s "${previous[@]}" > /dev/null 2>&1 || true
    fi
}
trap 'restore_keychains; security delete-keychain "$keychain" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

printf '%s' "$MACOS_SIGNING_P12" | base64 --decode > "${work}/identity.p12"
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "${work}/identity.p12" -k "$keychain" -P "${MACOS_SIGNING_P12_PASSWORD:-}" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
while IFS= read -r line; do
    previous+=("$(echo "$line" | tr -d '"' | sed 's/^ *//')")
done < <(security list-keychains -d user)
security list-keychains -d user -s "$keychain" "${previous[@]}"

hash="$(security find-identity -p codesigning "$keychain" | awk '/^ +[0-9]+\) [0-9A-F]{40}/ {print $2; exit}')"
if [[ -z "$hash" ]]; then
    echo "the p12 holds no signing identity" >&2
    exit 1
fi

codesign --force --sign "$hash" --identifier "$identifier" --timestamp=none "$binary"
codesign --verify --verbose=2 "$binary"
requirement="$(codesign -d -r- "$binary" 2>&1)"
echo "$requirement"
if ! grep -q "identifier ${identifier} and certificate leaf" <<< "$requirement"; then
    echo "the signed binary has no stable designated requirement" >&2
    exit 1
fi
