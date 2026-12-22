#!/bin/sh
# Build the 32-bit Wine hooks.  Requires mingw-w64 (i686-w64-mingw32-gcc).
# The DLLs are installed outside this source tree into the game folder;
# Wine's builtin ddraw/dinput are copied there under *_w.dll names first.
set -eu
cd "$(dirname "$0")"
i686-w64-mingw32-gcc -O2 -shared -Wl,--kill-at -o DDraw.dll ddraw_proxy.c -ldxguid -luuid -lgdi32 -luser32
i686-w64-mingw32-gcc -O2 -shared -Wl,--kill-at -o DInput.dll dinput_proxy.c -ldxguid -luuid -lgdi32 -luser32
echo "Built DDraw.dll and DInput.dll"
echo "Copy them into the game folder plus Wine's 32-bit syswow64 ddraw.dll -> DDraw_w.dll"
echo "and syswow64 dinput.dll -> dinput_w.dll (see wgpu-host/README.md)."
