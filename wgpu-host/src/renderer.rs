//! wgpu host for the render3d-output scene stream.
//!
//! This is the cross-platform replacement for metal/src/wine_host.mm: all GPU
//! work goes through wgpu's public API (Metal, Vulkan, DX12, GLES...), with no
//! Objective-C, Metal, AppKit or CoreGraphics dependency.

use bytemuck::{Pod, Zeroable};
use std::collections::HashMap;
use std::mem::size_of;
use wgpu::util::DeviceExt;

use crate::scene::{Decoded, GpuVertex, Scene, TextureData, decode_scene};

pub const SAMPLE_COUNT: u32 = 4;
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub const MAX_DRAW_STATES: usize = 16384;

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PostParams {
    // Packed vectors match PostParams in shader.wgsl.
    screen: [f32; 4],
    grade: [f32; 4],
    depth: [f32; 4],
    options: [f32; 4],
}

impl PostParams {
    pub fn defaults(w: u32, h: u32) -> Self {
        Self {
            screen: [1.0 / w as f32, 1.0 / h as f32, 0.26, 0.095],
            grade: [0.96, 1.10, 0.52, 0.56],
            options: [0.; 4],
            depth: [0.24, (h as f32 / 160.0).max(4.0), 0.055, 0.024],
        }
    }

    pub fn for_snapshot(&mut self) {
        self.depth = [0.0; 4];
        self.screen[2] = 0.0;
        self.screen[3] = 0.0;
        self.grade = [1.0, 1.0, 1.0, 1.0];
    }
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq)]
struct PipeKey {
    topo: u8,
    blend: bool,
    zfunc: u8,
    zwrite: bool,
}

#[allow(dead_code)]
struct Targets {
    size: [u32; 2],
    msaa_color: wgpu::Texture,
    msaa_view: wgpu::TextureView,
    resolved: wgpu::Texture,
    resolved_view: wgpu::TextureView,
    depth: wgpu::Texture,
    depth_view: wgpu::TextureView,
    gi: wgpu::Texture,
    gi_view: wgpu::TextureView,
    gi_b: wgpu::Texture,
    gi_b_view: wgpu::TextureView,
}

struct CachedTexture {
    bind_group: wgpu::BindGroup,
    texture: wgpu::Texture,
}

struct SnapshotCache {
    w: u32,
    h: u32,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

struct Globals {
    post_buf: wgpu::Buffer,
    alpha_buf: wgpu::Buffer,
    aux_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    alpha_stride: u32,
    alpha_capacity: usize,
}

#[allow(dead_code)]
pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    size: [u32; 2],

    bgl0: wgpu::BindGroupLayout,
    bgl1: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    scene_pipes: HashMap<PipeKey, wgpu::RenderPipeline>,
    blur_pipe: wgpu::RenderPipeline,
    ssgi_pipe: wgpu::RenderPipeline,
    final_pipes: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,

    scene_sampler: wgpu::Sampler,
    post_sampler: wgpu::Sampler,
    dummy_color: wgpu::Texture,
    dummy_color_view: wgpu::TextureView,
    dummy_depth: wgpu::Texture,
    dummy_depth_view: wgpu::TextureView,

    targets: Option<Targets>,
    globals: Globals,
    pack: crate::pack::Pack,
    stage: u8,
    texture_cache: HashMap<(u64, bool), CachedTexture>,
    snapshot_cache: Option<SnapshotCache>,
    white: CachedTexture,
    pub frames_drawn: u64,
}

pub(crate) fn tex_desc(
    label: &'static str,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
    samples: u32,
    usage: wgpu::TextureUsages,
) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w.max(1),
            height: h.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    }
}

fn texture(
    device: &wgpu::Device,
    label: &'static str,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
    samples: u32,
    usage: wgpu::TextureUsages,
) -> (wgpu::Texture, wgpu::TextureView) {
    let t = device.create_texture(&tex_desc(label, w, h, format, samples, usage));
    let v = t.create_view(&wgpu::TextureViewDescriptor::default());
    (t, v)
}

fn map_compare(zf: u8) -> wgpu::CompareFunction {
    match zf {
        0 => wgpu::CompareFunction::Never,
        1 => wgpu::CompareFunction::Less,
        2 => wgpu::CompareFunction::Equal,
        3 => wgpu::CompareFunction::LessEqual,
        4 => wgpu::CompareFunction::Greater,
        5 => wgpu::CompareFunction::NotEqual,
        6 => wgpu::CompareFunction::GreaterEqual,
        _ => wgpu::CompareFunction::Always,
    }
}

