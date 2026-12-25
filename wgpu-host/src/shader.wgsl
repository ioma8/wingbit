struct PostParams {
    screen: vec4<f32>, // texel size, detail, vignette
    grade: vec4<f32>,  // exposure, saturation, shoulder start, shoulder range
    depth: vec4<f32>,  // AO amount and radius, bounce amount and radius
    options: vec4<f32>, // stage, far reciprocal W, haze strength, clear luminance
};

@group(0) @binding(0) var<uniform> post: PostParams;
@group(0) @binding(1) var<uniform> ap: vec4<f32>;   // alpha test: func, reference, draw kind, stage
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
    var base = textureSample(scene_tex, scene_sampler, uv);
    if (ap.z == 3.0) {
        base = textureSample(scene_tex, post_sampler, uv);
    } else if (ap.z == 4.0) {
        let offsets = bitcast<u32>(ap.w);
        let correction = vec2<f32>(f32(offsets & 65535u), f32(offsets >> 16u)) / 65535.0;
        base = textureSample(scene_tex, post_sampler, uv - correction);
    }
    var c = base * frag.color;
    let af = i32(ap.x);
    let threshold = ap.y * 255.0;
    var visible = true;
    if (af == 0) { visible = false; }
    else if (af == 1) { visible = c.a * 255.0 < threshold; }
    else if (af == 2) { visible = c.a * 255.0 == threshold; }
    else if (af == 3) { visible = c.a * 255.0 <= threshold; }
    else if (af == 4) { visible = c.a * 255.0 > threshold; }
    else if (af == 5) { visible = c.a * 255.0 != threshold; }
    else if (af == 6) { visible = c.a * 255.0 >= threshold; }
    if (!visible) { discard; }
    if (frag.normal.w > 0.0001 && dot(frag.normal.xyz, frag.normal.xyz) > 1e-10) {
        let nrm = normalize(frag.normal.xyz);
        let ld = normalize(vec3<f32>(-0.35, -0.70, 0.62));
        let ndl = max(dot(nrm, ld), 0.0);
        c = vec4<f32>(c.rgb * (1.0 + frag.normal.w * (ndl - 0.65)), c.a);
    }
    if (ap.z == 1.0 && ap.w >= 1.0) {
        // A wider mip footprint estimates the low frequencies of this material.
        // Suppress cross-alpha detail and keep flat surfaces free of invented grain.
        let low = textureSampleBias(scene_tex, scene_sampler, uv, 1.65);
        let detail = clamp(base.rgb-low.rgb,vec3<f32>(-0.10),vec3<f32>(0.10));
        let mask = 1.0-smoothstep(0.02,0.22,abs(low.a-base.a));
        var surface = max(c.rgb + detail*frag.color.rgb*mask*0.95,vec3<f32>(0.0));
        if (ap.w >= 2.0) {
            let luma = dot(surface,vec3<f32>(0.2126,0.7152,0.0722));
            let sun = smoothstep(0.19,0.80,luma);
            // Lift bright greys evenly. Reserve warm highlights for colored surfaces.
            let chroma = max(surface.r,max(surface.g,surface.b)) - min(surface.r,min(surface.g,surface.b));
            let highlight = mix(vec3<f32>(1.065),vec3<f32>(1.19,1.10,0.98),smoothstep(0.055,0.26,chroma));
            let tone = mix(vec3<f32>(0.72,0.88,1.08),highlight,sun);
            surface = surface*tone + vec3<f32>(0.014,0.029,0.056)*(1.0-sun);
        }
        if (ap.w >= 3.0) {
            let relief = dot(detail,vec3<f32>(0.25,0.6,0.15));
            surface *= 1.0+mask*clamp(relief*1.6,-0.115,0.115);
        }
        if (ap.w >= 6.0 && post.options.z > 0.0 && frag.uvrhw.z > 1e-8) {
            let range = post.options.y / frag.uvrhw.z;
            let haze = smoothstep(0.10, 0.95, range) * post.options.z;
            let air = mix(vec3<f32>(0.72,0.66,0.54), vec3<f32>(0.84,0.79,0.67), post.options.w);
            surface = mix(surface, air, haze * (0.18 + 0.12 * post.options.w));
        }
        c = vec4<f32>(surface,c.a);
    }
    if (ap.z == 2.0 && ap.w >= 4.0) {
        let peak = max(c.r,max(c.g,c.b));
        let chroma = peak-min(c.r,min(c.g,c.b));
        let energy = smoothstep(0.60,1.0,peak)*smoothstep(0.08,0.42,chroma);
        c = vec4<f32>(c.rgb*(1.0+1.85*energy),c.a);
    }
    return c;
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
    var c = textureSample(scene_tex, post_sampler, uv) * 0.227027;
    c += (textureSample(scene_tex, post_sampler, uv + d) + textureSample(scene_tex, post_sampler, uv - d)) * 0.1945946;
    c += (textureSample(scene_tex, post_sampler, uv + 2.0 * d) + textureSample(scene_tex, post_sampler, uv - 2.0 * d)) * 0.1216216;
    c += (textureSample(scene_tex, post_sampler, uv + 3.0 * d) + textureSample(scene_tex, post_sampler, uv - 3.0 * d)) * 0.054054;
    c += (textureSample(scene_tex, post_sampler, uv + 4.0 * d) + textureSample(scene_tex, post_sampler, uv - 4.0 * d)) * 0.016216;
    return c;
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
    // Carry over-range emission through the two GI blur passes in spare alpha.
    var emission = 0.0;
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
        let sample = textureSample(scene_tex, post_sampler, suv).rgb;
        emission += max(max(sample.r,max(sample.g,sample.b)) - 1.24, 0.0);
        acc += sample * vis;
        wsum += vis;
    }
    return vec4<f32>(acc / max(wsum, 0.0001), emission / 16.0);
}

