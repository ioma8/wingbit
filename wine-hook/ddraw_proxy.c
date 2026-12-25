/* 32-bit Wine DirectDraw primary capture and optional D3D3 scene replay. */
#define CINTERFACE
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <stddef.h>
#include <stdarg.h>
#include <stdlib.h>
#include <ddraw.h>
#include <d3d.h>

static HMODULE g_dg;
static HRESULT (WINAPI *g_real_ddraw_create)(GUID *, LPDIRECTDRAW *, IUnknown *);
static HRESULT (WINAPI *g_real_ddraw_enum_a)(LPDDENUMCALLBACKA, LPVOID);
static HRESULT (WINAPI *g_real_ddraw_enum_ex_a)(LPDDENUMCALLBACKEXA, LPVOID, DWORD);
static FILE *g_log;

static void log_line(const char *fmt, ...) {
    if (!g_log) {
        g_log = fopen("rogue_d3d7_proxy.log", "w");
        if (!g_log) return;
        setvbuf(g_log, NULL, _IONBF, 0);
    }
    va_list ap;
    va_start(ap, fmt);
    vfprintf(g_log, fmt, ap);
    fprintf(g_log, "\n");
    va_end(ap);
}

static int load_real(void) {
    if (g_dg) return 0;
    /* First try a renamed copy of Wine's builtin ddraw (our normal path).
       DDraw_dg.dll is the dgVoodoo2 alternative kept for experiments. */
    g_dg = LoadLibraryA("DDraw_w.dll");
    if (!g_dg) g_dg = LoadLibraryA("DDraw_dg.dll");
    if (!g_dg) { log_line("LoadLibrary DDraw_dg failed err=%lu", GetLastError()); return -1; }
    g_real_ddraw_create = (void *)GetProcAddress(g_dg, "DirectDrawCreate");
    g_real_ddraw_enum_a = (void *)GetProcAddress(g_dg, "DirectDrawEnumerateA");
    g_real_ddraw_enum_ex_a = (void *)GetProcAddress(g_dg, "DirectDrawEnumerateExA");
    if (!g_real_ddraw_create) { log_line("No DirectDrawCreate in DDraw_dg"); return -1; }
    log_line("real ddraw loaded %p create=%p enum=%p", g_dg, g_real_ddraw_create, g_real_ddraw_enum_ex_a);
    return 0;
}

typedef HRESULT (STDMETHODCALLTYPE *CreateDevice7_fn)(IDirect3D7 *, REFCLSID, IDirectDrawSurface7 *, IDirect3DDevice7 **);
typedef HRESULT (STDMETHODCALLTYPE *BeginScene7_fn)(IDirect3DDevice7 *);
typedef HRESULT (STDMETHODCALLTYPE *EndScene7_fn)(IDirect3DDevice7 *);
typedef HRESULT (STDMETHODCALLTYPE *Clear7_fn)(IDirect3DDevice7 *, DWORD, D3DRECT *, DWORD, D3DCOLOR, D3DVALUE, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *SetRenderState7_fn)(IDirect3DDevice7 *, D3DRENDERSTATETYPE, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *SetTexture7_fn)(IDirect3DDevice7 *, DWORD, IDirectDrawSurface7 *);
typedef HRESULT (STDMETHODCALLTYPE *SetTransform7_fn)(IDirect3DDevice7 *, D3DTRANSFORMSTATETYPE, D3DMATRIX *);
typedef HRESULT (STDMETHODCALLTYPE *SetViewport7_fn)(IDirect3DDevice7 *, D3DVIEWPORT7 *);
typedef HRESULT (STDMETHODCALLTYPE *DrawPrimitive7_fn)(IDirect3DDevice7 *, D3DPRIMITIVETYPE, DWORD, void *, DWORD, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *DrawIndexedPrimitive7_fn)(IDirect3DDevice7 *, D3DPRIMITIVETYPE, DWORD, void *, DWORD, WORD *, DWORD, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *DrawPrimitiveVB7_fn)(IDirect3DDevice7 *, D3DPRIMITIVETYPE, struct IDirect3DVertexBuffer7 *, DWORD, DWORD, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *DrawIndexedPrimitiveVB7_fn)(IDirect3DDevice7 *, D3DPRIMITIVETYPE, struct IDirect3DVertexBuffer7 *, DWORD, DWORD, WORD *, DWORD, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *DrawPrimitiveStrided7_fn)(IDirect3DDevice7 *, D3DPRIMITIVETYPE, DWORD, D3DDRAWPRIMITIVESTRIDEDDATA *, DWORD, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *DrawIndexedPrimitiveStrided7_fn)(IDirect3DDevice7 *, D3DPRIMITIVETYPE, DWORD, D3DDRAWPRIMITIVESTRIDEDDATA *, DWORD, WORD *, DWORD, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *SetTextureStageState7_fn)(IDirect3DDevice7 *, DWORD, D3DTEXTURESTAGESTATETYPE, DWORD);

static CreateDevice7_fn real_CreateDevice;
static BeginScene7_fn real_BeginScene;
static EndScene7_fn real_EndScene;
static Clear7_fn real_Clear;
static SetRenderState7_fn real_SetRenderState;
static SetTexture7_fn real_SetTexture;
static SetTransform7_fn real_SetTransform;
static SetViewport7_fn real_SetViewport;
static DrawPrimitive7_fn real_DrawPrimitive;
static DrawIndexedPrimitive7_fn real_DrawIndexedPrimitive;
static DrawPrimitiveVB7_fn real_DrawPrimitiveVB;
static DrawIndexedPrimitiveVB7_fn real_DrawIndexedPrimitiveVB;
static DrawPrimitiveStrided7_fn real_DrawPrimitiveStrided;
static DrawIndexedPrimitiveStrided7_fn real_DrawIndexedPrimitiveStrided;
static SetTextureStageState7_fn real_SetTextureStageState;

static unsigned long g_frames, g_draws, g_indexed, g_vb_draws, g_strided, g_clear, g_textures, g_states;
static int g_implicit_frame;
static int g_reported_draws;
static DWORD g_last_scene_ms;

static void *patch_slot(void **slot, void *repl) {
    void *old = *slot;
    DWORD oldprot, dummy;
    if (VirtualProtect(slot, sizeof(void *), PAGE_READWRITE, &oldprot)) {
        *slot = repl;
        VirtualProtect(slot, sizeof(void *), oldprot, &dummy);
    } else {
        log_line("VirtualProtect failed slot=%p err=%lu", slot, GetLastError());
    }
    return old;
}

static HRESULT STDMETHODCALLTYPE watch_BeginScene(IDirect3DDevice7 *d) {
    g_frames++;
    return real_BeginScene(d);
}
static HRESULT STDMETHODCALLTYPE watch_EndScene(IDirect3DDevice7 *d) {
    if (g_frames <= 3 || (g_frames % 60) == 0)
        log_line("end_scene frames=%lu draws=%lu indexed=%lu vb=%lu clear=%lu texsets=%lu states=%lu",
                 g_frames, g_draws, g_indexed, g_vb_draws, g_clear, g_textures, g_states);
    return real_EndScene(d);
}
static HRESULT STDMETHODCALLTYPE watch_Clear(IDirect3DDevice7 *d, DWORD count, D3DRECT *rects, DWORD flags, D3DCOLOR color, D3DVALUE z, DWORD stencil) {
    g_clear++;
    if (g_clear < 30)
        log_line("clear count=%lu flags=%#lx color=%#lx z=%g rect0=%ld,%ld-%ld,%ld", count, flags, color, z,
                 rects ? rects[0].x1 : 0, rects ? rects[0].y1 : 0, rects ? rects[0].x2 : 0, rects ? rects[0].y2 : 0);
    return real_Clear(d, count, rects, flags, color, z, stencil);
}
static HRESULT STDMETHODCALLTYPE watch_SetRenderState(IDirect3DDevice7 *d, D3DRENDERSTATETYPE s, DWORD v) {
    g_states++;
    if (g_states < 40)
        log_line("set_render_state %d=%#lx", (int)s, v);
    return real_SetRenderState(d, s, v);
}
static HRESULT STDMETHODCALLTYPE watch_SetTexture(IDirect3DDevice7 *d, DWORD stage, IDirectDrawSurface7 *s) {
    g_textures++;
    if (g_textures < 40)
        log_line("set_texture stage=%lu surface=%p", stage, s);
    return real_SetTexture(d, stage, s);
}
static HRESULT STDMETHODCALLTYPE watch_SetTransform(IDirect3DDevice7 *d, D3DTRANSFORMSTATETYPE s, D3DMATRIX *m) {
    if (g_states < 80)
        log_line("set_transform %d m=[%.4f %.4f %.4f %.4f | %.4f %.4f %.4f %.4f | %.4f %.4f %.4f %.4f | %.4f %.4f %.4f %.4f]",
                 (int)s, m->_11, m->_12, m->_13, m->_14, m->_21, m->_22, m->_23, m->_24,
                 m->_31, m->_32, m->_33, m->_34, m->_41, m->_42, m->_43, m->_44);
    return real_SetTransform(d, s, m);
}
static HRESULT STDMETHODCALLTYPE watch_SetViewport(IDirect3DDevice7 *d, D3DVIEWPORT7 *vp) {
    log_line("set_viewport x=%lu y=%lu w=%lu h=%lu minz=%g maxz=%g", vp->dwX, vp->dwY, vp->dwWidth, vp->dwHeight, vp->dvMinZ, vp->dvMaxZ);
    return real_SetViewport(d, vp);
}
static HRESULT STDMETHODCALLTYPE watch_SetTextureStageState(IDirect3DDevice7 *d, DWORD stage, D3DTEXTURESTAGESTATETYPE t, DWORD v) {
    if (g_states < 80) log_line("set_tss %lu %d %#lx", stage, (int)t, v);
    return real_SetTextureStageState(d, stage, t, v);
}
static HRESULT STDMETHODCALLTYPE watch_DrawPrimitive(IDirect3DDevice7 *d, D3DPRIMITIVETYPE prim, DWORD fvf, void *v, DWORD count, DWORD flags) {
    g_draws++;
    if (g_reported_draws < 12) {
        g_reported_draws++;
        log_line("DrawPrimitive prim=%d fvf=%#lx count=%lu flags=%#lx ptr=%p", (int)prim, fvf, count, flags, v);
    }
    return real_DrawPrimitive(d, prim, fvf, v, count, flags);
}
static HRESULT STDMETHODCALLTYPE watch_DrawIndexedPrimitive(IDirect3DDevice7 *d, D3DPRIMITIVETYPE prim, DWORD fvf, void *v, DWORD vcount, WORD *idx, DWORD icount, DWORD flags) {
    g_indexed++;
    if (g_reported_draws < 12) {
        g_reported_draws++;
        log_line("DrawIndexedPrimitive prim=%d fvf=%#lx vcount=%lu icount=%lu flags=%#lx ptr=%p idx=%p", (int)prim, fvf, vcount, icount, flags, v, idx);
    }
    return real_DrawIndexedPrimitive(d, prim, fvf, v, vcount, idx, icount, flags);
}
static HRESULT STDMETHODCALLTYPE watch_DrawPrimitiveVB(IDirect3DDevice7 *d, D3DPRIMITIVETYPE prim, struct IDirect3DVertexBuffer7 *vb, DWORD start, DWORD count, DWORD flags) {
    g_vb_draws++;
    if (g_reported_draws < 12) { g_reported_draws++; log_line("DrawPrimitiveVB prim=%d vb=%p start=%lu count=%lu flags=%#lx", (int)prim, vb, start, count, flags); }
    return real_DrawPrimitiveVB(d, prim, vb, start, count, flags);
}
static HRESULT STDMETHODCALLTYPE watch_DrawIndexedPrimitiveVB(IDirect3DDevice7 *d, D3DPRIMITIVETYPE prim, struct IDirect3DVertexBuffer7 *vb, DWORD start, DWORD vcount, WORD *idx, DWORD icount, DWORD flags) {
    g_vb_draws++;
    if (g_reported_draws < 12) { g_reported_draws++; log_line("DrawIndexedPrimitiveVB prim=%d vb=%p start=%lu vcount=%lu icount=%lu flags=%#lx", (int)prim, vb, start, vcount, icount, flags); }
    return real_DrawIndexedPrimitiveVB(d, prim, vb, start, vcount, idx, icount, flags);
}
static HRESULT STDMETHODCALLTYPE watch_DrawPrimitiveStrided(IDirect3DDevice7 *d, D3DPRIMITIVETYPE prim, DWORD fvf, D3DDRAWPRIMITIVESTRIDEDDATA *sd, DWORD count, DWORD flags) {
    g_strided++;
    if (g_reported_draws < 12) { g_reported_draws++; log_line("DrawPrimitiveStrided prim=%d fvf=%#lx count=%lu flags=%#lx", (int)prim, fvf, count, flags); }
    return real_DrawPrimitiveStrided(d, prim, fvf, sd, count, flags);
}
static HRESULT STDMETHODCALLTYPE watch_DrawIndexedPrimitiveStrided(IDirect3DDevice7 *d, D3DPRIMITIVETYPE prim, DWORD fvf, D3DDRAWPRIMITIVESTRIDEDDATA *sd, DWORD vcount, WORD *idx, DWORD icount, DWORD flags) {
    g_strided++;
    if (g_reported_draws < 12) { g_reported_draws++; log_line("DrawIndexedPrimitiveStrided prim=%d fvf=%#lx count=%lu icount=%lu flags=%#lx", (int)prim, fvf, vcount, icount, flags); }
    return real_DrawIndexedPrimitiveStrided(d, prim, fvf, sd, vcount, idx, icount, flags);
}

