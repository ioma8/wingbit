//! Rust + wgpu host for the render3d-output scene stream.
//!
//! This replaces metal/src/wine_host.mm. It consumes the same plain-Wine
//! shared-memory scene mailbox and snap.raw menu snapshot, but every GPU call
//! goes through wgpu (Metal, Vulkan, DX12 or GLES depending on platform).

mod filter;
mod input;
mod pack;
mod renderer;
mod scene;

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use memmap2::MmapMut;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};
use winit::window::{CursorGrabMode, Fullscreen, Window, WindowId, WindowLevel};

const SHM_SIZE: usize = 64 * 1024 * 1024;
const SHM_SEQ: usize = 8;
const SHM_ACK: usize = 12;
const SHM_LEN: usize = 24;
const SHM_DATA: usize = 64;

struct SharedScene {
    map: MmapMut,
    seen: u32,
}

impl SharedScene {
    fn open(path: &Path) -> Result<Self, String> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        f.set_len(SHM_SIZE as u64)
            .map_err(|e| format!("ftruncate: {e}"))?;
        let mut map = unsafe { MmapMut::map_mut(&f) }.map_err(|e| format!("mmap: {e}"))?;
        // The host owns the mailbox creation; reset the handshake before wine starts.
        map[..SHM_DATA].fill(0);
        Ok(Self { map, seen: 0 })
    }

    fn seq(&self) -> u32 {
        unsafe { std::ptr::read_volatile(self.map.as_ptr().add(SHM_SEQ) as *const u32) }
    }
    fn len(&self) -> u32 {
        unsafe { std::ptr::read_volatile(self.map.as_ptr().add(SHM_LEN) as *const u32) }
    }

    /// Copy the latest complete scene and acknowledge it. The producer waits
    /// for ack before reusing the mailbox, so the copy cannot tear.
    fn take_scene(&mut self) -> Option<Vec<u8>> {
        let seq = self.seq();
        if seq == self.seen || (seq & 1) != 0 {
            return None;
        }
        let len = self.len() as usize;
        if len < 25 || len > SHM_SIZE - SHM_DATA {
            self.seen = seq;
            return None;
        }
        let bytes = self.map[SHM_DATA..SHM_DATA + len].to_vec();
        unsafe { std::ptr::write_volatile(self.map.as_mut_ptr().add(SHM_ACK) as *mut u32, seq) };
        self.seen = seq;
        Some(bytes)
    }
}

struct Snapshot {
    rgba: Vec<u8>,
    w: u32,
    h: u32,
}

fn read_snapshot(path: &Path) -> Option<(Snapshot, SystemTime, u64)> {
    let md = std::fs::metadata(path).ok()?;
    let mtime = md.modified().ok()?;
    let data = std::fs::read(path).ok()?;
    if data.len() < 16 || &data[0..7] != b"RGSNAP1" {
        return None;
    }
    let w = u32::from_le_bytes(data[8..12].try_into().ok()?);
    let h = u32::from_le_bytes(data[12..16].try_into().ok()?);
    if w < 64 || h < 48 || w > 4096 || h > 4096 {
        return None;
    }
    if data.len() != 16 + (w as usize) * (h as usize) * 4 {
        return None;
    }
    Some((
        Snapshot {
            rgba: data[16..].to_vec(),
            w,
            h,
        },
        mtime,
        md.len(),
    ))
}

struct WindowState {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: renderer::Renderer,
}

const WINDOW_TITLE: &str = "Wingbit — Direct3D";

struct App {
    instance: wgpu::Instance,
    shared: SharedScene,
    snap_path: PathBuf,
    input: input::InputQueue,
    cursor_game: (i32, i32),
    window: Option<Arc<Window>>,
    precise_cursor: (f64, f64),
    pointer_captured: bool,
    window_focused: bool,
    source_size: (u32, u32),
    held_keys: [bool; 256],
    held_buttons: [bool; 8],
    hide_after_first: bool,
    hide_sent: bool,
    state: Option<WindowState>,
    last_scene_at: Option<Instant>,
    last_snap: Option<(SystemTime, u64)>,
    last_report: Instant,
    frames_at_report: u64,
    total_scenes: u64,
    total_snapshots: u64,
    scenes_at_report: u64,
    snapshots_at_report: u64,
}