fn map_topology(prim: u8) -> Option<wgpu::PrimitiveTopology> {
    match prim {
        0 => Some(wgpu::PrimitiveTopology::PointList),
        1 => Some(wgpu::PrimitiveTopology::LineList),
        2 => Some(wgpu::PrimitiveTopology::LineStrip),
        3 => Some(wgpu::PrimitiveTopology::TriangleList),
        _ => None,
    }
}

const VERTEX_ATTRS: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
    0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4
];

fn vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: size_of::<GpuVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &VERTEX_ATTRS,
    }
}

fn content_hash(t: &TextureData) -> u64 {
    let mut h: u64 = 14695981039346656037;
    let prime: u64 = 1099511628211;
    h = (h ^ t.w as u64).wrapping_mul(prime);
    h = (h ^ t.h as u64).wrapping_mul(prime);
    for c in t.pixels.chunks_exact(4) {
        let v = u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as u64;
        h = (h ^ v).wrapping_mul(prime);
    }
    h
}

impl Renderer {
    pub fn device_ref(&self) -> &wgpu::Device {
        &self.device
    }
    pub fn queue_ref(&self) -> &wgpu::Queue {
        &self.queue
    }
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, size: [u32; 2]) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));

        let bgl0_entries = [
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<PostParams>() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(16),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(16),
                },
                count: None,
            },
        ];
        let bgl0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rogue globals"),
            entries: &bgl0_entries,
        });

        let mut bgl1_entries = Vec::new();
        for binding in 0..3u32 {
            bgl1_entries.push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: if binding == 1 {
                        wgpu::TextureSampleType::Depth
                    } else {
                        wgpu::TextureSampleType::Float { filterable: true }
                    },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: binding == 1,
                },
                count: None,
            });
        }
        for binding in 3..5u32 {
            bgl1_entries.push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            });
        }
        let bgl1 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rogue textures"),
            entries: &bgl1_entries,
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rogue pipeline layout"),
            bind_group_layouts: &[Some(&bgl0), Some(&bgl1)],
            immediate_size: 0,
        });

        let scene_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rogue scene sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let post_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rogue post sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let (dummy_color, dummy_color_view) = texture(
            &device,
            "dummy color",
            1,
            1,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let (dummy_depth, dummy_depth_view) = texture(
            &device,
            "dummy depth",
            1,
            1,
            DEPTH_FORMAT,
            SAMPLE_COUNT,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        );

        let alpha_stride = device.limits().min_uniform_buffer_offset_alignment.max(16) as u32;
        let alpha_capacity = MAX_DRAW_STATES;
        let post_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rogue post params"),
            size: size_of::<PostParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let alpha_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rogue alpha params"),
            size: (alpha_capacity * alpha_stride as usize) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let aux_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rogue post aux"),
            size: 3 * alpha_stride as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rogue globals bind group"),
            layout: &bgl0,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: post_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &alpha_buf,
                        offset: 0,
                        size: wgpu::BufferSize::new(16),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &aux_buf,
                        offset: 0,
                        size: wgpu::BufferSize::new(16),
                    }),
                },
            ],
        });
        let globals = Globals {
            post_buf,
            alpha_buf,
            aux_buf,
            bind_group: globals_bg,
            alpha_stride,
            alpha_capacity,
        };

        let scene_vertex_state = wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_scene"),
            compilation_options: Default::default(),
            buffers: &[Some(vertex_layout())],
        };
        let scene_fragment_state = wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_scene"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        };
        let blend_target = wgpu::ColorTargetState {
            format: HDR_FORMAT,
            blend: Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            write_mask: wgpu::ColorWrites::ALL,
        };
        let blend_fragment_state = wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_scene"),
            compilation_options: Default::default(),
            targets: &[Some(blend_target)],
        };

        let mut scene_pipes = HashMap::new();
        for topo in [0u8, 1, 2, 3] {
            let topology = match topo {
                0 => wgpu::PrimitiveTopology::PointList,
                1 => wgpu::PrimitiveTopology::LineList,
                2 => wgpu::PrimitiveTopology::LineStrip,
                _ => wgpu::PrimitiveTopology::TriangleList,
            };
            for blend in [false, true] {
                for zf in 0..8u8 {
                    for zw in [false, true] {
                        let key = PipeKey {
                            topo,
                            blend,
                            zfunc: zf,
                            zwrite: zw,
                        };
                        let desc = wgpu::RenderPipelineDescriptor {
                            label: Some("rogue scene pipeline"),
                            layout: Some(&pipeline_layout),
                            vertex: scene_vertex_state.clone(),
                            primitive: wgpu::PrimitiveState {
                                topology,
                                ..Default::default()
                            },
                            depth_stencil: Some(wgpu::DepthStencilState {
                                format: DEPTH_FORMAT,
                                depth_write_enabled: Some(zw),
                                depth_compare: Some(map_compare(zf)),
                                stencil: wgpu::StencilState::default(),
                                bias: wgpu::DepthBiasState::default(),
                            }),
                            multisample: wgpu::MultisampleState {
                                count: SAMPLE_COUNT,
                                mask: !0,
                                alpha_to_coverage_enabled: false,
                            },
                            fragment: Some(if blend {
                                blend_fragment_state.clone()
                            } else {
                                scene_fragment_state.clone()
                            }),
                            multiview_mask: None,
                            cache: None,
                        };
                        scene_pipes.insert(key, device.create_render_pipeline(&desc));
                    }
                }
            }
        }

        let full_vertex = wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_full"),
            compilation_options: Default::default(),
            buffers: &[],
        };
        let make_post = |entry: &'static str, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: full_vertex.clone(),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let blur_pipe = make_post("fs_blur", HDR_FORMAT);
        let ssgi_pipe = make_post("fs_ssgi", HDR_FORMAT);
        let mut final_pipes = HashMap::new();
        final_pipes.insert(HDR_FORMAT, make_post("fs_final", HDR_FORMAT));
        final_pipes.insert(
            wgpu::TextureFormat::Rgba8Unorm,
            make_post("fs_final", wgpu::TextureFormat::Rgba8Unorm),
        );
        final_pipes.insert(
            wgpu::TextureFormat::Bgra8Unorm,
            make_post("fs_final", wgpu::TextureFormat::Bgra8Unorm),
        );

        let white_tex = device.create_texture(&tex_desc(
            "white pixel",
            1,
            1,
            wgpu::TextureFormat::Rgba8Unorm,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        ));
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &white_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255u8; 4],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let white_view = white_tex.create_view(&wgpu::TextureViewDescriptor::default());

        // Build the dummy texture group used for all non-scene texture bindings.
        let dummy_views = [&white_view, &dummy_depth_view, &dummy_color_view];
        let white_bg =
            Self::create_tex_bg(&device, &bgl1, &dummy_views, &scene_sampler, &post_sampler);
        let white = CachedTexture {
            bind_group: white_bg,
            texture: white_tex,
        };

        let mut r = Renderer {
            device,
            queue,
            size,
            bgl0,
            bgl1,
            pipeline_layout,
            scene_pipes,
            blur_pipe,
            ssgi_pipe,
            final_pipes,
            scene_sampler,
            post_sampler,
            dummy_color,
            dummy_color_view,
            dummy_depth,
            dummy_depth_view,
            targets: None,
            globals,
            pack: crate::pack::Pack::new(),
            stage: std::env::var("WINGBIT_STAGE")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(9),
            texture_cache: HashMap::new(),
            snapshot_cache: None,
            white,
            frames_drawn: 0,
        };
        r.resize(size);
        r
    }

    fn create_tex_bg(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        views: &[&wgpu::TextureView; 3],
        scene_sampler: &wgpu::Sampler,
        post_sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        let mut entries = Vec::with_capacity(5);
        for (i, v) in views.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: i as u32,
                resource: wgpu::BindingResource::TextureView(v),
            });
        }
        entries.push(wgpu::BindGroupEntry {
            binding: 3,
            resource: wgpu::BindingResource::Sampler(scene_sampler),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::Sampler(post_sampler),
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rogue textures bind group"),
            layout,
            entries: &entries,
        })
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        let w = size[0].max(1);
        let h = size[1].max(1);
        if self.targets.as_ref().is_some_and(|t| t.size == [w, h]) {
            return;
        }
        self.size = [w, h];
        // At the normal 1280x960 Retina window size, shade four subpixels
        // per output pixel. Larger drawables already supply high resolution.
        let scale = if u64::from(w) * u64::from(h) <= 1280 * 960
            && w.max(h) <= self.device.limits().max_texture_dimension_2d / 2
        {
            2
        } else {
            1
        };
        let (w, h) = (w * scale, h * scale);

        let (msaa_color, msaa_view) = texture(
            &self.device,
            "msaa color",
            w,
            h,
            HDR_FORMAT,
            SAMPLE_COUNT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let (resolved, resolved_view) = texture(
            &self.device,
            "resolved",
            w,
            h,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let (depth, depth_view) = texture(
            &self.device,
            "msaa depth",
            w,
            h,
            DEPTH_FORMAT,
            SAMPLE_COUNT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let gw = (w + 3) / 4;
        let gh = (h + 3) / 4;
        let (gi, gi_view) = texture(
            &self.device,
            "gi",
            gw,
            gh,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let (gi_b, gi_b_view) = texture(
            &self.device,
            "gi b",
            gw,
            gh,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        self.targets = Some(Targets {
            size: self.size,
            msaa_color,
            msaa_view,
            resolved,
            resolved_view,
            depth,
            depth_view,
            gi,
            gi_view,
            gi_b,
            gi_b_view,
        });
    }

    fn write_globals_scene(&mut self, dec: &Decoded) -> Result<[f32; 4], String> {
        let count = dec.draws.len();
        if count > self.globals.alpha_capacity {
            return Err(format!("too many draws for alpha buffer: {count}"));
        }
        let stride = self.globals.alpha_stride as usize;
        let mut alpha = vec![0u8; count * stride];
        let mut far = f32::INFINITY;
        let mut near = 0.0_f32;
        for (i, d) in dec.draws.iter().enumerate() {
            let vertices = &dec.vertices[d.first as usize..(d.first + d.count) as usize];
            let kind = draw_kind(vertices, d.state.zwrite != 0, d.state.blend != 0);
            if self.stage >= 6 && kind == 1.0 {
                for v in vertices {
                    let r = v.uvrhw[2];
                    if r.is_finite() && r > 1e-8 {
                        far = far.min(r);
                        near = near.max(r);
                    }
                }
            }
            let mut umin = f32::INFINITY;
            let mut vmin = f32::INFINITY;
            let mut umax = f32::NEG_INFINITY;
            let mut vmax = f32::NEG_INFINITY;
            for v in vertices {
                let r = v.uvrhw[2];
                if r > 0.0 {
                    let u = v.uvrhw[0] / r;
                    let vv = v.uvrhw[1] / r;
                    umin = umin.min(u);
                    vmin = vmin.min(vv);
                    umax = umax.max(u);
                    vmax = vmax.max(vv);
                }
            }
            let flat =
                kind == 0.0 && !vertices.is_empty() && vertices.iter().all(|v| v.uvrhw[2] > 0.0);
            let offset_tile = flat
                && d.state.zwrite == 0
                && vertices.len() == 6
                && (0.001..=0.02).contains(&umin)
                && (0.001..=0.02).contains(&vmin)
                && (0.98..=1.02).contains(&(umax - umin))
                && (0.98..=1.02).contains(&(vmax - vmin));
            let clamp_tile = flat && umin >= -0.02 && vmin >= -0.02 && umax <= 1.02 && vmax <= 1.02;
            let packed_offset = ((umin.clamp(0.0, 1.0) * 65535.0).round() as u32)
                | (((vmin.clamp(0.0, 1.0) * 65535.0).round() as u32) << 16);
            let ap: [f32; 4] = [
                d.state.alphafunc as f32,
                d.state.alpharef as f32 / 255.0,
                if offset_tile {
                    4.0
                } else if clamp_tile {
                    3.0
                } else {
                    kind
                },
                if offset_tile {
                    f32::from_bits(packed_offset)
                } else {
                    self.stage as f32
                },
            ];
            alpha[i * stride..i * stride + 16].copy_from_slice(bytemuck::bytes_of(&ap));
        }
        if !alpha.is_empty() {
            self.queue.write_buffer(&self.globals.alpha_buf, 0, &alpha);
        }
        Ok(scene_options(self.stage as f32, far, near, dec.clear))
    }

    fn write_post_globals(&mut self, post: &PostParams) {
        self.queue
            .write_buffer(&self.globals.post_buf, 0, bytemuck::bytes_of(post));
        let stride = self.globals.alpha_stride as usize;
        let mut aux = vec![0u8; 3 * stride];
        let put = |aux: &mut Vec<u8>, i: usize, v: [f32; 4]| {
            aux[i * stride..i * stride + 16].copy_from_slice(bytemuck::bytes_of(&v));
        };
        let tex = &self.targets.as_ref().unwrap().resolved;
        let (w, h) = (tex.width(), tex.height());
        put(&mut aux, 1, [1.0 / w.div_ceil(4) as f32, 0.0, 0.0, 0.0]);
        put(&mut aux, 2, [0.0, 1.0 / h.div_ceil(4) as f32, 0.0, 0.0]);
        self.queue.write_buffer(&self.globals.aux_buf, 0, &aux);
    }

    /// Returns the index of a cached texture bind-group, if the texture index
    /// exists and has non-zero size. All GPU uploads for the frame happen here.
    fn upload_scene_textures(
        &mut self,
        scene: &Scene,
        dec: &Decoded,
    ) -> Vec<[Option<(u64, bool)>; 2]> {
        let mut needed = vec![[false; 2]; scene.textures.len()];
        for draw in &dec.draws {
            if let Some(flags) = usize::try_from(draw.texture)
                .ok()
                .and_then(|i| needed.get_mut(i))
            {
                let vertices =
                    &dec.vertices[draw.first as usize..(draw.first + draw.count) as usize];
                flags[usize::from(clamped_flat_draw(
                    vertices,
                    draw.state.zwrite != 0,
                    draw.state.blend != 0,
                ))] = true;
            }
        }
        let mut result = vec![[None; 2]; scene.textures.len()];
        for (i, t) in scene.textures.iter().enumerate() {
            if t.w == 0 || t.h == 0 || t.pixels.len() != t.w as usize * t.h as usize * 4 {
                continue;
            }
            let hash = content_hash(t);
            for clamp in [false, true] {
                if !needed[i][usize::from(clamp)] {
                    continue;
                }
                let key = (hash, clamp);
                if !self.texture_cache.contains_key(&key) {
                    let enhanced = self.pack.resolve(hash, t);
                    let (tex, view) = crate::filter::upload(
                        &self.device,
                        &self.queue,
                        enhanced.as_ref().unwrap_or(t),
                        enhanced.is_some(),
                        clamp,
                    );
                    let bg = Self::create_tex_bg(
                        &self.device,
                        &self.bgl1,
                        &[&view, &self.dummy_depth_view, &self.dummy_color_view],
                        &self.scene_sampler,
                        &self.post_sampler,
                    );
                    self.texture_cache.insert(
                        key,
                        CachedTexture {
                            bind_group: bg,
                            texture: tex,
                        },
                    );
                }
                result[i][usize::from(clamp)] = Some(key);
            }
        }
        let texels: u64 = self
            .texture_cache
            .values()
            .map(|t| u64::from(t.texture.width()) * u64::from(t.texture.height()))
            .sum();
        if self.texture_cache.len() > 800 || texels > 96 * 1024 * 1024 {
            let active: std::collections::HashSet<_> = result
                .iter()
                .flat_map(|x| x.iter().flatten().copied())
                .collect();
            self.texture_cache.retain(|key, _| active.contains(key));
        }
        result
    }

    fn post_bind_group(&self, views: &[&wgpu::TextureView; 3]) -> wgpu::BindGroup {
        Self::create_tex_bg(
            &self.device,
            &self.bgl1,
            views,
            &self.scene_sampler,
            &self.post_sampler,
        )
    }

    fn post_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        pipeline: &wgpu::RenderPipeline,
        tex_bg: &wgpu::BindGroup,
        aux_offset: u32,
    ) {
        let desc = wgpu::RenderPassDescriptor {
            label: Some("rogue post pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        };
        let mut rp = encoder.begin_render_pass(&desc);
        rp.set_pipeline(pipeline);
        rp.set_bind_group(0, Some(&self.globals.bind_group), &[0, aux_offset]);
        rp.set_bind_group(1, Some(tex_bg), &[]);
        rp.draw(0..3, 0..1);
    }

    /// Render a decoded 3D scene to `out_view`. `out_format` must be a format
    /// with a final pipeline (Rgba8Unorm or Bgra8Unorm in practice).
    pub fn render_scene(
        &mut self,
        scene: &Scene,
        out_view: &wgpu::TextureView,
        out_format: wgpu::TextureFormat,
    ) -> Result<(), String> {
        self.resize(self.size);
        let [w, h] = self.size;
        let dec = decode_scene(scene, w, h)?;
        if dec.unsupported_prims > 0 {
            return Err(format!("unsupported primitives: {}", dec.unsupported_prims));
        }
        if dec.draws.is_empty() {
            return Err("scene has no draws".into());
        }
        let options = self.write_globals_scene(&dec)?;

        let target = &self.targets.as_ref().unwrap().resolved;
        let mut post = PostParams::defaults(target.width(), target.height());
        post.options = options;
        self.write_post_globals(&post);

        let texture_keys = self.upload_scene_textures(scene, &dec);
        let vb = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("scene vertices"),
                contents: bytemuck::cast_slice(&dec.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rogue scene encoder"),
            });
        {
            let t = self.targets.as_ref().unwrap();
            let c = dec.clear;
            let desc = wgpu::RenderPassDescriptor {
                label: Some("rogue scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.msaa_view,
                    depth_slice: None,
                    resolve_target: Some(&t.resolved_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: c[0] as f64,
                            g: c[1] as f64,
                            b: c[2] as f64,
                            a: c[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(dec.clear_depth),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            };
            let mut rp = encoder.begin_render_pass(&desc);
            rp.set_vertex_buffer(0, vb.slice(..));
            let stride = self.globals.alpha_stride;
            for (di, d) in dec.draws.iter().enumerate() {
                let Some(topo) = map_topology(d.prim) else {
                    continue;
                };
                let topo = match topo {
                    wgpu::PrimitiveTopology::PointList => 0,
                    wgpu::PrimitiveTopology::LineList => 1,
                    wgpu::PrimitiveTopology::LineStrip => 2,
                    _ => 3,
                };
                let key = PipeKey {
                    topo,
                    blend: d.state.blend != 0,
                    zfunc: d.state.zfunc,
                    zwrite: d.state.zwrite != 0,
                };
                let pipe = self
                    .scene_pipes
                    .get(&key)
                    .ok_or_else(|| format!("missing scene pipeline {key:?}"))?;
                rp.set_pipeline(pipe);
                rp.set_bind_group(0, Some(&self.globals.bind_group), &[di as u32 * stride, 0]);
                let bg = match usize::try_from(d.texture)
                    .ok()
                    .and_then(|index| texture_keys.get(index))
                    .and_then(|keys| {
                        keys[usize::from(clamped_flat_draw(
                            &dec.vertices[d.first as usize..(d.first + d.count) as usize],
                            d.state.zwrite != 0,
                            d.state.blend != 0,
                        ))]
                    }) {
                    Some(k) => &self.texture_cache.get(&k).unwrap().bind_group,
                    None => &self.white.bind_group,
                };
                rp.set_bind_group(1, Some(bg), &[]);
                rp.draw(d.first..d.first + d.count, 0..1);
            }
        }

        let t = self.targets.as_ref().unwrap();
        let d = &self.dummy_color_view;
        let dd = &self.dummy_depth_view;
        if post.depth[2] > 0.0001 {
            let bg = self.post_bind_group(&[&t.resolved_view, &t.depth_view, d]);
            self.post_pass(&mut encoder, &t.gi_view, &self.ssgi_pipe, &bg, 0);
            let bg = self.post_bind_group(&[&t.gi_view, dd, d]);
            self.post_pass(
                &mut encoder,
                &t.gi_b_view,
                &self.blur_pipe,
                &bg,
                self.globals.alpha_stride,
            );
            let bg = self.post_bind_group(&[&t.gi_b_view, dd, d]);
            self.post_pass(
                &mut encoder,
                &t.gi_view,
                &self.blur_pipe,
                &bg,
                2 * self.globals.alpha_stride,
            );
        }
        // final
        let final_bg = self.post_bind_group(&[&t.resolved_view, &t.depth_view, &t.gi_view]);
        let final_pipe = self
            .final_pipes
            .get(&out_format)
            .ok_or_else(|| format!("no final pipeline for {out_format:?}"))?;
        self.post_pass(&mut encoder, out_view, final_pipe, &final_bg, 0);

        self.queue.submit(Some(encoder.finish()));
        self.frames_drawn += 1;
        Ok(())
    }

    /// Present a 2D snapshot through the same post chain (depth effects off).
    pub fn render_snapshot(
        &mut self,
        rgba: &[u8],
        sw: u32,
        sh: u32,
        out_view: &wgpu::TextureView,
        out_format: wgpu::TextureFormat,
    ) -> Result<(), String> {
        if rgba.len() != (sw as usize) * (sh as usize) * 4 {
            return Err("snapshot size mismatch".into());
        }
        let mut post = PostParams::defaults(self.size[0], self.size[1]);
        post.for_snapshot();
        self.write_post_globals(&post);
        let valid_size = self
            .snapshot_cache
            .as_ref()
            .is_some_and(|c| c.w == sw && c.h == sh);
        if !valid_size {
            let (t, v) = texture(
                &self.device,
                "snapshot",
                sw,
                sh,
                wgpu::TextureFormat::Rgba8Unorm,
                1,
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            );
            let bg = self.post_bind_group(&[&v, &self.dummy_depth_view, &self.dummy_color_view]);
            self.snapshot_cache = Some(SnapshotCache {
                w: sw,
                h: sh,
                texture: t,
                bind_group: bg,
            });
        }
        let cache = self.snapshot_cache.as_ref().unwrap();
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &cache.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(sw * 4),
                rows_per_image: Some(sh),
            },
            wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
        );

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rogue snapshot"),
            });
        let final_bg = &cache.bind_group;
        let final_pipe = self
            .final_pipes
            .get(&out_format)
            .ok_or_else(|| format!("no final pipeline for {out_format:?}"))?;
        self.post_pass(&mut encoder, out_view, final_pipe, &final_bg, 0);
        self.queue.submit(Some(encoder.finish()));
        self.frames_drawn += 1;
        Ok(())
    }
}

fn clamped_flat_draw(vertices: &[GpuVertex], writes_depth: bool, blended: bool) -> bool {
    draw_kind(vertices, writes_depth, blended) == 0.0
        && !vertices.is_empty()
        && vertices.iter().all(|v| {
            let r = v.uvrhw[2];
            r > 0.0
                && (-0.02..=1.02).contains(&(v.uvrhw[0] / r))
                && (-0.02..=1.02).contains(&(v.uvrhw[1] / r))
        })
}

// Normalize reciprocal W across games without assuming a hardware Z convention.
fn scene_options(stage: f32, far: f32, near: f32, clear: [f32; 4]) -> [f32; 4] {
    if !far.is_finite() || near <= 2.0 * far {
        return [stage, 0., 0., 0.];
    }
    let strength = ((near / far - 2.) / 4.).min(1.);
    let light = clear[0] * 0.213 + clear[1] * 0.715 + clear[2] * 0.072;
    [stage, far, strength, light.clamp(0., 1.)]
}

#[test]
fn atmosphere_requires_perspective_range() {
    for far in [f32::INFINITY, 1., 0.6] {
        assert_eq!(scene_options(6., far, 1., [1.; 4]), [6., 0., 0., 0.]);
    }
    assert_eq!(scene_options(6., 0.01, 1., [0.; 4]), [6., 0.01, 1., 0.]);
}

// Keep screen-space layers and constant-depth backgrounds on the original path.
// Use relative changes rather than assuming a particular projection or depth range.
fn draw_kind(vertices: &[GpuVertex], writes_depth: bool, blended: bool) -> f32 {
    let Some(first) = vertices.first() else {
        return 0.0;
    };
    let varying = vertices.iter().skip(1).any(|v| {
        (v.clip[2] - first.clip[2]).abs() > 0.000001
            || (v.uvrhw[2] - first.uvrhw[2]).abs() > first.uvrhw[2].abs() * 0.0001
    });
    if writes_depth && varying {
        1.0
    } else if blended && !writes_depth && first.clip[2] > 0.0001 && first.clip[2] < 0.9999 {
        2.0
    } else {
        0.0
    }
}
#[test]
fn separate_overlays_surfaces_and_translucent_effects() {
    let mut v = [GpuVertex::zeroed(); 3];
    assert_eq!(draw_kind(&v, false, true), 0.);
    for a in &mut v {
        a.clip[2] = 0.99;
    }
    assert_eq!(draw_kind(&v, true, false), 0.);
    v[1].clip[2] = 0.97;
    assert_eq!(draw_kind(&v, true, true), 1.);
    assert_eq!(draw_kind(&v, false, true), 2.);
}

#[test]
fn depth_compare_modes_match_captured_values() {
    use wgpu::CompareFunction::*;
    for (mode, expected) in [
        Never,
        Less,
        Equal,
        LessEqual,
        Greater,
        NotEqual,
        GreaterEqual,
        Always,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(map_compare(mode as u8), expected);
    }
}
