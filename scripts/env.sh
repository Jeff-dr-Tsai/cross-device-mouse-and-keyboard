# Source from Bash to use only the repository-local Rust toolchain and cache.
export CDMK_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export CARGO_HOME="$CDMK_ROOT/.tools/cargo" RUSTUP_HOME="$CDMK_ROOT/.tools/rustup"
export TMPDIR="$CDMK_ROOT/.tools/tmp" XDG_CACHE_HOME="$CDMK_ROOT/.tools/cache"
export CARGO_TARGET_DIR="$CDMK_ROOT/target"
export PATH="$CARGO_HOME/bin:$CDMK_ROOT/.tools/mingw/bin:$PATH"
mkdir -p "$TMPDIR" "$XDG_CACHE_HOME"