fn map_axis(pos: f64, surface: u32, source: u32) -> i32 {
    (pos * source as f64 / surface.max(1) as f64).clamp(0.0, source.saturating_sub(1) as f64) as i32
}

#[test]
fn pointer_scales_and_clamps() {
    assert_eq!(map_axis(1130., 1280, 640), 565);
    assert_eq!(map_axis(220., 960, 480), 110);
    assert_eq!(map_axis(-1., 800, 1024), 0);
    assert_eq!(map_axis(800., 800, 1024), 1023);
}

impl App {
    fn set_hidden(&mut self, hidden: bool) {
        self.input.push(input::InputEvent {
            kind: if hidden {
                input::KIND_HIDE_WINE
            } else {
                input::KIND_SHOW_WINE
            },
            ..Default::default()
        });
        self.hide_sent = hidden;
    }

    fn present_scene(&mut self, scene: &scene::Scene) -> Result<(), String> {
        let Some(ws) = self.state.as_mut() else {
            return Ok(());
        };
        let frame = match ws.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                ws.surface.configure(&ws.renderer.device_ref(), &ws.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("surface validation error".into());
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        ws.renderer.render_scene(scene, &view, ws.config.format)?;
        ws.renderer.queue_ref().present(frame);
        self.last_scene_at = Some(Instant::now());
        self.source_size = (640, 480);
        self.total_scenes += 1;
        Ok(())
    }

    fn present_snapshot(&mut self, s: &Snapshot) -> Result<(), String> {
        let Some(ws) = self.state.as_mut() else {
            return Ok(());
        };
        let frame = match ws.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                ws.surface.configure(&ws.renderer.device_ref(), &ws.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("surface validation error".into());
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        ws.renderer
            .render_snapshot(&s.rgba, s.w, s.h, &view, ws.config.format)?;
        ws.renderer.queue_ref().present(frame);
        self.source_size = (s.w, s.h);
        self.total_snapshots += 1;
        Ok(())
    }

    fn poll(&mut self) {
        // New 3D scene from the shared-memory mailbox wins over a snapshot.
        if let Some(data) = self.shared.take_scene() {
            match scene::parse_scene(data) {
                Ok(sc) => {
                    if let Err(e) = self.present_scene(&sc) {
                        eprintln!("wgpu host: scene present failed: {e}");
                    }
                }
                Err(e) => eprintln!("wgpu host: scene parse failed: {e}"),
            }
        }

        // When no scene has arrived for 0.25 s, show a changed 2D snapshot.
        let recent = self
            .last_scene_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        if !recent {
            if let Ok(md) = std::fs::metadata(&self.snap_path) {
                let sig = md.modified().ok().map(|m| (m, md.len()));
                if sig.is_some() && sig != self.last_snap {
                    if let Some((snap, mtime, len)) = read_snapshot(&self.snap_path) {
                        let before = self.total_snapshots;
                        if let Err(e) = self.present_snapshot(&snap) {
                            eprintln!("wgpu host: snapshot present failed: {e}");
                        }
                        // Only remember this snapshot after it really reached the
                        // swapchain. A transient Timeout/Occluded must be retried.
                        if self.total_snapshots > before {
                            self.last_snap = Some((mtime, len));
                        }
                    }
                }
            }
        }

        if self.hide_after_first && !self.hide_sent && self.total_scenes + self.total_snapshots > 0
        {
            self.hide_after_first = false;
            self.set_hidden(true);
        }

        let now = Instant::now();
        if now.duration_since(self.last_report) >= Duration::from_secs(1) {
            let drawn = self
                .state
                .as_ref()
                .map(|s| s.renderer.frames_drawn)
                .unwrap_or(0);
            let delta = drawn.saturating_sub(self.frames_at_report);
            let secs = now.duration_since(self.last_report).as_secs_f64();
            let scene_delta = self.total_scenes - self.scenes_at_report;
            let snap_delta = self.total_snapshots - self.snapshots_at_report;
            println!(
                "wgpu host: {:.2}s fps={:.1} drawn=+{} scenes=+{} snapshots=+{}",
                secs,
                delta as f64 / secs,
                delta,
                scene_delta,
                snap_delta
            );
            let _ = std::io::stdout().flush();
            self.last_report = now;
            self.frames_at_report = drawn;
            self.scenes_at_report = self.total_scenes;
            self.snapshots_at_report = self.total_snapshots;
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(WINDOW_TITLE)
            .with_inner_size(LogicalSize::new(640.0, 480.0))
            .with_resizable(true)
            .with_window_level(WindowLevel::AlwaysOnTop);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("wgpu host: create_window failed: {e}");
                event_loop.exit();
                return;
            }
        };
        #[cfg(target_os = "macos")]
        macos_level::over_wine(&window);
        window.focus_window();
        self.window = Some(window.clone());

        let surface = match self.instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("wgpu host: create_surface failed: {e}");
                event_loop.exit();
                return;
            }
        };
        let adapter =
            match pollster::block_on(self.instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("wgpu host: no adapter: {e:?}");
                    event_loop.exit();
                    return;
                }
            };
        eprintln!(
            "wgpu adapter: {} ({:?})",
            adapter.get_info().name,
            adapter.get_info().backend
        );
        let (device, queue) =
            match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("wgpu host: request_device failed: {e}");
                    event_loop.exit();
                    return;
                }
            };
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                *f == wgpu::TextureFormat::Bgra8Unorm || *f == wgpu::TextureFormat::Rgba8Unorm
            })
            .unwrap_or_else(|| caps.formats[0]);
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .unwrap();
        config.format = format;
        config.present_mode = wgpu::PresentMode::AutoVsync;
        config.desired_maximum_frame_latency = 2;
        surface.configure(&device, &config);
        let renderer = renderer::Renderer::new(device, queue, [config.width, config.height]);
        eprintln!(
            "wgpu pipeline ready: surface={format:?} {}x{}",
            config.width, config.height
        );
        self.state = Some(WindowState {
            surface,
            config,
            renderer,
        });
        self.last_report = Instant::now();
        self.frames_at_report = self.state.as_ref().unwrap().renderer.frames_drawn;
        self.scenes_at_report = self.total_scenes;
        self.snapshots_at_report = self.total_snapshots;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::Focused(true) => {
                self.window_focused = true;
            }
            WindowEvent::Focused(false) => {
                self.window_focused = false;
                self.release_mouse();
                for (i, down) in self.held_keys.iter_mut().enumerate() {
                    if std::mem::take(down) {
                        self.input.push(input::InputEvent {
                            kind: input::KIND_KEY_UP,
                            a: i as u32,
                            ..Default::default()
                        });
                    }
                }
            }
            WindowEvent::CloseRequested => {
                self.release_mouse();
                if self.hide_sent {
                    self.set_hidden(false);
                }
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if size.width > 0 && size.height > 0 {
                    if let Some(ws) = self.state.as_mut() {
                        ws.config.width = size.width;
                        ws.config.height = size.height;
                        ws.surface.configure(ws.renderer.device_ref(), &ws.config);
                        ws.renderer.resize([size.width, size.height]);
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } if !self.pointer_captured => {
                self.set_pointer_position(position.x, position.y);
            }
            WindowEvent::MouseInput { state, button, .. } if self.window_focused => {
                if let Some(idx) = mouse_button_index(button).filter(|i| *i < 8) {
                    if state == ElementState::Pressed {
                        self.capture_mouse();
                    } else if !self.held_buttons[idx as usize] {
                        return;
                    }
                    self.held_buttons[idx as usize] = state == ElementState::Pressed;
                    let (gx, gy) = self.cursor_game;
                    let kind = if state == ElementState::Pressed {
                        input::KIND_MOUSE_DOWN
                    } else {
                        input::KIND_MOUSE_UP
                    };
                    self.input.push(input::InputEvent {
                        kind,
                        a: idx,
                        x: gx,
                        y: gy,
                        ..Default::default()
                    });
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.window_focused => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                if dy != 0.0 {
                    let (gx, gy) = self.cursor_game;
                    self.input.push(input::InputEvent {
                        kind: input::KIND_WHEEL,
                        x: gx,
                        y: gy,
                        data: (dy * 120.0).round() as i32 as u32,
                        ..Default::default()
                    });
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.logical_key == Key::Named(NamedKey::F10) {
                    if event.state == ElementState::Pressed && !event.repeat {
                        if let Some(window) = self.window.as_ref() {
                            let fullscreen = if window.fullscreen().is_some() {
                                None
                            } else {
                                Some(Fullscreen::Borderless(window.current_monitor()))
                            };
                            window.set_fullscreen(fullscreen);
                        }
                    }
                    return;
                }
                if event.logical_key == Key::Named(NamedKey::F11) {
                    if event.state == ElementState::Pressed && !event.repeat {
                        self.release_mouse();
                    }
                    return;
                }
                if event.logical_key == Key::Named(NamedKey::F12) {
                    if event.state == ElementState::Pressed && !event.repeat {
                        self.hide_after_first = false;
                        self.set_hidden(!self.hide_sent);
                    }
                    return;
                }
                if let Some(vk) = virtual_key(event.physical_key, &event.logical_key) {
                    self.held_keys[vk as usize] = event.state == ElementState::Pressed;
                    let kind = if event.state == ElementState::Pressed {
                        input::KIND_KEY_DOWN
                    } else {
                        input::KIND_KEY_UP
                    };
                    self.input.push(input::InputEvent {
                        kind,
                        a: vk,
                        ..Default::default()
                    });
                }
            }
            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: winit::event::DeviceId,
        event: DeviceEvent,
    ) {
        if !self.pointer_captured {
            return;
        }
        let DeviceEvent::MouseMotion { delta } = event else {
            return;
        };
        let (Some(window), Some(ws)) = (self.window.as_ref(), self.state.as_ref()) else {
            return;
        };
        let scale = window.scale_factor();
        let sx = self.source_size.0 as f64 / (ws.config.width as f64 / scale);
        let sy = self.source_size.1 as f64 / (ws.config.height as f64 / scale);
        let x = advance_axis(&mut self.precise_cursor.0, delta.0 * sx, self.source_size.0);
        let y = advance_axis(&mut self.precise_cursor.1, delta.1 * sy, self.source_size.1);
        if (x, y) != self.cursor_game {
            self.set_pointer_game(x, y);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.poll();
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(4),
        ));
    }
}

// Retain subpixel motion, but discard excess travel at the game boundaries.
fn advance_axis(position: &mut f64, delta: f64, size: u32) -> i32 {
    *position = (*position + delta).clamp(0.0, size.saturating_sub(1) as f64);
    position.round() as i32
}

#[test]
fn captured_motion_accumulates_and_reverses_at_edges() {
    let mut x = 0.0;
    for _ in 0..4 {
        advance_axis(&mut x, 0.25, 640);
    }
    assert_eq!(x, 1.0);
    assert_eq!(advance_axis(&mut x, 900.0, 640), 639);
    assert_eq!(advance_axis(&mut x, -1.0, 640), 638);
    assert_eq!(advance_axis(&mut x, -900.0, 640), 0);
}

impl App {
    fn capture_mouse(&mut self) {
        if self.pointer_captured {
            return;
        }
        let Some(window) = &self.window else { return };
        if let Err(err) = window.set_cursor_grab(CursorGrabMode::Locked) {
            eprintln!("Mouse lock unavailable, using window coordinates: {err}");
            return;
        }
        self.precise_cursor = (self.cursor_game.0 as f64, self.cursor_game.1 as f64);
        window.set_cursor_visible(false);
        window.set_title(&format!("{WINDOW_TITLE} — F11 to release mouse"));
        self.pointer_captured = true;
    }

    fn release_mouse(&mut self) {
        if self.pointer_captured
            && let Some(window) = &self.window
        {
            if let Err(err) = window.set_cursor_grab(CursorGrabMode::None) {
                eprintln!("Failed to release mouse: {err}");
            }
            window.set_cursor_visible(true);
            window.set_title(WINDOW_TITLE);
            self.pointer_captured = false;
        }
        for (i, down) in self.held_buttons.iter_mut().enumerate() {
            if std::mem::take(down) {
                self.input.push(input::InputEvent {
                    kind: input::KIND_MOUSE_UP,
                    a: i as u32,
                    x: self.cursor_game.0,
                    y: self.cursor_game.1,
                    ..Default::default()
                });
            }
        }
    }

    fn set_pointer_game(&mut self, gx: i32, gy: i32) {
        self.cursor_game = (gx, gy);
        self.input.push(input::InputEvent {
            kind: input::KIND_MOUSE_MOVE,
            x: gx,
            y: gy,
            ..Default::default()
        });
    }

    fn set_pointer_position(&mut self, x: f64, y: f64) {
        let mapped = self.state.as_ref().map(|ws| {
            (
                map_axis(x, ws.config.width, self.source_size.0),
                map_axis(y, ws.config.height, self.source_size.1),
            )
        });
        if let Some((gx, gy)) = mapped {
            self.set_pointer_game(gx, gy);
        }
    }
}

fn headless(scene_path: &str, out_path: &str) -> Result<(), String> {
    let sc = scene::load_scene(Path::new(scene_path))?;
    let (w, h) = (1280u32, 960u32);
    let inst = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(inst.request_adapter(&wgpu::RequestAdapterOptions::default()))
        .map_err(|e| format!("request_adapter: {e:?}"))?;
    eprintln!("adapter: {:?}", adapter.get_info());
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|e| format!("request_device: {e}"))?;
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut r = renderer::Renderer::new(device, queue, [w, h]);
    if let Some(e) = pollster::block_on(scope.pop()) {
        return Err(format!("wgpu validation during init: {e}"));
    }

    let scope = r
        .device_ref()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let out_tex = r.device_ref().create_texture(&wgpu::TextureDescriptor {
        label: Some("headless output"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let out_view = out_tex.create_view(&wgpu::TextureViewDescriptor::default());
    r.render_scene(&sc, &out_view, wgpu::TextureFormat::Rgba8Unorm)?;
    if let Some(e) = pollster::block_on(scope.pop()) {
        return Err(format!("wgpu validation during render: {e}"));
    }
    eprintln!("render encoded");

    let bpr = (w * 4 + 255) / 256 * 256;
    let buf = r.device_ref().create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: (bpr * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = r
        .device_ref()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &out_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    r.queue_ref().submit(Some(enc.finish()));
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |v| {
        let _ = tx.send(v);
    });
    r.device_ref()
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| format!("poll: {e}"))?;
    let res = rx.recv().map_err(|e| format!("map recv: {e}"))?;
    res.map_err(|e| format!("map: {e}"))?;
    let data = slice
        .get_mapped_range()
        .map_err(|e| format!("map range: {e}"))?;
    let mut png_data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h as usize {
        png_data.extend_from_slice(&data[y * bpr as usize..y * bpr as usize + (w * 4) as usize]);
    }
    drop(data);
    buf.unmap();
    let mut f = File::create(out_path).map_err(|e| e.to_string())?;
    let mut e = png::Encoder::new(&mut f, w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let mut wtr = e.write_header().map_err(|e| e.to_string())?;
    wtr.write_image_data(&png_data).map_err(|e| e.to_string())?;
    eprintln!("wrote {out_path}");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 4 && args[1] == "--replay" {
        if let Err(e) = headless(&args[2], &args[3]) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }

    let mut shm_path = PathBuf::from("/tmp/rogure-wine-shared/scene.shm");
    let mut scene_path = PathBuf::from("/tmp/rogure-wine-shared/scene.bin");
    let mut snap_path: Option<PathBuf> = None;
    let mut input_path = PathBuf::from("/tmp/rogure-wine-shared/input.shm");
    let mut hide_wine = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--shm" if i + 1 < args.len() => {
                i += 1;
                shm_path = PathBuf::from(&args[i]);
            }
            "--scene" if i + 1 < args.len() => {
                i += 1;
                scene_path = PathBuf::from(&args[i]);
            }
            "--snap" if i + 1 < args.len() => {
                i += 1;
                snap_path = Some(PathBuf::from(&args[i]));
            }
            "--input" if i + 1 < args.len() => {
                i += 1;
                input_path = PathBuf::from(&args[i]);
            }
            "--hide-wine" => hide_wine = true,
            _ => {}
        }
        i += 1;
    }
    let snap = snap_path.unwrap_or_else(|| scene_path.with_file_name("snap.raw"));

    let shared = match SharedScene::open(&shm_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("wgpu host: shm setup failed: {e}");
            std::process::exit(1);
        }
    };
    let input = match input::InputQueue::new(&input_path) {
        Ok(q) => q,
        Err(e) => {
            eprintln!("wgpu host: input shm setup failed: {e}");
            std::process::exit(1);
        }
    };
    eprintln!(
        "wgpu host: mailbox {} ({} MB), snapshot {}",
        shm_path.display(),
        SHM_SIZE >> 20,
        snap.display()
    );

    let event_loop = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("wgpu host: EventLoop::new: {e}");
            std::process::exit(1);
        }
    };
    let display = event_loop.owned_display_handle();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
        Box::new(display),
    ));
    let mut app = App {
        instance,
        shared,
        snap_path: snap,
        input,
        cursor_game: (0, 0),
        window: None,
        precise_cursor: (0.0, 0.0),
        pointer_captured: false,
        window_focused: false,
        source_size: (640, 480),
        held_keys: [false; 256],
        held_buttons: [false; 8],
        hide_after_first: hide_wine,
        hide_sent: false,
        state: None,
        last_scene_at: None,
        last_snap: None,
        last_report: Instant::now(),
        frames_at_report: 0,
        total_scenes: 0,
        total_snapshots: 0,
        scenes_at_report: 0,
        snapshots_at_report: 0,
    };
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("wgpu host: event loop error: {e}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "macos")]
mod macos_level {
    use std::ffi::c_void;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    unsafe extern "C" {
        fn sel_registerName(name: *const std::os::raw::c_char) -> *mut c_void;
        fn objc_msgSend();
    }
    type MsgSendId = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
    type MsgSendI64 = unsafe extern "C" fn(*mut c_void, *mut c_void, isize);

    /// winit's AlwaysOnTop maps to CG floating level 3 on macOS, but Wine's
    /// virtual desktop window is level 21. Bump only the NSWindow level (the
    /// renderer is still entirely wgpu/portable).
    pub fn over_wine(window: &Window) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::AppKit(h) = handle.as_raw() else {
            return;
        };
        unsafe {
            let sel_window = sel_registerName(c"window".as_ptr());
            let sel_level = sel_registerName(c"setLevel:".as_ptr());
            let send_id: MsgSendId = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_i64: MsgSendI64 = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let ns_window = send_id(h.ns_view.as_ptr(), sel_window);
            if !ns_window.is_null() {
                send_i64(ns_window, sel_level, 101);
            }
        }
    }
}