#define VSLOT(obj, type, method, replacement, origvar) do { \
    void **slot = (void **)&(obj)->lpVtbl->method; \
    origvar = (type)patch_slot(slot, (void *)(replacement)); \
} while (0)

static void hook_device(IDirect3DDevice7 *dev) {
    if (dev->lpVtbl->DrawPrimitive == watch_DrawPrimitive) {
        log_line("device7 vtbl already hooked, skipping");
        return;
    }
    VSLOT(dev, BeginScene7_fn, BeginScene, watch_BeginScene, real_BeginScene);
    VSLOT(dev, EndScene7_fn, EndScene, watch_EndScene, real_EndScene);
    VSLOT(dev, Clear7_fn, Clear, watch_Clear, real_Clear);
    VSLOT(dev, SetRenderState7_fn, SetRenderState, watch_SetRenderState, real_SetRenderState);
    VSLOT(dev, SetTexture7_fn, SetTexture, watch_SetTexture, real_SetTexture);
    VSLOT(dev, SetTransform7_fn, SetTransform, watch_SetTransform, real_SetTransform);
    VSLOT(dev, SetViewport7_fn, SetViewport, watch_SetViewport, real_SetViewport);
    VSLOT(dev, SetTextureStageState7_fn, SetTextureStageState, watch_SetTextureStageState, real_SetTextureStageState);
    VSLOT(dev, DrawPrimitive7_fn, DrawPrimitive, watch_DrawPrimitive, real_DrawPrimitive);
    VSLOT(dev, DrawIndexedPrimitive7_fn, DrawIndexedPrimitive, watch_DrawIndexedPrimitive, real_DrawIndexedPrimitive);
    VSLOT(dev, DrawPrimitiveVB7_fn, DrawPrimitiveVB, watch_DrawPrimitiveVB, real_DrawPrimitiveVB);
    VSLOT(dev, DrawIndexedPrimitiveVB7_fn, DrawIndexedPrimitiveVB, watch_DrawIndexedPrimitiveVB, real_DrawIndexedPrimitiveVB);
    VSLOT(dev, DrawPrimitiveStrided7_fn, DrawPrimitiveStrided, watch_DrawPrimitiveStrided, real_DrawPrimitiveStrided);
    VSLOT(dev, DrawIndexedPrimitiveStrided7_fn, DrawIndexedPrimitiveStrided, watch_DrawIndexedPrimitiveStrided, real_DrawIndexedPrimitiveStrided);
    log_line("device hooked %p; vtbl now watches DrawPrimitive etc", dev);
}

static HRESULT STDMETHODCALLTYPE watch_CreateDevice(IDirect3D7 *d3d, REFCLSID clsid, IDirectDrawSurface7 *surface, IDirect3DDevice7 **out) {
    log_line("CreateDevice called d3d=%p surface=%p", d3d, surface);
    HRESULT hr = real_CreateDevice(d3d, clsid, surface, out);
    log_line("CreateDevice hr=%#lx out=%p", hr, out ? *out : NULL);
    if (SUCCEEDED(hr) && out && *out) hook_device(*out);
    return hr;
}

/* ---- IDirect3D3 / IDirect3DDevice3 (the pre-D3D7 immediate path) ---- */
typedef HRESULT (STDMETHODCALLTYPE *CreateDevice3_fn)(IDirect3D3 *, REFCLSID, IDirectDrawSurface4 *, IDirect3DDevice3 **, IUnknown *);
typedef HRESULT (STDMETHODCALLTYPE *DrawPrimitive3_fn)(IDirect3DDevice3 *, D3DPRIMITIVETYPE, DWORD, void *, DWORD, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *DrawIndexedPrimitive3_fn)(IDirect3DDevice3 *, D3DPRIMITIVETYPE, DWORD, void *, DWORD, WORD *, DWORD, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *SetTexture3_fn)(IDirect3DDevice3 *, DWORD, IDirect3DTexture2 *);
typedef HRESULT (STDMETHODCALLTYPE *DrawPrimitiveVB3_fn)(IDirect3DDevice3 *, D3DPRIMITIVETYPE, struct IDirect3DVertexBuffer *, DWORD, DWORD, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *DrawIndexedPrimitiveVB3_fn)(IDirect3DDevice3 *, D3DPRIMITIVETYPE, struct IDirect3DVertexBuffer *, WORD *, DWORD, DWORD);

static CreateDevice3_fn real_CreateDevice3;
static DrawPrimitive3_fn real3_DrawPrimitive;
static DrawIndexedPrimitive3_fn real3_DrawIndexedPrimitive;
static SetTexture3_fn real3_SetTexture;
static DrawPrimitiveVB3_fn real3_DrawPrimitiveVB;
static DrawIndexedPrimitiveVB3_fn real3_DrawIndexedPrimitiveVB;

static HRESULT STDMETHODCALLTYPE watch3_BeginScene(IDirect3DDevice3 *d) { g_frames++; return 0; /* replaced below by real pointer via wrapper */ }

/* Per-method device3 wrappers use the real function pointers saved from its vtable. */
static HRESULT (STDMETHODCALLTYPE *real3_BeginScene)(IDirect3DDevice3 *);
static HRESULT (STDMETHODCALLTYPE *real3_EndScene)(IDirect3DDevice3 *);
static HRESULT (STDMETHODCALLTYPE *real3_SetRenderState)(IDirect3DDevice3 *, D3DRENDERSTATETYPE, DWORD);
static HRESULT (STDMETHODCALLTYPE *real3_SetTransform)(IDirect3DDevice3 *, D3DTRANSFORMSTATETYPE, D3DMATRIX *);
static HRESULT (STDMETHODCALLTYPE *real3_SetTextureStageState)(IDirect3DDevice3 *, DWORD, D3DTEXTURESTAGESTATETYPE, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *SetCurrentViewport3_fn)(IDirect3DDevice3 *, IDirect3DViewport3 *);
typedef HRESULT (STDMETHODCALLTYPE *ViewportClear3_fn)(IDirect3DViewport3 *, DWORD, D3DRECT *, DWORD);
typedef HRESULT (STDMETHODCALLTYPE *ViewportClear2_3_fn)(IDirect3DViewport3 *, DWORD, D3DRECT *, DWORD, DWORD, D3DVALUE, DWORD);
static SetCurrentViewport3_fn real3_SetCurrentViewport;
static ViewportClear3_fn real3_ViewportClear;
static ViewportClear2_3_fn real3_ViewportClear2;

/* ---------- Wine D3D3 -> DREAMM render3d-output scene writer ---------- */
#define WINE_MAX_SCENE_CMD (4u * 1024u * 1024u)
#define WINE_MAX_TEXTURES 4096

typedef struct WineTex {
    IDirect3DTexture2 *ptr;
    unsigned long last_use;
    uint32_t w, h;
    uint8_t *pixels;   /* BGRA8, w*h*4 */
    int ok;
} WineTex;

static uint8_t g_scmd[WINE_MAX_SCENE_CMD];
static uint32_t g_scmd_len;
static int g_in_frame;
static int g_scene_overflow;
static unsigned g_scene_draws;
static unsigned g_scene_bad_draws;
static unsigned g_scene_texbytes;
static unsigned g_scene_bad_format;
static WineTex g_wtex[WINE_MAX_TEXTURES];
static int g_wtex_n = 1; /* index 0 means no texture */
static int g_cur_wtex;
static int g_frame_tex_local[WINE_MAX_TEXTURES];
static int g_frame_tex_global[WINE_MAX_TEXTURES];
static int g_frame_ntex = 1;
static uint32_t g_rs[256];
static int g_scene_accum;
static int g_scene_ready;
static char g_scene_path[1024];
static int g_scene_path_set;
static int g_scene_write_fail;
static unsigned g_clear_appended;
static unsigned g_unsupported_prim;

static void cap_put(const void *p, size_t n) {
    if (g_scene_overflow) return;
    if ((size_t)g_scmd_len + n > sizeof(g_scmd)) { g_scene_overflow = 1; return; }
    memcpy(g_scmd + g_scmd_len, p, n);
    g_scmd_len += (uint32_t)n;
}
static void cap_u32(uint32_t v) { cap_put(&v, 4); }

static void cap_op3(void) {
    uint8_t r[44];
    ZeroMemory(r, sizeof(r));
    uint32_t w = 3, sw = 640, sh = 480;
    memcpy(r, &w, 4); memcpy(r + 4, &sw, 4); memcpy(r + 8, &sh, 4);
    cap_put(r, 44);
}

static void cap_state(void) {
    uint8_t r[36];
    ZeroMemory(r, sizeof(r));
    uint32_t w = 6;
    memcpy(r, &w, 4);
    uint8_t *p = r + 4;
    int zfunc = 7; /* D3DCMP_ALWAYS - 1 is our decoder's neutral value */
    int afunc = 7;
    if (g_rs[7]) { int z = (int)g_rs[23] - 1; if (z >= 0 && z <= 7) zfunc = z; }
    if (g_rs[15]) { int a = (int)g_rs[25] - 1; if (a >= 0 && a <= 7) afunc = a; }
    p[2] = (uint8_t)(g_rs[26] ? 1 : 0); /* dither */
    p[3] = (uint8_t)(g_rs[27] ? 1 : 0); /* alpha blend enable */
    p[4] = (uint8_t)(g_rs[14] ? 1 : 0); /* z write */
    p[9] = (uint8_t)(g_rs[24] & 255);   /* alpha ref */
    p[10] = (uint8_t)zfunc;
    p[11] = (uint8_t)afunc;
    p[12] = (uint8_t)g_rs[19];          /* src blend */
    p[13] = (uint8_t)g_rs[20];          /* dest blend */
    p[14] = (uint8_t)g_rs[22];          /* cull mode */
    cap_put(r, 36);
}

