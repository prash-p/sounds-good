#!/usr/bin/env bash
# Signs "Sounds Good.app" with a Developer ID certificate and has Apple
# notarize it, so that a downloaded copy opens without a warning.
#
# Usage: scripts/sign-macos.sh "path/to/Sounds Good.app"
#
# Environment (see docs/signing.md for how to get these):
#   MACOS_SIGNING_IDENTITY        "Developer ID Application: Name (TEAMID)"   (required)
#   MACOS_CERTIFICATE_P12_BASE64  the certificate with its private key, base64; imported
#   MACOS_CERTIFICATE_PASSWORD    into a throw-away keychain. Leave out to use your own.
#   MACOS_NOTARY_KEY_BASE64       App Store Connect API key (.p8), base64;
#   MACOS_NOTARY_KEY_ID           its key ID and issuer ID. Leave out to sign
#   MACOS_NOTARY_ISSUER_ID        without notarizing.
set -euo pipefail
cd "$(dirname "$0")/.."

APP=${1:?usage: scripts/sign-macos.sh "path/to/Sounds Good.app"}
[ -d "$APP" ] || { echo "not found: $APP"; exit 2; }
: "${MACOS_SIGNING_IDENTITY:?set MACOS_SIGNING_IDENTITY, see docs/signing.md}"

WORK=$(mktemp -d)
KEYCHAIN=
cleanup() {
    [ -n "$KEYCHAIN" ] && security delete-keychain "$KEYCHAIN" 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

if [ -n "${MACOS_CERTIFICATE_P12_BASE64:-}" ]; then
    KEYCHAIN="$WORK/signing.keychain-db"
    KEYCHAIN_PASSWORD=$(uuidgen)
    security create-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
    security set-keychain-settings -lut 3600 "$KEYCHAIN"
    security unlock-keychain -p "$KEYCHAIN_PASSWORD" "$KEYCHAIN"
    printf '%s' "$MACOS_CERTIFICATE_P12_BASE64" | base64 --decode > "$WORK/certificate.p12"
    security import "$WORK/certificate.p12" -k "$KEYCHAIN" -f pkcs12 \
        -P "${MACOS_CERTIFICATE_PASSWORD:-}" -T /usr/bin/codesign
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KEYCHAIN_PASSWORD" "$KEYCHAIN" > /dev/null
    # codesign looks for the identity in the keychain search list.
    # shellcheck disable=SC2046
    security list-keychains -d user -s "$KEYCHAIN" $(security list-keychains -d user | tr -d '"')
fi

# The hardened runtime and a secure timestamp are what notarization asks for.
codesign --force --options runtime --timestamp \
    --entitlements packaging/macos/entitlements.plist \
    --sign "$MACOS_SIGNING_IDENTITY" "$APP"
codesign --verify --strict --verbose=2 "$APP"
echo "signed $APP"

if [ -z "${MACOS_NOTARY_KEY_BASE64:-}" ]; then
    echo "not notarized: MACOS_NOTARY_KEY_BASE64 is not set"
    exit 0
fi
: "${MACOS_NOTARY_KEY_ID:?set MACOS_NOTARY_KEY_ID}"
: "${MACOS_NOTARY_ISSUER_ID:?set MACOS_NOTARY_ISSUER_ID}"
printf '%s' "$MACOS_NOTARY_KEY_BASE64" | base64 --decode > "$WORK/notary.p8"
ditto -c -k --keepParent "$APP" "$WORK/upload.zip"
xcrun notarytool submit "$WORK/upload.zip" \
    --key "$WORK/notary.p8" --key-id "$MACOS_NOTARY_KEY_ID" --issuer "$MACOS_NOTARY_ISSUER_ID" \
    --wait --timeout 30m --output-format json > "$WORK/result.json" || true
STATUS=$(plutil -extract status raw -o - "$WORK/result.json" 2>/dev/null || echo unknown)
if [ "$STATUS" != "Accepted" ]; then
    echo "notarization: $STATUS"
    cat "$WORK/result.json"; echo
    ID=$(plutil -extract id raw -o - "$WORK/result.json" 2>/dev/null || true)
    [ -n "$ID" ] && xcrun notarytool log "$ID" \
        --key "$WORK/notary.p8" --key-id "$MACOS_NOTARY_KEY_ID" --issuer "$MACOS_NOTARY_ISSUER_ID" || true
    exit 1
fi
# Attach the ticket, so the app opens without a warning even offline.
xcrun stapler staple "$APP"
spctl --assess --type execute --verbose=2 "$APP"
echo "notarized $APP"
