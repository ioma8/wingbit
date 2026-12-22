//! Parser and decoder for the render3d-output scene stream shared by DREAMM and
//! the plain-Wine D3D3 capture proxy. This is a direct Rust port of the decoder
//! in metal/src/replay.mm, keeping the binary format and D3D state mapping
//! identical.

use bytemuck::{Pod, Zeroable};
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct TextureData {
    pub w: u32,
    pub h: u32,
    pub pixels: Vec<u8>, // BGRA8, top row first
}

#[derive(Clone, Debug, Default)]
pub struct Scene {
    #[allow(dead_code)]
    pub flags: u8,
    pub cmd: Vec<u8>,
    pub textures: Vec<TextureData>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub zfunc: u8,
    pub zwrite: u8,
    pub blend: u8,
    pub cull: u8,
    pub alphafunc: u8,
    pub alpharef: u8,
    pub srcblend: u8,
    pub dstblend: u8,
    pub dither: u8,
}

impl Default for State {
    fn default() -> Self {
        Self {
            zfunc: 7,
            zwrite: 1,
            blend: 0,
            cull: 0,
            alphafunc: 7,
            alpharef: 0,
            srcblend: 1,
            dstblend: 0,
            dither: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RawVertex {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub rhw: f32,
    pub diffuse: u32,
    #[allow(dead_code)]
    pub specular: u32,
    pub u: f32,
    pub v: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuVertex {
    pub clip: [f32; 4],
    pub color: [f32; 4],
    pub uvrhw: [f32; 4],
    pub normal: [f32; 4], // xyz = shading normal, w = strength (0 for raw capture)
}

#[derive(Clone, Debug)]
pub struct Draw {
    pub first: u32,
    pub count: u32,
    pub prim: u8, // 3 triangle list, 4 triangle fan (expanded to list), 0/1/2 points/lines
    pub texture: i32,
    pub state: State,
}

#[derive(Clone, Debug)]
pub struct Decoded {
    pub vertices: Vec<GpuVertex>,
    pub draws: Vec<Draw>,
    pub clear: [f32; 4],
    pub clear_depth: f32,
    pub has_clear: bool,
    pub unsupported_prims: u32,
    pub extra_clears: u32,
    pub warning: String,
}

impl Default for Decoded {
    fn default() -> Self {
        Self {
            vertices: Vec::new(),
            draws: Vec::new(),
            clear: [0.0, 0.0, 0.0, 1.0],
            clear_depth: 1.0,
            has_clear: false,
            unsupported_prims: 0,
            extra_clears: 0,
            warning: String::new(),
        }
    }
}

fn rd32(p: &[u8]) -> u32 {
    u32::from_le_bytes([p[0], p[1], p[2], p[3]])
}
fn rdf(p: &[u8]) -> f32 {
    f32::from_le_bytes([p[0], p[1], p[2], p[3]])
}

pub fn parse_scene(file: Vec<u8>) -> Result<Scene, String> {
    if file.len() < 25 {
        return Err("scene too short".into());
    }
    if &file[0..16] != b"render3d-output\0" {
        return Err("bad scene magic".into());
    }
    let version = rd32(&file[16..20]);
    if version != 0x101 {
        return Err("unsupported scene version".into());
    }
    let flags = file[20];
    let cmd_len = rd32(&file[21..25]) as usize;
    if 25 + cmd_len + 4 > file.len() {
        return Err("command buffer overruns file".into());
    }
    let cmd = file[25..25 + cmd_len].to_vec();
    let mut off = 25 + cmd_len;
    let ntex = rd32(&file[off..off + 4]) as usize;
    off += 4;
    if ntex > 65535 {
        return Err("absurd texture count".into());
    }
    let mut textures = Vec::with_capacity(ntex);
    for _ in 0..ntex {
        if off + 4 > file.len() {
            return Err("texture header overruns".into());
        }
        let w = rd32(&file[off..off + 4]);
        off += 4;
        if w == 0 {
            textures.push(TextureData::default());
            continue;
        }
        if off + 4 > file.len() {
            return Err("texture height overruns".into());
        }
        let h = rd32(&file[off..off + 4]);
        off += 4;
        let bytes = (w as usize) * (h as usize) * 4;
        if w > 8192 || h > 8192 || off + bytes > file.len() {
            return Err("texture data overruns".into());
        }
        textures.push(TextureData {
            w,
            h,
            pixels: file[off..off + bytes].to_vec(),
        });
        off += bytes;
    }
    if off != file.len() {
        return Err("trailing bytes after scene".into());
    }
    Ok(Scene {
        flags,
        cmd,
        textures,
    })
}

pub fn load_scene(path: &Path) -> Result<Scene, String> {
    let file = fs::read(path).map_err(|e| format!("cannot read scene {}: {e}", path.display()))?;
    parse_scene(file)
}

pub fn decode_scene(scene: &Scene, out_w: u32, out_h: u32) -> Result<Decoded, String> {
    let cmd = &scene.cmd;
    let mut raw = vec![RawVertex::default(); 4096];
    let mut st = State::default();
    let mut tex = 0i32;
    let mut src_w = 640u32;
    let mut src_h = 480u32;
    let mut sx = 1.0f32;
    let mut i = 0usize;
    let mut seen_draw = false;
    let mut out = Decoded::default();

    while i < cmd.len() {
        if i + 4 > cmd.len() {
            return Err(format!("truncated command header at {i}"));
        }
        let w = rd32(&cmd[i..i + 4]);
        let op = (w & 0xff) as u8;
        match op {
            11 => {
                let indexed = ((w >> 15) & 1) != 0;
                let count = (w >> 16) & 0x7fff;
                let prim = ((w >> 8) & 0x0f) as u8;
                let payload = if indexed { count as usize * 2 } else { 0 };
                if i + 4 + payload > cmd.len() {
                    return Err("draw overruns command buffer".into());
                }
                let mut d = Draw {
                    first: out.vertices.len() as u32,
                    count,
                    prim,
                    texture: tex,
                    state: st,
                };
                if !matches!(prim, 3 | 4 | 0 | 1 | 2 | 5) {
                    out.unsupported_prims += 1;
                }
                let mut orig = Vec::with_capacity(count as usize);
                for k in 0..count as usize {
                    let vi = if indexed {
                        u16::from_le_bytes([cmd[i + 4 + k * 2], cmd[i + 5 + k * 2]]) as usize
                    } else {
                        k
                    };
                    if vi >= raw.len() {
                        return Err("vertex index out of range".into());
                    }
                    let v = &raw[vi];
                    let nx = (v.x / src_w as f32) * 2.0 - 1.0;
                    let ny = 1.0 - (v.y / src_h as f32) * 2.0;
                    orig.push(GpuVertex {
                        clip: [nx * sx, ny, v.z, 1.0],
                        color: [
                            ((v.diffuse >> 16) & 255) as f32 / 255.0,
                            ((v.diffuse >> 8) & 255) as f32 / 255.0,
                            (v.diffuse & 255) as f32 / 255.0,
                            (v.diffuse >> 24) as f32 / 255.0,
                        ],
                        uvrhw: [v.u * v.rhw, v.v * v.rhw, v.rhw, 0.0],
                        normal: [0.0, 0.0, 0.0, 0.0],
                    });
                }
                if prim == 4 {
                    // DREAMM builds its code-4 primitive as a fan. Expand to a list.
                    if count >= 2 {
                        for k in 1..count - 1 {
                            out.vertices.push(orig[0]);
                            out.vertices.push(orig[k as usize]);
                            out.vertices.push(orig[(k + 1) as usize]);
                        }
                    }
                    d.count = 3 * count.saturating_sub(2);
                    d.prim = 3;
                } else {
                    out.vertices.extend_from_slice(&orig);
                }
                out.draws.push(d);
                seen_draw = true;
                i += 4 + payload;
            }
            1 => i += 8,
            2 => i += 4,
            3 => {
                if i + 12 <= cmd.len() {
                    let w = rd32(&cmd[i + 4..i + 8]);
                    let h = rd32(&cmd[i + 8..i + 12]);
                    if (64..=8192).contains(&w) && (48..=8192).contains(&h) {
                        src_w = w;
                        src_h = h;
                    }
                }
                sx = f32::min(
                    1.0,
                    (src_w as f32 / src_h as f32) / (out_w as f32 / out_h as f32),
                );
                i += 44;
            }
            4 => i += 28,
            5 => i += 132,
            6 => {
                if i + 36 > cmd.len() {
                    return Err("render state overruns command".into());
                }
                let p = &cmd[i + 4..i + 36];
                st.zwrite = p[4];
                st.blend = p[3];
                st.cull = p[14];
                st.zfunc = p[10];
                st.alphafunc = p[11];
                st.alpharef = p[9];
                st.srcblend = p[12];
                st.dstblend = p[13];
                st.dither = p[2];
                i += 36;
            }
            7 => {
                if i + 20 > cmd.len() {
                    return Err("texture state overruns command".into());
                }
                tex = rd32(&cmd[i + 16..i + 20]) as i32;
                i += 20;
            }
            8 => i += 20,
            9 => {
                if i + 36 > cmd.len() {
                    return Err("vertex command overruns".into());
                }
                let vi = (w >> 16) as usize;
                if vi < raw.len() {
                    let p = &cmd[i + 4..i + 36];
                    raw[vi] = RawVertex {
                        x: rdf(&p[0..4]),
                        y: rdf(&p[4..8]),
                        z: rdf(&p[8..12]),
                        rhw: rdf(&p[12..16]),
                        diffuse: rd32(&p[16..20]),
                        specular: rd32(&p[20..24]),
                        u: rdf(&p[24..28]),
                        v: rdf(&p[28..32]),
                    };
                }
                i += 36;
            }
            10 => {
                if i + 32 > cmd.len() {
                    return Err("clear command overruns".into());
                }
                let p = &cmd[i + 4..i + 32];
                let color_enable = p[0];
                let depth_enable = p[1];
                let col = rd32(&p[4..8]);
                let z = rdf(&p[8..12]);
                let x0 = rd32(&p[12..16]);
                let y0 = rd32(&p[16..20]);
                let x1 = rd32(&p[20..24]);
                let y1 = rd32(&p[24..28]);
                if color_enable != 0 {
                    out.clear = [
                        ((col >> 16) & 255) as f32 / 255.0,
                        ((col >> 8) & 255) as f32 / 255.0,
                        (col & 255) as f32 / 255.0,
                        1.0,
                    ];
                }
                if depth_enable != 0 {
                    out.clear_depth = z;
                }
                out.has_clear = true;
                if x0 != 0 || y0 != 0 || x1 != 640 || y1 != 480 || seen_draw {
                    out.extra_clears += 1;
                }
                i += 32;
            }
            _ => {
                out.warning = format!("unknown scene opcode {op} at {i}");
                return Err(out.warning.clone());
            }
        }
    }
    Ok(out)
}
