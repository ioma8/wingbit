// WGSL port of metal/src/replay.mm's embedded Metal shaders.
// The scene format and post parameters are unchanged.

struct PostParams {
    p0: vec4<f32>,   // bloom intensity, threshold, knee, exposure
    p1: vec4<f32>,   // saturation, contrast, vignette, sharpen
    p2: vec4<f32>,   // chroma min, chroma max, dither LSB, bloom spread
    p3: vec4<f32>,   // texel x, texel y, tone-map mix, warmth
    p4: vec4<f32>,   // chromatic aberration, streak, grain LSB, frame seed
    p5: vec4<f32>,   // lens distortion, edge softness, bokeh strength, bokeh radius
    p6: vec4<f32>,   // movie S-curve, highlight protection, spare, spare
    p7: vec4<f32>,   // AO strength, AO radius, motion blur, history valid
    p8: vec4<f32>,   // ember strength, snow strength, spare, spare
    p9: vec4<f32>,   // directional light, normal scale, specular, rim
    p10: vec4<f32>,  // shafts, clarity, clarity radius, spare
    p11: vec4<f32>,  // dust, scratch, scratch frequency, spare
    p12: vec4<f32>,  // SSGI strength, GI radius, GI blur spread, spare
};

@group(0) @binding(0) var<uniform> post: PostParams;
@group(0) @binding(1) var<uniform> ap: vec4<f32>;   // alpha test: func, reference, 0, 0
@group(0) @binding(2) var<uniform> aux: vec4<f32>;  // post-visible direction/scratch vector

@group(1) @binding(0) var scene_tex: texture_2d<f32>;
@group(1) @binding(1) var bloom_tex: texture_2d<f32>;
@group(1) @binding(2) var streak_tex: texture_2d<f32>;
@group(1) @binding(3) var bokeh_tex: texture_2d<f32>;
@group(1) @binding(4) var depth_tex: texture_depth_multisampled_2d;
@group(1) @binding(5) var hist_tex: texture_2d<f32>;
@group(1) @binding(6) var gi_tex: texture_2d<f32>;
@group(1) @binding(7) var scene_sampler: sampler;
@group(1) @binding(8) var post_sampler: sampler;

struct VIn {
    @location(0) clip: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uvrhw: vec4<f32>,
    @location(3) normal: vec4<f32>,
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) uvrhw: vec4<f32>,
    @location(2) normal: vec4<f32>,
};

@vertex
fn vs_scene(v: VIn) -> VOut {
    var o: VOut;
    o.pos = v.clip;
    o.color = v.color;
    o.uvrhw = v.uvrhw;
    o.normal = v.normal;
    return o;
}

@fragment
fn fs_scene(frag: VOut) -> @location(0) vec4<f32> {
    let uv = frag.uvrhw.xy / max(frag.uvrhw.z, 1e-8);
    let base = textureSample(scene_tex, scene_sampler, uv);
    var c = base * frag.color;
    let af = i32(ap.x);
    let threshold = ap.y * 255.0;
    var visible = true;
    if (af == 0) { visible = false; }
    else if (af == 1) { visible = base.a * 255.0 < threshold; }
    else if (af == 2) { visible = base.a * 255.0 == threshold; }
    else if (af == 3) { visible = base.a * 255.0 <= threshold; }
    else if (af == 4) { visible = base.a * 255.0 > threshold; }
    else if (af == 5) { visible = base.a * 255.0 != threshold; }
    else if (af == 6) { visible = base.a * 255.0 >= threshold; }
    if (!visible) { discard; }
    if (frag.normal.w > 0.0001) {
        let nrm = normalize(frag.normal.xyz);
        let ld = normalize(vec3<f32>(-0.35, -0.70, 0.62));
        let ndl = max(dot(nrm, ld), 0.0);
        c = vec4<f32>(c.rgb * (1.0 + frag.normal.w * (ndl - 0.65)), c.a);
        let hh = normalize(ld + vec3<f32>(0.0, 0.0, 1.0));
        let spec = pow(max(dot(nrm, hh), 0.0), 28.0);
        c = vec4<f32>(c.rgb + frag.normal.w * spec * 0.25 * vec3<f32>(1.0, 0.93, 0.80), c.a);
    }
    return vec4<f32>(c.rgb, c.a);
}