fn mouse_button_index(b: MouseButton) -> Option<u32> {
    Some(match b {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
        MouseButton::Other(n) => 5 + n as u32,
    })
}

// Keep key-up paired with key-down even after a modifier changes.
fn virtual_key(physical: PhysicalKey, logical: &Key) -> Option<u32> {
    if let PhysicalKey::Code(code) = physical {
        use KeyCode::*;
        let vk = match code {
            ShiftLeft => 0xa0,
            ShiftRight => 0xa1,
            ControlLeft => 0xa2,
            ControlRight => 0xa3,
            AltLeft => 0xa4,
            AltRight => 0xa5,
            SuperLeft => 0x5b,
            SuperRight => 0x5c,
            CapsLock => 0x14,
            NumLock => 0x90,
            ScrollLock => 0x91,
            Pause => 0x13,
            PrintScreen => 0x2c,
            ContextMenu => 0x5d,
            NumpadMultiply => 0x6a,
            NumpadAdd => 0x6b,
            NumpadSubtract => 0x6d,
            NumpadDecimal => 0x6e,
            NumpadDivide => 0x6f,
            Backquote => 0xc0,
            Minus => 0xbd,
            Equal => 0xbb,
            BracketLeft => 0xdb,
            BracketRight => 0xdd,
            Backslash => 0xdc,
            Semicolon => 0xba,
            Quote => 0xde,
            Comma => 0xbc,
            Period => 0xbe,
            Slash => 0xbf,
            IntlBackslash => 0xe2,
            Digit0 => 0x30,
            Digit1 => 0x31,
            Digit2 => 0x32,
            Digit3 => 0x33,
            Digit4 => 0x34,
            Digit5 => 0x35,
            Digit6 => 0x36,
            Digit7 => 0x37,
            Digit8 => 0x38,
            Digit9 => 0x39,
            Numpad0 => 0x60,
            Numpad1 => 0x61,
            Numpad2 => 0x62,
            Numpad3 => 0x63,
            Numpad4 => 0x64,
            Numpad5 => 0x65,
            Numpad6 => 0x66,
            Numpad7 => 0x67,
            Numpad8 => 0x68,
            Numpad9 => 0x69,
            F13 => 0x7c,
            F14 => 0x7d,
            F15 => 0x7e,
            F16 => 0x7f,
            F17 => 0x80,
            F18 => 0x81,
            F19 => 0x82,
            F20 => 0x83,
            F21 => 0x84,
            F22 => 0x85,
            F23 => 0x86,
            F24 => 0x87,
            _ => return vk_from_logical(logical),
        };
        return Some(vk);
    }
    vk_from_logical(logical)
}