static void cap_op7(int tex) {
    uint8_t r[20];
    ZeroMemory(r, sizeof(r));
    uint32_t w = 7, t = (uint32_t)tex;
    memcpy(r, &w, 4);
    memcpy(r + 16, &t, 4);
    cap_put(r, 20);
}

static void cap_vertex(unsigned slot, const float *xy, const uint32_t *diff,
                       const uint32_t *spec, const float *uv) {
    uint8_t r[36];
    ZeroMemory(r, sizeof(r));
    uint32_t w = 9u | (slot << 16);
    memcpy(r, &w, 4);
    memcpy(r + 4, xy, 16);
    memcpy(r + 20, diff, 4);
    memcpy(r + 24, spec, 4);
    memcpy(r + 28, uv, 8);
    cap_put(r, 36);
}

static int scene_frame_tex(int gid) {
    if (gid == 0) return 0;
    if (gid < 0 || gid >= g_wtex_n) {
        g_scene_overflow = 1; /* never substitute white for an exhausted cache */
        return 0;
    }
    g_wtex[gid].last_use = g_frames;
    if (g_frame_tex_local[gid] >= 0) return g_frame_tex_local[gid];
    if (g_frame_ntex >= WINE_MAX_TEXTURES) { g_scene_overflow = 1; return 0; }
    int idx = g_frame_ntex++;
    g_frame_tex_global[idx] = gid;
    g_frame_tex_local[gid] = idx;
    return idx;
}

static unsigned expand_channel(unsigned v, int bits) {
    if (bits >= 8) return v & 255;
    if (bits <= 0) return 0;
    /* Racer's model textures use X1R5G5B5; the 1-bit alpha flag means
       opaque (255), not half transparent. */
    if (bits == 1) return v ? 255 : 0;
    return (v << (8 - bits)) | (v >> (2 * bits - 8));
}

static int tex_get_bgra(IDirect3DTexture2 *t, WineTex *r) {
    IDirectDrawSurface4 *surf = NULL;
    HRESULT qhr = IDirect3DTexture2_QueryInterface(t, &IID_IDirectDrawSurface4, (void **)&surf);
    if (FAILED(qhr) || !surf) { log_line("TEX %p QI surface failed hr=%#lx", t, qhr); return 0; }
    DDSURFACEDESC2 sd;
    ZeroMemory(&sd, sizeof(sd));
    sd.dwSize = sizeof(sd);
    HRESULT lhr = IDirectDrawSurface4_Lock(surf, NULL, &sd, DDLOCK_READONLY | DDLOCK_WAIT, NULL);
    if (FAILED(lhr) || !sd.lpSurface) {
        log_line("TEX %p lock failed hr=%#lx w=%lu h=%lu", t, lhr, sd.dwWidth, sd.dwHeight);
        IDirectDrawSurface4_Release(surf);
        return 0;
    }
    uint32_t w = sd.dwWidth, h = sd.dwHeight;
    DDPIXELFORMAT *pf = &sd.ddpfPixelFormat;
    int bits = (int)pf->dwRGBBitCount;
    int okfmt = 0, rb = 0, gb = 0, bb = 0, ab = 0;
    if (bits == 16 || bits == 32) {
        uint32_t rm = pf->dwRBitMask, gm = pf->dwGBitMask, bm = pf->dwBBitMask, am = pf->dwRGBAlphaBitMask;
        if (rm && gm && bm) {
            for (uint32_t m = rm; !(m & 1); m >>= 1) rb++;
            for (uint32_t m = gm; !(m & 1); m >>= 1) gb++;
            for (uint32_t m = bm; !(m & 1); m >>= 1) bb++;
            if (am) for (uint32_t m = am; !(m & 1); m >>= 1) ab++;
            int rbits = 0, gbits = 0, bbits = 0, abits = 0;
            for (uint32_t m = rm; m; m >>= 1) rbits += (int)(m & 1);
            for (uint32_t m = gm; m; m >>= 1) gbits += (int)(m & 1);
            for (uint32_t m = bm; m; m >>= 1) bbits += (int)(m & 1);
            for (uint32_t m = am; m; m >>= 1) abits += (int)(m & 1);
            if (rbits >= 4 && gbits >= 4 && bbits >= 4 && w && h && w <= 8192 && h <= 8192) {
                r->pixels = (uint8_t *)malloc((size_t)w * h * 4);
                if (!r->pixels) { log_line("TEX %p malloc %ux%u failed", t, w, h); IDirectDrawSurface4_Unlock(surf, NULL); IDirectDrawSurface4_Release(surf); return 0; }
                for (uint32_t y = 0; y < h; y++) {
                    const uint8_t *row = (const uint8_t *)sd.lpSurface + (size_t)y * sd.lPitch;
                    for (uint32_t x = 0; x < w; x++) {
                        uint32_t v = (bits == 16) ? ((const uint16_t *)row)[x] : ((const uint32_t *)row)[x];
                        uint32_t rr = expand_channel((v & rm) >> rb, rbits);
                        uint32_t gg = expand_channel((v & gm) >> gb, gbits);
                        uint32_t bbb = expand_channel((v & bm) >> bb, bbits);
                        uint32_t aa = am ? expand_channel((v & am) >> ab, abits) : 255;
                        uint32_t out = bbb | (gg << 8) | (rr << 16) | (aa << 24);
                        memcpy(r->pixels + ((size_t)y * w + x) * 4, &out, 4);
                    }
                }
                r->w = w; r->h = h; r->ok = 1; okfmt = 1;
            }
        }
    }
    IDirectDrawSurface4_Unlock(surf, NULL);
    IDirectDrawSurface4_Release(surf);
    if (!okfmt) {
        log_line("TEX %p UNSUPPORTED %ux%u bits=%d masks r=%#lx g=%#lx b=%#lx a=%#lx flags=%#lx",
                 t, w, h, bits, pf->dwRBitMask, pf->dwGBitMask, pf->dwBBitMask,
                 pf->dwRGBAlphaBitMask, pf->dwFlags);
        g_scene_bad_format++;
    }
    return okfmt;
}

static void wtex_release(int i) {
    WineTex old = g_wtex[i];
    g_wtex[i] = (WineTex){0};
    free(old.pixels);
    IDirect3DTexture2_Release(old.ptr);
}

/* Only compact between frames, before rebuilding both texture index maps.
   Keep the bound texture even if the game never calls SetTexture again. */
static void wtex_prune(void) {
    int next = 1;
    for (int i = 1; i < g_wtex_n; ++i) {
        if (i != g_cur_wtex && g_frames - g_wtex[i].last_use >= 120) {
            wtex_release(i);
            continue;
        }
        if (next != i) {
            g_wtex[next] = g_wtex[i];
            g_wtex[i] = (WineTex){0};
        }
        if (i == g_cur_wtex) g_cur_wtex = next;
        ++next;
    }
    if (next < g_wtex_n)
        log_line("WINE_TEX prune frame=%lu released=%d live=%d", g_frames, g_wtex_n-next, next-1);
    g_wtex_n = next;
}

static int wtex_get(IDirect3DTexture2 *t) {
    if (!t) return 0;
    for (int i = 1; i < g_wtex_n; ++i) {
        if (g_wtex[i].ptr == t) {
            g_wtex[i].last_use = g_frames;
            return i;
        }
    }

    int i = g_wtex_n;
    if (i < WINE_MAX_TEXTURES) {
        ++g_wtex_n;
    } else {
        /* A scene change can fill the cache before the next prune. Never
           evict pixels referenced by commands awaiting serialization. */
        i = 0;
        for (int j = 1; j < g_wtex_n; ++j) {
            if (g_in_frame && g_frame_tex_local[j] >= 0) continue;
            if (!i || g_frames - g_wtex[j].last_use > g_frames - g_wtex[i].last_use)
                i = j;
        }
        if (!i) {
            log_line("WINE_TEX frame=%lu all slots pinned", g_frames);
            return -1;
        }
        wtex_release(i);
    }
    g_wtex[i].ptr = t;
    g_wtex[i].last_use = g_frames;
    IDirect3DTexture2_AddRef(t);
    int ok = tex_get_bgra(t, &g_wtex[i]);
    log_line("WINE_TEX %d ptr=%p %ux%u ok=%d bytes=%u", i, t, g_wtex[i].w, g_wtex[i].h, ok,
             g_wtex[i].w * g_wtex[i].h * 4);
    return i;
}

static void cap_init(void) {
    if (!g_scene_path_set) {
        DWORD n = GetEnvironmentVariableA("ROGURE_WINE_SCENE_OUT", g_scene_path, sizeof(g_scene_path));
        if (!n || n >= sizeof(g_scene_path)) strcpy(g_scene_path, "rogue_wine_scene.bin");
        g_scene_path_set = 1;
        log_line("scene output: %s", g_scene_path);
    }
}

static int cap_begin(void) {
    cap_init();
    if (g_frames % 120 == 0) wtex_prune();
    g_in_frame = 1;
    g_scmd_len = 0;
    g_scene_overflow = 0;
    g_scene_draws = 0;
    g_scene_bad_draws = 0;
    g_scene_texbytes = 0;
    g_clear_appended = 0;
    g_frame_ntex = 1;
    g_frame_tex_global[0] = 0;
    memset(g_frame_tex_local, 0xff, sizeof(g_frame_tex_local));
    cap_op3();
    return 1;
}

static void cap_clear2(unsigned flags, unsigned color, float z, long x0, long y0, long x1, long y1) {
    if (!g_in_frame) return;
    uint8_t r[32];
    ZeroMemory(r, sizeof(r));
    uint32_t w = 10;
    memcpy(r, &w, 4);
    r[4] = (uint8_t)((flags & D3DCLEAR_TARGET) ? 1 : 0);
    r[5] = (uint8_t)((flags & D3DCLEAR_ZBUFFER) ? 1 : 0);
    uint32_t c = (uint32_t)color;
    float zz = z;
    int32_t xx0 = (int32_t)x0, yy0 = (int32_t)y0, xx1 = (int32_t)x1, yy1 = (int32_t)y1;
    memcpy(r + 8, &c, 4);
    memcpy(r + 12, &zz, 4);
    memcpy(r + 16, &xx0, 4); memcpy(r + 20, &yy0, 4);
    memcpy(r + 24, &xx1, 4); memcpy(r + 28, &yy1, 4);
    cap_put(r, 32);
    g_clear_appended++;
}

static void cap_draw(D3DPRIMITIVETYPE prim, DWORD fvf, const void *vertices, DWORD count) {
    if (!g_in_frame || !vertices || !count) return;
    if (fvf != 0x1c4u) {
        if (g_scene_bad_draws < 5)
            log_line("CAPTURE unsupported fvf=%#lx prim=%d count=%lu", fvf, (int)prim, count);
        g_scene_bad_draws++;
        return;
    }
    if (count > 4096) { g_scene_bad_draws++; return; }
    int dp;
    switch (prim) {
        case D3DPT_POINTLIST: dp = 0; break;
        case D3DPT_LINELIST: dp = 1; break;
        case D3DPT_LINESTRIP: dp = 2; break;
        case D3DPT_TRIANGLELIST: dp = 3; break;
        case D3DPT_TRIANGLEFAN: dp = 4; break; /* decoder expands DREAMM code 4 as a fan */
        default:
            if (g_unsupported_prim < 5) log_line("CAPTURE unsupported prim=%d fvf=%#lx count=%lu", (int)prim, fvf, count);
            g_unsupported_prim++; g_scene_bad_draws++; return;
    }
    cap_state();
    int lt = scene_frame_tex(g_cur_wtex);
    cap_op7(lt);
    const uint8_t *vp = (const uint8_t *)vertices;
    for (DWORD k = 0; k < count; k++) {
        const uint8_t *p = vp + (size_t)k * 32;
        cap_vertex(k, (const float *)(p + 0), (const uint32_t *)(p + 16),
                   (const uint32_t *)(p + 20), (const float *)(p + 24));
    }
    uint32_t dw = 11u | ((uint32_t)dp << 8) | (count << 16);
    cap_u32(dw);
    g_scene_draws++;
}

