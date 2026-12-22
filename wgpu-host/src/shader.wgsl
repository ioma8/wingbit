struct PostParams {
    screen: vec4<f32>, // texel size, detail, vignette
    grade: vec4<f32>,  // exposure, saturation, shoulder start, shoulder range
    depth: vec4<f32>,  // AO amount and radius, bounce amount and radius
};

@group(0) @binding(0) var<uniform> post: PostParams;
@group(0) @binding(1) var<uniform> ap: vec4<f32>;   // alpha test: func, reference, 0, 0
@group(0) @binding(2) var<uniform> aux: vec4<f32>;  // post-visible direction/scratch vector

@group(1) @binding(0) var scene_tex: texture_2d<f32>;
@group(1) @binding(1) var depth_tex: texture_depth_multisampled_2d;
@group(1) @binding(2) var gi_tex: texture_2d<f32>;
@group(1) @binding(3) var scene_sampler: sampler;
@group(1) @binding(4) var post_sampler: sampler;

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
    // Evaluate derivatives before the alpha test or any non-uniform branch.
    let albedo = dot(base.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let relief = vec2<f32>(dpdx(albedo), -dpdy(albedo));
    let footprint = max(length(dpdx(uv)), length(dpdy(uv)));
    if (!visible) { discard; }
    if (frag.normal.w > 0.5) {
        let field = frag.uvrhw.w;
        let sand = field * smoothstep(0.06, 0.19, c.r - c.b) * smoothstep(0.28, 0.58, c.g);
        let ndc = frag.pos.xy * post.screen.xy * 2.0 - 1.0;
        let view = normalize(vec3<f32>(-ndc.x * post.screen.y / post.screen.x, ndc.y, 1.732));
        let geometric = normalize(frag.normal.xyz);
        // The texture coordinates follow the surface as the camera moves.
        // Taper subpixel detail before it can shimmer in the distance.
        let fine = 1.0 - smoothstep(0.002, 0.011, footprint);
        let phase = uv * 6.2831853;
        let waves = phase.y * 28.0 + phase.x * 4.0 + 1.7 * sin(phase.x * 2.0 + phase.y);
        let ripple = fine * sand * sin(waves) * cos(phase.x + phase.y);
        let bump = clamp(relief * 2.2 + vec2<f32>(0.008, 0.045) * ripple, vec2<f32>(-0.18), vec2<f32>(0.18));
        let n = normalize(geometric - vec3<f32>(bump, 0.0));
        let sun = normalize(vec3<f32>(-0.78, 0.62, 0.28));
        let direct = smoothstep(-0.15, 0.98, dot(n, sun));
        let sky = 0.5 + 0.5 * n.y;
        let fill = mix(vec3<f32>(0.42, 0.36, 0.34), vec3<f32>(0.56, 0.68, 0.86), sky);
        let key = vec3<f32>(0.73, 0.60, 0.41) * direct;
        var lit = c.rgb * mix(fill + key, vec3<f32>(1.0), field * 0.30);
        lit *= 1.0 + ripple * 0.038;
        // Narrow UV-space variations recover panel detail from the original
        // low-resolution paint without adding screen-space grain.
        let paint = textureSampleLevel(scene_tex, scene_sampler, uv, 2.0).rgb;
        let wear = clamp(base.rgb - paint, vec3<f32>(-0.18), vec3<f32>(0.18));
        lit += wear * fine * (1.0 - field) * 0.42 * frag.color.rgb;

        // Broad sky reflection and a narrow softbox on upward-facing
        // panels. The mask keeps matte terrain and black decals diffuse.
        let refl = reflect(-view, n);
        let fresnel = pow(1.0 - clamp(dot(view,n),0.0,1.0), 3.0);
        let metal = (1.0 - field) * smoothstep(0.06, 0.45, albedo);
        // Texture-space weathering follows the painted surface. Band-limit
        // each layer using the pixel footprint so it fades with distance.
        let chip = fine * smoothstep(0.04, 0.15, length(wear)) * metal;
        let grain = fract(52.9829189 * fract(dot(floor(uv * 192.0), vec2<f32>(0.06711056, 0.00583715))));
        lit *= 1.0 + (grain - 0.5) * (0.09 * metal + 0.24 * chip) *
               (1.0 - smoothstep(0.002, 0.005, footprint));
        let gloss = pow(max(dot(n,normalize(sun + view)),0.0), 32.0);
        let horizon = smoothstep(0.0, 0.4, refl.y);
        let rim = pow(max(dot(n, normalize(vec3<f32>(0.9,0.3,-0.25))),0.0), 5.0);
        lit += (metal + chip * 0.4) * (vec3<f32>(0.72,0.85,1.0) *
            (horizon * (0.055 + 0.21*fresnel) + 0.22*rim) + vec3<f32>(1.0,0.89,0.73)*gloss*0.32);

        // Soft atmospheric perspective for the distant landscape.
        let haze = field * smoothstep(0.42, 1.0, frag.pos.z) * smoothstep(0.18, 0.64, c.g);
        lit = mix(lit, vec3<f32>(0.84, 0.79, 0.72), haze * 0.57);
        c = vec4<f32>(lit, c.a);
    } else if (frag.uvrhw.w < -0.5) {
        // Deepen blues selectively. Leave sunsets and cloud whites intact.
        let blue = smoothstep(0.02, 0.26, c.b - c.r);
        let clear = vec3<f32>(0.62, 0.84, 1.01);
        c = vec4<f32>(c.rgb * mix(vec3<f32>(1.0), clear, blue), c.a);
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
fn fs_ssgi(frag: VOut) -> @location(0) vec4<f32> {
    let uv = frag.uvrhw.xy / max(frag.uvrhw.z, 1e-8);
    let dims = textureDimensions(depth_tex);
    let center_f = clamp(uv * vec2<f32>(dims), vec2<f32>(0.0), vec2<f32>(dims) - vec2<f32>(1.0));
    let center = vec2<u32>(center_f);
    let d0 = textureLoad(depth_tex, center, 0);
    let aspect_inv = post.screen.x / post.screen.y;
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var i = 0; i < 16; i++) {
        let fi = f32(i) + 0.5;
        let a = fi * 2.39996323;
        let rr = sqrt(fi / 16.0) * post.depth.w;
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
    let uv = frag.uvrhw.xy;
    let dims = textureDimensions(depth_tex);
    let pix = vec2<u32>(uv * vec2<f32>(dims));
    let base = textureSample(scene_tex, post_sampler, uv).rgb;
    // A snapshot is already a finished display image, including UI.
    if (post.depth.x == 0.0) { return vec4<f32>(base, 1.0); }
    let weights = vec3<f32>(0.2126, 0.7152, 0.0722);
    var c = base;

    // Limit local detail to the source neighbourhood. Isolated HUD strokes
    // and high-contrast silhouettes cannot grow a bright fringe.
    if (post.screen.z > 0.0) {
        let dx = vec2<f32>(dpdx(uv.x), 0.0);
        let dy = vec2<f32>(0.0, dpdy(uv.y));
        let a = textureSample(scene_tex, post_sampler, uv - dx).rgb;
        let b = textureSample(scene_tex, post_sampler, uv + dx).rgb;
        let l = textureSample(scene_tex, post_sampler, uv - dy).rgb;
        let r = textureSample(scene_tex, post_sampler, uv + dy).rgb;
        let low = min(base, min(min(a, b), min(l, r)));
        let high = max(base, max(max(a, b), max(l, r)));
        let detail = base - (a + b + l + r) * 0.25;
        let gain = post.screen.z * (1.0 - smoothstep(0.18, 0.55, dot(high - low, weights)));
        c = clamp(base + detail * gain, low, high);
    }

    {
        let d0 = textureLoad(depth_tex, pix, 0);
        var occ = 0.0;
        for (var k = 0; k < 12; k++) {
            let fk = f32(k) + 0.5;
            let a = fk * 2.39996323;
            let rr = post.depth.y * sqrt(fk / 12.0);
            let sp = clamp(vec2<f32>(pix) + vec2<f32>(cos(a), sin(a)) * rr,
                           vec2<f32>(0.0), vec2<f32>(dims) - vec2<f32>(1.0));
            let dn = textureLoad(depth_tex, vec2<u32>(sp), 0);
            // Reject silhouettes separated by a large depth gap.
            let delta = (d0 - dn) / max(d0, 0.001);
            occ += smoothstep(0.009, 0.065, delta) * (1.0 - smoothstep(0.22, 0.6, delta));
        }
        // Short screen-space contact shadows. The captured depth is nearly
        // linear with distance. Follow the key light towards the camera,
        // discarding hits beyond the local surface thickness.
        var shadow = 0.0;
        for (var k = 1; k <= 10; k++) {
            let t = f32(k) * 0.1;
            let travel = (0.002 + 0.042 * t * t) * f32(dims.y);
            let xy = vec2<f32>(pix) + vec2<f32>(-0.78, -0.62) * travel;
            let tap = vec2<u32>(max(xy, vec2<f32>(0.0)));
            let z = textureLoad(depth_tex, tap, 0);
            let gap = (d0 - z) / max(d0, 0.001) - travel * post.screen.y * 0.32;
            let hit = smoothstep(0.012, 0.032, gap) * (1.0 - smoothstep(0.085, 0.18, gap));
            shadow = max(shadow, hit * (1.0 - t) * select(0.0, 1.0, all(xy >= vec2<f32>(0.0))));
        }
        // Bounce modulates shaded surfaces only. It cannot emit light
        // into black bars, empty sky or neighbouring UI pixels.
        let bounce = textureSample(gi_tex, post_sampler, uv).rgb;
        let diffuse = 1.0 - smoothstep(0.25, 0.72, dot(c, weights));
        let shaded = (1.0 - post.depth.x * occ / 12.0) *
                     (1.0 - vec3<f32>(0.24, 0.20, 0.13) * shadow);
        let indirect = post.depth.z * diffuse * bounce;
        c *= select(vec3<f32>(1.0), shaded + indirect, d0 < 0.9995);
    }

    // Work in the game's display-referred RGB. Compress the peak and
    // scale all channels together to preserve the hue of sunlit sand.
    c = max(c * post.grade.x, vec3<f32>(0.0));
    let peak = max(c.r, max(c.g, c.b));
    let knee = post.grade.z;
    let range = post.grade.w;
    let excess = max(peak - knee, 0.0);
    let mapped = min(peak, knee) + range * (1.0 - exp(-excess / range));
    c *= mapped / max(peak, 0.00001);
    let lum = dot(c, weights);
    // A gentle contrast curve around middle grey. Taper the tint at
    // both ends, keeping black letterboxing black and whites neutral.
    let mid = lum * (1.0 - lum);
    let split = smoothstep(0.16, 0.72, lum);
    let tint = mix(vec3<f32>(-0.045, 0.008, 0.065),
                   vec3<f32>(0.045, 0.006, -0.035), split);
    c = mix(vec3<f32>(lum), c, post.grade.y);
    c += mid * (tint + 0.28 * (2.0 * lum - 0.85));
    let q = uv * 2.0 - 1.0;
    c *= 1.0 - post.screen.w * smoothstep(0.28, 1.75, dot(q, q));

    let noise = fract(52.9829189 * fract(0.06711056 * frag.pos.x + 0.00583715 * frag.pos.y));
    c += (noise - 0.5) / 255.0;
    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
