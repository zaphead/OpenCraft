//! The wgpu renderer.
//!
//! * Reverse-Z with an infinite far plane for depth precision at any view distance.
//! * Camera-relative rendering: chunk offsets are computed in f64 on the CPU.
//! * Chunk quads live in pooled storage pages and are expanded by vertex pulling.
//! * Per-chunk frustum culling plus per-face-direction backface culling; all
//!   opaque draws of a page go out in one `multi_draw_indexed_indirect`.

pub mod arena;
pub mod textures;
pub mod ui;

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3, Mat4, Vec3, Vec4};
use oc_core::{CHUNK_SIZE, ChunkPos};
use rustc_hash::FxHashMap;
use wgpu::util::DeviceExt;
use winit::window::Window;

use crate::mesher::{GROUP_COUNT, GROUP_CUTOUT, GROUP_TRANSLUCENT, MeshData};
use arena::{Alloc, QUAD_BYTES, QuadArena};
use ui::{UiBatch, UiVertex};

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Largest single draw; bigger groups are split.
const MAX_QUADS_PER_DRAW: u32 = 1 << 17;
const NEAR_PLANE: f32 = 0.05;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    sun: [f32; 4],
    sky_zenith: [f32; 4],
    sky_horizon: [f32; 4],
    fog: [f32; 4],
    screen: [f32; 4],
    /// x: brightness 0..1
    params: [f32; 4],
    cam_right: [f32; 4],
    cam_up: [f32; 4],
}

/// One instanced model: a small cube or a sprite (see `model.wgsl`).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct ModelInstance {
    /// Camera-relative centre.
    pub center: [f32; 3],
    /// Half extent.
    pub size: f32,
    /// Rotation about +Y (radians).
    pub rot: f32,
    pub kind: u32,
    /// top | bottom << 10 | side << 20
    pub layers: u32,
    /// sky | block << 8
    pub light: u32,
    /// u0, v0 (top), u1, v1 (bottom).
    pub uv_rect: [f32; 4],
}

pub const MODEL_CUBE: u32 = 0;
pub const MODEL_BILLBOARD: u32 = 1;
pub const MODEL_SPRITE: u32 = 2;

impl ModelInstance {
    pub fn pack_layers(top: u16, bottom: u16, side: u16) -> u32 {
        (top as u32 & 1023) | (bottom as u32 & 1023) << 10 | (side as u32 & 1023) << 20
    }

    pub fn pack_light(sky: u8, block: u8) -> u32 {
        sky as u32 | (block as u32) << 8
    }
}

/// Models to draw this frame, in camera-relative space.
#[derive(Default)]
pub struct ModelBatch {
    pub cubes: Vec<ModelInstance>,
    pub sprites: Vec<ModelInstance>,
    /// Crack overlays (cubes), multiplied over the scene.
    pub cracks: Vec<ModelInstance>,
}

impl ModelBatch {
    pub fn clear(&mut self) {
        self.cubes.clear();
        self.sprites.clear();
        self.cracks.clear();
    }

    pub fn len(&self) -> usize {
        self.cubes.len() + self.sprites.len() + self.cracks.len()
    }
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct LineVertex {
    pos: [f32; 3],
    color: [f32; 4],
}

pub struct Camera {
    pub pos: DVec3,
    pub yaw: f32,
    pub pitch: f32,
    pub fov_y: f32,
}

impl Camera {
    pub fn forward(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(-sy * cp, sp, -cy * cp)
    }
}

pub struct SkyParams {
    pub sun_dir: Vec3,
    pub daylight: f32,
    pub zenith: Vec3,
    pub horizon: Vec3,
    pub fog_start: f32,
    pub fog_end: f32,
    pub time: f32,
    pub underwater: bool,
    /// Player brightness setting, 0 (moody) to 1 (bright).
    pub brightness: f32,
}

pub struct FrameInput<'a> {
    pub camera: Camera,
    pub sky: SkyParams,
    pub selection: Option<IVec3>,
    pub models: &'a ModelBatch,
    pub ui: &'a UiBatch,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct RenderStats {
    pub visible_chunks: u32,
    pub draws: u32,
    pub quads: u64,
    pub meshes: usize,
    pub mesh_bytes: u64,
    pub mesh_capacity: u64,
}

