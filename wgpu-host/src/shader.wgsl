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
    if (!visible) { discard; }
    if (frag.normal.w > 0.0001) {
        let nrm = normalize(frag.normal.xyz);
        let ld = normalize(vec3<f32>(-0.35, -0.70, 0.62));
        let ndl = max(dot(nrm, ld), 0.0);
        c = vec4<f32>(c.rgb * (1.0 + frag.normal.w * (ndl - 0.65)), c.a);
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
        let dx = vec2<f32>(post.screen.x, 0.0);
        let dy = vec2<f32>(0.0, post.screen.y);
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
            occ += smoothstep(0.0035, 0.045, d0 - dn);
        }
        // Bounce modulates shaded surfaces only. It cannot emit light
        // into black bars, empty sky or neighbouring UI pixels.
        let bounce = textureSample(gi_tex, post_sampler, uv).rgb;
        let diffuse = 1.0 - smoothstep(0.25, 0.72, dot(c, weights));
        let shaded = 1.0 - post.depth.x * occ / 12.0;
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
