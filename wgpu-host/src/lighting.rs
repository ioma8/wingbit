//! Recover view-space normals from transformed D3D vertices. The stream
//! supplies reciprocal W, but no model matrices, FOV or material normals.
use crate::scene::{Decoded, GpuVertex};
use std::collections::HashMap;

type Vec3 = [f32; 3];

fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn unit(v: Vec3) -> Option<Vec3> {
    let len = dot(v, v).sqrt();
    (len.is_finite() && len > 1e-10).then(|| v.map(|x| x / len))
}
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn position(v: &GpuVertex, aspect: f32) -> Vec3 {
    // Approximate a 60-degree vertical field of view, looking down -Z.
    let z = 1.0 / v.uvrhw[2];
    [
        v.clip[0] * aspect * z * 0.57735,
        v.clip[1] * z * 0.57735,
        -z,
    ]
}

fn key(v: &GpuVertex) -> [i32; 3] {
    // Shared vertices can differ slightly after clipping.
    [
        (v.clip[0] * 8192.0).round() as i32,
        (v.clip[1] * 8192.0).round() as i32,
        (v.clip[2] * 65536.0).round() as i32,
    ]
}

pub fn reconstruct(scene: &mut Decoded, aspect: f32) {
    // A linked list per shared corner avoids allocating a Vec per vertex.
    let vertices = &mut scene.vertices;
    let mut heads = HashMap::with_capacity(vertices.len() / 3);
    let mut links = vec![None; vertices.len()];
    for draw in &scene.draws {
        if draw.prim != 3 || draw.state.blend != 0 || draw.state.zwrite == 0 {
            continue;
        }
        let start = draw.first as usize;
        let end = start + draw.count as usize;
        for (face, tri) in vertices[start..end].chunks_exact_mut(3).enumerate() {
            if tri.iter().any(|v| !(1e-7..1.0).contains(&v.uvrhw[2])) {
                continue;
            }
            // Flat-depth screen cards include the tiled sky, text and overlays.
            if tri.iter().all(|v| v.uvrhw[2] == tri[0].uvrhw[2]) {
                if draw.state.zfunc == 7 && tri[0].clip[2] > 0.99 {
                    for v in tri {
                        v.uvrhw[3] = -1.0;
                    }
                }
                continue;
            }
            let a = position(&tri[0], aspect);
            let b = sub(position(&tri[1], aspect), a);
            let c = sub(position(&tri[2], aspect), a);
            let Some(mut n) = unit([
                b[1] * c[2] - b[2] * c[1],
                b[2] * c[0] - b[0] * c[2],
                b[0] * c[1] - b[1] * c[0],
            ]) else {
                continue;
            };
            if dot(n, a) > 0.0 {
                n = n.map(|x| -x);
            }
            for (j, v) in tri.iter_mut().enumerate() {
                let i = start + 3 * face + j;
                v.normal = [n[0], n[1], n[2], 1.0];
                // The landscape pass uses ALWAYS. Depth-tested objects
                // retain narrow creases and receive a harder reflection.
                v.uvrhw[3] = if draw.state.zfunc == 7 { 1.0 } else { 0.0 };
                links[i] = heads.insert(key(v), i);
            }
        }
    }

    let faces: Vec<Vec3> = vertices
        .iter()
        .map(|v| [v.normal[0], v.normal[1], v.normal[2]])
        .collect();
    for (i, v) in vertices.iter_mut().enumerate() {
        if v.normal[3] == 0.0 {
            continue;
        }
        let mut next = heads.get(&key(v)).copied();
        let mut sum = [0.0; 3];
        let limit = if v.uvrhw[3] > 0.5 { 0.18 } else { 0.80 };
        for _ in 0..32 {
            let Some(j) = next else { break };
            let cosine = dot(faces[i], faces[j]);
            if cosine > limit {
                for (s, x) in sum.iter_mut().zip(faces[j]) {
                    *s += x * (cosine - limit);
                }
            }
            next = links[j];
        }
        let normal = unit(sum).unwrap_or(faces[i]);
        // Perspective-correct interpolation, like UVs in this stream.
        v.normal[..3].copy_from_slice(&normal.map(|x| x * v.uvrhw[2]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Draw, State};

    fn triangle() -> Decoded {
        let mut scene = Decoded::default();
        for (x, y, w) in [(-0.2, 0.2, 0.5), (0.2, 0.2, 0.5), (0.0, -0.2, 0.4)] {
            scene.vertices.push(GpuVertex {
                clip: [x, y, 0.1 / w, 1.0],
                color: [1.0; 4],
                uvrhw: [0., 0., w, 0.],
                normal: [0.; 4],
            });
        }
        scene.draws.push(Draw {
            first: 0,
            count: 3,
            prim: 3,
            texture: 1,
            state: State::default(),
        });
        scene
    }

    #[test]
    fn normals_face_camera_and_keep_reciprocal_w() {
        let mut s = triangle();
        reconstruct(&mut s, 4.0 / 3.0);
        for v in s.vertices {
            let n = [v.normal[0], v.normal[1], v.normal[2]];
            assert!(dot(n, position(&v, 4.0 / 3.0)) < 0.);
            assert!((dot(n, n).sqrt() - v.uvrhw[2]).abs() < 1e-5);
        }
    }

    #[test]
    fn skip_blended_overlays_flat_cards_and_degenerate_faces() {
        for case in 0..3 {
            let mut s = triangle();
            match case {
                0 => s.draws[0].state.blend = 1,
                1 => s.vertices[2].uvrhw[2] = 0.5,
                _ => s.vertices[2] = s.vertices[1],
            }
            reconstruct(&mut s, 1.0);
            assert!(s.vertices.iter().all(|v| v.normal == [0.; 4]));
        }
    }
}
