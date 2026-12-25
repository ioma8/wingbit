#!/bin/sh
# Exercise the real launcher and stop at the intro, before selecting a pilot.
set -eu
cd "$(dirname "$0")/.."
game=${ROGURE_GAME_DIR:-${WINEPREFIX:-$HOME/.wine}/drive_c/Games/Star Wars - Rogue Squadron 3D/ROGUE}
log=$(mktemp /tmp/wingbit-startup.XXXXXXXX)
echo "Launcher output in $log"
./wine-hook/play.sh >"$log" 2>&1 &
launcher=$!
stop_launcher() {
    kill -TERM "$launcher" 2>/dev/null || true
    wait "$launcher" 2>/dev/null || true
}
trap stop_launcher EXIT
trap 'exit 130' HUP INT TERM
elapsed=0
until grep -Eq 'scenes=\+[1-9]' "$log"; do
    if ! kill -0 "$launcher" 2>/dev/null || [ "$elapsed" -ge 90 ]; then
        tail -10 "$log" >&2
        exit 1
    fi
    sleep 1
    elapsed=$((elapsed + 1))
done
run=$(awk '/^Session files in / {print $4; exit}' "$log")
stop_launcher
trap - EXIT
cat "$run/startup.log"
if lsof -t -a -d txt "$game/Rogue Squadron.EXE" "$run/session.exe" "$run/scene.shm"; then
    echo "Session processes still running" >&2
    exit 1
fi
echo "Live scenes after ${elapsed}s. Session stopped."