struct ChunkMesh {
    alloc: Alloc,
    /// Quad offset of each group within the allocation, plus total at the end.
    offsets: [u32; GROUP_COUNT + 1],
}

impl ChunkMesh {
    fn group(&self, g: usize) -> (u32, u32) {
        (self.alloc.start + self.offsets[g], self.offsets[g + 1] - self.offsets[g])
    }
}

struct Pipelines {
    opaque: wgpu::RenderPipeline,
    cutout: wgpu::RenderPipeline,
    translucent: wgpu::RenderPipeline,
    sky: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    ui: wgpu::RenderPipeline,
    model: wgpu::RenderPipeline,
    crack: wgpu::RenderPipeline,
}

/// A dynamically sized GPU buffer that grows by doubling.
struct GrowBuffer {
    buffer: wgpu::Buffer,
    usage: wgpu::BufferUsages,
    label: &'static str,
}

impl GrowBuffer {
    fn new(device: &wgpu::Device, label: &'static str, usage: wgpu::BufferUsages, size: u64) -> Self {
        let usage = usage | wgpu::BufferUsages::COPY_DST;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false });
        Self { buffer, usage, label }
    }

    /// Returns true if the buffer was reallocated.
    fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: &[u8]) -> bool {
        let mut grew = false;
        if data.len() as u64 > self.buffer.size() {
            let size = (data.len() as u64).next_power_of_two();
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size,
                usage: self.usage,
                mapped_at_creation: false,
            });
            grew = true;
        }
        if !data.is_empty() {
            queue.write_buffer(&self.buffer, 0, data);
        }
        grew
    }
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    adapter_info: wgpu::AdapterInfo,
    depth: wgpu::TextureView,
    pipelines: Pipelines,
    globals_layout: wgpu::BindGroupLayout,
    page_layout: wgpu::BindGroupLayout,
    globals_buf: wgpu::Buffer,
    globals_bg: wgpu::BindGroup,
    block_view: wgpu::TextureView,
    block_sampler: wgpu::Sampler,
    ui_bg: wgpu::BindGroup,
    quad_indices: wgpu::Buffer,
    offsets: GrowBuffer,
    indirect: GrowBuffer,
    ui_vertices: GrowBuffer,
    ui_indices: GrowBuffer,
    model_instances: GrowBuffer,
    line_vertices: wgpu::Buffer,
    arena: QuadArena,
    meshes: FxHashMap<ChunkPos, ChunkMesh>,
    multi_draw: bool,
    screenshot: Option<PathBuf>,
    can_capture: bool,
}

fn wgsl(device: &wgpu::Device, label: &str, body: &str) -> wgpu::ShaderModule {
    let source = format!("{}\n{}", include_str!("shaders/common.wgsl"), body);
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(Cow::Owned(source)),
    })
}

