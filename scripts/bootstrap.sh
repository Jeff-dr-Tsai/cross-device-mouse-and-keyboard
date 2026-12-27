#!/usr/bin/env bash
# openSUSE / Linux x86_64. No sudo, profile updates or system packages.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh
mkdir -p .tools/downloads
if [[ ! -x "$CARGO_HOME/bin/rustup" ]]; then
    (
        cd .tools/downloads
        url=https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init
        curl --proto '=https' -fsSL --retry 2 "$url.sha256" -o rustup-init.sha256
        curl --proto '=https' -fsSL --retry 2 "$url" -o rustup-init
        sha256sum -c rustup-init.sha256
        chmod 755 rustup-init
        ./rustup-init -y --no-modify-path --profile minimal --default-toolchain 1.101.0 \
            --component rustfmt,clippy --target x86_64-pc-windows-gnullvm
    )
fi
rustup target add x86_64-pc-windows-gnullvm
if [[ ! -x .tools/mingw/bin/x86_64-w64-mingw32-clang ]]; then
    name=llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64.tar.xz
    archive=.tools/downloads/mingw.tar.xz
    curl --proto '=https' -fsSL --retry 2 "https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/$name" -o "$archive"
    echo "7f4e94c4c3a22644d55d161c15c3c0cb4aae2373a83af87e460bb8c0af7058be  $archive" | sha256sum -c
    mkdir -p .tools/mingw
    tar -xf "$archive" -C .tools/mingw --strip-components=1
fi
cargo fetch --locked
