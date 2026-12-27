#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh
win=x86_64-pc-windows-gnullvm
app=cross-device-mouse-and-keyboard
cargo build --locked --release --offline
cargo build --locked --release --offline --target "$win"
mkdir -p dist
# Atomic replacement lets the already-running Linux process retain its
# executable and live desktop session while subsequent starts use this build.
stage=$(mktemp -d dist/.build-XXXXXXXX)
python3 scripts/dependencies.py --notices > "$stage/THIRD_PARTY_NOTICES.txt"
mv -f "$stage/THIRD_PARTY_NOTICES.txt" dist/
install -m 755 "target/release/$app" "$stage/$app"
install -m 755 "target/$win/release/$app.exe" "$stage/$app.exe"
mv -f "$stage/$app" "dist/$app"
mv -f "$stage/$app.exe" "dist/$app.exe"
rmdir "$stage"
version=$(./dist/"$app" --version | cut -d' ' -f2)
windows="$app-windows-x64-$version.zip"
linux="$app-linux-x64-$version.tar.gz"
python3 - "$app" "$windows" <<'PY'
import sys
from zipfile import ZipFile, ZIP_DEFLATED

app, filename = sys.argv[1:]
with ZipFile(f"dist/{filename}", "w", compression=ZIP_DEFLATED) as archive:
    archive.write(f"dist/{app}.exe", f"{app}.exe")
    archive.write("docs/quick-start.md", "START-HERE.txt")
    archive.write("dist/THIRD_PARTY_NOTICES.txt", "THIRD_PARTY_NOTICES.txt")
    for name in ("settings.example.toml", "LICENSE", "SECURITY.md"):
        archive.write(name)
PY
tar -czf "dist/$linux" settings.example.toml LICENSE SECURITY.md \
    -C docs quick-start.md -C ../dist "$app" THIRD_PARTY_NOTICES.txt
(
    cd dist
    sha256sum "$app" "$app.exe" "$windows" "$linux" > SHA256SUMS
    sha256sum -c SHA256SUMS
)
