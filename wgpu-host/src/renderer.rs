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
    pub p0: [f32; 4],
    pub p1: [f32; 4],
    pub p2: [f32; 4],
    pub p3: [f32; 4],
    pub p4: [f32; 4],
    pub p5: [f32; 4],
    pub p6: [f32; 4],
    pub p7: [f32; 4],
    pub p8: [f32; 4],
    pub p9: [f32; 4],
    pub p10: [f32; 4],
    pub p11: [f32; 4],
    pub p12: [f32; 4],
}

impl PostParams {
    pub fn defaults(w: u32, h: u32) -> Self {
        Self {
            p0: [0.26, 0.60, 0.18, 1.16],
            p1: [1.0, 0.10, 0.17, 0.18],
            p2: [0.02, 0.25, 0.80, 2.0],
            p3: [1.0 / w as f32, 1.0 / h as f32, 0.3, 0.45],
            p4: [0.0012, 0.10, 2.0, 0.0],
            p5: [0.018, 0.8, 0.16, 0.014],
            p6: [0.35, 0.035, 0.82, 0.0],
            p7: [0.35, f32::max(4.0, h as f32 / 180.0), 0.22, 0.0],
            p8: [0.65, 0.0, 0.0, 0.0],
            p9: [0.08, 30.0, 0.05, 0.0],
            p10: [0.42, 0.0, 0.0, 0.0],
            p11: [0.30, 0.22, 0.38, 0.0],
            p12: [0.06, 0.035, 1.2, 0.0],
        }
    }

    /// The same depth-free flags used by metal/src/replay.mm's snapshot path.
    pub fn for_snapshot(&mut self) {
        self.p7[0] = 0.0;
        self.p7[2] = 0.0;
        self.p7[3] = 0.0;
        self.p9 = [0.0; 4];
        self.p12[0] = 0.0;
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
    bloom_a: wgpu::Texture,
    bloom_a_view: wgpu::TextureView,
    bloom_b: wgpu::Texture,
    bloom_b_view: wgpu::TextureView,
    streak: wgpu::Texture,
    streak_view: wgpu::TextureView,
    bokeh: wgpu::Texture,
    bokeh_view: wgpu::TextureView,
    history: wgpu::Texture,
    history_view: wgpu::TextureView,
    gi: wgpu::Texture,
    gi_view: wgpu::TextureView,
    gi_b: wgpu::Texture,
    gi_b_view: wgpu::TextureView,
}

struct CachedTexture {
    bind_group: wgpu::BindGroup,
    _texture: wgpu::Texture,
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
    bright_pipe: wgpu::RenderPipeline,
    blur_pipe: wgpu::RenderPipeline,
    bokeh_pipe: wgpu::RenderPipeline,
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
    texture_cache: HashMap<u64, CachedTexture>,
    white: CachedTexture,
    history_valid: bool,
    pub frames_drawn: u64,
}

fn tex_desc(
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
        1 => wgpu::CompareFunction::Less,
        2 => wgpu::CompareFunction::Equal,
        3 => wgpu::CompareFunction::LessEqual,
        4 => wgpu::CompareFunction::Greater,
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
        let v = u32::from_ne_bytes([c[0], c[1], c[2], c[3]]) as u64;
        h = (h ^ v).wrapping_mul(prime);
    }
    h
}

