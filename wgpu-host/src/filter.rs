//! Cached texture reconstruction. A half-texel aligned cubic enlargement
//! keeps original edges sharp while the mip chain filters distant geometry.
use crate::renderer::tex_desc;
use crate::scene::TextureData;

fn enlarge(src: &[u8], w: usize, h: usize, clamp: bool) -> Vec<u8> {
    // Separable Catmull-Rom at +/- 1/4 texel, transposing after each pass.
    fn pass(src: &[u8], w: usize, h: usize, clamp: bool) -> Vec<u8> {
        let mut dst = vec![0; src.len() * 2];
        for y in 0..h {
            for x in 0..w {
                let p = |i: usize, k: usize| src[4 * (y * w + i) + k] as i32;
                for k in 0..4 {
                    let a = p(
                        if clamp {
                            x.saturating_sub(1)
                        } else {
                            (x + w - 1) % w
                        },
                        k,
                    );
                    let b = p(x, k);
                    let c = p(
                        if clamp {
                            (x + 1).min(w - 1)
                        } else {
                            (x + 1) % w
                        },
                        k,
                    );
                    let d = p(
                        if clamp {
                            (x + 2).min(w - 1)
                        } else {
                            (x + 2) % w
                        },
                        k,
                    );
                    let out = |n: i32| ((n + 64) / 128).clamp(b.min(c), b.max(c)) as u8;
                    dst[4 * ((2 * x + 1) * h + y) + k] = out(-9 * a + 111 * b + 29 * c - 3 * d);
                    dst[4 * ((2 * x + 2) % (2 * w) * h + y) + k] =
                        out(-3 * a + 29 * b + 111 * c - 9 * d);
                }
            }
        }
        if clamp {
            for y in 0..h {
                for k in 0..4 {
                    dst[4 * y + k] = src[4 * (y * w) + k];
                }
            }
        }
        dst
    }
    pass(&pass(src, w, h, clamp), h, 2 * w, clamp)
}

fn reduce(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut dst = vec![0; nw * nh * 4];
    for y in 0..nh {
        for x in 0..nw {
            let i = (y * 2 * w + x * 2) * 4;
            let u = if w > 1 { 4 } else { 0 };
            let v = if h > 1 { w * 4 } else { 0 };
            for k in 0..4 {
                let a = i + k;
                dst[(y * nw + x) * 4 + k] = ((src[a] as u16
                    + src[a + u] as u16
                    + src[a + v] as u16
                    + src[a + v + u] as u16
                    + 2)
                    / 4) as u8;
            }
        }
    }
    dst
}

pub fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    t: &TextureData,
    reconstructed: bool,
    clamp: bool,
) -> (wgpu::Texture, wgpu::TextureView) {
    let scale = if !reconstructed && t.w.max(t.h) <= 256 {
        2
    } else {
        1
    };
    let (mut w, mut h) = (t.w * scale, t.h * scale);
    let mut desc = tex_desc(
        "filtered scene texture",
        w,
        h,
        wgpu::TextureFormat::Bgra8Unorm,
        1,
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    );
    desc.mip_level_count = w.max(h).ilog2() + 1;
    let tex = device.create_texture(&desc);
    let mut data = if scale == 2 {
        enlarge(&t.pixels, t.w as usize, t.h as usize, clamp)
    } else {
        Vec::new()
    };
    for mip_level in 0..desc.mip_level_count {
        if mip_level == 1 && scale == 2 {
            data.clear();
        }
        let pixels = if data.is_empty() { &t.pixels } else { &data };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        if mip_level + 1 < desc.mip_level_count && (scale == 1 || mip_level > 0) {
            data = reduce(pixels, w as usize, h as usize);
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    let view = tex.create_view(&Default::default());
    (tex, view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconstruction_preserves_constant_color_and_alpha() {
        let color = [18, 83, 171, 209];
        for (w, h) in [(1, 1), (2, 8), (8, 1)] {
            let input = color.repeat(w * h);
            assert_eq!(enlarge(&input, w, h, false), color.repeat(4 * w * h));
            assert_eq!(
                reduce(&input, w, h),
                color.repeat((w / 2).max(1) * (h / 2).max(1))
            );
        }
    }

    #[test]
    fn clamped_enlargement_does_not_wrap_opposite_edges() {
        let input = [255, 0, 0, 255, 0, 0, 255, 255];
        let clamped = enlarge(&input, 2, 1, true);
        assert_eq!(&clamped[0..4], &input[0..4]);
        assert_eq!(&clamped[12..16], &input[4..8]);
        let repeating = enlarge(&input, 2, 1, false);
        assert_ne!(&repeating[0..4], &input[0..4]);
    }

    #[test]
    fn cubic_edges_do_not_ring_or_swap_channels() {
        let input = [25, 0, 0, 255, 195, 0, 0, 255, 195, 0, 0, 255, 25, 0, 0, 255];
        let output = enlarge(&input, 4, 1, false);
        for px in output.chunks_exact(4) {
            assert!((25..=195).contains(&px[0]));
            assert_eq!(px[1..], [0, 0, 255]);
        }
        assert_eq!(reduce(&input, 4, 1), [110, 0, 0, 255].repeat(2));
    }
}