static void cap_draw_indexed(D3DPRIMITIVETYPE prim, DWORD fvf, const void *vertices,
                             DWORD vcount, const WORD *indices, DWORD icount) {
    if (!g_in_frame || !vertices || !indices || !vcount || !icount) return;
    if (fvf != 0x1c4u) {
        if (g_scene_bad_draws < 5)
            log_line("CAPTURE unsupported indexed fvf=%#lx prim=%d count=%lu", fvf, (int)prim, icount);
        g_scene_bad_draws++;
        return;
    }
    if (vcount > 4096 || icount > 4096) { g_scene_bad_draws++; return; }
    int dp;
    switch (prim) {
        case D3DPT_POINTLIST: dp = 0; break;
        case D3DPT_LINELIST: dp = 1; break;
        case D3DPT_LINESTRIP: dp = 2; break;
        case D3DPT_TRIANGLELIST: dp = 3; break;
        case D3DPT_TRIANGLEFAN: dp = 4; break;
        default:
            if (g_unsupported_prim < 5) log_line("CAPTURE unsupported indexed prim=%d fvf=%#lx count=%lu", (int)prim, fvf, icount);
            g_unsupported_prim++; g_scene_bad_draws++; return;
    }
    cap_state();
    int lt = scene_frame_tex(g_cur_wtex);
    cap_op7(lt);
    const uint8_t *vp = (const uint8_t *)vertices;
    for (DWORD k = 0; k < icount; k++) {
        if (indices[k] >= vcount) {
            log_line("CAPTURE indexed out of range idx=%u vcount=%lu", (unsigned)indices[k], vcount);
            g_scene_bad_draws++;
            return;
        }
        const uint8_t *p = vp + (size_t)indices[k] * 32;
        cap_vertex(k, (const float *)(p + 0), (const uint32_t *)(p + 16),
                   (const uint32_t *)(p + 20), (const float *)(p + 24));
    }
    uint32_t dw = 11u | ((uint32_t)dp << 8) | (icount << 16);
    cap_u32(dw);
    g_scene_draws++;
}

