#!/bin/sh
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d /tmp/wingbit-test.XXXXXXXX)
trap 'rm -rf "$tmp"' EXIT
i686-w64-mingw32-gcc -O2 -o "$tmp/cache.exe" test_texture_cache.c -ldxguid -luuid -lgdi32 -luser32
cd "$tmp"
WINEDEBUG=-all wine ./cache.exe
