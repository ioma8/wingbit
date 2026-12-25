#!/bin/sh
# Run from any directory. Keep all transport files private to this launch.
set -eu
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
export WINEPREFIX="${WINEPREFIX:-$HOME/.wine}"
game="${ROGURE_GAME_DIR:-$WINEPREFIX/drive_c/Games/Star Wars - Rogue Squadron 3D/ROGUE}"
exe="Rogue Squadron.EXE"
[ -f "$game/$exe" ] || { echo "Missing $game/$exe" >&2; exit 1; }
game=$(cd "$game" && pwd -P)
if lsof -t -a -d txt "$game/$exe" >/dev/null 2>&1; then
    echo "Rogue Squadron is already running from $game" >&2
    exit 1
fi
cargo build --locked --release --manifest-path wgpu-host/Cargo.toml
./wine-hook/build.sh
for lib in ddraw dinput; do
    src="$WINEPREFIX/drive_c/windows/syswow64/$lib.dll"
    file "$src" | grep -q 'PE32 .*Intel 80386' || { echo "Expected 32-bit $src" >&2; exit 1; }
done
install_proxy() {
    dest="$game/$2"
    if [ -e "$dest" ]; then
        cmp -s "$1" "$dest" && return 0
        [ -e "$dest.before-rogure" ] || cp -p "$dest" "$dest.before-rogure"
    fi
    cp "$1" "$dest"
}
install_proxy "$WINEPREFIX/drive_c/windows/syswow64/ddraw.dll" DDraw_w.dll
install_proxy "$WINEPREFIX/drive_c/windows/syswow64/dinput.dll" dinput_w.dll
install_proxy wine-hook/DDraw.dll DDraw.dll
install_proxy wine-hook/DInput.dll DInput.dll
run=$(mktemp -d /tmp/rogure.XXXXXXXX)
echo "Session files in $run"
i686-w64-mingw32-gcc -O2 -Wall -municode -mwindows wine-hook/rogue-session.c -o "$run/session.exe"
if [ "$#" = 0 ]; then set -- --hide-wine; fi
if [ "$1" = --show-wine ]; then shift; fi
wgpu-host/target/release/rogure-wgpu-host --shm "$run/scene.shm" --input "$run/input.shm" --snap "$run/snap.raw" "$@" &
host=$!
desktop=
cleanup() {
    touch "$run/stop"
    kill "$host" 2>/dev/null || true
    wait "$host" 2>/dev/null || true
    if [ -n "$desktop" ]; then
        wait "$desktop" 2>/dev/null || true
    fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM HUP
until [ -s "$run/input.shm" ]; do kill -0 "$host"; sleep .05; done
cd "$game"
# Use Wine's legacy GL path for this D3D3 title unless the caller configured it.
export WINE_D3D_CONFIG="${WINE_D3D_CONFIG-MaxVersionGL=0x20001}"
export WINEDLLOVERRIDES='ddraw=n,b;dinput=n,b;d3dimm=b;dsound=b;winedbg.exe=d'
winrun=$(printf 'Z:%s' "$run" | tr / '\134')
export ROGURE_WINE_SCENE_SHM="$winrun\\scene.shm"
export ROGURE_WINE_SNAP_OUT="$winrun\\snap.raw"
export ROGURE_WINE_INPUT_SHM="$winrun\\input.shm"
case "$game" in
    "$WINEPREFIX"/drive_c/*) program="C:/${game#"$WINEPREFIX"/drive_c/}/$exe" ;;
    *) program="Z:$game/$exe" ;;
esac
export WINGBIT_STOP="$winrun\\stop"
export WINGBIT_LOG="$winrun\\startup.log"
WINGBIT_GAME=$(printf '%s' "$program" | tr / '\134')
export WINGBIT_GAME
# A shared desktop can hand off the launch and exit while the game is still alive.
wine explorer.exe "/desktop=${run##*/},640x480" "$winrun\\session.exe" &
desktop=$!
while kill -0 "$desktop" 2>/dev/null; do
    kill -0 "$host" 2>/dev/null || exit 0
    sleep .5
done
wait "$desktop"
desktop=
if [ ! -s "$run/snap.raw" ]; then
    echo "Rogue Squadron failed to start. See $run/startup.log and $game/rogue_d3d7_proxy.log" >&2
    exit 1
fi