impl Renderer {
    pub async fn new(window: Arc<Window>, vsync: bool, textures: &textures::TextureSet) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance.create_surface(Arc::clone(&window)).context("creating surface")?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                ..Default::default()
            })
            .await
            .context("no suitable GPU adapter")?;
        let adapter_info = adapter.get_info();
        let features = adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE;
        let multi_draw = features.contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
            && adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        let adapter_limits = adapter.limits();
        let limits = wgpu::Limits {
            max_storage_buffer_binding_size: adapter_limits.max_storage_buffer_binding_size.min(256 << 20),
            max_buffer_size: adapter_limits.max_buffer_size.min(1 << 30),
            ..wgpu::Limits::default()
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("opencraft"),
                required_features: features,
                required_limits: limits.clone(),
                ..Default::default()
            })
            .await
            .context("creating GPU device")?;
        device.on_uncaptured_error(Arc::new(|e| {
            tracing::error!("wgpu error: {e}");
        }));
        tracing::info!(
            adapter = %adapter_info.name,
            backend = ?adapter_info.backend,
            multi_draw,
            "GPU initialised"
        );

        let size = window.inner_size();
        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| f.has_srgb_suffix()).unwrap_or(caps.formats[0]);
        let can_capture = caps.usages.contains(wgpu::TextureUsages::COPY_SRC);
        let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        if can_capture {
            usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let config = wgpu::SurfaceConfiguration {
            usage,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: if vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync },
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: Default::default(),
        };
        surface.configure(&device, &config);
        let depth = create_depth(&device, config.width, config.height);

        // --- textures ---------------------------------------------------------
        let layers = textures.names.len() as u32;
        let block_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("block textures"),
            size: wgpu::Extent3d { width: textures::TEX_SIZE, height: textures::TEX_SIZE, depth_or_array_layers: layers },
            mip_level_count: textures::MIP_LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        for (level, images) in textures.mips.iter().enumerate() {
            let s = textures::TEX_SIZE >> level;
            let data: Vec<u8> = images.concat();
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &block_tex,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(s * 4), rows_per_image: Some(s) },
                wgpu::Extent3d { width: s, height: s, depth_or_array_layers: layers },
            );
        }
        let block_view = block_tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let block_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("block sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let font = ui::font_atlas();
        let font_tex = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: Some("font"),
                size: wgpu::Extent3d { width: ui::FONT_W, height: ui::FONT_H, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &font,
        );
        let font_view = font_tex.create_view(&Default::default());
        let ui_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ui sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        // --- layouts ----------------------------------------------------------
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: vf,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let page_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("quad page"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let ui_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let offsets = GrowBuffer::new(&device, "chunk offsets", wgpu::BufferUsages::STORAGE, 64 * 1024);
        let indirect = GrowBuffer::new(&device, "indirect draws", wgpu::BufferUsages::INDIRECT, 256 * 1024);
        let globals_bg = create_globals_bg(&device, &globals_layout, &globals_buf, &block_view, &block_sampler, &offsets.buffer);
        let ui_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui"),
            layout: &ui_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&font_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&ui_sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&block_view) },
            ],
        });

        // Shared index pattern: quad q uses vertices 4q..4q+3.
        let indices: Vec<u32> =
            (0..MAX_QUADS_PER_DRAW).flat_map(|q| [0, 1, 2, 0, 2, 3].map(|i| q * 4 + i)).collect();
        let quad_indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("quad indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });

        let pipelines = create_pipelines(&device, format, &globals_layout, &page_layout, &ui_layout);
        let arena = QuadArena::new(&device, limits.max_storage_buffer_binding_size as u64);
        let line_vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("selection lines"),
            size: 24 * std::mem::size_of::<LineVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ui_vertices = GrowBuffer::new(&device, "ui vertices", wgpu::BufferUsages::VERTEX, 64 * 1024);
        let ui_indices = GrowBuffer::new(&device, "ui indices", wgpu::BufferUsages::INDEX, 32 * 1024);
        let model_instances = GrowBuffer::new(&device, "model instances", wgpu::BufferUsages::VERTEX, 64 * 1024);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            adapter_info,
            depth,
            pipelines,
            globals_layout,
            page_layout,
            globals_buf,
            globals_bg,
            block_view,
            block_sampler,
            ui_bg,
            quad_indices,
            offsets,
            indirect,
            ui_vertices,
            ui_indices,
            model_instances,
            line_vertices,
            arena,
            meshes: FxHashMap::default(),
            multi_draw,
            screenshot: None,
            can_capture,
        })
    }

    pub fn adapter_summary(&self) -> String {
        format!("{} ({:?})", self.adapter_info.name, self.adapter_info.backend)
    }

    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.config.present_mode
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.depth = create_depth(&self.device, width, height);
    }

    pub fn set_vsync(&mut self, vsync: bool) {
        let mode = if vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
        if self.config.present_mode != mode {
            self.config.present_mode = mode;
            self.surface.configure(&self.device, &self.config);
        }
    }

    /// Drops every chunk mesh (leaving a world).
    pub fn clear_meshes(&mut self) {
        for (_, m) in self.meshes.drain() {
            self.arena.free(m.alloc);
        }
    }

    /// A requested screenshot has not been written yet.
    pub fn screenshot_pending(&self) -> bool {
        self.screenshot.is_some()
    }

    pub fn request_screenshot(&mut self, path: PathBuf) {
        if self.can_capture {
            self.screenshot = Some(path);
        } else {
            tracing::warn!("this surface does not support screenshots");
        }
    }

    pub fn upload_mesh(&mut self, pos: ChunkPos, mesh: &MeshData) {
        self.remove_mesh(pos);
        if mesh.is_empty() {
            return;
        }
        let total = mesh.quad_count() as u32;
        let Some(alloc) = self.arena.alloc(&self.device, &self.page_layout, total) else {
            tracing::error!(?pos, total, "mesh arena allocation failed");
            return;
        };
        let mut offsets = [0u32; GROUP_COUNT + 1];
        let mut bytes: Vec<u8> = Vec::with_capacity(total as usize * QUAD_BYTES as usize);
        for (g, quads) in mesh.groups.iter().enumerate() {
            offsets[g + 1] = offsets[g] + quads.len() as u32;
            bytes.extend_from_slice(bytemuck::cast_slice(quads));
        }
        self.arena.upload(&self.queue, alloc, &bytes);
        self.meshes.insert(pos, ChunkMesh { alloc, offsets });
    }

    pub fn remove_mesh(&mut self, pos: ChunkPos) {
        if let Some(m) = self.meshes.remove(&pos) {
            self.arena.free(m.alloc);
        }
    }

    pub fn render(&mut self, frame: &FrameInput) -> Result<RenderStats> {
        let mut stats = RenderStats {
            meshes: self.meshes.len(),
            mesh_bytes: self.arena.used_bytes(),
            mesh_capacity: self.arena.capacity_bytes(),
            ..Default::default()
        };
        let surface_tex = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => t,
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                self.surface.configure(&self.device, &self.config);
                t
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Ok(stats);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return Ok(stats),
            wgpu::CurrentSurfaceTexture::Validation => anyhow::bail!("surface validation error"),
        };
        let view = surface_tex.texture.create_view(&Default::default());

        // --- camera -------------------------------------------------------------
        let cam = &frame.camera;
        let aspect = self.config.width as f32 / self.config.height as f32;
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(cam.fov_y, aspect, NEAR_PLANE);
        let view_m = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, cam.forward(), Vec3::Y);
        let view_proj = proj * view_m;
        let planes = frustum_planes(&view_proj);

        let sky = &frame.sky;
        let globals = Globals {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            sun: sky.sun_dir.extend(sky.daylight).to_array(),
            sky_zenith: sky.zenith.extend(1.0).to_array(),
            sky_horizon: sky.horizon.extend(1.0).to_array(),
            fog: [sky.fog_start, sky.fog_end, sky.time, if sky.underwater { 1.0 } else { 0.0 }],
            screen: [
                self.config.width as f32,
                self.config.height as f32,
                1.0 / self.config.width as f32,
                1.0 / self.config.height as f32,
            ],
            params: [sky.brightness.clamp(0.0, 1.0), 0.0, 0.0, 0.0],
            cam_right: cam.forward().cross(Vec3::Y).normalize_or(Vec3::X).extend(0.0).to_array(),
            cam_up: cam.forward().cross(Vec3::Y).normalize_or(Vec3::X).cross(cam.forward()).normalize_or(Vec3::Y).extend(0.0).to_array(),
        };
        self.queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&globals));

        // --- visibility + draw lists ---------------------------------------------
        let mut offsets: Vec<[f32; 4]> = Vec::with_capacity(self.meshes.len());
        let pages = self.arena.pages.len();
        let mut opaque: Vec<Vec<wgpu::util::DrawIndexedIndirectArgs>> = vec![Vec::new(); pages];
        let mut cutout: Vec<Vec<wgpu::util::DrawIndexedIndirectArgs>> = vec![Vec::new(); pages];
        let mut translucent: Vec<(f32, usize, wgpu::util::DrawIndexedIndirectArgs)> = Vec::new();
        let size = CHUNK_SIZE as f32;
        for (pos, mesh) in &self.meshes {
            let rel = (pos.origin().as_dvec3() - cam.pos).as_vec3();
            let max = rel + Vec3::splat(size);
            if !aabb_visible(&planes, rel, max) {
                continue;
            }
            let slot = offsets.len() as u32;
            offsets.push([rel.x, rel.y, rel.z, 0.0]);
            stats.visible_chunks += 1;
            // A face direction is only visible from its front side.
            let dir_visible = [max.x - size < 0.0, rel.x + size > 0.0, max.y - size < 0.0, rel.y + size > 0.0, max.z - size < 0.0, rel.z + size > 0.0];
            let page = mesh.alloc.page;
            for (g, &visible) in dir_visible.iter().enumerate() {
                if visible {
                    push_draws(&mut opaque[page], mesh.group(g), slot, &mut stats);
                }
            }
            push_draws(&mut cutout[page], mesh.group(GROUP_CUTOUT), slot, &mut stats);
            let (start, count) = mesh.group(GROUP_TRANSLUCENT);
            if count > 0 {
                let mut v = Vec::new();
                push_draws(&mut v, (start, count), slot, &mut stats);
                let center = rel + Vec3::splat(size / 2.0);
                for d in v {
                    translucent.push((center.length_squared(), page, d));
                }
            }
        }
        translucent.sort_by(|a, b| b.0.total_cmp(&a.0));

        if self.offsets.write(&self.device, &self.queue, bytemuck::cast_slice(&offsets)) {
            self.globals_bg = create_globals_bg(
                &self.device,
                &self.globals_layout,
                &self.globals_buf,
                &self.block_view,
                &self.block_sampler,
                &self.offsets.buffer,
            );
        }
        // Indirect buffer: opaque pages, then cutout pages.
        let mut indirect_bytes: Vec<u8> = Vec::new();
        let mut ranges: Vec<(usize, u64, u32)> = Vec::new(); // (page, byte offset, count)
        for lists in [&opaque, &cutout] {
            for (page, list) in lists.iter().enumerate() {
                ranges.push((page, indirect_bytes.len() as u64, list.len() as u32));
                for d in list {
                    indirect_bytes.extend_from_slice(d.as_bytes());
                }
            }
        }
        self.indirect.write(&self.device, &self.queue, &indirect_bytes);

        // --- selection box -----------------------------------------------------
        let selection_verts = frame.selection.map(|b| {
            let min = (b.as_dvec3() - cam.pos).as_vec3() - Vec3::splat(0.002);
            selection_lines(min, min + Vec3::splat(1.004))
        });
        if let Some(v) = &selection_verts {
            self.queue.write_buffer(&self.line_vertices, 0, bytemuck::cast_slice(v));
        }

        // --- models --------------------------------------------------------------
        let models = frame.models;
        let (n_cubes, n_sprites, n_cracks) = (models.cubes.len() as u32, models.sprites.len() as u32, models.cracks.len() as u32);
        if models.len() > 0 {
            let mut all: Vec<ModelInstance> = Vec::with_capacity(models.len());
            all.extend_from_slice(&models.cubes);
            all.extend_from_slice(&models.sprites);
            all.extend_from_slice(&models.cracks);
            self.model_instances.write(&self.device, &self.queue, bytemuck::cast_slice(&all));
        }

        // --- ui ------------------------------------------------------------------
        let ui_count = frame.ui.indices.len() as u32;
        if ui_count > 0 {
            self.ui_vertices.write(&self.device, &self.queue, bytemuck::cast_slice::<UiVertex, u8>(&frame.ui.verts));
            self.ui_indices.write(&self.device, &self.queue, bytemuck::cast_slice(&frame.ui.indices));
        }

        // --- encode --------------------------------------------------------------
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        {
            let h = sky.horizon;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: h.x as f64, g: h.y as f64, b: h.z as f64, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.globals_bg, &[]);

            pass.set_pipeline(&self.pipelines.sky);
            pass.draw(0..3, 0..1);

            pass.set_index_buffer(self.quad_indices.slice(..), wgpu::IndexFormat::Uint32);
            for (pipeline, half) in [(&self.pipelines.opaque, 0usize), (&self.pipelines.cutout, 1usize)] {
                pass.set_pipeline(pipeline);
                for &(page, offset, count) in &ranges[half * pages..(half + 1) * pages] {
                    if count == 0 {
                        continue;
                    }
                    pass.set_bind_group(1, &self.arena.pages[page].bind_group, &[]);
                    if self.multi_draw {
                        pass.multi_draw_indexed_indirect(&self.indirect.buffer, offset, count);
                    } else {
                        let list = if half == 0 { &opaque[page] } else { &cutout[page] };
                        for d in list {
                            pass.draw_indexed(0..d.index_count, d.base_vertex, d.first_instance..d.first_instance + 1);
                        }
                    }
                    stats.draws += count;
                }
            }

            if n_cubes + n_sprites > 0 {
                pass.set_pipeline(&self.pipelines.model);
                pass.set_vertex_buffer(0, self.model_instances.buffer.slice(..));
                if n_cubes > 0 {
                    pass.draw(0..36, 0..n_cubes);
                }
                if n_sprites > 0 {
                    pass.draw(0..6, n_cubes..n_cubes + n_sprites);
                }
                stats.draws += 2;
            }
            if n_cracks > 0 {
                pass.set_pipeline(&self.pipelines.crack);
                pass.set_vertex_buffer(0, self.model_instances.buffer.slice(..));
                let first = n_cubes + n_sprites;
                pass.draw(0..36, first..first + n_cracks);
                stats.draws += 1;
            }

            if !translucent.is_empty() {
                pass.set_pipeline(&self.pipelines.translucent);
                pass.set_index_buffer(self.quad_indices.slice(..), wgpu::IndexFormat::Uint32);
                let mut bound = usize::MAX;
                for (_, page, d) in &translucent {
                    if *page != bound {
                        pass.set_bind_group(1, &self.arena.pages[*page].bind_group, &[]);
                        bound = *page;
                    }
                    pass.draw_indexed(0..d.index_count, d.base_vertex, d.first_instance..d.first_instance + 1);
                    stats.draws += 1;
                }
            }

            if selection_verts.is_some() {
                pass.set_pipeline(&self.pipelines.lines);
                pass.set_vertex_buffer(0, self.line_vertices.slice(..));
                pass.draw(0..24, 0..1);
            }

            if ui_count > 0 {
                pass.set_pipeline(&self.pipelines.ui);
                pass.set_bind_group(1, &self.ui_bg, &[]);
                pass.set_vertex_buffer(0, self.ui_vertices.buffer.slice(..));
                pass.set_index_buffer(self.ui_indices.buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..ui_count, 0, 0..1);
            }
        }

        let capture = self.screenshot.take().map(|path| {
            let (w, h) = (self.config.width, self.config.height);
            let row = (w * 4).div_ceil(256) * 256;
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("screenshot"),
                size: (row * h) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                surface_tex.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            (path, buf, row, w, h)
        });

        self.queue.submit([encoder.finish()]);
        if let Some((path, buf, row, w, h)) = capture {
            if let Err(e) = self.save_capture(&path, &buf, row, w, h) {
                tracing::error!("screenshot failed: {e:#}");
            } else {
                tracing::info!(path = %path.display(), "screenshot saved");
            }
        }
        self.queue.present(surface_tex);
        Ok(stats)
    }

    fn save_capture(&self, path: &std::path::Path, buf: &wgpu::Buffer, row: u32, w: u32, h: u32) -> Result<()> {
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None })?;
        rx.recv()??;
        let data = slice.get_mapped_range().map_err(|e| anyhow::anyhow!("mapping capture buffer: {e:?}"))?;
        let bgra = matches!(self.config.format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let line = &data[(y * row) as usize..(y * row + w * 4) as usize];
            for px in line.chunks_exact(4) {
                if bgra {
                    rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                } else {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
        }
        drop(data);
        buf.unmap();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut enc = png::Encoder::new(file, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&rgba)?;
        Ok(())
    }
}