// AgX-inspired log encoding and sigmoid, with a Rec.709 working gamut.
fn agx_filmic(color: vec3<f32>) -> vec3<f32> {
    let linear = pow(max(color, vec3<f32>(0.0)), vec3<f32>(2.2));
    let inset = mat3x3<f32>(
        vec3<f32>(0.842479, 0.042328, 0.042375),
        vec3<f32>(0.078433, 0.878468, 0.078433),
        vec3<f32>(0.079224, 0.079166, 0.879142));
    let outset = mat3x3<f32>(
        vec3<f32>(1.196879, -0.052896, -0.052971),
        vec3<f32>(-0.098021, 1.151904, -0.098043),
        vec3<f32>(-0.099029, -0.098961, 1.151073));
    let encoded = clamp((log2(max(inset * linear, vec3<f32>(1e-8))) + 12.47393) / 16.5, vec3<f32>(0.0), vec3<f32>(1.0));
    let x = encoded;
    let x2 = x * x;
    let x4 = x2 * x2;
    let curve = 15.5*x4*x2 - 40.14*x4*x + 31.96*x4 - 6.868*x2*x + 0.4298*x2 + 0.1191*x - 0.00232;
    return clamp(outset * curve, vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_final(frag: VOut) -> @location(0) vec4<f32> {
    let uv = frag.uvrhw.xy;
    let dims = textureDimensions(depth_tex);
    let pix = vec2<u32>(clamp(uv * vec2<f32>(dims), vec2<f32>(0.0), vec2<f32>(dims) - vec2<f32>(1.0)));
    let base = textureSample(scene_tex, post_sampler, uv).rgb;
    // A snapshot is already a finished display image, including UI.
    let weights = vec3<f32>(0.2126, 0.7152, 0.0722);
    var c = base;


    if (post.depth.x == 0.0 || post.options.x < 2.0) {
        return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
    }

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

    // Contrast-adaptive sharpening. Limit the negative lobe in regions near
    // black or white to avoid ringing, and bound the result to local colors.
    if (post.options.x >= 8.0) {
        let dx = vec2<f32>(post.screen.x, 0.0);
        let dy = vec2<f32>(0.0, post.screen.y);
        let n = textureSample(scene_tex, post_sampler, uv - dy).rgb;
        let s = textureSample(scene_tex, post_sampler, uv + dy).rgb;
        let e = textureSample(scene_tex, post_sampler, uv + dx).rgb;
        let w = textureSample(scene_tex, post_sampler, uv - dx).rgb;
        let lo = min(base, min(min(n, s), min(e, w)));
        let hi = max(base, max(max(n, s), max(e, w)));
        let headroom = min(lo, max(vec3<f32>(0.0), vec3<f32>(1.0) - hi));
        let amplitude = sqrt(clamp(headroom / max(hi, vec3<f32>(0.0001)), vec3<f32>(0.0), vec3<f32>(1.0)));
        let weight = -0.16 * amplitude;
        let sharp = (base + weight * (n + s + e + w)) / (vec3<f32>(1.0) + 4.0 * weight);
        c += clamp(sharp, lo, hi) - base;
    }

    {
        let d0 = textureLoad(depth_tex, pix, 0);
        var occ = 0.0;
        var rim = 0.0;
        for (var k = 0; k < 12; k++) {
            let fk = f32(k) + 0.5;
            let a = fk * 2.39996323;
            let rr = post.depth.y * sqrt(fk / 12.0);
            let sp = clamp(vec2<f32>(pix) + vec2<f32>(cos(a), sin(a)) * rr,
                           vec2<f32>(0.0), vec2<f32>(dims) - vec2<f32>(1.0));
            let dn = textureLoad(depth_tex, vec2<u32>(sp), 0);
            occ += smoothstep(0.0035, 0.045, d0 - dn);
            // Reuse the depth spiral for light wrapping over upper silhouettes.
            let toward_light = max(0.0, -0.55*cos(a)-0.83*sin(a));
            rim += toward_light*smoothstep(0.08,0.35,dn-d0)*max(0.0,1.0-rr/post.depth.y);
        }
        // Bounce modulates shaded surfaces only. It cannot emit light
        // into black bars, empty sky or neighbouring UI pixels.
        let lighting = textureSample(gi_tex, post_sampler, uv);
        let bounce = lighting.rgb;
        let diffuse = 1.0 - smoothstep(0.25, 0.72, dot(c, weights));
        let shaded = 1.0 - post.depth.x * occ / 12.0;
        let indirect = post.depth.z * diffuse * bounce;
        c *= select(vec3<f32>(1.0), shaded + indirect, d0 < 0.9995);
        if (post.options.x >= 5.0) {
            let edge = rim * smoothstep(0.0,0.002,d0);
            c += vec3<f32>(0.31,0.18,0.084)*edge;
        }
        if (post.options.x >= 4.0) {
            let glow = lighting.a + 0.42 * (
                textureSample(gi_tex, post_sampler, uv + vec2<f32>(0.018, 0.0)).a +
                textureSample(gi_tex, post_sampler, uv - vec2<f32>(0.018, 0.0)).a);
            let tint = bounce / max(max(bounce.r,max(bounce.g,bounce.b)),0.001);
            c += tint * glow * 0.43;
        }
    }

    if (post.options.x >= 7.0) {
        let tints = vec3<f32>(1.0, 0.91, 0.78);
        var bloom = vec3<f32>(0.0);
        let offsets = array<vec2<f32>, 8>(
            vec2<f32>(1.0,0.0), vec2<f32>(-1.0,0.0),
            vec2<f32>(0.0,1.0), vec2<f32>(0.0,-1.0),
            vec2<f32>(0.707,0.707), vec2<f32>(-0.707,0.707),
            vec2<f32>(0.707,-0.707), vec2<f32>(-0.707,-0.707));
        for (var radius = 0; radius < 3; radius++) {
            let scale = f32(radius + 1);
            var ring = vec3<f32>(0.0);
            for (var i = 0; i < 8; i++) {
                let sample_color = textureSample(scene_tex, post_sampler,
                    clamp(uv + offsets[i] * post.screen.xy * (3.0 * scale), vec2<f32>(0.001), vec2<f32>(0.999))).rgb;
                let lum = dot(sample_color, weights);
                let bright = smoothstep(0.80, 1.10, lum);
                ring += sample_color * bright;
            }
            bloom += ring * (0.125 / scale);
        }
        c += bloom * tints * 0.10;
    }


    // Work in the game's display-referred RGB. Compress the peak and
    // scale all channels together to preserve the hue of sunlit sand.
    c = max(c * post.grade.x, vec3<f32>(0.0));
    let filmic_input = c;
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
    if (post.options.x >= 9.0) {
        let film = agx_filmic(filmic_input * 1.05);
        let film_luma = dot(film, weights);
        let colorful_film = max(vec3<f32>(0.0), mix(vec3<f32>(film_luma), film, 1.28));
        c = mix(c, colorful_film, 0.42);
        // A restrained film-like toe and midtone contrast, scaled by luminance
        // to retain hue and keep black and white neutral.
        let y = max(dot(c, weights), 0.0);
        let curve_y = min(y, 1.0);
        let contrast = curve_y * (1.0 - curve_y) * (curve_y - 0.43) * 0.24;
        c = max(c * ((y + contrast) / max(y, 0.0001)), vec3<f32>(0.0));
        let saturation = mix(1.05, 0.94, smoothstep(0.65, 1.0, y));
        c = mix(vec3<f32>(dot(c, weights)), c, saturation);
    }
    let q = uv * 2.0 - 1.0;
    c *= 1.0 - post.screen.w * smoothstep(0.28, 1.75, dot(q, q));

    let noise = fract(52.9829189 * fract(0.06711056 * frag.pos.x + 0.00583715 * frag.pos.y));
    c += (noise - 0.5) / 255.0 * smoothstep(0.0, 0.01, max(c.r, max(c.g, c.b)));
    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
