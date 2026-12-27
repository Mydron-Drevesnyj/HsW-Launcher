#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=15.0
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=hbuild"
export CARGO_TARGET_DIR="$PWD/build/target"
target=aarch64-apple-darwin
app="$PWD/build/HsW Launcher 1.8.3 Public Edition.app"
if [[ -e "$app" || -L "$app" ]]; then
    echo "Move the existing app to a safe location first. It may contain game data." >&2
    exit 1
fi
cargo build --lib --manifest-path core/Cargo.toml --release --locked --target "$target"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
plutil -lint macos/Info.plist
cp macos/Info.plist "$app/Contents/"
cp macos/Resources/{en.json,Wolf.icns,bibiks-valley-day.png,bibiks-valley-night.png} "$app/Contents/Resources/"
swiftc -swift-version 6 -O -file-prefix-map "$HOME=hbuild" -target arm64-apple-macosx15.0 -module-cache-path "$PWD/build/swift-cache" \
    -import-objc-header core/include/hsw.h macos/*.swift \
    "$CARGO_TARGET_DIR/$target/release/libhsw_core.a" -lcurl -lz -o "$app/Contents/MacOS/HsW Launcher"
# Remove linker debug map entries containing absolute object paths before signing.
strip -S "$app/Contents/MacOS/HsW Launcher"
codesign --force --sign - "$app"
codesign --verify --deep --strict --verbose=2 "$app"
[[ "$("$app/Contents/MacOS/HsW Launcher" --probe-core)" == 0x48735701 ]]
echo "$app"