fn push_draws(
    out: &mut Vec<wgpu::util::DrawIndexedIndirectArgs>,
    (start, count): (u32, u32),
    slot: u32,
    stats: &mut RenderStats,
) {
    let mut done = 0;
    while done < count {
        let n = (count - done).min(MAX_QUADS_PER_DRAW);
        out.push(wgpu::util::DrawIndexedIndirectArgs {
            index_count: n * 6,
            instance_count: 1,
            first_index: 0,
            base_vertex: ((start + done) * 4) as i32,
            first_instance: slot,
        });
        stats.quads += n as u64;
        done += n;
    }
}

fn create_depth(device: &wgpu::Device, width: u32, height: u32) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

fn create_globals_bg(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    globals: &wgpu::Buffer,
    tex: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    offsets: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("globals"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(tex) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: offsets.as_entire_binding() },
        ],
    })
}

fn create_pipelines(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    globals: &wgpu::BindGroupLayout,
    page: &wgpu::BindGroupLayout,
    ui_layout: &wgpu::BindGroupLayout,
) -> Pipelines {
    let world_module = wgsl(device, "world", include_str!("shaders/world.wgsl"));
    let sky_module = wgsl(device, "sky", include_str!("shaders/sky.wgsl"));
    let lines_module = wgsl(device, "lines", include_str!("shaders/lines.wgsl"));
    let ui_module = wgsl(device, "ui", include_str!("shaders/ui.wgsl"));
    let model_module = wgsl(device, "model", include_str!("shaders/model.wgsl"));

    let world_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("world"),
        bind_group_layouts: &[Some(globals), Some(page)],
        immediate_size: 0,
    });
    let globals_only = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("globals only"),
        bind_group_layouts: &[Some(globals)],
        immediate_size: 0,
    });
    let ui_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ui"),
        bind_group_layouts: &[Some(globals), Some(ui_layout)],
        immediate_size: 0,
    });

    let depth = |write: bool, compare: wgpu::CompareFunction| {
        Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare),
            stencil: Default::default(),
            bias: Default::default(),
        })
    };
    let target = |blend: Option<wgpu::BlendState>| {
        [Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })]
    };

    let world = |label: &str, fs: &str, cull: Option<wgpu::Face>, write: bool, blend: Option<wgpu::BlendState>| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&world_layout),
            vertex: wgpu::VertexState {
                module: &world_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: cull,
                ..Default::default()
            },
            depth_stencil: depth(write, wgpu::CompareFunction::Greater),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &world_module,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &target(blend),
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let opaque = world("opaque", "fs_opaque", Some(wgpu::Face::Back), true, None);
    let cutout = world("cutout", "fs_cutout", Some(wgpu::Face::Back), true, None);
    let translucent = world("translucent", "fs_translucent", None, false, Some(wgpu::BlendState::ALPHA_BLENDING));

    let sky = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("sky"),
        layout: Some(&globals_only),
        vertex: wgpu::VertexState {
            module: &sky_module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: depth(false, wgpu::CompareFunction::Always),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &sky_module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &target(None),
        }),
        multiview_mask: None,
        cache: None,
    });

    let lines = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("lines"),
        layout: Some(&globals_only),
        vertex: wgpu::VertexState {
            module: &lines_module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<LineVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
            })],
        },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::LineList, ..Default::default() },
        depth_stencil: depth(false, wgpu::CompareFunction::GreaterEqual),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &lines_module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &target(Some(wgpu::BlendState::ALPHA_BLENDING)),
        }),
        multiview_mask: None,
        cache: None,
    });

    let ui = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ui"),
        layout: Some(&ui_pipeline_layout),
        vertex: wgpu::VertexState {
            module: &ui_module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<UiVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Unorm8x4, 3 => Uint32],
            })],
        },
        primitive: Default::default(),
        depth_stencil: depth(false, wgpu::CompareFunction::Always),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &ui_module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &target(Some(wgpu::BlendState::ALPHA_BLENDING)),
        }),
        multiview_mask: None,
        cache: None,
    });

    let model_pipeline = |label: &str, fs: &str, write: bool, compare, blend: Option<wgpu::BlendState>| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&globals_only),
            vertex: wgpu::VertexState {
                module: &model_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<ModelInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x3, 1 => Float32, 2 => Float32, 3 => Uint32,
                        4 => Uint32, 5 => Uint32, 6 => Float32x4
                    ],
                })],
            },
            // Sprites are seen from both sides; cubes are closed, so
            // culling them would only save a little fill.
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: depth(write, compare),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &model_module,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &target(blend),
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let model = model_pipeline("models", "fs_model", true, wgpu::CompareFunction::Greater, None);
    let multiply = wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Dst,
            dst_factor: wgpu::BlendFactor::Zero,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent::OVER,
    };
    let crack = model_pipeline("cracks", "fs_crack", false, wgpu::CompareFunction::GreaterEqual, Some(multiply));

    Pipelines { opaque, cutout, translucent, sky, lines, ui, model, crack }
}

