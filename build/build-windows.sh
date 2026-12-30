#!/usr/bin/env bash
# Builds dist/RustGate.exe on Linux. Needs cargo-xwin, clang, lld, llvm, cmake and ninja.
set -euo pipefail
cd "$(dirname "$0")/.."
T=x86_64-pc-windows-msvc
W="$(realpath -m "${CARGO_TARGET_DIR:-target}")/win"
eval "$(cargo xwin env --target $T | grep CMAKE_TOOLCHAIN_FILE)"
export XWIN_CMAKE_TOOLCHAIN="$CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc"
# libopus_sys asks for the Unix library `m` when built on Linux. Windows has it in its C runtime, so an empty one will do.
mkdir -p "$W/stub"
echo | clang --target=$T -x c -c - -o "$W/stub/m.obj"
llvm-lib /out:"$W/stub/m.lib" "$W/stub/m.obj"
export LIB="$W/stub${LIB:+;$LIB}"
# The hyphenated name wins over the one cargo-xwin sets; bash cannot export it, `env` can.
env "CMAKE_TOOLCHAIN_FILE_$T=$PWD/build/windows-cross.cmake" \
  cargo xwin build --release --locked -p rustgate --target $T --target-dir "$W" "$@"
mkdir -p dist
cp "$W/$T/release/rustgate.exe" dist/RustGate.exe
ls -l dist/RustGate.exe
