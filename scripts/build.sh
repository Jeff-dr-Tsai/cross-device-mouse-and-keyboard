#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh
win=x86_64-pc-windows-gnullvm
app=cross-device-mouse-and-keyboard
cargo build --locked --release --offline
cargo build --locked --release --offline --target "$win"
mkdir -p dist
# Rename atomically so a running Linux process can keep its input session.
stage=$(mktemp -d dist/.build-XXXXXXXX)
install -m 755 "target/release/$app" "$stage/$app"
install -m 755 "target/$win/release/$app.exe" "$stage/$app.exe"
mv -f "$stage/$app" "dist/$app"
mv -f "$stage/$app.exe" "dist/$app.exe"
rmdir "$stage"
tag="v$(./dist/"$app" --version | cut -d' ' -f2)"
python3 scripts/package.py linux "dist/$app" "$tag"
python3 scripts/package.py windows "dist/$app.exe" "$tag"
(
    cd dist
    sha256sum "$app-linux-x64-$tag.tar.gz" "$app-windows-x64-$tag.zip" > SHA256SUMS
    sha256sum -c SHA256SUMS
)