/// Planes (normal.xyz, d) with inside where `dot(n, p) + d >= 0`. No far plane
/// (infinite projection).
fn frustum_planes(m: &Mat4) -> [Vec4; 5] {
    let r0 = m.row(0);
    let r1 = m.row(1);
    let r2 = m.row(2);
    let r3 = m.row(3);
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r3 - r2].map(|p| p / p.truncate().length())
}

fn aabb_visible(planes: &[Vec4; 5], min: Vec3, max: Vec3) -> bool {
    planes.iter().all(|p| {
        let n = p.truncate();
        let v = Vec3::select(n.cmpge(Vec3::ZERO), max, min);
        n.dot(v) + p.w >= 0.0
    })
}

fn selection_lines(min: Vec3, max: Vec3) -> [LineVertex; 24] {
    let c = [0.0, 0.0, 0.0, 0.55];
    let p = |x: bool, y: bool, z: bool| LineVertex {
        pos: [if x { max.x } else { min.x }, if y { max.y } else { min.y }, if z { max.z } else { min.z }],
        color: c,
    };
    [
        p(false, false, false), p(true, false, false),
        p(true, false, false), p(true, false, true),
        p(true, false, true), p(false, false, true),
        p(false, false, true), p(false, false, false),
        p(false, true, false), p(true, true, false),
        p(true, true, false), p(true, true, true),
        p(true, true, true), p(false, true, true),
        p(false, true, true), p(false, true, false),
        p(false, false, false), p(false, true, false),
        p(true, false, false), p(true, true, false),
        p(true, false, true), p(true, true, true),
        p(false, false, true), p(false, true, true),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frustum_culls_behind_camera() {
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(1.2, 1.6, NEAR_PLANE);
        let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
        let planes = frustum_planes(&(proj * view));
        assert!(aabb_visible(&planes, Vec3::new(-1.0, -1.0, -50.0), Vec3::new(1.0, 1.0, -40.0)));
        assert!(!aabb_visible(&planes, Vec3::new(-1.0, -1.0, 40.0), Vec3::new(1.0, 1.0, 50.0)));
        assert!(!aabb_visible(&planes, Vec3::new(500.0, -1.0, -50.0), Vec3::new(520.0, 1.0, -40.0)));
        // Far away but in front: infinite projection keeps it.
        assert!(aabb_visible(&planes, Vec3::new(-1.0, -1.0, -1e6), Vec3::new(1.0, 1.0, -1e6 + 32.0)));
    }
}
