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
if [ "$#" = 0 ]; then set -- --hide-wine; fi
if [ "$1" = --show-wine ]; then shift; fi
wgpu-host/target/release/rogure-wgpu-host --shm "$run/scene.shm" --input "$run/input.shm" --snap "$run/snap.raw" "$@" &
host=$!
trap 'kill "$host" 2>/dev/null || true' EXIT
until [ -s "$run/input.shm" ]; do kill -0 "$host"; sleep .05; done
cd "$game"
export WINEDLLOVERRIDES='ddraw=n,b;dinput=n,b;d3dimm=b;dsound=b'
winrun=$(printf 'Z:%s' "$run" | tr / '\\')
export ROGURE_WINE_SCENE_SHM="$winrun\\scene.shm"
export ROGURE_WINE_SNAP_OUT="$winrun\\snap.raw"
export ROGURE_WINE_INPUT_SHM="$winrun\\input.shm"
case "$game" in
    "$WINEPREFIX"/drive_c/*) program="C:/${game#"$WINEPREFIX"/drive_c/}/$exe" ;;
    *) program="Z:$game/$exe" ;;
esac
wine explorer.exe /desktop=rogue,640x480 "$(printf "%s" "$program" | tr / "\\")"