@fragment
fn fs_present(frag: VOut) -> @location(0) vec4<f32> {
    let uv = frag.uvrhw.xy / max(frag.uvrhw.z, 1e-8);
    let c = textureSample(scene_tex, scene_sampler, uv);
    return vec4<f32>(c.rgb, 1.0);
}

@vertex
fn vs_full(@builtin(vertex_index) vid: u32) -> VOut {
    let p = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var o: VOut;
    o.pos = vec4<f32>(p[vid], 0.0, 1.0);
    o.color = vec4<f32>(1.0);
    o.uvrhw = vec4<f32>(p[vid].x * 0.5 + 0.5, 0.5 - p[vid].y * 0.5, 1.0, 0.0);
    o.normal = vec4<f32>(0.0);
    return o;
}

@fragment
fn fs_bright(frag: VOut) -> @location(0) vec4<f32> {
    let uv = frag.uvrhw.xy / max(frag.uvrhw.z, 1e-8);
    let c = textureSample(scene_tex, post_sampler, uv);
    let lum = dot(c.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let chroma = max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
    let bright = smoothstep(post.p0.y - post.p0.z, post.p0.y + post.p0.z, lum);
    let colourful = smoothstep(post.p2.x, post.p2.y, chroma);
    return vec4<f32>(c.rgb * (bright * colourful), 1.0);
}

@fragment
fn fs_blur(frag: VOut) -> @location(0) vec4<f32> {
    let uv = frag.uvrhw.xy / max(frag.uvrhw.z, 1e-8);
    let d = aux.xy;
    var c = textureSample(scene_tex, post_sampler, uv).rgb * 0.227027;
    c += (textureSample(scene_tex, post_sampler, uv + d).rgb + textureSample(scene_tex, post_sampler, uv - d).rgb) * 0.1945946;
    c += (textureSample(scene_tex, post_sampler, uv + 2.0 * d).rgb + textureSample(scene_tex, post_sampler, uv - 2.0 * d).rgb) * 0.1216216;
    c += (textureSample(scene_tex, post_sampler, uv + 3.0 * d).rgb + textureSample(scene_tex, post_sampler, uv - 3.0 * d).rgb) * 0.054054;
    c += (textureSample(scene_tex, post_sampler, uv + 4.0 * d).rgb + textureSample(scene_tex, post_sampler, uv - 4.0 * d).rgb) * 0.016216;
    return vec4<f32>(c, 1.0);
}

@fragment
fn fs_bokeh(frag: VOut) -> @location(0) vec4<f32> {
    let uv = frag.uvrhw.xy / max(frag.uvrhw.z, 1e-8);
    let q = uv * 2.0 - 1.0;
    let radius = post.p5.w * (1.0 + 0.35 * dot(q, q));
    var acc = vec3<f32>(0.0);
    for (var i = 0; i < 16; i++) {
        let fi = f32(i) + 0.5;
        let a = fi * 2.39996323;
        let rr = sqrt(fi / 16.0) * radius;
        acc += textureSample(scene_tex, post_sampler, uv + vec2<f32>(cos(a), sin(a)) * rr).rgb;
    }
    return vec4<f32>(acc / 16.0, 1.0);
}

fn hash22f(p: vec2<f32>) -> vec2<f32> {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * vec3<f32>(0.1031, 0.1030, 0.0973));
    p3 += vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33)));
    return fract((p3.xx + p3.yz) * p3.zy);
}

@fragment
fn fs_ssgi(frag: VOut) -> @location(0) vec4<f32> {
    let uv = frag.uvrhw.xy / max(frag.uvrhw.z, 1e-8);
    let dims = textureDimensions(depth_tex);
    let center_f = clamp(uv * vec2<f32>(dims), vec2<f32>(0.0), vec2<f32>(dims) - vec2<f32>(1.0));
    let center = vec2<u32>(center_f);
    let d0 = textureLoad(depth_tex, center, 0);
    let aspect_inv = post.p3.x / post.p3.y;
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var i = 0; i < 16; i++) {
        let fi = f32(i) + 0.5;
        let a = fi * 2.39996323;
        let rr = sqrt(fi / 16.0) * post.p12.y;
        let suv = clamp(uv + vec2<f32>(cos(a) * aspect_inv, sin(a)) * rr,
                        vec2<f32>(0.001), vec2<f32>(0.999));
        let sd = vec2<u32>(clamp(suv * vec2<f32>(dims), vec2<f32>(0.0), vec2<f32>(dims) - vec2<f32>(1.0)));
        let dn = textureLoad(depth_tex, sd, 0);
        let vis = smoothstep(-0.012, 0.002, dn - d0);
        acc += textureSample(scene_tex, post_sampler, suv).rgb * vis;
        wsum += vis;
    }
    return vec4<f32>(acc / max(wsum, 1.0), 1.0);
}

