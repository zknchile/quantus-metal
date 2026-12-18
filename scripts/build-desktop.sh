#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked --manifest-path desktop/Cargo.toml --target-dir target/desktop
app="target/desktop/Quantus Metal.app/Contents"
mkdir -p "$app/MacOS" "$app/Resources"
install -m 644 desktop/assets/QuantusMetal.icns "$app/Resources/QuantusMetal.icns"
install -m 644 desktop/Info.plist "$app/Info.plist"
# Replace the executable atomically so an open instance keeps its own image.
staged=$(mktemp "$app/MacOS/quantus.XXXXXXXX")
install -m 755 target/desktop/release/randomx-metal-desktop "$staged"
mv -f "$staged" "$app/MacOS/quantus-metal-desktop"
