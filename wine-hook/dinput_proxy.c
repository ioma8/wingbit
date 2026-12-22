/* DirectInput proxy for the Rogue Squadron Wine host.
 *
 * Loads Wine's builtin dinput (renamed dinput_w.dll), intercepts
 * DirectInputCreateA and the shared interface vtables, and overlays the Rust
 * host's input ring on the game's DirectInput reads:
 *   - keyboard GetDeviceState(256) <- DIK scan-code state (injected keys)
 *   - mouse    GetDeviceState(16)  <- absolute host cursor converted to
 *                                    relative DIMOUSESTATE deltas + buttons
 *   - GetDeviceData keyboard events are passed through unchanged for now.
 *
 * The game queries IDirectInputDevice2A through QueryInterface: every returned
 * interface gets its own patched vtable, and each vtable remembers its own
 * real function pointers (slots are unpatchable otherwise).
 */
#define CINTERFACE
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <stdarg.h>
#include <dinput.h>

static HMODULE g_di;
static HRESULT (WINAPI *g_createA)(HINSTANCE, DWORD, LPDIRECTINPUTA *, LPUNKNOWN);
static HRESULT (WINAPI *g_createW)(HINSTANCE, DWORD, LPDIRECTINPUTW *, LPUNKNOWN);
static HRESULT (WINAPI *g_createEx)(HINSTANCE, DWORD, REFIID, LPVOID *, LPUNKNOWN);
static HANDLE g_in_thread, g_in_file, g_in_map;
static uint8_t *g_in;
static LONG g_in_started;
static int g_logged_events, g_logged_state, g_logged_qi;

static volatile BYTE g_kbd[256];
static volatile LONG g_mouse_has_target, g_mouse_target_x, g_mouse_target_y;
static volatile LONG g_wheel;
static LONG g_mouse_stage; /* 0 need corner, 1 target after corner, 2 relative */
static LONG g_mouse_prev_x, g_mouse_prev_y;
static volatile BYTE g_mouse_btn[8];
static volatile LONG g_state_calls, g_data_calls, g_overlay_hits, g_data_logged;
/* Racer reads keyboard edges with DirectInput's buffered GetDeviceData path.
   Keep a small FIFO of injected DIK transitions alongside the immediate state
   used by the Rogue menus. */
typedef struct { DWORD ofs, data, timestamp, sequence; } WingKeyEvent;
#define WING_KEYQ_CAP 1024
static WingKeyEvent g_keyq[WING_KEYQ_CAP];
static volatile LONG g_keyq_w, g_keyq_r, g_keyq_seq;

static void ilog(const char *fmt, ...) {
    static FILE *f;
    if (!f) {
        f = fopen("rogue_dinput_proxy.log", "w");
        if (!f) return;
        setvbuf(f, NULL, _IONBF, 0);
    }
    va_list ap; va_start(ap, fmt); vfprintf(f, fmt, ap); fputc('\n', f); va_end(ap);
}

static const GUID SYS_KEYBOARD = {0x6F1D2B61, 0xD5A0, 0x11CF, {0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0x00, 0x00}};
static const GUID SYS_MOUSE = {0x6F1D2B60, 0xD5A0, 0x11CF, {0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0x00, 0x00}};
enum { DEV_UNKNOWN = 0, DEV_KEYBOARD, DEV_MOUSE, DEV_JOYSTICK };
static struct { void *dev; int kind; } g_devs[32];
static int g_ndev;

static int dev_kind(void *d) {
    for (int i = 0; i < g_ndev; i++) if (g_devs[i].dev == d) return g_devs[i].kind;
    return 0;
}
static void dev_add(void *d, int kind) {
    if (!dev_kind(d) && g_ndev < 32) { g_devs[g_ndev].dev = d; g_devs[g_ndev].kind = kind; g_ndev++; }
}

typedef struct { void **vt; void *real[32]; } vtab_t;
static vtab_t g_vt[16];
static int g_nvt;

static vtab_t *vt_of(void *obj) {
    for (int i = 0; i < g_nvt; i++) if (g_vt[i].vt == *(void ***)obj) return &g_vt[i];
    return NULL;
}
static vtab_t *vt_add(void *obj) {
    vtab_t *t = vt_of(obj);
    if (!t && g_nvt < 16) { t = &g_vt[g_nvt++]; t->vt = *(void ***)obj; }
    return t;
}
static void vt_hook(vtab_t *t, int idx, void *fn) {
    DWORD old;
    if (!t || t->vt[idx] == fn) return;
    t->real[idx] = t->vt[idx];
    VirtualProtect(&t->vt[idx], sizeof(void *), PAGE_READWRITE, &old);
    t->vt[idx] = fn;
    VirtualProtect(&t->vt[idx], sizeof(void *), old, &old);
}
#define REAL(obj, idx, type) ((type)vt_of(obj)->real[idx])

