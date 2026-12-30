#!/usr/bin/env bash
# Starts the program on an empty screen, makes a vault and takes pictures. Fails if the program ends by itself.
# Needs xvfb, xdotool and imagemagick.
set -euo pipefail
program="$(realpath "$1")" out="${2:-report}"
mkdir -p "$out"
RUSTGATE_DATA="$(mktemp -d)"
export RUSTGATE_DATA DISPLAY=":${SMOKE_DISPLAY:-97}" LIBGL_ALWAYS_SOFTWARE=1
Xvfb "$DISPLAY" -screen 0 1280x800x24 >/dev/null 2>&1 & screen=$!
sleep 2
"$program" & app=$!
trap 'kill $app $screen 2>/dev/null || true' EXIT
alive() { kill -0 $app 2>/dev/null || { echo "RustGate ended by itself"; exit 1; }; }
picture() { import -window root "$out/$1"; }

window=""
for i in $(seq 60); do
  alive
  window="$(xdotool search --onlyvisible --name '^RustGate$' 2>/dev/null | head -1 || true)"
  [ -n "$window" ] && break
  sleep 1
done
[ -n "$window" ] || { echo "No window within a minute"; exit 1; }
echo "Window after about $i s"
xdotool windowfocus "$window"
sleep 4; alive; picture linux-1-start.png
xdotool type --delay 20 "correct horse battery"; xdotool key Tab; sleep 1
xdotool type --delay 20 "correct horse battery"; xdotool key Return
for _ in $(seq 20); do [ -e "$RUSTGATE_DATA/vault.rgvault" ] && break; sleep 1; done
sleep 2; alive; picture linux-2-vault.png
[ -e "$RUSTGATE_DATA/vault.rgvault" ] || { echo "No vault was made"; exit 1; }
echo "Vault made"
xdotool key slash; sleep 2; alive; picture linux-3-search.png
echo "Memory: $(($(ps -o rss= -p "$(pgrep -n -x rustgate || echo $app)") / 1024)) MB"
