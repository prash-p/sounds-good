#!/usr/bin/env bash
# Builds "Sounds Good.app" from a release build.
#
# Usage: [BINARY=path/to/sounds-good] scripts/bundle-macos.sh [output-directory]
#
# The bundle is signed ad hoc (no Apple developer account involved), which is
# enough to run it on the Mac that built it. A downloaded copy has to be
# allowed once (see the README); scripts/sign-macos.sh signs it properly.
set -euo pipefail
cd "$(dirname "$0")/.."

OUT=${1:-target/release}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
# BINARY may name another build of the program (a universal one, say).
BINARY=${BINARY:-target/release/sounds-good}
[ -x "$BINARY" ] || cargo build --release

APP="$OUT/Sounds Good.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp "$BINARY" "$APP/Contents/MacOS/sounds-good"
sed "s/@VERSION@/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
codesign --force --sign - "$APP"
echo "built $APP"