static void dev_patch(void *d);

static HRESULT WINAPI dev_QueryInterface(void *self, REFIID riid, void **out) {
    typedef HRESULT (WINAPI *f_t)(void *, REFIID, void **);
    HRESULT hr = REAL(self, 0, f_t)(self, riid, out);
    if (g_logged_qi < 12) { g_logged_qi++; ilog("QueryInterface hr=%08lx out=%p kind=%d", hr, out ? (void *)*out : 0, dev_kind(self)); }
    if (SUCCEEDED(hr) && out && *out && dev_kind(self)) {
        dev_add(*out, dev_kind(self));
        dev_patch(*out);
    }
    return hr;
}

static HRESULT WINAPI dev_Acquire(void *self) {
    typedef HRESULT (WINAPI *f_t)(void *);
    HRESULT hr = REAL(self, 7, f_t)(self);
    ilog("Acquire hr=%08lx -> forcing DI_OK", hr);
    return 0; /* DI_OK */
}

static HRESULT WINAPI dev_GetDeviceState(void *self, DWORD cbData, void *data) {
    typedef HRESULT (WINAPI *f_t)(void *, DWORD, void *);
    HRESULT hr = REAL(self, 9, f_t)(self, cbData, data);
    if (FAILED(hr)) { if (data) memset(data, 0, cbData); hr = 0; }
    if (InterlockedIncrement(&g_state_calls) == 1) ilog("polling input");
    static void (WINAPI *poll_frame)(void);
    if (!poll_frame) poll_frame = (void *)GetProcAddress(GetModuleHandleA("ddraw.dll"), "RogurePoll");
    if (poll_frame) poll_frame();
    if (g_logged_state < 8) { g_logged_state++; ilog("GetDeviceState kind=%d hr=%08lx cb=%lu data=%p", dev_kind(self), hr, cbData, data); }
    if (SUCCEEDED(hr) && data && cbData == 256) {
        BYTE *p = (BYTE *)data;
        for (int i = 0; i < 256; i++) if (g_kbd[i]) { p[i] |= g_kbd[i]; InterlockedIncrement(&g_overlay_hits); }
    }
    if (SUCCEEDED(hr) && data && dev_kind(self) == DEV_MOUSE && (cbData == 16 || cbData == 20)) {
        LONG *axes = (LONG *)data;
        BYTE *p = (BYTE *)data;
        if (g_in) {
            memset(data, 0, cbData);
            axes[2] = InterlockedExchange(&g_wheel, 0);
        }
        if (InterlockedExchange(&g_mouse_has_target, 0)) {
            LONG tx = g_mouse_target_x, ty = g_mouse_target_y;
            if (g_mouse_stage == 0) {
                axes[0] += -4000; axes[1] += -4000; /* clamp cursor to top-left */
                g_mouse_stage = 1;
                InterlockedExchange(&g_mouse_has_target, 1); /* target applies next read */
            } else if (g_mouse_stage == 1) {
                axes[0] += tx; axes[1] += ty;
                g_mouse_prev_x = tx; g_mouse_prev_y = ty; g_mouse_stage = 2;
            } else {
                axes[0] += tx - g_mouse_prev_x; axes[1] += ty - g_mouse_prev_y;
                g_mouse_prev_x = tx; g_mouse_prev_y = ty;
            }
            InterlockedIncrement(&g_overlay_hits);
        }
        for (DWORD b = 0; b < cbData - 12; b++) if (g_mouse_btn[b]) p[12 + b] |= g_mouse_btn[b];
    }
    return hr;
}

static HRESULT WINAPI dev_GetDeviceData(void *self, DWORD obj_size, void *data, DWORD *count, DWORD flags) {
    typedef HRESULT (WINAPI *f_t)(void *, DWORD, void *, DWORD *, DWORD);
    DWORD capacity = count ? *count : 0;
    HRESULT hr = REAL(self, 10, f_t)(self, obj_size, data, count, flags);
    if (FAILED(hr)) { if (count) *count = 0; hr = 0; }
    InterlockedIncrement(&g_data_calls);
    if (dev_kind(self) == DEV_KEYBOARD) {
        if (data && count && obj_size == sizeof(WingKeyEvent)) {
            DWORD n = *count < capacity ? *count : capacity;
            WingKeyEvent *out = (WingKeyEvent *)data;
            while (n < capacity) {
                LONG r = g_keyq_r;
                LONG w = g_keyq_w;
                if (r == w) break;
                out[n++] = g_keyq[r % WING_KEYQ_CAP];
                if (!(flags & DIGDD_PEEK)) InterlockedIncrement(&g_keyq_r);
                else break;
            }
            *count = n;
        }
    }
    if (InterlockedIncrement(&g_data_logged) <= 8)
        ilog("GetDeviceData hr=%08lx obj=%lu inout=%lu flags=%lu", hr, obj_size, count ? *count : 0, flags);
    return hr;
}

