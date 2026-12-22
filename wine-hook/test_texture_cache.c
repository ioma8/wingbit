/* Compile as a separate i686 test executable. No game assets required. */
#include "ddraw_proxy.c"

#define CHECK(expr) do { if (!(expr)) { fprintf(stderr, "line %d: %s\n", __LINE__, #expr); exit(1); } } while (0)

typedef struct {
    IDirect3DTexture2 iface;
    ULONG refs;
    uint32_t color;
} Sample;

static IDirectDrawSurface4 surface;
static Sample *locked;
static HRESULT WINAPI query(IDirect3DTexture2 *t, REFIID iid, void **out) {
    CHECK(IsEqualGUID(iid, &IID_IDirectDrawSurface4));
    locked = (Sample *)t;
    *out = &surface;
    return S_OK;
}
static ULONG WINAPI retain(IDirect3DTexture2 *t) { return ++((Sample *)t)->refs; }
static ULONG WINAPI drop(IDirect3DTexture2 *t) {
    Sample *s = (Sample *)t;
    CHECK(s->refs == 1);
    return --s->refs;
}
static ULONG WINAPI release_surface(IDirectDrawSurface4 *s) { return 0; }
static HRESULT WINAPI lock_pixel(IDirectDrawSurface4 *s, RECT *r, DDSURFACEDESC2 *d, DWORD f, HANDLE h) {
    d->dwWidth = d->dwHeight = 1;
    d->lpSurface = &locked->color;
    d->lPitch = 4;
    d->ddpfPixelFormat.dwRGBBitCount = 32;
    d->ddpfPixelFormat.dwRBitMask = 0xff0000;
    d->ddpfPixelFormat.dwGBitMask = 0xff00;
    d->ddpfPixelFormat.dwBBitMask = 0xff;
    return DD_OK;
}
static HRESULT WINAPI unlock_pixel(IDirectDrawSurface4 *s, RECT *r) { return DD_OK; }

static IDirectDrawSurface4Vtbl surface_vt = {
    .Lock = lock_pixel, .Unlock = unlock_pixel, .Release = release_surface
};
static IDirect3DTexture2Vtbl texture_vt = {
    .QueryInterface = query, .AddRef = retain, .Release = drop
};
static Sample samples[3 * WINE_MAX_TEXTURES];

static void draw_sample(int n) {
    int id = wtex_get(&samples[n].iface);
    CHECK(id > 0);
    g_cur_wtex = id;
    int local = scene_frame_tex(id);
    CHECK(local > 0 && g_frame_tex_global[local] == id);
    CHECK(g_wtex[id].ok && !memcmp(g_wtex[id].pixels, &samples[n].color, 4));
}

int main(void) {
    surface.lpVtbl = &surface_vt;
    for (int i = 0; i < 3 * WINE_MAX_TEXTURES; ++i) {
        samples[i].iface.lpVtbl = &texture_vt;
        samples[i].color = 0xff000000u | i;
    }
    g_frames = 1;
    cap_begin();
    for (int i = 1; i < WINE_MAX_TEXTURES; ++i) draw_sample(i);
    CHECK(wtex_get(&samples[0].iface) == -1);
    CHECK(scene_frame_tex(-1) == 0 && g_scene_overflow);
    cap_end();

    /* Repeatedly replace textures while slot one is pinned for the frame. */
    g_frames++;
    cap_begin();
    draw_sample(1);
    for (int i = WINE_MAX_TEXTURES; i < 3 * WINE_MAX_TEXTURES; ++i) {
        if (i % 512 == 0) {
            cap_end();
            ++g_frames;
            cap_begin();
            draw_sample(1);
        }
        draw_sample(i);
        CHECK(g_wtex[g_frame_tex_global[1]].ptr == &samples[1].iface);
    }
    cap_end();

    /* The still-bound texture must survive compaction and move to slot 1. */
    g_frames = 240;
    cap_begin();
    CHECK(g_wtex_n == 2 && g_cur_wtex == 1);
    CHECK(g_wtex[1].ptr == &samples[3 * WINE_MAX_TEXTURES - 1].iface);
    CHECK(scene_frame_tex(g_cur_wtex) == 1);
    cap_end();
    g_cur_wtex = 0;
    g_frames = 360;
    cap_begin();
    CHECK(g_wtex_n == 1);
    for (int i = 0; i < 3 * WINE_MAX_TEXTURES; ++i) CHECK(samples[i].refs == 0);
    puts("PASS: capacity, pinned pixels, replacement, compaction and reference balance");
    return 0;
}