@fragment
fn fs_final(frag: VOut) -> @location(0) vec4<f32> {
    let screen_uv = frag.uvrhw.xy / max(frag.uvrhw.z, 1e-8);
    let q = screen_uv * 2.0 - 1.0;
    let r2 = dot(q, q);
    let uv = 0.5 + (screen_uv - 0.5) * (1.0 + post.p5.x * r2);
    let pix = vec2<u32>(frag.pos.xy);
    let dims = textureDimensions(depth_tex);
    var c = textureSample(scene_tex, post_sampler, uv).rgb;

    let ca = post.p4.x * smoothstep(0.15, 1.4, dot(q, q));
    if (ca > 0.00001) {
        c = vec3<f32>(textureSample(scene_tex, post_sampler, uv + q * ca).r, c.g,
                      textureSample(scene_tex, post_sampler, uv - q * ca).b);
    }

    let bs = post.p3.xy * post.p5.y * smoothstep(0.25, 1.5, r2);
    if (post.p5.y > 0.00001) {
        var soft = c;
        for (var k = 0; k < 8; k++) {
            let a = f32(k) * 0.785398163 + 0.392699081;
            soft += textureSample(scene_tex, post_sampler, uv + vec2<f32>(cos(a), sin(a)) * bs * 4.0).rgb;
        }
        c = mix(c, soft / 9.0, smoothstep(0.25, 1.5, r2) * 0.60);
    }

    if (post.p7.w > 0.5 && post.p7.z > 0.0001) {
        let prev = textureSample(hist_tex, post_sampler, uv).rgb;
        let md = dot(abs(c - prev), vec3<f32>(0.2126, 0.7152, 0.0722));
        let mb = post.p7.z * smoothstep(0.012, 0.12, md) * (1.0 - smoothstep(0.35, 0.8, md));
        c = mix(c, prev, mb);
    }

    var ao_vis = 1.0;
    if (post.p7.x > 0.001) {
        let d0 = textureLoad(depth_tex, pix, 0);
        var occ = 0.0;
        for (var k = 0; k < 12; k++) {
            let fk = f32(k) + 0.5;
            let a = fk * 2.39996323;
            let rr = post.p7.y * sqrt(fk / 12.0);
            let sp = clamp(vec2<f32>(pix) + vec2<f32>(cos(a), sin(a)) * rr,
                           vec2<f32>(0.0), vec2<f32>(dims) - vec2<f32>(1.0));
            let dn = textureLoad(depth_tex, vec2<u32>(sp), 0);
            occ += smoothstep(0.0035, 0.045, d0 - dn);
        }
        ao_vis = 1.0 - post.p7.x * (occ / 12.0);
        c *= ao_vis;
    }

    if (post.p9.x > 0.001) {
        let px = i32(pix.x);
        let py = i32(pix.y);
        let xm = max(px - 1, 0);
        let xp = min(px + 1, i32(dims.x) - 1);
        let ym = max(py - 1, 0);
        let yp = min(py + 1, i32(dims.y) - 1);
        let dl = textureLoad(depth_tex, vec2<u32>(u32(xm), u32(py)), 0);
        let dr = textureLoad(depth_tex, vec2<u32>(u32(xp), u32(py)), 0);
        let du = textureLoad(depth_tex, vec2<u32>(u32(px), u32(ym)), 0);
        let dd = textureLoad(depth_tex, vec2<u32>(u32(px), u32(yp)), 0);
        let nrm = normalize(vec3<f32>((dl - dr) * post.p9.y, (dd - du) * post.p9.y, 1.0));
        let ldir = normalize(vec3<f32>(-0.35, -0.70, 0.62));
        let ndl = max(dot(nrm, ldir), 0.0);
        c *= 1.0 + post.p9.x * (ndl - 0.55);
        let hh = normalize(ldir + vec3<f32>(0.0, 0.0, 1.0));
        let glint = pow(max(dot(nrm, hh), 0.0), 28.0);
        c += post.p9.z * glint * vec3<f32>(1.0, 0.93, 0.80);
        let rim = pow(clamp(1.0 - nrm.z, 0.0, 1.0), 1.5);
        c += post.p9.w * rim * vec3<f32>(0.55, 0.75, 1.0) * (0.35 + 0.65 * ndl);
    }

    let glow = textureSample(bloom_tex, post_sampler, uv).rgb;
    let streak = textureSample(streak_tex, post_sampler, uv).rgb;
    let bokeh = textureSample(bokeh_tex, post_sampler, uv).rgb;
    var gi = vec3<f32>(0.0);
    var gi_mask = 1.0;
    if (post.p12.x > 0.0001) {
        gi = textureSample(gi_tex, post_sampler, uv).rgb;
        let d_here = textureLoad(depth_tex, pix, 0);
        gi_mask = select(0.0, 1.0, d_here <= 0.9995);
    }
    var shafts = vec3<f32>(0.0);
    if (post.p10.x > 0.0001) {
        let center = vec2<f32>(0.5, 0.5);
        for (var k = 1; k <= 8; k++) {
            let ruv = uv + (center - uv) * (f32(k) / 8.0) * 0.6;
            shafts += textureSample(bokeh_tex, post_sampler, ruv).rgb;
        }
        shafts /= 8.0;
    }

    var lin = pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2))
        + pow(max(glow, vec3<f32>(0.0)), vec3<f32>(2.2)) * post.p0.x;
    lin += pow(max(streak, vec3<f32>(0.0)), vec3<f32>(2.2)) * post.p4.y * vec3<f32>(0.55, 0.80, 1.15);
    lin += pow(max(bokeh, vec3<f32>(0.0)), vec3<f32>(2.2)) * post.p5.z * vec3<f32>(1.0, 0.80, 0.58);
    lin += max(shafts, vec3<f32>(0.0)) * post.p10.x * vec3<f32>(1.0, 0.92, 0.80);
    lin += pow(max(gi, vec3<f32>(0.0)), vec3<f32>(2.2)) * post.p12.x * (0.45 + 0.55 * ao_vis) * gi_mask;
    lin *= post.p0.w;

    let x = lin;
    var aces = clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
    aces = pow(max(aces, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    c = mix(pow(max(lin, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2)), aces, post.p3.z);

    let lum = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let cool = vec3<f32>(0.93, 1.0, 1.10);
    let warm = vec3<f32>(1.07, 1.01, 0.93);
    let balance = mix(cool, warm, smoothstep(0.1, 0.8, lum));
    c *= mix(vec3<f32>(1.0), balance, post.p3.w);

    if (post.p1.w > 0.001) {
        let t = post.p3.xy;
        var blurred = (pow(textureSample(scene_tex, post_sampler, uv + vec2<f32>(t.x, 0.0)).rgb, vec3<f32>(2.2))
                     + pow(textureSample(scene_tex, post_sampler, uv - vec2<f32>(t.x, 0.0)).rgb, vec3<f32>(2.2))
                     + pow(textureSample(scene_tex, post_sampler, uv + vec2<f32>(0.0, t.y)).rgb, vec3<f32>(2.2))
                     + pow(textureSample(scene_tex, post_sampler, uv - vec2<f32>(0.0, t.y)).rgb, vec3<f32>(2.2))) * 0.25;
        blurred = pow(blurred, vec3<f32>(1.0 / 2.2));
        c += (c - blurred) * post.p1.w;
    }

    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    c = luma + (c - luma) * post.p1.x;
    c = (c - 0.5) * (1.0 + post.p1.y) + 0.5;
    c = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    c += post.p6.x * c * (1.0 - c) * (2.0 * c - 1.0);
    let protect = smoothstep(post.p6.z, 1.0, dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)));
    c *= 1.0 - post.p6.y * protect;

    let p = pix;
    let t = post.p4.w;
    if (post.p8.x > 0.0001) {
        var embers = vec3<f32>(0.0);
        for (var l = 0; l < 2; l++) {
            let sc = select(76.0, 38.0, l == 0);
            let sp = select(0.013, 0.024, l == 0);
            let dens = select(0.50, 0.80, l == 0);
            let g = vec2<f32>(f32(p.x) / sc, f32(p.y) / sc + t * sp);
            let cell = floor(g);
            let f = fract(g) - 0.5;
            let r = hash22f(cell + vec2<f32>(13.0 * f32(l), 7.1));
            let pp0 = (r - 0.5) * 0.6;
            let d = length(f - pp0);
            var spark = smoothstep(0.14, 0.03, d) * select(0.0, 1.0, r.x >= (1.0 - dens));
            spark *= 0.65 + 0.35 * sin(t * 1.9 + r.y * 6.2831853);
            embers += spark * vec3<f32>(1.0, 0.55, 0.16);
        }
        let heat = smoothstep(0.10, 0.55, c.r - c.b) * smoothstep(0.55, 0.90, dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)));
        c += embers * heat * post.p8.x;
    }

    if (post.p8.y > 0.0001) {
        var snow = 0.0;
        for (var l = 0; l < 2; l++) {
            let sc = select(94.0, 46.0, l == 0);
            let sp = select(0.006, 0.012, l == 0);
            var g = vec2<f32>(f32(p.x) / sc, f32(p.y) / sc - t * sp);
            g.x += 0.09 * sin(t * 0.025 + f32(l));
            let cell = floor(g);
            let f = fract(g) - 0.5;
            let r = hash22f(cell + vec2<f32>(51.7 + 17.0 * f32(l), 23.1));
            let pp0 = (r - 0.5) * 0.7;
            let d = length(f - pp0);
            snow += smoothstep(0.085, 0.012, d) * select(0.0, 1.0, r.x >= 0.935);
        }
        c += snow * vec3<f32>(0.80, 0.90, 1.0) * post.p8.y;
    }

    c *= 1.0 - post.p1.z * smoothstep(0.2, 1.2, dot(q, q));

    if (post.p11.x > 0.0001 || post.p11.y > 0.0001) {
        let aspect = post.p3.y / post.p3.x;
        let ft = floor(t / 3.0);
        var dust = 0.0;
        for (var i = 0; i < 3; i++) {
            let fi = f32(i);
            let h = hash22f(vec2<f32>(fi * 7.13 + 1.7, ft * 3.17 + 0.5));
            let h2 = hash22f(vec2<f32>(fi * 2.19 + 5.1, ft * 1.31 + 9.3));
            let dd = (screen_uv - h) * vec2<f32>(aspect, 1.0);
            let rad = 0.0010 + 0.0018 * h2.x;
            dust = max(dust, smoothstep(rad, rad * 0.2, length(dd)));
        }
        c = mix(c, vec3<f32>(0.15, 0.11, 0.08), clamp(dust, 0.0, 1.0) * post.p11.x);
        let st = floor(t / 2.0);
        let hs = hash22f(vec2<f32>(st * 5.7 + 2.3, 1.9));
        let hl = hash22f(vec2<f32>(st * 0.77 + 8.1, 4.1));
        let line_active = select(0.0, 1.0, hs.x <= post.p11.z);
        let sx = 0.12 + 0.76 * hs.y;
        let wob = 0.0009 * sin(screen_uv.y * 31.0 + t * 0.6 + hs.x * 6.0);
        let width = 0.00030 + 0.00035 * hs.x;
        let line = smoothstep(width, 0.0, abs(screen_uv.x - sx - wob)) * line_active;
        let ys = 0.05 + 0.8 * hl.x;
        let len = 0.15 + 0.7 * hl.y;
        let ymask = smoothstep(ys - 0.01, ys + 0.01, screen_uv.y) *
            (1.0 - smoothstep(ys + len - 0.01, ys + len + 0.01, screen_uv.y));
        let scratch = line * ymask * (0.55 + 0.45 * hl.x);
        c = mix(c, vec3<f32>(1.0, 0.95, 0.82), scratch * post.p11.y);
    }

    let noise = fract(52.9829189 * fract(0.06711056 * f32(p.x) + 0.00583715 * f32(p.y)));
    c += (noise - 0.5) * (post.p2.z / 255.0);
    let gp = vec2<f32>(f32(p.x), f32(p.y)) + vec2<f32>(post.p4.w * 17.13, post.p4.w * 7.37);
    let grain = fract(sin(dot(gp, vec2<f32>(12.9898, 78.233))) * 43758.5453) - 0.5;
    c += grain * (post.p4.z / 255.0);

    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