fn tex_views<'a>(
    scene: &'a wgpu::TextureView,
    bloom: &'a wgpu::TextureView,
    streak: &'a wgpu::TextureView,
    bokeh: &'a wgpu::TextureView,
    depth: &'a wgpu::TextureView,
    hist: &'a wgpu::TextureView,
    gi: &'a wgpu::TextureView,
) -> [&'a wgpu::TextureView; 7] {
    [scene, bloom, streak, bokeh, depth, hist, gi]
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
        for binding in 0..7u32 {
            bgl1_entries.push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: if binding == 4 {
                        wgpu::TextureSampleType::Depth
                    } else {
                        wgpu::TextureSampleType::Float { filterable: true }
                    },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: binding == 4,
                },
                count: None,
            });
        }
        for binding in 7..9u32 {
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
            size: 6 * alpha_stride as u64,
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
        let bright_pipe = make_post("fs_bright", HDR_FORMAT);
        let blur_pipe = make_post("fs_blur", HDR_FORMAT);
        let bokeh_pipe = make_post("fs_bokeh", HDR_FORMAT);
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
        let dummy_views = tex_views(
            &white_view,
            &dummy_color_view,
            &dummy_color_view,
            &dummy_color_view,
            &dummy_depth_view,
            &dummy_color_view,
            &dummy_color_view,
        );
        let white_bg =
            Self::create_tex_bg(&device, &bgl1, &dummy_views, &scene_sampler, &post_sampler);
        let white = CachedTexture {
            bind_group: white_bg,
            _texture: white_tex,
        };

        let mut r = Renderer {
            device,
            queue,
            size,
            bgl0,
            bgl1,
            pipeline_layout,
            scene_pipes,
            bright_pipe,
            blur_pipe,
            bokeh_pipe,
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
            texture_cache: HashMap::new(),
            white,
            history_valid: false,
            frames_drawn: 0,
        };
        r.resize(size);
        r
    }

    fn create_tex_bg(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        views: &[&wgpu::TextureView; 7],
        scene_sampler: &wgpu::Sampler,
        post_sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        let mut entries = Vec::with_capacity(9);
        for (i, v) in views.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: i as u32,
                resource: wgpu::BindingResource::TextureView(v),
            });
        }
        entries.push(wgpu::BindGroupEntry {
            binding: 7,
            resource: wgpu::BindingResource::Sampler(scene_sampler),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: 8,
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
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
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
        let bw = (w + 1) / 2;
        let bh = (h + 1) / 2;
        let (bloom_a, bloom_a_view) = texture(
            &self.device,
            "bloom a",
            bw,
            bh,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let (bloom_b, bloom_b_view) = texture(
            &self.device,
            "bloom b",
            bw,
            bh,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let (streak, streak_view) = texture(
            &self.device,
            "streak",
            bw,
            bh,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let (bokeh, bokeh_view) = texture(
            &self.device,
            "bokeh",
            bw,
            bh,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let (history, history_view) = texture(
            &self.device,
            "history",
            w,
            h,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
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
            size: [w, h],
            msaa_color,
            msaa_view,
            resolved,
            resolved_view,
            depth,
            depth_view,
            bloom_a,
            bloom_a_view,
            bloom_b,
            bloom_b_view,
            streak,
            streak_view,
            bokeh,
            bokeh_view,
            history,
            history_view,
            gi,
            gi_view,
            gi_b,
            gi_b_view,
        });
        self.history_valid = false;
    }

    fn write_globals_scene(&mut self, dec: &Decoded) -> Result<(), String> {
        let count = dec.draws.len();
        if count > self.globals.alpha_capacity {
            return Err(format!("too many draws for alpha buffer: {count}"));
        }
        let stride = self.globals.alpha_stride as usize;
        let mut alpha = vec![0u8; count * stride];
        for (i, d) in dec.draws.iter().enumerate() {
            let ap: [f32; 4] = [
                d.state.alphafunc as f32,
                d.state.alpharef as f32 / 255.0,
                0.0,
                0.0,
            ];
            alpha[i * stride..i * stride + 16].copy_from_slice(bytemuck::bytes_of(&ap));
        }
        if !alpha.is_empty() {
            self.queue.write_buffer(&self.globals.alpha_buf, 0, &alpha);
        }
        Ok(())
    }

    fn write_post_globals(&mut self, post: &PostParams) {
        self.queue
            .write_buffer(&self.globals.post_buf, 0, bytemuck::bytes_of(post));
        let stride = self.globals.alpha_stride as usize;
        let mut aux = vec![0u8; 6 * stride];
        let put = |aux: &mut Vec<u8>, i: usize, v: [f32; 4]| {
            aux[i * stride..i * stride + 16].copy_from_slice(bytemuck::bytes_of(&v));
        };
        put(&mut aux, 0, [0.0; 4]);
        put(
            &mut aux,
            1,
            [post.p2[3] / ((self.size[0] + 1) / 2) as f32, 0.0, 0.0, 0.0],
        );
        put(
            &mut aux,
            2,
            [0.0, post.p2[3] / ((self.size[1] + 1) / 2) as f32, 0.0, 0.0],
        );
        put(
            &mut aux,
            3,
            [
                f32::max(4.0, post.p2[3] * 4.0) / ((self.size[0] + 1) / 2) as f32,
                0.0,
                0.0,
                0.0,
            ],
        );
        put(
            &mut aux,
            4,
            [post.p12[2] / ((self.size[0] + 3) / 4) as f32, 0.0, 0.0, 0.0],
        );
        put(
            &mut aux,
            5,
            [0.0, post.p12[2] / ((self.size[1] + 3) / 4) as f32, 0.0, 0.0],
        );
        self.queue.write_buffer(&self.globals.aux_buf, 0, &aux);
    }

    /// Returns the index of a cached texture bind-group, if the texture index
    /// exists and has non-zero size. All GPU uploads for the frame happen here.
    fn upload_scene_textures(&mut self, scene: &Scene) -> Vec<Option<u64>> {
        if self.texture_cache.len() > 800 {
            self.texture_cache.clear();
        }
        let mut result = Vec::with_capacity(scene.textures.len());
        let dummy_color = &self.dummy_color_view;
        let dummy_depth = &self.dummy_depth_view;
        for t in &scene.textures {
            if t.w == 0 || t.h == 0 || t.pixels.len() != (t.w as usize) * (t.h as usize) * 4 {
                result.push(None);
                continue;
            }
            let key = content_hash(t);
            if !self.texture_cache.contains_key(&key) {
                let (tex, view) = texture(
                    &self.device,
                    "scene texture",
                    t.w,
                    t.h,
                    wgpu::TextureFormat::Bgra8Unorm,
                    1,
                    wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                );
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &t.pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(t.w * 4),
                        rows_per_image: Some(t.h),
                    },
                    wgpu::Extent3d {
                        width: t.w,
                        height: t.h,
                        depth_or_array_layers: 1,
                    },
                );
                let views = tex_views(
                    &view,
                    dummy_color,
                    dummy_color,
                    dummy_color,
                    dummy_depth,
                    dummy_color,
                    dummy_color,
                );
                let bg = Self::create_tex_bg(
                    &self.device,
                    &self.bgl1,
                    &views,
                    &self.scene_sampler,
                    &self.post_sampler,
                );
                self.texture_cache.insert(
                    key,
                    CachedTexture {
                        bind_group: bg,
                        _texture: tex,
                    },
                );
            }
            result.push(Some(key));
        }
        result
    }

    fn post_bind_group(&self, views: &[&wgpu::TextureView; 7]) -> wgpu::BindGroup {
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

    fn upload_snapshot_texture(
        &self,
        rgba: &[u8],
        w: u32,
        h: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let (t, v) = texture(
            &self.device,
            "snapshot",
            w,
            h,
            wgpu::TextureFormat::Rgba8Unorm,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &t,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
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
        (t, v)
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
        self.write_globals_scene(&dec)?;

        let mut post = PostParams::defaults(w, h);
        post.p4[3] = (self.frames_drawn % 4096) as f32;
        post.p7[3] = if self.history_valid { 1.0 } else { 0.0 };
        self.write_post_globals(&post);

        let texture_keys = self.upload_scene_textures(scene);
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
                let bg = match texture_keys.get(d.texture.max(0) as usize).and_then(|x| *x) {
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
        // bright: resolved -> bloomA
        let bg_bright = self.post_bind_group(&tex_views(&t.resolved_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_a_view,
            &self.bright_pipe,
            &bg_bright,
            0,
        );
        // bokeh: bloomA -> bokeh
        let bg_bokeh = self.post_bind_group(&tex_views(&t.bloom_a_view, d, d, d, dd, d, d));
        self.post_pass(&mut encoder, &t.bokeh_view, &self.bokeh_pipe, &bg_bokeh, 0);
        // bloom blur (H/V x2)
        let bg = self.post_bind_group(&tex_views(&t.bloom_a_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_b_view,
            &self.blur_pipe,
            &bg,
            1 * self.globals.alpha_stride,
        );
        let bg = self.post_bind_group(&tex_views(&t.bloom_b_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_a_view,
            &self.blur_pipe,
            &bg,
            2 * self.globals.alpha_stride,
        );
        let bg = self.post_bind_group(&tex_views(&t.bloom_a_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_b_view,
            &self.blur_pipe,
            &bg,
            1 * self.globals.alpha_stride,
        );
        let bg = self.post_bind_group(&tex_views(&t.bloom_b_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_a_view,
            &self.blur_pipe,
            &bg,
            2 * self.globals.alpha_stride,
        );
        // streak (horizontal from bloom into bloomB, then streak)
        let bg = self.post_bind_group(&tex_views(&t.bloom_a_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_b_view,
            &self.blur_pipe,
            &bg,
            3 * self.globals.alpha_stride,
        );
        let bg = self.post_bind_group(&tex_views(&t.bloom_b_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.streak_view,
            &self.blur_pipe,
            &bg,
            3 * self.globals.alpha_stride,
        );

        if post.p12[0] > 0.0001 {
            let bg =
                self.post_bind_group(&tex_views(&t.resolved_view, d, d, d, &t.depth_view, d, d));
            self.post_pass(&mut encoder, &t.gi_view, &self.ssgi_pipe, &bg, 0);
            let bg = self.post_bind_group(&tex_views(&t.gi_view, d, d, d, dd, d, d));
            self.post_pass(
                &mut encoder,
                &t.gi_b_view,
                &self.blur_pipe,
                &bg,
                4 * self.globals.alpha_stride,
            );
            let bg = self.post_bind_group(&tex_views(&t.gi_b_view, d, d, d, dd, d, d));
            self.post_pass(
                &mut encoder,
                &t.gi_view,
                &self.blur_pipe,
                &bg,
                5 * self.globals.alpha_stride,
            );
        }
        // final
        let final_bg = self.post_bind_group(&tex_views(
            &t.resolved_view,
            &t.bloom_a_view,
            &t.streak_view,
            &t.bokeh_view,
            &t.depth_view,
            &t.history_view,
            &t.gi_view,
        ));
        let final_pipe = self
            .final_pipes
            .get(&out_format)
            .ok_or_else(|| format!("no final pipeline for {out_format:?}"))?;
        self.post_pass(&mut encoder, out_view, final_pipe, &final_bg, 0);

        encoder.copy_texture_to_texture(
            t.resolved.as_image_copy(),
            t.history.as_image_copy(),
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));
        self.history_valid = true;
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
        post.p4[3] = (self.frames_drawn % 4096) as f32;
        post.for_snapshot();
        self.write_post_globals(&post);
        let (_snap_tex, snap_view) = self.upload_snapshot_texture(rgba, sw, sh);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rogue snapshot"),
            });
        let t = self.targets.as_ref().unwrap();
        let d = &self.dummy_color_view;
        let dd = &self.dummy_depth_view;
        let bg_bright = self.post_bind_group(&tex_views(&snap_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_a_view,
            &self.bright_pipe,
            &bg_bright,
            0,
        );
        let bg_bokeh = self.post_bind_group(&tex_views(&t.bloom_a_view, d, d, d, dd, d, d));
        self.post_pass(&mut encoder, &t.bokeh_view, &self.bokeh_pipe, &bg_bokeh, 0);
        let bg = self.post_bind_group(&tex_views(&t.bloom_a_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_b_view,
            &self.blur_pipe,
            &bg,
            1 * self.globals.alpha_stride,
        );
        let bg = self.post_bind_group(&tex_views(&t.bloom_b_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_a_view,
            &self.blur_pipe,
            &bg,
            2 * self.globals.alpha_stride,
        );
        let bg = self.post_bind_group(&tex_views(&t.bloom_a_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_b_view,
            &self.blur_pipe,
            &bg,
            1 * self.globals.alpha_stride,
        );
        let bg = self.post_bind_group(&tex_views(&t.bloom_b_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_a_view,
            &self.blur_pipe,
            &bg,
            2 * self.globals.alpha_stride,
        );
        let bg = self.post_bind_group(&tex_views(&t.bloom_a_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.bloom_b_view,
            &self.blur_pipe,
            &bg,
            3 * self.globals.alpha_stride,
        );
        let bg = self.post_bind_group(&tex_views(&t.bloom_b_view, d, d, d, dd, d, d));
        self.post_pass(
            &mut encoder,
            &t.streak_view,
            &self.blur_pipe,
            &bg,
            3 * self.globals.alpha_stride,
        );
        let final_bg = self.post_bind_group(&tex_views(
            &snap_view,
            &t.bloom_a_view,
            &t.streak_view,
            &t.bokeh_view,
            dd,
            d,
            d,
        ));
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
