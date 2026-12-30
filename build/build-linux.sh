#!/usr/bin/env bash
# Builds dist/RustGate-x86_64.AppImage, one file that runs on most Linux desktops.
#
# Needs Rust, a C compiler, CMake, squashfs-tools, and on Debian or Ubuntu libasound2-dev and libxkbcommon-x11-0.
# The result needs the glibc of the system it was built on, or a newer one: build on the oldest one to support.
set -euo pipefail
cd "$(dirname "$0")/.."

# The part that starts an AppImage. It is linked statically, so FUSE 2 does not have to be installed.
runtime_url="https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64"
runtime_sha256="2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
# Not on every desktop, and without them no key works.
libraries=(libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1)

# The old kind of search path also counts for libraries that the bundled ones need.
export RUSTFLAGS='-C link-arg=-Wl,-rpath,$ORIGIN/../lib -C link-arg=-Wl,--disable-new-dtags'
cargo build --release --locked -p rustgate

target="${CARGO_TARGET_DIR:-target}"
work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT
app="$work/app"
install -Dm755 "$target/release/rustgate" "$app/usr/bin/rustgate"
install -Dm644 crates/app/res/rustgate.desktop "$app/usr/share/applications/rustgate.desktop"
install -Dm644 crates/app/res/icon.png "$app/usr/share/icons/hicolor/256x256/apps/rustgate.png"
install -Dm644 -t "$app/usr/share/doc/rustgate" LICENSE-MIT LICENSE-APACHE NOTICE
for name in "${libraries[@]}"; do
  found=""
  for dir in ${LIBRARY_DIRS:-} /usr/lib/x86_64-linux-gnu /usr/lib64 /usr/lib; do
    [ -e "$dir/$name" ] && { found="$dir/$name"; break; }
  done
  [ -n "$found" ] || { echo "$name was not found" >&2; exit 1; }
  install -Dm755 "$(readlink -f "$found")" "$app/usr/lib/$name"
done
for package in libxkbcommon0 libxcb-xkb1; do
  text="/usr/share/doc/$package/copyright"
  if [ -e "$text" ]; then install -Dm644 "$(readlink -f "$text")" "$app/usr/share/doc/$package/copyright"; fi
done
ln -s usr/bin/rustgate "$app/AppRun"
ln -s usr/share/applications/rustgate.desktop "$app/rustgate.desktop"
ln -s usr/share/icons/hicolor/256x256/apps/rustgate.png "$app/rustgate.png"
ln -s rustgate.png "$app/.DirIcon"

if [ -n "${APPIMAGE_RUNTIME:-}" ]; then cp "$APPIMAGE_RUNTIME" "$work/runtime"; else curl -sSfL --retry 3 -o "$work/runtime" "$runtime_url"; fi
echo "$runtime_sha256  $work/runtime" | sha256sum -c - >/dev/null
mksquashfs "$app" "$work/files" -quiet -no-progress -root-owned -noappend -comp zstd -b 256K
mkdir -p dist
cat "$work/runtime" "$work/files" > dist/RustGate-x86_64.AppImage
chmod 755 dist/RustGate-x86_64.AppImage
python3 build/licenses.py dist/THIRD-PARTY-LICENSES-Linux.txt x86_64-unknown-linux-gnu
ls -l dist