static void dev_patch(void *d) {
    vtab_t *t = vt_add(d);
    if (!t) return;
    vt_hook(t, 0, (void *)dev_QueryInterface);
    vt_hook(t, 7, (void *)dev_Acquire);
    vt_hook(t, 9, (void *)dev_GetDeviceState);
    vt_hook(t, 10, (void *)dev_GetDeviceData);
    ilog("patched device vtable=%p kind=%d", (void *)t->vt, dev_kind(d));
}

typedef struct { uint32_t kind, a; int32_t x, y; uint32_t data, flags, pad0, pad1; } WInputEvent;

static int is_extended_vk(UINT vk) {
    switch (vk) {
    case VK_LEFT: case VK_UP: case VK_RIGHT: case VK_DOWN: case VK_INSERT: case VK_DELETE:
    case VK_HOME: case VK_END: case VK_PRIOR: case VK_NEXT: case VK_RCONTROL: case VK_RMENU:
    case VK_DIVIDE: case VK_NUMLOCK: case VK_SNAPSHOT: case VK_LWIN: case VK_RWIN: return 1;
    default: return 0;
    }
}

static DWORD WINAPI input_thread_fn(LPVOID unused) {
    (void)unused;
    char path[1024];
    DWORD n = GetEnvironmentVariableA("ROGURE_WINE_INPUT_SHM", path, sizeof(path));
    if (!n || n >= sizeof(path)) return 0;
    g_in_file = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (g_in_file == INVALID_HANDLE_VALUE) { ilog("input open failed %lu", GetLastError()); return 0; }
    g_in_map = CreateFileMappingA(g_in_file, NULL, PAGE_READWRITE, 0, 0, NULL);
    g_in = g_in_map ? (uint8_t *)MapViewOfFile(g_in_map, FILE_MAP_ALL_ACCESS, 0, 0, 0) : NULL;
    if (!g_in) { ilog("input map failed %lu", GetLastError()); return 0; }
    ilog("dinput input reader ready");
    DWORD last_beat = GetTickCount();
    for (;;) {
        Sleep(2);
        if (GetTickCount() - last_beat > 2000) {
            last_beat = GetTickCount();
            ilog("heartbeat state=%ld data=%ld overlay=%ld stage=%ld", g_state_calls, g_data_calls, g_overlay_hits, g_mouse_stage);
        }
        uint32_t wp = *(volatile uint32_t *)g_in;
        uint32_t rp = *(volatile uint32_t *)(g_in + 8); /* independent reader cursor */
        if (wp == rp) continue;
        if (wp - rp > 4096) rp = wp - 4096;
        while (rp != wp) {
            WInputEvent ev;
            memcpy(&ev, g_in + 16 + (rp % 4096) * 32, sizeof(ev));
            rp++;
            if (ev.kind == 1 || ev.kind == 2) {
                UINT vk = ev.a;
                UINT sc = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) & 0xff;
                if (is_extended_vk(vk)) sc |= 0x80;
                if (sc < 256) g_kbd[sc] = ev.kind == 1 ? 0x80 : 0;
                LONG w = g_keyq_w;
                if (w - g_keyq_r < WING_KEYQ_CAP) {
                    LONG q = w % WING_KEYQ_CAP;
                    g_keyq[q].ofs = sc;
                    g_keyq[q].data = ev.kind == 1 ? 0x80 : 0;
                    g_keyq[q].timestamp = GetTickCount();
                    g_keyq[q].sequence = (DWORD)InterlockedIncrement(&g_keyq_seq);
                    InterlockedIncrement(&g_keyq_w);
                }
                if (g_logged_events < 20) { g_logged_events++; ilog("DIK kind=%lu vk=%02lx scan=%02x", ev.kind, vk, sc); }
            } else if (ev.kind == 3) {
                InterlockedExchange(&g_mouse_target_x, ev.x);
                InterlockedExchange(&g_mouse_target_y, ev.y);
                InterlockedExchange(&g_mouse_has_target, 1);
                if (g_logged_events < 20) { g_logged_events++; ilog("MOUSE move %ld,%ld", ev.x, ev.y); }
            } else if (ev.kind == 4 || ev.kind == 5) {
                InterlockedExchange(&g_mouse_target_x, ev.x);
                InterlockedExchange(&g_mouse_target_y, ev.y);
                InterlockedExchange(&g_mouse_has_target, 1);
                if (ev.a < 8) g_mouse_btn[ev.a] = ev.kind == 4 ? 0x80 : 0;
                if (g_logged_events < 20) { g_logged_events++; ilog("MOUSE btn %lu %s", ev.a, ev.kind == 4 ? "down" : "up"); }
            } else if (ev.kind == 6) {
                InterlockedExchangeAdd(&g_wheel, (LONG)ev.data);
                if (g_logged_events < 20) { g_logged_events++; ilog("MOUSE wheel %ld", (long)ev.data); }
            }
        }
        *(volatile uint32_t *)(g_in + 8) = rp;
    }
}

