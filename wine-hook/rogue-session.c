/* Run inside the private Wine desktop. Explorer's lifetime is not the game's. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>

static int exists(const WCHAR *path) {
    return GetFileAttributesW(path) != INVALID_FILE_ATTRIBUTES;
}

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE prev, WCHAR *args, int show) {
    WCHAR game[4096], stop[512], snap[512], log_path[512];
    if (!GetEnvironmentVariableW(L"WINGBIT_GAME", game, 4096) ||
        !GetEnvironmentVariableW(L"WINGBIT_STOP", stop, 512) ||
        !GetEnvironmentVariableW(L"WINGBIT_LOG", log_path, 512) ||
        !GetEnvironmentVariableW(L"ROGURE_WINE_SNAP_OUT", snap, 512))
        return 1;

    FILE *log = _wfopen(log_path, L"w");
    if (!log) return 1;
    setvbuf(log, NULL, _IONBF, 0);
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    for (int attempt = 1; attempt <= 6 && !exists(stop); ++attempt) {
        fprintf(log, "Starting Rogue Squadron (attempt %d/6)\n", attempt);
        STARTUPINFOW startup = { .cb = sizeof(startup) };
        PROCESS_INFORMATION child;
        if (!CreateProcessW(game, NULL, NULL, NULL, FALSE, 0, NULL, NULL, &startup, &child)) {
            fprintf(log, "Wingbit: CreateProcess failed (%lu)\n", GetLastError());
            break;
        }
        CloseHandle(child.hThread);
        DWORD start = GetTickCount();
        BOOL ready = FALSE;
        DWORD result;
        while ((result = WaitForSingleObject(child.hProcess, 250)) == WAIT_TIMEOUT) {
            if (exists(stop)) break;
            /* The first front buffer snapshot follows DirectDraw initialization.
               Never apply a startup timeout to menus or live gameplay. */
            if (!ready) {
                ready = exists(snap);
                if (ready) fprintf(log, "First frame after %lu ms\n", GetTickCount() - start);
                if (!ready && GetTickCount() - start >= 10000) break;
            }
        }
        if (result != WAIT_OBJECT_0) {
            fprintf(log, "Stopping game (%s)\n", exists(stop) ? "host closed" : "startup timeout");
            TerminateProcess(child.hProcess, 1);
            if (WaitForSingleObject(child.hProcess, 5000) != WAIT_OBJECT_0) {
                CloseHandle(child.hProcess);
                break;
            }
        }
        CloseHandle(child.hProcess);
        if (ready || exists(snap) || exists(stop)) return 0;
        fprintf(log, "Game exited before first frame\n");
    }

    return 1;
}