static int write_scene_file(void) {
    if (!g_scene_path_set) cap_init();
    char tmp[1100];
    snprintf(tmp, sizeof(tmp), "%s.tmp", g_scene_path);
    FILE *f = fopen(tmp, "wb");
    if (!f) { if (g_scene_write_fail < 5) { g_scene_write_fail++; log_line("scene fopen failed: %s", tmp); } return 0; }
    int ok = 1;
    static const char magic[16] = "render3d-output";
    uint32_t ver = 0x101, ntex = (uint32_t)g_frame_ntex;
    uint8_t flags = 1;
    ok &= fwrite(magic, 1, 16, f) == 16;
    ok &= fwrite(&ver, 4, 1, f) == 1;
    ok &= fwrite(&flags, 1, 1, f) == 1;
    uint32_t zero = 0;
    ok &= fwrite(&zero, 4, 1, f) == 1; /* cmd length placeholder */
    ok &= fwrite(g_scmd, 1, g_scmd_len, f) == g_scmd_len;
    long pos = ftell(f);
    fseek(f, 21, SEEK_SET);
    fwrite(&g_scmd_len, 4, 1, f);
    fseek(f, pos, SEEK_SET);
    fwrite(&ntex, 4, 1, f);
    for (uint32_t j = 0; j < ntex; j++) {
        int gid = g_frame_tex_global[j];
        if (gid <= 0 || gid >= g_wtex_n || !g_wtex[gid].ok) {
            uint32_t z = 0;
            ok &= fwrite(&z, 4, 1, f) == 1;
            continue;
        }
        WineTex *t = &g_wtex[gid];
        ok &= fwrite(&t->w, 4, 1, f) == 1;
        ok &= fwrite(&t->h, 4, 1, f) == 1;
        size_t nb = (size_t)t->w * t->h * 4;
        ok &= fwrite(t->pixels, 1, nb, f) == nb;
        g_scene_texbytes += (unsigned)nb;
    }
    if (fclose(f) != 0) ok = 0;
    if (!ok) { g_scene_write_fail++; return 0; }
    if (!MoveFileExA(tmp, g_scene_path, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
        if (g_scene_write_fail < 5) log_line("scene rename failed err=%lu", GetLastError());
        g_scene_write_fail++;
        return 0;
    }
    return 1;
}

static int g_shm_state;
static int shm_init(void);
static int shm_write_scene(void);

static void cap_end(void) {
    if (!g_in_frame) return;
    g_in_frame = 0;
    int valid = g_scene_draws > 0 && !g_scene_overflow && !g_scene_bad_draws;
    if (valid) {
        if (g_shm_state < 0) shm_init();
        if (g_shm_state == 1) shm_write_scene();
        else write_scene_file();
    }
    if (g_frames <= 3 || (g_frames % 60) == 0 || g_scene_overflow)
        log_line("WINE_SCENE frame=%lu draws=%u cmd=%u tex_used=%d texbytes=%u clears=%u overflow=%d baddraws=%u wrote=%d",
                 g_frames, g_scene_draws, g_scmd_len, g_frame_ntex - 1, g_scene_texbytes,
                 g_clear_appended, g_scene_overflow, g_scene_bad_draws, valid ? 1 : 0);
}


/* ---- shared-memory scene mailbox (64 MB) ---- */
#define WINE_SHM_BYTES (64u * 1024u * 1024u)
static HANDLE g_shm_file, g_shm_map;
static uint8_t *g_shm;
static int g_shm_state = -1; /* -1 unknown, 0 use files, 1 shared memory */
static unsigned long g_shm_writes, g_shm_drops;

static int shm_init(void) {
    char path[1024];
    DWORD n = GetEnvironmentVariableA("ROGURE_WINE_SCENE_SHM", path, sizeof(path));
    if (!n || n >= sizeof(path)) { g_shm_state = 0; return 0; }
    g_shm_file = CreateFileA(path, GENERIC_READ | GENERIC_WRITE,
                             FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                             OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (g_shm_file == INVALID_HANDLE_VALUE) {
        log_line("SHM open failed err=%lu path=%s", GetLastError(), path);
        g_shm_state = 0; return 0;
    }
    g_shm_map = CreateFileMappingA(g_shm_file, NULL, PAGE_READWRITE, 0, 0, NULL);
    if (!g_shm_map) { log_line("SHM mapping failed err=%lu", GetLastError()); g_shm_state = 0; return 0; }
    g_shm = (uint8_t *)MapViewOfFile(g_shm_map, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    if (!g_shm) { log_line("SHM view failed err=%lu", GetLastError()); g_shm_state = 0; return 0; }
    g_shm_state = 1;
    log_line("SHM mapped %s", path);
    return 1;
}
static void shm_u32(uint8_t **pp, uint32_t v) { memcpy(*pp, &v, 4); *pp += 4; }

static int shm_write_scene(void) {
    if (!g_shm) return 0;
    volatile uint32_t *seqp = (volatile uint32_t *)(g_shm + 8);
    volatile uint32_t *ackp = (volatile uint32_t *)(g_shm + 12);
    uint32_t seq = *seqp;
    if (seq != *ackp) { g_shm_drops++; return 0; } /* host has not consumed the last frame */
    size_t total = 25 + (size_t)g_scmd_len + 4;
    for (int j = 0; j < g_frame_ntex; j++) {
        int gid = g_frame_tex_global[j];
        if (gid <= 0 || gid >= g_wtex_n || !g_wtex[gid].ok) total += 4;
        else total += 8 + (size_t)g_wtex[gid].w * g_wtex[gid].h * 4;
    }
    if (total > WINE_SHM_BYTES - 64) { log_line("SHM scene too large %zu", total); g_shm_drops++; return 0; }
    *seqp = seq + 1; /* odd: writer owns the mailbox */
    MemoryBarrier();
    uint8_t *p = g_shm + 64;
    static const char magic[16] = "render3d-output";
    memcpy(p, magic, 16); p += 16;
    shm_u32(&p, 0x101);
    *p++ = 1;
    shm_u32(&p, g_scmd_len);
    memcpy(p, g_scmd, g_scmd_len); p += g_scmd_len;
    shm_u32(&p, (uint32_t)g_frame_ntex);
    for (int j = 0; j < g_frame_ntex; j++) {
        int gid = g_frame_tex_global[j];
        if (gid <= 0 || gid >= g_wtex_n || !g_wtex[gid].ok) { shm_u32(&p, 0); continue; }
        WineTex *t = &g_wtex[gid];
        shm_u32(&p, t->w); shm_u32(&p, t->h);
        size_t nb = (size_t)t->w * t->h * 4;
        memcpy(p, t->pixels, nb); p += nb;
    }
    uint64_t frame = (uint64_t)g_frames;
    memcpy(g_shm + 16, &frame, 8);
    *(uint32_t *)(g_shm + 24) = (uint32_t)total;
    MemoryBarrier();
    *seqp = seq + 2; /* even: published */
    g_shm_writes++;
    if (g_shm_writes == 1 || (g_shm_writes % 100) == 0)
        log_line("SHM wrote #%lu frame=%lu bytes=%zu drops=%lu", g_shm_writes, g_frames, total, g_shm_drops);
    return 1;
}

static HRESULT STDMETHODCALLTYPE watch3_ViewportClear2(IDirect3DViewport3 *vp, DWORD count, D3DRECT *rects, DWORD flags, DWORD color, D3DVALUE z, DWORD stencil) {
    if (!g_in_frame) { /* menu front-end clears outside BeginScene */
        g_frames++; cap_begin(); g_implicit_frame = 1;
        g_scene_accum = 1; g_scene_ready = 0;
        g_last_scene_ms = GetTickCount();
    }
    log_line("VP_CLEAR2 count=%lu flags=%#lx color=%#lx z=%g stencil=%#lx rect0=%ld,%ld-%ld,%ld",
             count, flags, color, z, stencil,
             rects ? rects[0].x1 : 0, rects ? rects[0].y1 : 0, rects ? rects[0].x2 : 0, rects ? rects[0].y2 : 0);
    if (rects && count) cap_clear2(flags, color, z, rects[0].x1, rects[0].y1, rects[0].x2, rects[0].y2);
    else cap_clear2(flags, color, z, 0, 0, 640, 480);
    return real3_ViewportClear2(vp, count, rects, flags, color, z, stencil);
}
static HRESULT STDMETHODCALLTYPE watch3_ViewportClear(IDirect3DViewport3 *vp, DWORD count, D3DRECT *rects, DWORD flags) {
    log_line("VP_CLEAR count=%lu flags=%#lx rect0=%ld,%ld-%ld,%ld",
             count, flags, rects ? rects[0].x1 : 0, rects ? rects[0].y1 : 0, rects ? rects[0].x2 : 0, rects ? rects[0].y2 : 0);
    return real3_ViewportClear(vp, count, rects, flags);
}
static void hook_viewport3(IDirect3DViewport3 *vp) {
    if (!vp) return;
    if (vp->lpVtbl->Clear2 == watch3_ViewportClear2) return; /* shared Wine vtable */
    VSLOT(vp, ViewportClear2_3_fn, Clear2, watch3_ViewportClear2, real3_ViewportClear2);
    VSLOT(vp, ViewportClear3_fn, Clear, watch3_ViewportClear, real3_ViewportClear);
    log_line("VIEWPORT3 hooked %p", vp);
}
static HRESULT STDMETHODCALLTYPE watch3_SetCurrentViewport(IDirect3DDevice3 *d, IDirect3DViewport3 *vp) {
    static int nlog;
    if (nlog < 5) { nlog++; log_line("SetCurrentViewport %p", vp); }
    HRESULT hr = real3_SetCurrentViewport(d, vp);
    hook_viewport3(vp);
    return hr;
}

static HRESULT STDMETHODCALLTYPE watch3_begin(IDirect3DDevice3 *d) {
    if (g_in_frame && g_implicit_frame) { /* flush a menu frame delimited by clears */
        cap_end();
        g_scene_accum = 0;
        g_scene_ready = 0;
    }
    g_implicit_frame = 0;
    if (!g_scene_accum) {
        g_frames++;
        cap_begin();
        g_scene_accum = 1;
    } else {
        /* Racer issues two BeginScene/EndScene passes per presented frame
           (for example showroom/background, then vehicle-select UI).  Keep
           both in one scene and publish only when DirectDraw flips. */
        g_in_frame = 1;
    }
    g_scene_ready = 0;
    g_last_scene_ms = GetTickCount(); return 0; /* capture-only: no Wine rasterizer */
}
static HRESULT STDMETHODCALLTYPE watch3_end(IDirect3DDevice3 *d) {
    if (g_frames <= 3 || (g_frames % 60) == 0)
        log_line("DEVICE3 end_scene frames=%lu draws=%lu indexed=%lu vb=%lu texsets=%lu states=%lu",
                 g_frames, g_draws, g_indexed, g_vb_draws, g_textures, g_states);
    HRESULT hr = 0; /* capture-only */
    if (g_in_frame) {
        g_in_frame = 0;
        g_scene_ready = 1;
    }
    g_implicit_frame = 0;
    g_last_scene_ms = GetTickCount();
    return hr;
}
static HRESULT STDMETHODCALLTYPE watch3_SetRenderState(IDirect3DDevice3 *d, D3DRENDERSTATETYPE s, DWORD v) {
    g_states++;
    if (g_states < 40) log_line("d3_rs %d=%#lx", (int)s, v);
    HRESULT hr = 0; /* capture-only */
    if ((unsigned)s < 256) g_rs[(unsigned)s] = v;
    return hr;
}
static HRESULT STDMETHODCALLTYPE watch3_SetTransform(IDirect3DDevice3 *d, D3DTRANSFORMSTATETYPE s, D3DMATRIX *m) {
    if (g_states < 80)
        log_line("d3_xf %d m=[%.4f %.4f %.4f %.4f | %.4f %.4f %.4f %.4f | %.4f %.4f %.4f %.4f | %.4f %.4f %.4f %.4f]",
                 (int)s, m->_11, m->_12, m->_13, m->_14, m->_21, m->_22, m->_23, m->_24,
                 m->_31, m->_32, m->_33, m->_34, m->_41, m->_42, m->_43, m->_44);
    return 0; /* capture-only */
}
static HRESULT STDMETHODCALLTYPE watch3_SetTextureStageState(IDirect3DDevice3 *d, DWORD stage, D3DTEXTURESTAGESTATETYPE t, DWORD v) {
    if (g_states < 80) log_line("d3_tss %lu %d %#lx", stage, (int)t, v);
    return 0; /* capture-only */
}
static HRESULT STDMETHODCALLTYPE watch3_SetTexture(IDirect3DDevice3 *d, DWORD stage, IDirect3DTexture2 *t) {
    g_textures++;
    if (g_textures < 40) log_line("d3_set_texture stage=%lu tex=%p", stage, t);
    if (stage == 0) g_cur_wtex = t ? wtex_get(t) : 0;
    return 0; /* capture-only */
}
static HRESULT STDMETHODCALLTYPE watch3_DrawPrimitive(IDirect3DDevice3 *d, D3DPRIMITIVETYPE prim, DWORD fvf, void *v, DWORD count, DWORD flags) {
    g_draws++;
    if (g_reported_draws < 20) { g_reported_draws++; log_line("d3_DrawPrimitive prim=%d fvf=%#lx count=%lu flags=%#lx ptr=%p", (int)prim, fvf, count, flags, v); }
    cap_draw(prim, fvf, v, count);
    return 0; /* capture-only: Metal draws it */
}
static HRESULT STDMETHODCALLTYPE watch3_DrawIndexedPrimitive(IDirect3DDevice3 *d, D3DPRIMITIVETYPE prim, DWORD fvf, void *v, DWORD vcount, WORD *idx, DWORD icount, DWORD flags) {
    g_indexed++;
    if (g_reported_draws < 20) { g_reported_draws++; log_line("d3_DrawIndexedPrimitive prim=%d fvf=%#lx vcount=%lu icount=%lu flags=%#lx ptr=%p idx=%p", (int)prim, fvf, vcount, icount, flags, v, idx); }
    cap_draw_indexed(prim, fvf, v, vcount, idx, icount);
    return 0; /* capture-only: Metal draws it */
}
static HRESULT STDMETHODCALLTYPE watch3_DrawPrimitiveVB(IDirect3DDevice3 *d, D3DPRIMITIVETYPE prim, struct IDirect3DVertexBuffer *vb, DWORD start, DWORD count, DWORD flags) {
    g_vb_draws++;
    if (g_reported_draws < 20) { g_reported_draws++; log_line("d3_DrawPrimitiveVB prim=%d vb=%p start=%lu count=%lu flags=%#lx", (int)prim, vb, start, count, flags); }
    return 0; /* capture-only (VB path unused) */
}
static HRESULT STDMETHODCALLTYPE watch3_DrawIndexedPrimitiveVB(IDirect3DDevice3 *d, D3DPRIMITIVETYPE prim, struct IDirect3DVertexBuffer *vb, WORD *idx, DWORD icount, DWORD flags) {
    g_vb_draws++;
    if (g_reported_draws < 20) { g_reported_draws++; log_line("d3_DrawIndexedPrimitiveVB prim=%d vb=%p icount=%lu flags=%#lx", (int)prim, vb, icount, flags); }
    return 0; /* capture-only (indexed VB path unused) */
}
typedef HRESULT (STDMETHODCALLTYPE *QueryInterface3_fn)(IDirect3DDevice3 *, REFIID, void **);
static QueryInterface3_fn real3_QueryInterface;
static HRESULT STDMETHODCALLTYPE watch3_QueryInterface(IDirect3DDevice3 *d, REFIID iid, void **out) {
    HRESULT hr = real3_QueryInterface(d, iid, out);
    if (iid) {
        const unsigned char *b = (const unsigned char *)iid;
        log_line("D3DEV3 QI iid=%02x%02x%02x%02x-%02x%02x-%02x%02x hr=%08lx out=%p", b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], hr, out ? (void *)*out : 0);
    }
    return hr;
}

static void hook_device3(IDirect3DDevice3 *dev) {
    if (dev->lpVtbl->DrawPrimitive == watch3_DrawPrimitive) {
        log_line("device3 vtbl already hooked, skipping");
        return;
    }
    VSLOT(dev, HRESULT (STDMETHODCALLTYPE *)(IDirect3DDevice3 *), BeginScene, watch3_begin, real3_BeginScene);
    VSLOT(dev, HRESULT (STDMETHODCALLTYPE *)(IDirect3DDevice3 *), EndScene, watch3_end, real3_EndScene);
    VSLOT(dev, HRESULT (STDMETHODCALLTYPE *)(IDirect3DDevice3 *, D3DRENDERSTATETYPE, DWORD), SetRenderState, watch3_SetRenderState, real3_SetRenderState);
    VSLOT(dev, HRESULT (STDMETHODCALLTYPE *)(IDirect3DDevice3 *, D3DTRANSFORMSTATETYPE, D3DMATRIX *), SetTransform, watch3_SetTransform, real3_SetTransform);
    VSLOT(dev, HRESULT (STDMETHODCALLTYPE *)(IDirect3DDevice3 *, DWORD, D3DTEXTURESTAGESTATETYPE, DWORD), SetTextureStageState, watch3_SetTextureStageState, real3_SetTextureStageState);
    VSLOT(dev, SetCurrentViewport3_fn, SetCurrentViewport, watch3_SetCurrentViewport, real3_SetCurrentViewport);
    VSLOT(dev, SetTexture3_fn, SetTexture, watch3_SetTexture, real3_SetTexture);
    VSLOT(dev, DrawPrimitive3_fn, DrawPrimitive, watch3_DrawPrimitive, real3_DrawPrimitive);
    VSLOT(dev, DrawIndexedPrimitive3_fn, DrawIndexedPrimitive, watch3_DrawIndexedPrimitive, real3_DrawIndexedPrimitive);
    VSLOT(dev, DrawPrimitiveVB3_fn, DrawPrimitiveVB, watch3_DrawPrimitiveVB, real3_DrawPrimitiveVB);
    VSLOT(dev, DrawIndexedPrimitiveVB3_fn, DrawIndexedPrimitiveVB, watch3_DrawIndexedPrimitiveVB, real3_DrawIndexedPrimitiveVB);
    VSLOT(dev, QueryInterface3_fn, QueryInterface, watch3_QueryInterface, real3_QueryInterface);
    log_line("DEVICE3 hooked %p (QueryInterface logged)", dev);
}

static HRESULT STDMETHODCALLTYPE watch_CreateDevice3(IDirect3D3 *d3d, REFCLSID clsid, IDirectDrawSurface4 *surface, IDirect3DDevice3 **out, IUnknown *outer) {
    log_line("CreateDevice3 called d3d=%p surface=%p", d3d, surface);
    HRESULT hr = real_CreateDevice3(d3d, clsid, surface, out, outer);
    log_line("CreateDevice3 hr=%#lx out=%p", hr, out ? *out : NULL);
    if (SUCCEEDED(hr) && out && *out) hook_device3(*out);
    return hr;
}

/* ---- DirectDraw primary-surface snapshots (2D menus/roster) ---- */
static IDirectDrawSurface7 *g_primary7;
static unsigned long g_snap_writes;

typedef HRESULT (STDMETHODCALLTYPE *CreateSurface7_fn)(IDirectDraw7 *, DDSURFACEDESC2 *, IDirectDrawSurface7 **, IUnknown *);
typedef HRESULT (STDMETHODCALLTYPE *CreateSurface4_fn)(IDirectDraw4 *, DDSURFACEDESC2 *, IDirectDrawSurface4 **, IUnknown *);
static CreateSurface7_fn real7_CreateSurface;
static CreateSurface4_fn real4_CreateSurface;

static int snap_mask_shift(uint32_t m) { int s = 0; while (m && !(m & 1)) { m >>= 1; s++; } return s; }
static int snap_mask_bits(uint32_t m) { int b = 0; while (m) { b += (int)(m & 1); m >>= 1; } return b; }

static uint8_t *g_snap_buf, *g_snap_last;
static size_t g_snap_cap, g_snap_lastsz;
static int g_snap_logged;
static uint32_t g_snap16_lut[65536];
static uint32_t g_snap16_rm, g_snap16_gm, g_snap16_bm, g_snap16_am;
static int g_snap16_lut_valid;

static HWND input_game_window(void); /* defined in the input section below */
static uint8_t *g_gdi_buf;
static int g_gdi_logged;
/* Try the Win32 window DC, which can contain GDI / non-DDraw UI layers that
   the raw DDraw primary Lock misses. Optional via ROGURE_WINE_SNAP_GDI=1. */
static int snap_gdi_into(uint8_t *dst, uint32_t w, uint32_t h) {
    HWND hwnd = input_game_window();
    if (!hwnd) return 0;
    HDC wdc = GetDC(hwnd);
    if (!wdc) return 0;
    RECT rc;
    GetClientRect(hwnd, &rc);
    int cw = rc.right - rc.left, ch = rc.bottom - rc.top;
    if (cw <= 0 || ch <= 0 || (uint32_t)cw > 8192 || (uint32_t)ch > 8192) { ReleaseDC(hwnd, wdc); return 0; }
    BITMAPINFO bmi;
    ZeroMemory(&bmi, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = cw; bmi.bmiHeader.biHeight = -ch;
    bmi.bmiHeader.biPlanes = 1; bmi.bmiHeader.biBitCount = 32; bmi.bmiHeader.biCompression = BI_RGB;
    void *bits = NULL;
    HDC mdc = CreateCompatibleDC(wdc);
    HBITMAP bmp = CreateDIBSection(wdc, &bmi, DIB_RGB_COLORS, &bits, NULL, 0);
    if (!mdc || !bmp || !bits) { if (bmp) DeleteObject(bmp); if (mdc) DeleteDC(mdc); ReleaseDC(hwnd, wdc); return 0; }
    HGDIOBJ old = SelectObject(mdc, bmp);
    BOOL ok = BitBlt(mdc, 0, 0, cw, ch, wdc, 0, 0, SRCCOPY);
    if (!g_gdi_logged) { g_gdi_logged = 1; log_line("SNAP GDI BitBlt %dx%d -> %d err=%lu", cw, ch, ok, GetLastError()); }
    if (ok) {
        for (int y = 0; y < ch; y++) {
            const uint8_t *row = (const uint8_t *)bits + (size_t)y * cw * 4;
            for (int x = 0; x < cw; x++) {
                size_t o = ((size_t)y * cw + x) * 4;
                dst[o] = row[x*4+2]; dst[o+1] = row[x*4+1]; dst[o+2] = row[x*4]; dst[o+3] = 255;
            }
        }
    }
    SelectObject(mdc, old); DeleteObject(bmp); DeleteDC(mdc); ReleaseDC(hwnd, wdc);
    return ok ? 1 : 0;
}

/* Publish only the latest front-buffer image without blocking DirectInput on
   file I/O. The surface itself is still read on the game's calling thread. */
typedef struct SnapJob { uint32_t w, h; size_t bytes; char path[1024]; uint8_t pixels[]; } SnapJob;
static CRITICAL_SECTION g_snap_queue_lock;
static HANDLE g_snap_event, g_snap_writer;
static SnapJob *g_snap_pending;
static LONG g_snap_write_failed;
static DWORD WINAPI snap_writer_thread(LPVOID unused) {
    (void)unused;
    for (;;) {
        WaitForSingleObject(g_snap_event, INFINITE);
        EnterCriticalSection(&g_snap_queue_lock);
        SnapJob *job = g_snap_pending;
        g_snap_pending = NULL;
        LeaveCriticalSection(&g_snap_queue_lock);
        if (!job) continue;
        char tmp[1100];
        snprintf(tmp, sizeof(tmp), "%s.tmp", job->path);
        FILE *f = fopen(tmp, "wb");
        int ok = 0;
        if (f) {
            static const char magic[8] = {'R','G','S','N','A','P','1',0};
            ok = fwrite(magic, 1, 8, f) == 8 && fwrite(&job->w, 4, 1, f) == 1 &&
                 fwrite(&job->h, 4, 1, f) == 1 && fwrite(job->pixels, 1, job->bytes, f) == job->bytes;
            if (fclose(f) != 0) ok = 0;
        }
        if (ok) ok = MoveFileExA(tmp, job->path, MOVEFILE_REPLACE_EXISTING) != 0;
        if (!ok) { DeleteFileA(tmp); InterlockedExchange(&g_snap_write_failed, 1); }
        else {
            g_snap_writes++;
            if (g_snap_writes == 1 || (g_snap_writes % 50) == 0)
                log_line("SNAP wrote #%lu %ux%u bytes=%zu", g_snap_writes, job->w, job->h, job->bytes);
        }
        free(job);
    }
}
static int snap_submit(const char *path, uint32_t w, uint32_t h, size_t bytes) {
    if (!g_snap_writer) {
        InitializeCriticalSection(&g_snap_queue_lock);
        g_snap_event = CreateEventA(NULL, FALSE, FALSE, NULL);
        if (!g_snap_event) { DeleteCriticalSection(&g_snap_queue_lock); return 0; }
        g_snap_writer = CreateThread(NULL, 0, snap_writer_thread, NULL, 0, NULL);
        if (!g_snap_writer) { CloseHandle(g_snap_event); g_snap_event = NULL; DeleteCriticalSection(&g_snap_queue_lock); return 0; }
    }
    SnapJob *job = (SnapJob *)malloc(sizeof(*job) + bytes);
    if (!job) return 0;
    job->w = w; job->h = h; job->bytes = bytes;
    snprintf(job->path, sizeof(job->path), "%s", path);
    memcpy(job->pixels, g_snap_buf, bytes);
    EnterCriticalSection(&g_snap_queue_lock);
    SnapJob *old = g_snap_pending;
    g_snap_pending = job;
    LeaveCriticalSection(&g_snap_queue_lock);
    free(old);
    SetEvent(g_snap_event);
    return 1;
}

static void snap_capture_once(void) {
    char path[1024];
    DWORD n = GetEnvironmentVariableA("ROGURE_WINE_SNAP_OUT", path, sizeof(path));
    if (!n || n >= sizeof(path)) strcpy(path, "Z:\\tmp\\rogure-wine-shared\\snap.raw");
    do {
        if (g_last_scene_ms && (DWORD)(GetTickCount() - g_last_scene_ms) < 500) return;
        IDirectDrawSurface7 *s = g_primary7;
        if (!s) return;
        DDSURFACEDESC2 sd;
        ZeroMemory(&sd, sizeof(sd));
        sd.dwSize = sizeof(sd);
        HRESULT hr = IDirectDrawSurface7_Lock(s, NULL, &sd, DDLOCK_READONLY | DDLOCK_DONOTWAIT, NULL);
        if (FAILED(hr) || !sd.lpSurface) return;
        uint32_t w = sd.dwWidth, h = sd.dwHeight, bits = sd.ddpfPixelFormat.dwRGBBitCount;
        uint32_t rm = sd.ddpfPixelFormat.dwRBitMask, gm = sd.ddpfPixelFormat.dwGBitMask;
        uint32_t bm = sd.ddpfPixelFormat.dwBBitMask, am = sd.ddpfPixelFormat.dwRGBAlphaBitMask;
        if (!g_snap_logged) {
            g_snap_logged = 1;
            log_line("SNAP primary %ux%u pitch=%ld bits=%u masks r=%#lx g=%#lx b=%#lx a=%#lx flags=%#lx",
                     w, h, sd.lPitch, bits, rm, gm, bm, am, sd.ddpfPixelFormat.dwFlags);
        }
        if ((bits == 16 || bits == 32) && rm && gm && bm && w >= 64 && h >= 48 && w <= 4096 && h <= 4096) {
            size_t nb = (size_t)w * h * 4;
            if (nb > g_snap_cap) { free(g_snap_buf); g_snap_buf = (uint8_t *)malloc(nb); g_snap_cap = g_snap_buf ? nb : 0; }
            if (g_snap_buf) {
                int rs = snap_mask_shift(rm), gs = snap_mask_shift(gm), bs = snap_mask_shift(bm), as = snap_mask_shift(am);
                int rb = snap_mask_bits(rm), gb = snap_mask_bits(gm), bb = snap_mask_bits(bm), ab = snap_mask_bits(am);
                if (bits == 16) {
                    if (!g_snap16_lut_valid || g_snap16_rm != rm || g_snap16_gm != gm
                        || g_snap16_bm != bm || g_snap16_am != am) {
                        for (uint32_t v = 0; v < 65536; v++) {
                            uint32_t rr = expand_channel((v & rm) >> rs, rb);
                            uint32_t gg = expand_channel((v & gm) >> gs, gb);
                            uint32_t bl = expand_channel((v & bm) >> bs, bb);
                            uint32_t aa = am ? expand_channel((v & am) >> as, ab) : 255;
                            g_snap16_lut[v] = rr | (gg << 8) | (bl << 16) | (aa << 24);
                        }
                        g_snap16_rm = rm; g_snap16_gm = gm; g_snap16_bm = bm; g_snap16_am = am;
                        g_snap16_lut_valid = 1;
                    }
                    for (uint32_t y = 0; y < h; y++) {
                        const uint16_t *row = (const uint16_t *)((const uint8_t *)sd.lpSurface + (ptrdiff_t)y * sd.lPitch);
                        uint32_t *out = (uint32_t *)g_snap_buf + (size_t)y * w;
                        for (uint32_t x = 0; x < w; x++) out[x] = g_snap16_lut[row[x]];
                    }
                } else {
                    for (uint32_t y = 0; y < h; y++) {
                        const uint8_t *row = (const uint8_t *)sd.lpSurface + (ptrdiff_t)y * sd.lPitch;
                        for (uint32_t x = 0; x < w; x++) {
                            uint32_t v = ((const uint32_t *)row)[x];
                            uint32_t rr = expand_channel((v & rm) >> rs, rb);
                            uint32_t gg = expand_channel((v & gm) >> gs, gb);
                            uint32_t bl = expand_channel((v & bm) >> bs, bb);
                            uint32_t aa = am ? expand_channel((v & am) >> as, ab) : 255;
                            size_t o = ((size_t)y * w + x) * 4;
                            g_snap_buf[o] = (uint8_t)rr; g_snap_buf[o + 1] = (uint8_t)gg; g_snap_buf[o + 2] = (uint8_t)bl; g_snap_buf[o + 3] = (uint8_t)aa;
                        }
                    }
                }
                IDirectDrawSurface7_Unlock(s, NULL);
                char gdi_flag[8];
                if (GetEnvironmentVariableA("ROGURE_WINE_SNAP_GDI", gdi_flag, sizeof(gdi_flag)) && gdi_flag[0] == '1') {
                    uint32_t gw = w, gh = h; (void)gw; (void)gh;
                    snap_gdi_into(g_snap_buf, w, h);
                }
                if (InterlockedExchange(&g_snap_write_failed, 0) || !g_snap_last ||
                    g_snap_lastsz != nb || memcmp(g_snap_last, g_snap_buf, nb) != 0) {
                    if (snap_submit(path, w, h, nb)) {
                        if (g_snap_lastsz != nb) {
                            free(g_snap_last);
                            g_snap_last = (uint8_t *)malloc(nb);
                            g_snap_lastsz = g_snap_last ? nb : 0;
                        }
                        if (g_snap_last) memcpy(g_snap_last, g_snap_buf, nb);
                    }
                }
                return;
            }
        }
        IDirectDrawSurface7_Unlock(s, NULL);
    } while (0);
}

/* Front-buffer menus poll DirectInput without flipping. Read back only
   on that calling thread, never from a timer in the window message pump. */
static DWORD last_flip;
static LONG capturing;
static void capture_primary(void) {
    if (InterlockedExchange(&capturing, 1)) return;
    snap_capture_once();
    InterlockedExchange(&capturing, 0);
}
static void flush_scene_for_present(void) {
    if (!g_scene_ready || !g_scene_accum || g_in_frame) return;
    g_in_frame = 1;
    cap_end();
    g_scene_accum = 0;
    g_scene_ready = 0;
}
__declspec(dllexport) void WINAPI RogurePoll(void) {
    static DWORD last_poll;
    DWORD now = GetTickCount();
    if (now - last_poll < 16 || now - last_flip < 24) return;
    last_poll = now;
    if (g_in_frame && g_implicit_frame && g_scene_draws > 0 && now - g_last_scene_ms > 120) {
        cap_end();
        g_scene_accum = 0;
        g_scene_ready = 0;
    }
    capture_primary();
}

/* Sample at presentation on the caller's thread. Wine shares interface
   vtables across surfaces, so filter by the actual primary pointer. */
#define WATCH_FLIP(N, Type) \
static Type *primary##N; \
typedef HRESULT (WINAPI *Flip##N)(Type *, Type *, DWORD); \
static Flip##N flip##N; \
typedef HRESULT (WINAPI *Blt##N)(Type *, RECT *, Type *, RECT *, DWORD, DDBLTFX *); \
static Blt##N blt##N; \
static HRESULT WINAPI copy##N(Type *self, RECT *dst, Type *src, RECT *rect, DWORD flags, DDBLTFX *fx) { \
    HRESULT hr = blt##N(self, dst, src, rect, flags, fx); \
    if (SUCCEEDED(hr) && self == primary##N) RogurePoll(); \
    return hr; \
} \
static HRESULT WINAPI present##N(Type *self, Type *target, DWORD flags) { \
    HRESULT hr = flip##N(self, target, flags); \
    if (SUCCEEDED(hr) && self == primary##N) { \
        last_flip = GetTickCount(); capture_primary(); flush_scene_for_present(); \
    } \
    return hr; \
}
WATCH_FLIP(1, IDirectDrawSurface)
WATCH_FLIP(4, IDirectDrawSurface4)
WATCH_FLIP(7, IDirectDrawSurface7)

#define INSTALL_FLIP(N, Type) do { \
    Type *iface = NULL; \
    if (SUCCEEDED(IDirectDrawSurface7_QueryInterface(s7, &IID_##Type, (void **)&iface))) { \
        primary##N = iface; \
        if (iface->lpVtbl->Flip != present##N) \
            VSLOT(iface, Flip##N, Flip, present##N, flip##N); \
        if (!getenv("ROGURE_WINE_SCENE_SHM") && iface->lpVtbl->Blt != copy##N) \
            VSLOT(iface, Blt##N, Blt, copy##N, blt##N); \
        IUnknown_Release((IUnknown *)iface); \
    } \
} while (0)

static void snap_set_primary7(IDirectDrawSurface7 *s7) {
    if (!s7) return;
    IDirectDrawSurface7_AddRef(s7);
    if (g_primary7) IDirectDrawSurface7_Release(g_primary7);
    g_primary7 = s7;
    log_line("SNAP primary set %p", s7);
    INSTALL_FLIP(1, IDirectDrawSurface);
    INSTALL_FLIP(4, IDirectDrawSurface4);
    INSTALL_FLIP(7, IDirectDrawSurface7);
}

static HRESULT STDMETHODCALLTYPE watch7_CreateSurface(IDirectDraw7 *dd, DDSURFACEDESC2 *desc, IDirectDrawSurface7 **out, IUnknown *outer) {
    HRESULT hr = real7_CreateSurface(dd, desc, out, outer);
    if (SUCCEEDED(hr) && out && *out && desc && (desc->ddsCaps.dwCaps & DDSCAPS_PRIMARYSURFACE))
        snap_set_primary7(*out);
    return hr;
}

static HRESULT STDMETHODCALLTYPE watch4_CreateSurface(IDirectDraw4 *dd, DDSURFACEDESC2 *desc, IDirectDrawSurface4 **out, IUnknown *outer) {
    HRESULT hr = real4_CreateSurface(dd, desc, out, outer);
    if (SUCCEEDED(hr) && out && *out && desc && (desc->ddsCaps.dwCaps & DDSCAPS_PRIMARYSURFACE)) {
        IDirectDrawSurface7 *s7 = NULL;
        HRESULT qhr = IDirectDrawSurface4_QueryInterface(*out, &IID_IDirectDrawSurface7, (void **)&s7);
        log_line("DD4 primary %p QI surface7 hr=%#lx -> %p", *out, qhr, s7);
        if (SUCCEEDED(qhr) && s7) { snap_set_primary7(s7); IDirectDrawSurface7_Release(s7); }
    }
    return hr;
}

typedef HRESULT (WINAPI *CreateSurface1_fn)(IDirectDraw *, DDSURFACEDESC *, IDirectDrawSurface **, IUnknown *);
static CreateSurface1_fn real1_CreateSurface;
static HRESULT WINAPI watch1_CreateSurface(IDirectDraw *dd, DDSURFACEDESC *desc, IDirectDrawSurface **out, IUnknown *outer) {
    HRESULT hr = real1_CreateSurface(dd, desc, out, outer);
    if (SUCCEEDED(hr) && out && *out && desc && (desc->ddsCaps.dwCaps & DDSCAPS_PRIMARYSURFACE)) {
        IDirectDrawSurface7 *s7 = NULL;
        if (SUCCEEDED(IDirectDrawSurface_QueryInterface(*out, &IID_IDirectDrawSurface7, (void **)&s7))) {
            snap_set_primary7(s7);
            IDirectDrawSurface7_Release(s7);
        }
    }
    return hr;
}

static void hook_ddraw_surfaces(IDirectDraw *dd) {
    if (dd->lpVtbl->CreateSurface != watch1_CreateSurface)
        VSLOT(dd, CreateSurface1_fn, CreateSurface, watch1_CreateSurface, real1_CreateSurface);
    IDirectDraw7 *dd7 = NULL;
    HRESULT hr = IDirectDraw_QueryInterface(dd, &IID_IDirectDraw7, (void **)&dd7);
    log_line("QI IDirectDraw7 hr=%#lx dd7=%p", hr, dd7);
    if (SUCCEEDED(hr) && dd7) {
        if (dd7->lpVtbl->CreateSurface != watch7_CreateSurface) {
            VSLOT(dd7, CreateSurface7_fn, CreateSurface, watch7_CreateSurface, real7_CreateSurface);
            log_line("DDraw7 CreateSurface hooked");
        } else log_line("DDraw7 CreateSurface already hooked");
        IDirectDraw7_Release(dd7);
    }
    IDirectDraw4 *dd4 = NULL;
    hr = IDirectDraw_QueryInterface(dd, &IID_IDirectDraw4, (void **)&dd4);
    log_line("QI IDirectDraw4 hr=%#lx dd4=%p", hr, dd4);
    if (SUCCEEDED(hr) && dd4) {
        if (dd4->lpVtbl->CreateSurface != watch4_CreateSurface) {
            VSLOT(dd4, CreateSurface4_fn, CreateSurface, watch4_CreateSurface, real4_CreateSurface);
            log_line("DDraw4 CreateSurface hooked");
        } else log_line("DDraw4 CreateSurface already hooked");
        IDirectDraw4_Release(dd4);
    }
}


/* ---- host input ring -> Win32 messages (keyboard, mouse, hide window) ---- */
#define WINPUT_SIZE (16u + 4096u * 32u)
#define WINPUT_KIND_KEY_DOWN 1u
#define WINPUT_KIND_KEY_UP 2u
#define WINPUT_KIND_MOUSE_MOVE 3u
#define WINPUT_KIND_MOUSE_DOWN 4u
#define WINPUT_KIND_MOUSE_UP 5u
#define WINPUT_KIND_WHEEL 6u
#define WINPUT_KIND_HIDE_WINE 7u
#define WINPUT_KIND_SHOW_WINE 8u
typedef struct { uint32_t kind, a; int32_t x, y; uint32_t data, flags, pad0, pad1; } WInputEvent;
static HANDLE g_in_thread, g_in_file, g_in_map;
static uint8_t *g_in;
static LONG g_in_started;
static HWND g_game_hwnd;
static uint32_t g_in_read;
static WPARAM g_mouse_buttons;

static BOOL CALLBACK input_enum_cb(HWND h, LPARAM lp) {
    DWORD pid = 0;
    GetWindowThreadProcessId(h, &pid);
    if (pid != GetCurrentProcessId() || !IsWindowVisible(h)) return TRUE;
    RECT r;
    if (!GetClientRect(h, &r)) return TRUE;
    LONG w = r.right - r.left, hh = r.bottom - r.top;
    if (w < 64 || hh < 64) return TRUE;
    HWND *best = (HWND *)lp;
    RECT br;
    if (!*best || !GetClientRect(*best, &br)) { *best = h; return TRUE; }
    LONG bw = br.right - br.left, bh = br.bottom - br.top;
    if (w * hh > bw * bh) *best = h;
    return TRUE;
}

static HWND input_game_window(void) {
    if (g_game_hwnd && IsWindow(g_game_hwnd)) return g_game_hwnd;
    HWND best = NULL;
    EnumWindows(input_enum_cb, (LPARAM)&best);
    g_game_hwnd = best;
    if (best) log_line("INPUT window=%p", best);
    return best;
}

static int g_input_logged;
static void input_click_pos(HWND h, int x, int y) {
    POINT pt = {x, y};
    ClientToScreen(h, &pt);
    SetCursorPos(pt.x, pt.y);
}
static void input_send_key(UINT vk, int down) {
    INPUT in;
    ZeroMemory(&in, sizeof(in));
    in.type = INPUT_KEYBOARD;
    in.ki.wVk = (WORD)vk;
    in.ki.wScan = (WORD)MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
    in.ki.dwFlags = down ? 0 : KEYEVENTF_KEYUP;
    switch (vk) {
    case VK_LEFT: case VK_UP: case VK_RIGHT: case VK_DOWN: case VK_INSERT: case VK_DELETE:
    case VK_HOME: case VK_END: case VK_PRIOR: case VK_NEXT: case VK_RCONTROL: case VK_RMENU:
        in.ki.dwFlags |= KEYEVENTF_EXTENDEDKEY; break;
    default: break;
    }
    SendInput(1, &in, sizeof(in));
}
static void input_mouse_button(UINT button, int down) {
    INPUT in;
    ZeroMemory(&in, sizeof(in));
    in.type = INPUT_MOUSE;
    if (button == 0) in.mi.dwFlags = down ? MOUSEEVENTF_LEFTDOWN : MOUSEEVENTF_LEFTUP;
    else if (button == 1) in.mi.dwFlags = down ? MOUSEEVENTF_RIGHTDOWN : MOUSEEVENTF_RIGHTUP;
    else if (button == 2) in.mi.dwFlags = down ? MOUSEEVENTF_MIDDLEDOWN : MOUSEEVENTF_MIDDLEUP;
    else return;
    SendInput(1, &in, sizeof(in));
}

static int input_is_extended_vk(UINT vk) {
    switch (vk) {
    case VK_LEFT: case VK_UP: case VK_RIGHT: case VK_DOWN: case VK_INSERT: case VK_DELETE:
    case VK_HOME: case VK_END: case VK_PRIOR: case VK_NEXT: case VK_RCONTROL: case VK_RMENU:
    case VK_DIVIDE: case VK_NUMLOCK: case VK_SNAPSHOT: case VK_LWIN: case VK_RWIN:
        return 1;
    default: return 0;
    }
}

/* Menus read WM_KEYDOWN/WM_KEYUP scan codes in their window procedure; this
 * matches the lParam a real keyboard generates (including the extended flag). */
static void input_post_key(HWND h, UINT vk, int down) {
    UINT dik = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) & 0xff;
    if (input_is_extended_vk(vk)) dik |= 0x80;
    UINT sc_for_map = (dik & 0x7f) | ((dik & 0x80) ? 0xE000u : 0);
    UINT vk2 = (UINT)MapVirtualKeyA(sc_for_map, MAPVK_VSC_TO_VK_EX);
    LPARAM lp = 1 | ((LPARAM)(dik & 0x7f) << 16) | ((dik & 0x80) ? (1LL << 24) : 0)
                | (down ? 0 : 0xC0000000);
    PostMessageW(h, down ? WM_KEYDOWN : WM_KEYUP, vk2 ? vk2 : vk, lp);
}

static LONG saved_style;
static HWND hidden_window;
static WNDPROC g_old_wndproc;
static HWND g_subclassed;
static int g_wnd_logged;
static LRESULT CALLBACK input_wndproc(HWND h, UINT msg, WPARAM wp, LPARAM lp) {
    if (g_wnd_logged < 80 && (msg == WM_KEYDOWN || msg == WM_KEYUP || msg == WM_CHAR ||
        msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP || msg == WM_ACTIVATE || msg == WM_SETFOCUS ||
        msg == WM_KILLFOCUS || msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP)) {
        g_wnd_logged++;
        log_line("WND msg=%04x wp=%lx lp=%08lx", msg, (unsigned long)wp, (unsigned long)lp);
    }
    return CallWindowProcA(g_old_wndproc, h, msg, wp, lp);
}
static void input_subclass(HWND h) {
    if (h == g_subclassed) return;
    char title[128] = {0}, cls[128] = {0};
    GetWindowTextA(h, title, sizeof(title));
    GetClassNameA(h, cls, sizeof(cls));
    log_line("INPUT window=%p title=[%s] class=[%s]", h, title, cls);
    g_old_wndproc = (WNDPROC)SetWindowLongPtrA(h, GWLP_WNDPROC, (LONG_PTR)input_wndproc);
    if (g_old_wndproc) { g_subclassed = h; log_line("INPUT subclassed wndproc old=%p", g_old_wndproc); }
    else log_line("INPUT subclass failed err=%lu", GetLastError());
}

static void input_dispatch(const WInputEvent *e) {
    HWND h = input_game_window();
    if (!h) return;
    input_subclass(h);
    if (g_input_logged < 20) {
        g_input_logged++;
        log_line("INPUT ev kind=%lu a=%lu x=%ld y=%ld fg=%p", e->kind, e->a, e->x, e->y, (void *)GetForegroundWindow());
    }
    if (e->kind >= WINPUT_KIND_KEY_DOWN && e->kind <= WINPUT_KIND_WHEEL) {
        if (hidden_window != h && IsWindowVisible(h) && GetForegroundWindow() != h) SetForegroundWindow(h);
    }
    switch (e->kind) {
    case WINPUT_KIND_KEY_DOWN:
    case WINPUT_KIND_KEY_UP:
        input_post_key(h, e->a, e->kind == WINPUT_KIND_KEY_DOWN);
        break;
    case WINPUT_KIND_MOUSE_MOVE:
    case WINPUT_KIND_MOUSE_DOWN:
    case WINPUT_KIND_MOUSE_UP:
    case WINPUT_KIND_WHEEL:
        /* Mouse is injected through DInput state only.  Do not ALSO move the
           OS pointer / SendInput buttons: the reference scripted input uses
           DInput alone, and doing both can double-apply cursor movement. */
        break;
    case WINPUT_KIND_HIDE_WINE:
        /* Wine still needs a drawable for front-buffer menu blits.
           SW_HIDE can suspend rendering and invalidate that drawable. */
        if (hidden_window == h) break;
        hidden_window = h;
        saved_style = GetWindowLongW(h, GWL_EXSTYLE);
        SetWindowLongW(h, GWL_EXSTYLE, saved_style | WS_EX_LAYERED | WS_EX_TRANSPARENT);
        SetLayeredWindowAttributes(h, 0, 0, LWA_ALPHA);
        log_line("INPUT hid game window %p", h);
        break;
    case WINPUT_KIND_SHOW_WINE:
        if (hidden_window != h) break;
        hidden_window = NULL;
        SetLayeredWindowAttributes(h, 0, 255, LWA_ALPHA);
        SetWindowLongW(h, GWL_EXSTYLE, saved_style);
        log_line("INPUT showed game window %p", h);
        break;
    default: break;
    }
}

static DWORD WINAPI input_thread_fn(LPVOID unused) {
    (void)unused;
    char path[1024];
    DWORD n = GetEnvironmentVariableA("ROGURE_WINE_INPUT_SHM", path, sizeof(path));
    if (!n || n >= sizeof(path)) return 0;
    g_in_file = CreateFileA(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                            NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (g_in_file == INVALID_HANDLE_VALUE) { log_line("INPUT open failed err=%lu", GetLastError()); return 0; }
    g_in_map = CreateFileMappingA(g_in_file, NULL, PAGE_READWRITE, 0, 0, NULL);
    g_in = g_in_map ? (uint8_t *)MapViewOfFile(g_in_map, FILE_MAP_ALL_ACCESS, 0, 0, 0) : NULL;
    if (!g_in) { log_line("INPUT map failed err=%lu", GetLastError()); return 0; }
    log_line("INPUT thread ready");
    for (;;) {
        Sleep(2);
        uint32_t wp = *(volatile uint32_t *)g_in;
        uint32_t rp = g_in_read;
        if (wp == rp) continue;
        if (wp - rp > 4096) rp = wp - 4096; /* writer overflow: keep latest */
        while (rp != wp) {
            WInputEvent ev;
            memcpy(&ev, g_in + 16 + (rp % 4096) * 32, sizeof(ev));
            rp++;
            input_dispatch(&ev);
        }
        g_in_read = rp;
        *(volatile uint32_t *)(g_in + 4) = rp;
    }
}

static void input_start(void) {
    if (InterlockedExchange(&g_in_started, 1)) return;
    g_in_thread = CreateThread(NULL, 0, input_thread_fn, NULL, 0, NULL);
    if (g_in_thread) log_line("INPUT thread started");
}

static void hook_d3d7(IDirectDraw *dd) {
    hook_ddraw_surfaces(dd);
    input_start();
    /* Scene replay is specific to the game's FVF and state conventions.
       Other DirectDraw clients retain their original renderer. */
    if (!getenv("ROGURE_WINE_SCENE_SHM") && !getenv("ROGURE_WINE_SCENE_OUT")) return;
    IDirect3D7 *d3d7 = NULL;
    HRESULT hr = IDirectDraw_QueryInterface(dd, &IID_IDirect3D7, (void **)&d3d7);
    log_line("QI IDirect3D7 hr=%#lx d3d7=%p", hr, d3d7);
    if (FAILED(hr) || !d3d7) return;
    log_line("ID3D7 vtbl=%p CreateDevice slot=%zu fn=%p",
             (void *)d3d7->lpVtbl, offsetof(IDirect3D7Vtbl, CreateDevice) / sizeof(void *),
             (void *)d3d7->lpVtbl->CreateDevice);
    if (d3d7->lpVtbl->CreateDevice == watch_CreateDevice) {
        log_line("ID3D7 vtbl already hooked, skipping");
        IDirect3D7_Release(d3d7);
        return;
    }
    VSLOT(d3d7, CreateDevice7_fn, CreateDevice, watch_CreateDevice, real_CreateDevice);
    log_line("ID3D7 patched: real_CreateDevice=%p watch=%p", (void *)real_CreateDevice, (void *)watch_CreateDevice);
    log_line("IDirect3D7 CreateDevice hooked");
    IDirect3D7_Release(d3d7);

    IDirect3D3 *d3d3 = NULL;
    hr = IDirectDraw_QueryInterface(dd, &IID_IDirect3D3, (void **)&d3d3);
    log_line("QI IDirect3D3 hr=%#lx d3d3=%p", hr, d3d3);
    if (SUCCEEDED(hr) && d3d3) {
        log_line("ID3D3 vtbl=%p CreateDevice slot=%zu fn=%p",
                 (void *)d3d3->lpVtbl, offsetof(IDirect3D3Vtbl, CreateDevice) / sizeof(void *),
                 (void *)d3d3->lpVtbl->CreateDevice);
        if (d3d3->lpVtbl->CreateDevice == watch_CreateDevice3) {
            log_line("ID3D3 vtbl already hooked, skipping");
            IDirect3D3_Release(d3d3);
            return;
        }
        VSLOT(d3d3, CreateDevice3_fn, CreateDevice, watch_CreateDevice3, real_CreateDevice3);
        log_line("ID3D3 patched: real_CreateDevice3=%p watch=%p", (void *)real_CreateDevice3, (void *)watch_CreateDevice3);
        log_line("IDirect3D3 CreateDevice hooked");
        IDirect3D3_Release(d3d3);
    }
}

__declspec(dllexport) HRESULT WINAPI DirectDrawCreate(GUID *guid, LPDIRECTDRAW *out, IUnknown *outer) {
    if (load_real()) return E_FAIL;
    log_line("DirectDrawCreate proxy guid=%p out=%p", guid, out);
    HRESULT hr = g_real_ddraw_create(guid, out, outer);
    log_line("DirectDrawCreate hr=%#lx out=%p", hr, out ? *out : NULL);
    if (SUCCEEDED(hr) && out && *out) hook_d3d7(*out);
    return hr;
}

__declspec(dllexport) HRESULT WINAPI DirectDrawCreateEx(GUID *guid, void **out, REFIID iid, IUnknown *outer) {
    if (load_real()) return E_FAIL;
    typedef HRESULT (WINAPI *CreateEx)(GUID *, void **, REFIID, IUnknown *);
    CreateEx create = (CreateEx)GetProcAddress(g_dg, "DirectDrawCreateEx");
    if (!create) return E_NOTIMPL;
    HRESULT hr = create(guid, out, iid, outer);
    if (SUCCEEDED(hr) && out && *out) {
        IDirectDraw *dd = NULL;
        if (SUCCEEDED(IUnknown_QueryInterface((IUnknown *)*out, &IID_IDirectDraw, (void **)&dd))) {
            hook_d3d7(dd);
            IDirectDraw_Release(dd);
        }
    }
    return hr;
}

__declspec(dllexport) HRESULT WINAPI DirectDrawEnumerateExA(LPDDENUMCALLBACKEXA cb, LPVOID ctx, DWORD flags) {
    if (!getenv("ROGURE_WINE_SCENE_SHM") && !getenv("ROGURE_WINE_SCENE_OUT")
        && !getenv("ROGURE_WINE_SNAP_OUT")) {
        if (load_real() || !g_real_ddraw_enum_ex_a) return E_FAIL;
        return g_real_ddraw_enum_ex_a(cb, ctx, flags);
    }
    /* Wine's wined3d enumeration intermittently crashes (page fault 0x2dc1)
       before DirectDrawCreate on this Apple-Silicon WINE build.  The game
       uses the NULL-GUID primary display anyway, so report exactly that. */
    log_line("DirectDrawEnumerateExA stub flags=%#lx cb=%p ctx=%p", flags, cb, ctx);
    if (cb) cb(NULL, (LPSTR)"Primary Display Driver", (LPSTR)"Display", ctx, NULL);
    return DD_OK;
}

__declspec(dllexport) HRESULT WINAPI DirectDrawEnumerateA(LPDDENUMCALLBACKA cb, LPVOID ctx) {
    if (!getenv("ROGURE_WINE_SCENE_SHM") && !getenv("ROGURE_WINE_SCENE_OUT")
        && !getenv("ROGURE_WINE_SNAP_OUT")) {
        if (load_real() || !g_real_ddraw_enum_a) return E_FAIL;
        return g_real_ddraw_enum_a(cb, ctx);
    }
    log_line("DirectDrawEnumerateA stub cb=%p ctx=%p", cb, ctx);
    if (cb) cb(NULL, (LPSTR)"Primary Display Driver", (LPSTR)"Display", ctx);
    return DD_OK;
}
