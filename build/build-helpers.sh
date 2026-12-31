#!/usr/bin/env bash
# Builds the helper that copies files straight from server to server, for the system this runs on, into a folder
# (default: helpers). Build RustGate with RUSTGATE_HELPERS=<that folder> to pack the helpers into it.
#
# On Linux it is linked statically, so that it runs on any distribution. This needs musl-gcc (Debian: musl-tools).
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-helpers}"
case "$(uname -s) $(uname -m)" in
  "Linux x86_64") target=x86_64-unknown-linux-musl name=linux-x64 ;;
  "Linux aarch64") target=aarch64-unknown-linux-musl name=linux-arm64 ;;
  MINGW*|MSYS*) target=x86_64-pc-windows-msvc name=windows-x64; export RUSTFLAGS="-C target-feature=+crt-static" ;;
  *) echo "There is no helper for this system" >&2; exit 1 ;;
esac
export CC_x86_64_unknown_linux_musl=musl-gcc CC_aarch64_unknown_linux_musl=musl-gcc
rustup target add "$target"
cargo build --profile courier --locked -p rustgate-courier --features engine --target "$target"
file="${CARGO_TARGET_DIR:-target}/$target/courier/rustgate-courier"
[ -e "$file" ] || file="$file.exe"
mkdir -p "$out"
# Not with cp: on Windows it would add .exe to the name.
cat "$file" > "$out/$name"
chmod +x "$out/$name"
[ "$name" = windows-x64 ] || [ "$("$out/$name" version)" = 1 ]
ls -l "$out/$name"
