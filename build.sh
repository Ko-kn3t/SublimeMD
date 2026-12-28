#!/bin/sh
# Builds dist/SublimeMD.app
set -eu
cd "$(dirname "$0")"
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
export MACOSX_DEPLOYMENT_TARGET=12.0
# Keep this Mac's home folder path out of the binary.
export RUSTFLAGS="--remap-path-prefix=$HOME=~"
cargo build --release
app=dist/SublimeMD.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/sublimemd "$app/Contents/MacOS/SublimeMD"
cp assets/Info.plist "$app/Contents/"
cp assets/icon.icns assets/THIRD-PARTY-LICENSES.txt LICENSE "$app/Contents/Resources/"
codesign --force --sign - "$app"
echo "Built $app"