static void input_start(void) {
    if (InterlockedExchange(&g_in_started, 1)) return;
    g_in_thread = CreateThread(NULL, 0, input_thread_fn, NULL, 0, NULL);
    ilog("dinput input thread %p", g_in_thread);
}

static int load_real(void) {
    if (g_di) return 0;
    g_di = LoadLibraryA("dinput_w.dll");
    if (!g_di) { ilog("LoadLibrary dinput_w failed %lu", GetLastError()); return -1; }
    g_createA = (void *)GetProcAddress(g_di, "DirectInputCreateA");
    g_createW = (void *)GetProcAddress(g_di, "DirectInputCreateW");
    g_createEx = (void *)GetProcAddress(g_di, "DirectInputCreateEx");
    if (!g_createA) { ilog("No DirectInputCreateA"); return -1; }
    ilog("real dinput loaded %p createA=%p", g_di, g_createA);
    return 0;
}

static HRESULT WINAPI di_CreateDevice(void *di, const GUID *g, void **out, void *outer) {
    typedef HRESULT (WINAPI *f_t)(void *, const GUID *, void **, void *);
    HRESULT hr = REAL(di, 3, f_t)(di, g, out, outer);
    if (SUCCEEDED(hr) && out && *out) {
        int kind = IsEqualGUID(g, &SYS_KEYBOARD) ? DEV_KEYBOARD : IsEqualGUID(g, &SYS_MOUSE) ? DEV_MOUSE : DEV_JOYSTICK;
        dev_add(*out, kind);
        dev_patch(*out);
        ilog("CreateDevice hr=%08lx kind=%d dev=%p", hr, kind, *out);
    }
    return hr;
}

HRESULT WINAPI DirectInputCreateA(HINSTANCE hinst, DWORD version, LPDIRECTINPUTA *out, LPUNKNOWN outer) {
    if (load_real() < 0) return E_FAIL;
    HRESULT hr = g_createA(hinst, version, out, outer);
    ilog("DirectInputCreateA version=%lx hr=%08lx out=%p", version, hr, out ? (void *)*out : 0);
    if (SUCCEEDED(hr) && out && *out) {
        vtab_t *t = vt_add(*out);
        vt_hook(t, 3, (void *)di_CreateDevice);
        ilog("hooked DirectInput CreateDevice vtbl=%p", (void *)t->vt);
        input_start();
    }
    return hr;
}

HRESULT WINAPI DirectInputCreateW(HINSTANCE hinst, DWORD version, LPDIRECTINPUTW *out, LPUNKNOWN outer) {
    if (load_real() < 0) return E_FAIL;
    HRESULT hr = g_createW(hinst, version, out, outer);
    ilog("DirectInputCreateW hr=%08lx", hr);
    return hr;
}

HRESULT WINAPI DirectInputCreateEx(HINSTANCE hinst, DWORD version, REFIID riid, LPVOID *out, LPUNKNOWN outer) {
    if (load_real() < 0 || !g_createEx) return E_FAIL;
    HRESULT hr = g_createEx(hinst, version, riid, out, outer);
    ilog("DirectInputCreateEx version=%lx riid=%p hr=%08lx out=%p",
         version, (void *)riid, hr, out ? *out : 0);
    if (SUCCEEDED(hr) && out && *out) {
        vtab_t *t = vt_add(*out);
        vt_hook(t, 3, (void *)di_CreateDevice);
        ilog("hooked DirectInput CreateDevice vtbl=%p", (void *)t->vt);
        input_start();
    }
    return hr;
}