#[test]
fn shifted_and_extended_keys() {
    assert_eq!(
        virtual_key(
            PhysicalKey::Code(KeyCode::Digit1),
            &Key::Character("!".into())
        ),
        Some(49)
    );
    assert_eq!(
        virtual_key(
            PhysicalKey::Code(KeyCode::ControlRight),
            &Key::Named(NamedKey::Control)
        ),
        Some(0xa3)
    );
}

fn vk_from_logical(key: &Key) -> Option<u32> {
    let named = |n: &NamedKey| -> Option<u32> {
        Some(match n {
            NamedKey::Enter => 0x0D,
            NamedKey::Escape => 0x1B,
            NamedKey::Tab => 0x09,
            NamedKey::Backspace => 0x08,
            NamedKey::Space => 0x20,
            NamedKey::ArrowLeft => 0x25,
            NamedKey::ArrowUp => 0x26,
            NamedKey::ArrowRight => 0x27,
            NamedKey::ArrowDown => 0x28,
            NamedKey::Home => 0x24,
            NamedKey::End => 0x23,
            NamedKey::PageUp => 0x21,
            NamedKey::PageDown => 0x22,
            NamedKey::Insert => 0x2D,
            NamedKey::Delete => 0x2E,
            NamedKey::Shift => 0xA0,
            NamedKey::Control => 0xA2,
            NamedKey::Alt => 0xA4,
            NamedKey::F1 => 0x70,
            NamedKey::F2 => 0x71,
            NamedKey::F3 => 0x72,
            NamedKey::F4 => 0x73,
            NamedKey::F5 => 0x74,
            NamedKey::F6 => 0x75,
            NamedKey::F7 => 0x76,
            NamedKey::F8 => 0x77,
            NamedKey::F9 => 0x78,
            NamedKey::F10 => 0x79,
            NamedKey::F11 => 0x7A,
            NamedKey::F12 => 0x7B,
            _ => return None,
        })
    };
    match key {
        Key::Named(n) => named(n),
        Key::Character(chars) => {
            let c = chars.chars().next()?;
            if c.is_ascii_alphabetic() {
                Some(c.to_ascii_uppercase() as u32)
            } else if c.is_ascii_digit() {
                Some(c as u32)
            } else {
                Some(match c {
                    ' ' => 0x20,
                    ';' => 0xBA,
                    '=' => 0xBB,
                    ',' => 0xBC,
                    '-' => 0xBD,
                    '.' => 0xBE,
                    '/' => 0xBF,
                    '`' => 0xC0,
                    '[' => 0xDB,
                    '\\' => 0xDC,
                    ']' => 0xDD,
                    '\'' => 0xDE,
                    _ => return None,
                })
            }
        }
        _ => None,
    }
}
