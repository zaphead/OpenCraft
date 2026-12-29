//! The wgpu renderer.
//!
//! * Reverse-Z with an infinite far plane for depth precision at any view distance.
//! * Camera-relative rendering: chunk offsets are computed in f64 on the CPU.
//! * Chunk quads live in pooled storage pages and are expanded by vertex pulling.
//! * Per-chunk frustum culling plus per-face-direction backface culling; all
//!   opaque draws of a page go out in one `multi_draw_indexed_indirect`.
//!
//! Lighting runs one of three paths, picked by [`LightingConfig`]:
//! * Forward LDR (Potato): one pass straight to the screen, flood-fill light
//!   only, tonemapped in the fragment shader.
//! * Forward HDR (Low): the same into a float target, then bloom, automatic
//!   exposure and a tonemap pass.
//! * Deferred (Medium and up): terrain writes a G-buffer, a compute pass
//!   ray-traces sun and torch shadows against a voxel copy of the world
//!   ([`voxels`]), a composite pass lights every pixel once, then models,
//!   water and light shafts go on top before the HDR post chain.

pub mod arena;
pub mod config;
mod gpu;
pub mod lights;
mod nature_art;
mod place_art;
pub mod sea;
pub mod textures;
pub mod tool_art;
mod timer;
pub mod ui;
pub mod voxels;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3, Mat4, Vec3, Vec4};
use oc_core::world::VoxelWorld;
use oc_core::{CHUNK_SIZE, ChunkPos};
use rustc_hash::FxHashMap;
use wgpu::util::DeviceExt;
use winit::window::Window;

use crate::far::FarIsland;
use crate::mesher::{GROUP_COUNT, GROUP_CUTOUT, GROUP_PLANTS, GROUP_TRANSLUCENT, MeshData};
use arena::{Alloc, QUAD_BYTES, QuadArena};
pub use config::{LightingConfig, Preset, Shafts};
use gpu::{GBUFFER_FORMATS, Layouts, Pipelines, Targets};
use lights::{Emitters, PointLight};
use sea::SeaRenderer;
use timer::GpuTimer;
pub use timer::MAX_PASSES;
use ui::{UiBatch, UiVertex};
use voxels::VoxelGrid;

/// Largest single draw; bigger groups are split.
const MAX_QUADS_PER_DRAW: u32 = 1 << 17;
const NEAR_PLANE: f32 = 0.05;
/// Traced point lights fade into flood light by this distance from the eye.
const POINT_LIGHT_RADIUS: f32 = 40.0;
/// Share of flood-filled block light kept near traced lights (bounce light).
const FLOOD_KEPT: f32 = 0.35;
/// Chunks uploaded to the voxel grid per frame.
const VOXEL_BUDGET: usize = 24;

/// Matches `Globals` in common.wgsl.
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
    params: [f32; 4],
    cam_right: [f32; 4],
    cam_up: [f32; 4],
    light_dir: [f32; 4],
    light_color: [f32; 4],
    ambient: [f32; 4],
    hand: [f32; 4],
    hand_color: [f32; 4],
    shadow: [f32; 4],
    post: [f32; 4],
    extra: [f32; 4],
    cam_frac: [f32; 4],
    cam_floor: [i32; 4],
    grid_min: [i32; 4],
    height_min: [i32; 4],
    occ_sphere: [f32; 4],
    occ: [[[f32; 4]; 3]; MAX_OCCLUDERS],
    sea: [f32; 4],
    sea_fog: [f32; 4],
    mask_min: [i32; 4],
    loaded: [f32; 4],
    far_origin: [f32; 4],
}

/// Most boxes that cast traced shadows (see `occluded` in common.wgsl).
pub const MAX_OCCLUDERS: usize = 16;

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
    /// Packed [`oc_core::Light`].
    pub light: u32,
    /// u0, v0 (top), u1, v1 (bottom).
    pub uv_rect: [f32; 4],
}

pub const MODEL_CUBE: u32 = 0;
pub const MODEL_BILLBOARD: u32 = 1;

impl ModelInstance {
    pub fn pack_layers(top: u16, bottom: u16, side: u16) -> u32 {
        (top as u32 & 1023) | (bottom as u32 & 1023) << 10 | (side as u32 & 1023) << 20
    }
}

/// An oriented, textured box (see `vs_box` in model.wgsl): body parts, the
/// first-person arm and held items.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct BoxInstance {
    /// Camera-relative centre.
    pub center: [f32; 3],
    /// Packed [`oc_core::Light`].
    pub light: u32,
    /// Local axes scaled by the half extents (w unused).
    pub axes: [[f32; 4]; 3],
    /// mode | flags << 8, texture source, skin dims, first skin layer.
    pub tex: [u32; 4],
}

/// Skin-mapped box: `tex[1]` = u | v << 8 (texel origin of its unwrap),
/// `tex[2]` = w | h << 8 | d << 16 (size in texels), `tex[3]` = first skin layer.
pub const BOX_SKIN: u32 = 0;
/// Block-textured box: `tex[1]` = [`ModelInstance::pack_layers`].
pub const BOX_BLOCK: u32 = 1;
/// A box of an item's 3D model (see [`crate::fx::ItemModel`]): `tex[1]` =
/// layer, `tex[2]` = its pixel rectangle x0 | y0 << 5 | x1 << 10 | y1 << 15.
/// Broad faces show the rectangle, the others its edge pixels.
pub const BOX_ITEM: u32 = 3;
/// Drawn in front of everything (the first-person arm), and not shadowed
/// by the body.
pub const BOX_VIEWMODEL: u32 = 1 << 8;
/// Bright pixels glow (a held torch's flame).
pub const BOX_EMISSIVE: u32 = 2 << 8;

impl BoxInstance {
    pub fn new(center: Vec3, axes: [Vec3; 3], light: u32, tex: [u32; 4]) -> Self {
        Self { center: center.to_array(), light, axes: axes.map(|a| a.extend(0.0).to_array()), tex }
    }
}

/// A box that casts traced shadows, camera-relative.
#[derive(Copy, Clone, Debug)]
pub struct Caster {
    pub center: Vec3,
    /// Local axes scaled by the half extents.
    pub axes: [Vec3; 3],
}

/// Models to draw this frame, in camera-relative space.
#[derive(Default)]
pub struct ModelBatch {
    pub cubes: Vec<ModelInstance>,
    pub sprites: Vec<ModelInstance>,
    /// Crack overlays (cubes), multiplied over the scene.
    pub cracks: Vec<ModelInstance>,
    pub boxes: Vec<BoxInstance>,
    /// Boxes that cast ray-traced shadows (drawn or not), at most
    /// [`MAX_OCCLUDERS`].
    pub casters: Vec<Caster>,
}

impl ModelBatch {
    pub fn clear(&mut self) {
        self.cubes.clear();
        self.sprites.clear();
        self.cracks.clear();
        self.boxes.clear();
        self.casters.clear();
    }

    pub fn len(&self) -> usize {
        self.cubes.len() + self.sprites.len() + self.cracks.len()
    }
}

/// A light-emitting block held in the hand.
#[derive(Clone, Copy, Debug)]
pub struct HeldLight {
    pub emission: [u8; 3],
    /// Where the hand is, in world space.
    pub pos: DVec3,
}

/// Rows mapping a point relative to cam_floor into the box's [-1, 1]^3,
/// plus a bounding sphere of all of them (centre, radius).
fn occluder_rows(casters: &[Caster], cam_frac: Vec3) -> ([[[f32; 4]; 3]; MAX_OCCLUDERS], [f32; 4], usize) {
    let mut rows = [[[0.0; 4]; 3]; MAX_OCCLUDERS];
    let n = casters.len().min(MAX_OCCLUDERS);
    if n == 0 {
        return (rows, [0.0; 4], 0);
    }
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(f32::MIN);
    for (c, out) in casters[..n].iter().zip(rows.iter_mut()) {
        let center = c.center + cam_frac;
        let extent = c.axes[0].abs() + c.axes[1].abs() + c.axes[2].abs();
        lo = lo.min(center - extent);
        hi = hi.max(center + extent);
        for (axis, row) in c.axes.iter().zip(out.iter_mut()) {
            let r = *axis / axis.length_squared().max(1e-8);
            *row = r.extend(-r.dot(center)).to_array();
        }
    }
    let mid = (lo + hi) * 0.5;
    (rows, mid.extend((hi - lo).length() * 0.5).to_array(), n)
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
    /// Lunar cycle position (0 = full, 0.5 = new) and the light it gives.
    pub moon_phase: f32,
    pub moonlight: f32,
    /// How golden the sunlight is, 0..1.
    pub golden: f32,
    /// Storm cloud cover, 0..1.
    pub overcast: f32,
}

/// The outlined block: its position and the box (in block-local units).
#[derive(Clone, Copy, Debug)]
pub struct Selection {
    pub origin: DVec3,
    pub min: Vec3,
    pub max: Vec3,
}

pub struct FrameInput<'a> {
    pub camera: Camera,
    pub sky: SkyParams,
    pub selection: Option<Selection>,
    pub models: &'a ModelBatch,
    pub ui: &'a UiBatch,
    /// The world, for the voxel copy used by ray-traced lighting.
    pub world: Option<&'a VoxelWorld>,
    /// A light-emitting block held in the hand.
    pub held_light: Option<HeldLight>,
    pub sea: Option<sea::SeaFrame<'a>>,
    /// The island as seen from beyond the loaded chunks.
    pub far: Option<&'a FarIsland>,
    /// Radius and half height of what is loaded around the camera.
    pub loaded: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub struct RenderStats {
    pub visible_chunks: u32,
    pub draws: u32,
    pub quads: u64,
    pub meshes: usize,
    pub mesh_bytes: u64,
    pub mesh_capacity: u64,
    pub preset: &'static str,
    pub point_lights: u32,
    pub emitters: u32,
    pub voxel_pending: u32,
    /// GPU milliseconds per pass (smoothed), the first `gpu_passes` valid.
    pub gpu: [(&'static str, f32); MAX_PASSES],
    pub gpu_passes: usize,
}

impl Default for RenderStats {
    fn default() -> Self {
        Self {
            visible_chunks: 0,
            draws: 0,
            quads: 0,
            meshes: 0,
            mesh_bytes: 0,
            mesh_capacity: 0,
            preset: "",
            point_lights: 0,
            emitters: 0,
            voxel_pending: 0,
            gpu: [("", 0.0); MAX_PASSES],
            gpu_passes: 0,
        }
    }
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
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor { label: Some(self.label), size, usage: self.usage, mapped_at_creation: false });
            grew = true;
        }
        if !data.is_empty() {
            queue.write_buffer(&self.buffer, 0, data);
        }
        grew
    }
}

/// Draw lists for the terrain this frame.
#[derive(Default)]
struct TerrainDraws {
    /// (page, byte offset into the indirect buffer, count): opaque pages
    /// first, then cutout pages.
    ranges: Vec<(usize, u64, u32)>,
    opaque: Vec<Vec<wgpu::util::DrawIndexedIndirectArgs>>,
    cutout: Vec<Vec<wgpu::util::DrawIndexedIndirectArgs>>,
    /// Back to front.
    translucent: Vec<(f32, usize, wgpu::util::DrawIndexedIndirectArgs)>,
}

/// Everything a pass needs to draw terrain.
struct TerrainCtx<'a> {
    draws: &'a TerrainDraws,
    arena: &'a QuadArena,
    indirect: &'a wgpu::Buffer,
    quad_indices: &'a wgpu::Buffer,
    multi_draw: bool,
}

impl TerrainCtx<'_> {
    fn draw(&self, pass: &mut wgpu::RenderPass, opaque: &wgpu::RenderPipeline, cutout: &wgpu::RenderPipeline, stats: &mut RenderStats) {
        let pages = self.draws.opaque.len();
        pass.set_index_buffer(self.quad_indices.slice(..), wgpu::IndexFormat::Uint32);
        for (pipeline, half) in [(opaque, 0usize), (cutout, 1usize)] {
            pass.set_pipeline(pipeline);
            for &(page, offset, count) in &self.draws.ranges[half * pages..(half + 1) * pages] {
                if count == 0 {
                    continue;
                }
                pass.set_bind_group(1, &self.arena.pages[page].bind_group, &[]);
                if self.multi_draw {
                    pass.multi_draw_indexed_indirect(self.indirect, offset, count);
                } else {
                    let list = if half == 0 { &self.draws.opaque[page] } else { &self.draws.cutout[page] };
                    for d in list {
                        pass.draw_indexed(0..d.index_count, d.base_vertex, d.first_instance..d.first_instance + 1);
                    }
                }
                stats.draws += count;
            }
        }
    }

    fn draw_translucent(&self, pass: &mut wgpu::RenderPass, pipeline: &wgpu::RenderPipeline, depth: &wgpu::BindGroup, stats: &mut RenderStats) {
        if self.draws.translucent.is_empty() {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_index_buffer(self.quad_indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_bind_group(2, depth, &[]);
        let mut bound = usize::MAX;
        for (_, page, d) in &self.draws.translucent {
            if *page != bound {
                pass.set_bind_group(1, &self.arena.pages[*page].bind_group, &[]);
                bound = *page;
            }
            pass.draw_indexed(0..d.index_count, d.base_vertex, d.first_instance..d.first_instance + 1);
            stats.draws += 1;
        }
    }
}

/// Models, cracks and the selection outline: drawn over the lit scene.
struct Overlays<'a> {
    instances: &'a wgpu::Buffer,
    cubes: u32,
    sprites: u32,
    cracks: u32,
    boxes: &'a wgpu::Buffer,
    box_count: u32,
    lines: Option<&'a wgpu::Buffer>,
}

impl Overlays<'_> {
    fn draw_models(&self, pass: &mut wgpu::RenderPass, p: &Pipelines, stats: &mut RenderStats) {
        if self.box_count > 0 {
            pass.set_pipeline(&p.boxes);
            pass.set_vertex_buffer(0, self.boxes.slice(..));
            pass.draw(0..36, 0..self.box_count);
            stats.draws += 1;
        }
        if self.cubes + self.sprites > 0 {
            pass.set_pipeline(&p.model);
            pass.set_vertex_buffer(0, self.instances.slice(..));
            if self.cubes > 0 {
                pass.draw(0..36, 0..self.cubes);
            }
            if self.sprites > 0 {
                pass.draw(0..6, self.cubes..self.cubes + self.sprites);
            }
            stats.draws += 2;
        }
        if self.cracks > 0 {
            pass.set_pipeline(&p.crack);
            pass.set_vertex_buffer(0, self.instances.slice(..));
            let first = self.cubes + self.sprites;
            pass.draw(0..36, first..first + self.cracks);
            stats.draws += 1;
        }
    }

    fn draw_lines(&self, pass: &mut wgpu::RenderPass, p: &Pipelines) {
        if let Some(buf) = self.lines {
            pass.set_pipeline(&p.lines);
            pass.set_vertex_buffer(0, buf.slice(..));
            pass.draw(0..24, 0..1);
        }
    }
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    adapter_info: wgpu::AdapterInfo,
    lighting: LightingConfig,
    layouts: Layouts,
    pipelines: Pipelines,
    targets: Targets,
    globals_buf: wgpu::Buffer,
    globals_bg: wgpu::BindGroup,
    block_view: wgpu::TextureView,
    block_sampler: wgpu::Sampler,
    linear_sampler: wgpu::Sampler,
    ui_bg: wgpu::BindGroup,
    quad_indices: wgpu::Buffer,
    offsets: GrowBuffer,
    indirect: GrowBuffer,
    ui_vertices: GrowBuffer,
    ui_indices: GrowBuffer,
    model_instances: GrowBuffer,
    box_instances: GrowBuffer,
    point_buf: GrowBuffer,
    point_lights: Vec<PointLight>,
    exposure: wgpu::Buffer,
    exposure_reset: bool,
    line_vertices: wgpu::Buffer,
    voxels: VoxelGrid,
    emitters: Emitters,
    sea: SeaRenderer,
    /// Texture layers of falling and still water.
    water_layers: [u16; 2],
    timer: Option<GpuTimer>,
    arena: QuadArena,
    meshes: FxHashMap<ChunkPos, ChunkMesh>,
    /// Visible chunks by distance, reused between frames.
    visible_scratch: Vec<(f32, ChunkPos)>,
    multi_draw: bool,
    screenshot: Option<PathBuf>,
    can_capture: bool,
    frame_index: u32,
    last_frame: Instant,
}

impl Renderer {
    pub async fn new(window: Arc<Window>, vsync: bool, textures: &textures::TextureSet, lighting: LightingConfig) -> Result<Self> {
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
        let features = adapter.features() & (wgpu::Features::INDIRECT_FIRST_INSTANCE | wgpu::Features::TIMESTAMP_QUERY);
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
        let timer = features.contains(wgpu::Features::TIMESTAMP_QUERY).then(|| GpuTimer::new(&device, &queue));
        tracing::info!(
            adapter = %adapter_info.name,
            backend = ?adapter_info.backend,
            multi_draw,
            timestamps = timer.is_some(),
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

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear clamp"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let lighting = lighting.effective();
        let layouts = Layouts::new(&device);
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let exposure = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("exposure"),
            contents: bytemuck::cast_slice(&[1.0f32, 0.0, 0.0, 0.0]),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });
        let offsets = GrowBuffer::new(&device, "chunk offsets", wgpu::BufferUsages::STORAGE, 64 * 1024);
        let indirect = GrowBuffer::new(&device, "indirect draws", wgpu::BufferUsages::INDIRECT, 256 * 1024);
        let point_buf = GrowBuffer::new(&device, "point lights", wgpu::BufferUsages::STORAGE, 64 * std::mem::size_of::<PointLight>() as u64);
        let voxels = VoxelGrid::new(&device, lighting.traces());
        let sea = SeaRenderer::new(&device);
        let ui_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui"),
            layout: &layouts.ui,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&font_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&ui_sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&block_view) },
            ],
        });

        // Shared index pattern: quad q uses vertices 4q..4q+3.
        let indices: Vec<u32> = (0..MAX_QUADS_PER_DRAW).flat_map(|q| [0, 1, 2, 0, 2, 3].map(|i| q * 4 + i)).collect();
        let quad_indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("quad indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });

        let pipelines = Pipelines::new(&device, format, &layouts, &lighting);
        let targets = Targets::new(&device, &layouts, &lighting, config.width, config.height, &linear_sampler, &exposure);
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
        let box_instances = GrowBuffer::new(&device, "box instances", wgpu::BufferUsages::VERTEX, 16 * 1024);
        let globals_bg = globals_bind_group(&device, &layouts, &globals_buf, &block_view, &block_sampler, &offsets.buffer, &voxels, &point_buf.buffer, &sea.mask_view);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            adapter_info,
            lighting,
            layouts,
            pipelines,
            targets,
            globals_buf,
            globals_bg,
            block_view,
            block_sampler,
            linear_sampler,
            ui_bg,
            quad_indices,
            offsets,
            indirect,
            ui_vertices,
            ui_indices,
            model_instances,
            box_instances,
            point_buf,
            point_lights: Vec::new(),
            exposure,
            exposure_reset: true,
            line_vertices,
            voxels,
            emitters: Emitters::default(),
            sea,
            water_layers: [textures.layer("waterfall"), textures.layer("water")],
            timer,
            arena,
            meshes: FxHashMap::default(),
            visible_scratch: Vec::new(),
            multi_draw,
            screenshot: None,
            can_capture,
            frame_index: 0,
            last_frame: Instant::now(),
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
        self.rebuild_targets();
    }

    pub fn set_vsync(&mut self, vsync: bool) {
        let mode = if vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
        if self.config.present_mode != mode {
            self.config.present_mode = mode;
            self.surface.configure(&self.device, &self.config);
        }
    }

    /// Switches lighting quality; rebuilds only what changed.
    pub fn set_lighting(&mut self, cfg: LightingConfig) {
        let cfg = cfg.effective();
        if cfg == self.lighting {
            return;
        }
        let old = self.lighting;
        self.lighting = cfg;
        if cfg.traces() != old.traces() {
            self.voxels = VoxelGrid::new(&self.device, cfg.traces());
            self.rebuild_globals_bg();
        }
        self.pipelines = Pipelines::new(&self.device, self.config.format, &self.layouts, &self.lighting);
        self.rebuild_targets();
        self.exposure_reset = true;
        tracing::info!(preset = cfg.preset.label(), deferred = cfg.deferred(), hdr = cfg.hdr, "lighting changed");
    }

    fn rebuild_targets(&mut self) {
        self.targets = Targets::new(
            &self.device,
            &self.layouts,
            &self.lighting,
            self.config.width,
            self.config.height,
            &self.linear_sampler,
            &self.exposure,
        );
    }

    fn rebuild_globals_bg(&mut self) {
        self.globals_bg = globals_bind_group(
            &self.device,
            &self.layouts,
            &self.globals_buf,
            &self.block_view,
            &self.block_sampler,
            &self.offsets.buffer,
            &self.voxels,
            &self.point_buf.buffer,
            &self.sea.mask_view,
        );
    }

    /// Drops every chunk mesh (leaving a world).
    pub fn clear_meshes(&mut self) {
        for (_, m) in self.meshes.drain() {
            self.arena.free(m.alloc);
        }
        self.emitters.clear();
        if self.voxels.active {
            self.voxels = VoxelGrid::new(&self.device, true);
            self.rebuild_globals_bg();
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
        self.emitters.set(pos, &mesh.emitters);
        if mesh.quad_count() == 0 {
            return;
        }
        let total = mesh.quad_count() as u32;
        let Some(alloc) = self.arena.alloc(&self.device, &self.layouts.page, total) else {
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
        self.emitters.remove(pos);
    }

    pub fn render(&mut self, frame: &FrameInput) -> Result<RenderStats> {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.25);
        self.last_frame = now;
        self.frame_index = self.frame_index.wrapping_add(1);
        let cfg = self.lighting;
        let mut stats = RenderStats {
            meshes: self.meshes.len(),
            mesh_bytes: self.arena.used_bytes(),
            mesh_capacity: self.arena.capacity_bytes(),
            preset: cfg.preset.label(),
            emitters: self.emitters.count() as u32,
            ..Default::default()
        };
        if let Some(t) = &self.timer {
            for (i, p) in t.smoothed.iter().take(MAX_PASSES).enumerate() {
                stats.gpu[i] = *p;
                stats.gpu_passes = i + 1;
            }
        }
        let surface_tex = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => Some(t),
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                self.surface.configure(&self.device, &self.config);
                Some(t)
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Ok(stats);
            }
            // Nothing to show it on, but a screenshot can still be taken.
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded if self.screenshot.is_some() => None,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return Ok(stats),
            wgpu::CurrentSurfaceTexture::Validation => anyhow::bail!("surface validation error"),
        };
        let output = match &surface_tex {
            Some(t) => t.texture.clone(),
            None => self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("offscreen"),
                size: wgpu::Extent3d { width: self.config.width, height: self.config.height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.config.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            }),
        };
        let view = output.create_view(&Default::default());

        // --- camera -------------------------------------------------------------
        let cam = &frame.camera;
        let aspect = self.config.width as f32 / self.config.height as f32;
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(cam.fov_y, aspect, NEAR_PLANE);
        let fwd = cam.forward();
        let view_m = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, fwd, Vec3::Y);
        let view_proj = proj * view_m;
        let planes = frustum_planes(&view_proj);
        let cam_floor = cam.pos.floor().as_ivec3();
        let cam_frac = (cam.pos - cam_floor.as_dvec3()).as_vec3();
        let right = fwd.cross(Vec3::Y).normalize_or(Vec3::X);
        let up = right.cross(fwd).normalize_or(Vec3::Y);

        // --- voxel grid and point lights ------------------------------------------
        if let Some(world) = frame.world {
            self.voxels.update(&self.queue, world, cam_floor, VOXEL_BUDGET);
            stats.voxel_pending = self.voxels.pending as u32;
        }
        let traced_points = cfg.deferred() && cfg.torch_shadows;
        self.point_lights.clear();
        if traced_points {
            let max = if cfg.full_res { 256 } else { 160 };
            self.emitters.gather(cam.pos, cam_floor, POINT_LIGHT_RADIUS + 15.0, max, &mut self.point_lights);
        }
        let held = frame.held_light.filter(|_| cfg.held_light);
        let hand_rel = held.map_or(Vec3::ZERO, |h| (h.pos - cam.pos).as_vec3());
        let held = held.map(|h| h.emission);
        if let Some(e) = held
            && traced_points
        {
            self.point_lights.insert(0, lights::held_light(hand_rel + cam_frac, e));
        }
        stats.point_lights = self.point_lights.len() as u32;
        let point_count = self.point_lights.len() as i32;
        if self.point_lights.is_empty() {
            self.point_lights.push(PointLight::default());
        }
        let mut rebind = self.point_buf.write(&self.device, &self.queue, bytemuck::cast_slice(&self.point_lights));

        // --- globals --------------------------------------------------------------
        let sky = &frame.sky;
        let env = light_environment(sky);
        let brightness = sky.brightness.clamp(0.0, 1.0);
        let fixed_exposure = (2.4 + (1.0 - 2.4) * smoothstep(0.1, 0.9, sky.daylight)) * (1.0 + brightness * 0.6);
        let held_level = held.map_or(0.0, |e| e.iter().copied().max().unwrap_or(0) as f32);
        let held_color = held.map_or([0.0; 4], |e| [e[0] as f32, e[1] as f32, e[2] as f32, 0.0]);
        // Only traced lighting tests rays against the body.
        let casters: &[Caster] = if cfg.deferred() { &frame.models.casters } else { &[] };
        let (occ, occ_sphere, occ_count) = occluder_rows(casters, cam_frac);
        let grid_min = if self.voxels.active { self.voxels.min_block - cam_floor } else { IVec3::splat(1 << 28) };
        let shaft_steps = match cfg.shafts {
            Shafts::Off => 0.0,
            Shafts::Low => 8.0,
            Shafts::High => 16.0,
        };
        let sea_level = frame.sea.as_ref().map_or(f64::NEG_INFINITY, |s| s.level);
        let sea_above = cam.pos.y - sea_level;
        let plane_fog = sea::sea_fog((sky.fog_start, sky.fog_end), if frame.sea.is_some() { sea_above } else { 0.0 });
        let mask_min = frame.sea.as_ref().map_or(IVec3::ZERO, |s| s.mask_min - cam_floor);
        // Without height data to tell what's covered, rain only falls when
        // the camera is out in it.
        let in_open = self.voxels.active || frame.world.and_then(|w| w.light(cam_floor)).is_none_or(|l| oc_core::light_sky(l) >= 14);
        let rain = if in_open && !sky.underwater { smoothstep(0.35, 0.9, sky.overcast) } else { 0.0 };
        self.sea.update(&self.device, &self.queue, frame.sea.as_ref(), frame.far, rain);
        let globals = Globals {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            sun: sky.sun_dir.extend(sky.daylight).to_array(),
            sky_zenith: sky.zenith.extend(1.0).to_array(),
            sky_horizon: sky.horizon.extend(sky.moon_phase).to_array(),
            fog: [sky.fog_start, sky.fog_end, sky.time, if sky.underwater { 1.0 } else { 0.0 }],
            screen: [
                self.config.width as f32,
                self.config.height as f32,
                1.0 / self.config.width as f32,
                1.0 / self.config.height as f32,
            ],
            params: [brightness, if cfg.hdr { 1.0 } else { 0.0 }, if cfg.hdr { 2.5 } else { 1.0 }, fixed_exposure],
            cam_right: right.extend(0.0).to_array(),
            cam_up: up.extend(0.0).to_array(),
            light_dir: env.dir.extend(0.0).to_array(),
            light_color: env.color.extend(0.0).to_array(),
            ambient: env.ambient.extend(1.0).to_array(),
            hand: hand_rel.extend(held_level).to_array(),
            hand_color: held_color,
            shadow: [
                if cfg.deferred() && cfg.sun_shadows { 1.0 } else { 0.0 },
                if traced_points { 1.0 } else { 0.0 },
                FLOOD_KEPT,
                POINT_LIGHT_RADIUS,
            ],
            post: [dt, if cfg.bloom { 0.05 } else { 0.0 }, 0.45, 2.5 + brightness * 4.0],
            extra: [if cfg.full_res { 1.0 } else { 2.0 }, shaft_steps, 0.008, occ_count as f32],
            cam_frac: cam_frac.extend(0.0).to_array(),
            cam_floor: [cam_floor.x, cam_floor.y, cam_floor.z, self.frame_index as i32],
            grid_min: [grid_min.x, grid_min.y, grid_min.z, point_count],
            height_min: [
                self.voxels.min_column_block.x - cam_floor.x,
                0,
                self.voxels.min_column_block.y - cam_floor.z,
                self.voxels.max_height.saturating_sub(cam_floor.y),
            ],
            occ_sphere,
            occ,
            sea: [
                if frame.sea.is_some() { -sea_above as f32 } else { -1e6 },
                frame.sea.as_ref().map_or(0.0, |s| s.storm),
                if frame.sea.is_some() { 1.0 } else { 0.0 },
                self.water_layers[0] as f32,
            ],
            sea_fog: [150.0, 1400.0, plane_fog.0, plane_fog.1],
            mask_min: [mask_min.x, 0, mask_min.z, self.water_layers[1] as i32],
            loaded: frame.loaded.with_z(sky.overcast).extend(0.0).to_array(),
            far_origin: sea::far_origin(cam.pos).extend(0.0).to_array(),
        };
        self.queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&globals));
        if cfg.hdr && (!cfg.auto_exposure || self.exposure_reset) {
            let e = if cfg.auto_exposure { 0.0 } else { fixed_exposure };
            self.queue.write_buffer(&self.exposure, 0, bytemuck::cast_slice(&[e, 0.0, 0.0, 0.0]));
            self.exposure_reset = false;
        }

        // --- visibility + draw lists ---------------------------------------------
        let mut offsets: Vec<[f32; 4]> = Vec::with_capacity(self.meshes.len());
        let pages = self.arena.pages.len();
        let mut draws = TerrainDraws { opaque: vec![Vec::new(); pages], cutout: vec![Vec::new(); pages], ..Default::default() };
        let size = CHUNK_SIZE as f32;
        // Front to back, so the depth test rejects hidden fragments before
        // they're shaded.
        let mut visible = std::mem::take(&mut self.visible_scratch);
        visible.clear();
        for pos in self.meshes.keys() {
            let rel = (pos.origin().as_dvec3() - cam.pos).as_vec3();
            if aabb_visible(&planes, rel, rel + Vec3::splat(size)) {
                let d = (rel + Vec3::splat(size / 2.0)).length_squared();
                visible.push((d, *pos));
            }
        }
        visible.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        // How far off grass and flowers are drawn.
        let plants = if cfg.sun_shadows { 180.0 } else { 90.0 };
        for &(_, pos) in &visible {
            let mesh = &self.meshes[&pos];
            let rel = (pos.origin().as_dvec3() - cam.pos).as_vec3();
            let max = rel + Vec3::splat(size);
            let slot = offsets.len() as u32;
            offsets.push([rel.x, rel.y, rel.z, plants]);
            stats.visible_chunks += 1;
            // A face direction is only visible from its front side.
            let dir_visible = [max.x - size < 0.0, rel.x + size > 0.0, max.y - size < 0.0, rel.y + size > 0.0, max.z - size < 0.0, rel.z + size > 0.0];
            let page = mesh.alloc.page;
            for (g, &visible) in dir_visible.iter().enumerate() {
                if visible {
                    push_draws(&mut draws.opaque[page], mesh.group(g), slot, &mut stats);
                }
            }
            push_draws(&mut draws.cutout[page], mesh.group(GROUP_CUTOUT), slot, &mut stats);
            // The nearest corner decides, so none vanish before they've shrunk.
            if rel.max(-max).max(Vec3::ZERO).length() < plants {
                push_draws(&mut draws.cutout[page], mesh.group(GROUP_PLANTS), slot, &mut stats);
            }
            let (start, count) = mesh.group(GROUP_TRANSLUCENT);
            if count > 0 {
                let mut v = Vec::new();
                push_draws(&mut v, (start, count), slot, &mut stats);
                let center = rel + Vec3::splat(size / 2.0);
                for d in v {
                    draws.translucent.push((center.length_squared(), page, d));
                }
            }
        }
        self.visible_scratch = visible;
        draws.translucent.sort_by(|a, b| b.0.total_cmp(&a.0));
        rebind |= self.offsets.write(&self.device, &self.queue, bytemuck::cast_slice(&offsets));
        if rebind {
            self.rebuild_globals_bg();
        }
        // Indirect buffer: opaque pages, then cutout pages.
        let mut indirect_bytes: Vec<u8> = Vec::new();
        for lists in [&draws.opaque, &draws.cutout] {
            for (page, list) in lists.iter().enumerate() {
                draws.ranges.push((page, indirect_bytes.len() as u64, list.len() as u32));
                for d in list {
                    indirect_bytes.extend_from_slice(d.as_bytes());
                }
            }
        }
        self.indirect.write(&self.device, &self.queue, &indirect_bytes);

        // --- selection box -----------------------------------------------------
        if let Some(sel) = &frame.selection {
            let base = (sel.origin - cam.pos).as_vec3();
            let v = selection_lines(base + sel.min - Vec3::splat(0.002), base + sel.max + Vec3::splat(0.002));
            self.queue.write_buffer(&self.line_vertices, 0, bytemuck::cast_slice(&v));
        }

        // --- models --------------------------------------------------------------
        let models = frame.models;
        if models.len() > 0 {
            let mut all: Vec<ModelInstance> = Vec::with_capacity(models.len());
            all.extend_from_slice(&models.cubes);
            all.extend_from_slice(&models.sprites);
            all.extend_from_slice(&models.cracks);
            self.model_instances.write(&self.device, &self.queue, bytemuck::cast_slice(&all));
        }
        if !models.boxes.is_empty() {
            self.box_instances.write(&self.device, &self.queue, bytemuck::cast_slice(&models.boxes));
        }

        // --- ui ------------------------------------------------------------------
        let ui_count = frame.ui.indices.len() as u32;
        if ui_count > 0 {
            self.ui_vertices.write(&self.device, &self.queue, bytemuck::cast_slice::<UiVertex, u8>(&frame.ui.verts));
            self.ui_indices.write(&self.device, &self.queue, bytemuck::cast_slice(&frame.ui.indices));
        }

        // --- encode --------------------------------------------------------------
        let terrain = TerrainCtx {
            draws: &draws,
            arena: &self.arena,
            indirect: &self.indirect.buffer,
            quad_indices: &self.quad_indices,
            multi_draw: self.multi_draw,
        };
        let overlays = Overlays {
            instances: &self.model_instances.buffer,
            cubes: models.cubes.len() as u32,
            sprites: models.sprites.len() as u32,
            cracks: models.cracks.len() as u32,
            boxes: &self.box_instances.buffer,
            box_count: models.boxes.len() as u32,
            lines: frame.selection.is_some().then_some(&self.line_vertices),
        };
        let p = &self.pipelines;
        let t = &self.targets;
        let mut timer = self.timer.as_mut();
        if let Some(tm) = timer.as_deref_mut() {
            tm.begin_frame();
        }
        let mut reserve = |name: &'static str| timer.as_deref_mut().and_then(|tm| tm.reserve(name));
        let q_scene = reserve(if cfg.deferred() { "g-buffer" } else { "scene" });
        let q_light = cfg.deferred().then(|| reserve("light pass")).flatten();
        let q_composite = cfg.deferred().then(|| reserve("composite")).flatten();
        let q_over = cfg.deferred().then(|| reserve("models+water")).flatten();
        let wet = self.sea.active() || !terrain.draws.translucent.is_empty();
        let q_sea = wet.then(|| reserve("sea")).flatten();
        let q_shafts = p.shafts.is_some().then(|| reserve("light shafts")).flatten();
        let q_bloom = (cfg.bloom || cfg.auto_exposure).then(|| reserve("bloom+exposure")).flatten();
        let q_tonemap = cfg.hdr.then(|| reserve("tonemap")).flatten();
        let q_ui = reserve("ui");
        let timer = self.timer.as_ref();
        let rts = |q: Option<u32>, begin: bool, end: bool| timer.and_then(|tm| tm.render_ts(q, begin, end));
        let cts = |q: Option<u32>| timer.and_then(|tm| tm.compute_ts(q, true, true));

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        let scene_view = t.hdr.as_ref().map_or(&view, |h| &h.view);
        let keep_depth = cfg.deferred() || p.shafts.is_some() || wet;
        let depth_store = if keep_depth { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard };

        if let (Some(d), Some(g), Some(lbg), Some(cbg)) = (&p.deferred, &t.gbuffer, &t.light_pass_bg, &t.composite_bg) {
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("g-buffer"),
                    color_attachments: &[
                        color(&g[0].view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)),
                        color(&g[1].view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)),
                        color(&g[2].view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)),
                    ],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &t.depth.view,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Store }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: rts(q_scene, true, true),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &self.globals_bg, &[]);
                terrain.draw(&mut pass, &d.g_opaque, &d.g_cutout, &mut stats);
            }
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("light pass"), timestamp_writes: cts(q_light) });
                pass.set_pipeline(&d.light_pass);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, lbg, &[]);
                let tt = t.traced.as_ref().expect("traced target");
                pass.dispatch_workgroups(tt.texture.width().div_ceil(8), tt.texture.height().div_ceil(8), 1);
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("composite"),
                    color_attachments: &[color(scene_view, wgpu::LoadOp::Clear(wgpu::Color::BLACK))],
                    depth_stencil_attachment: None,
                    timestamp_writes: rts(q_composite, true, true),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, cbg, &[]);
                pass.set_pipeline(&d.composite);
                pass.draw(0..3, 0..1);
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("models and water"),
                    color_attachments: &[color(scene_view, wgpu::LoadOp::Load)],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &t.depth.view,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: depth_store }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: rts(q_over, true, true),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &self.globals_bg, &[]);
                overlays.draw_models(&mut pass, p, &mut stats);
                self.sea.draw_far(&mut pass, p);
                if !wet {
                    overlays.draw_lines(&mut pass, p);
                }
            }
        } else {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &[color(scene_view, wgpu::LoadOp::Clear(wgpu::Color::BLACK))],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth.view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: depth_store }),
                    stencil_ops: None,
                }),
                timestamp_writes: rts(q_scene, true, true),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.globals_bg, &[]);
            pass.set_pipeline(&p.sky);
            pass.draw(0..3, 0..1);
            terrain.draw(&mut pass, &p.opaque, &p.cutout, &mut stats);
            overlays.draw_models(&mut pass, p, &mut stats);
            self.sea.draw_far(&mut pass, p);
            if !wet {
                overlays.draw_lines(&mut pass, p);
            }
        }
        if wet {
            // Water looks through to the depth behind it, so the depth buffer
            // is only read from here on.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sea"),
                color_attachments: &[color(scene_view, wgpu::LoadOp::Load)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &t.depth.view, depth_ops: None, stencil_ops: None }),
                timestamp_writes: rts(q_sea, true, true),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.globals_bg, &[]);
            // Nothing here writes depth, so the further surface goes first:
            // the sea seen from above it, falls and rivers seen from below.
            let above = sea_above > 0.0;
            if self.sea.active() && above {
                self.sea.draw_water(&mut pass, p, &t.depth_bg);
            }
            terrain.draw_translucent(&mut pass, &p.translucent, &t.depth_bg, &mut stats);
            if self.sea.active() && !above {
                self.sea.draw_water(&mut pass, p, &t.depth_bg);
            }
            overlays.draw_lines(&mut pass, p);
        }

        if let (Some((compute, apply)), Some(st), Some(sbg), Some(abg)) = (&p.shafts, &t.shafts, &t.shafts_bg, &t.shafts_apply_bg) {
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("light shafts"), timestamp_writes: cts(q_shafts) });
                pass.set_pipeline(compute);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, sbg, &[]);
                pass.dispatch_workgroups(st.texture.width().div_ceil(8), st.texture.height().div_ceil(8), 1);
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("light shafts apply"),
                color_attachments: &[color(scene_view, wgpu::LoadOp::Load)],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.globals_bg, &[]);
            pass.set_bind_group(1, abg, &[]);
            pass.set_pipeline(apply);
            pass.draw(0..3, 0..1);
        }

        if let (Some(post), Some(bloom), Some(tbg)) = (&p.post, &t.bloom, &t.tonemap_bg) {
            let run_chain = cfg.bloom || cfg.auto_exposure;
            if run_chain {
                let levels = bloom.levels.len();
                let mut first_pass = true;
                let down_to = if cfg.bloom { levels } else { gpu::EXPOSURE_LEVEL + 1 };
                for i in 0..down_to {
                    let (pipeline, src) = if i == 0 { (&post.down_first, &bloom.read_scene) } else { (&post.down, &bloom.read[i - 1]) };
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("bloom down"),
                        color_attachments: &[color(&bloom.levels[i].view, wgpu::LoadOp::Clear(wgpu::Color::BLACK))],
                        depth_stencil_attachment: None,
                        timestamp_writes: rts(q_bloom, first_pass, false),
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    first_pass = false;
                    pass.set_bind_group(0, &self.globals_bg, &[]);
                    pass.set_bind_group(1, src, &[]);
                    pass.set_pipeline(pipeline);
                    pass.draw(0..3, 0..1);
                }
                if cfg.auto_exposure
                    && let Some(ebg) = &t.exposure_bg
                {
                    let ts = if cfg.bloom { None } else { timer.and_then(|tm| tm.compute_ts(q_bloom, false, true)) };
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("exposure"), timestamp_writes: ts });
                    pass.set_pipeline(&post.exposure);
                    pass.set_bind_group(0, &self.globals_bg, &[]);
                    pass.set_bind_group(1, ebg, &[]);
                    pass.dispatch_workgroups(1, 1, 1);
                }
                if cfg.bloom {
                    for i in (0..levels - 1).rev() {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("bloom up"),
                            color_attachments: &[color(&bloom.levels[i].view, wgpu::LoadOp::Load)],
                            depth_stencil_attachment: None,
                            timestamp_writes: rts(q_bloom, false, i == 0),
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_bind_group(0, &self.globals_bg, &[]);
                        pass.set_bind_group(1, &bloom.read[i + 1], &[]);
                        pass.set_pipeline(&post.up);
                        pass.draw(0..3, 0..1);
                    }
                }
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("tonemap"),
                color_attachments: &[color(&view, wgpu::LoadOp::Clear(wgpu::Color::BLACK))],
                depth_stencil_attachment: None,
                timestamp_writes: rts(q_tonemap, true, true),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.globals_bg, &[]);
            pass.set_bind_group(1, tbg, &[]);
            pass.set_pipeline(&post.tonemap);
            pass.draw(0..3, 0..1);
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui"),
                color_attachments: &[color(&view, wgpu::LoadOp::Load)],
                depth_stencil_attachment: None,
                timestamp_writes: rts(q_ui, true, true),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if ui_count > 0 {
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_pipeline(&p.ui);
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
                output.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            (path, buf, row, w, h)
        });

        let resolved = self.timer.as_mut().is_some_and(|tm| tm.resolve(&mut encoder));
        self.queue.submit([encoder.finish()]);
        if let Some(tm) = self.timer.as_mut() {
            tm.after_submit(resolved);
        }
        if let Some((path, buf, row, w, h)) = capture {
            if let Err(e) = self.save_capture(&path, &buf, row, w, h) {
                tracing::error!("screenshot failed: {e:#}");
            } else {
                let gpu = self.timer.as_ref().map(|t| {
                    let total: f32 = t.smoothed.iter().map(|p| p.1).sum();
                    let list: Vec<String> = t.smoothed.iter().map(|(n, ms)| format!("{n} {ms:.2}")).collect();
                    format!("{total:.2} ms: {}", list.join(", "))
                });
                tracing::info!(path = %path.display(), preset = self.lighting.preset.label(), gpu = gpu.unwrap_or_default(), "screenshot saved");
            }
        }
        if let Some(t) = surface_tex {
            self.queue.present(t);
        }
        let _ = self.device.poll(wgpu::PollType::Poll);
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

fn color(view: &wgpu::TextureView, load: wgpu::LoadOp<wgpu::Color>) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
    })
}

struct LightEnv {
    dir: Vec3,
    color: Vec3,
    ambient: Vec3,
}

/// The light that casts shadows (sun by day, moon by night) and the sky's
/// ambient light, from the time of day.
fn light_environment(sky: &SkyParams) -> LightEnv {
    let s = sky.sun_dir.y;
    // Both fade to nothing at the horizon so the switch never pops.
    let sun_k = smoothstep(0.0, 0.12, s);
    let moon_k = smoothstep(0.0, 0.12, -s);
    let warm = smoothstep(0.0, 0.5, s);
    let sun = Vec3::new(1.0, 0.42, 0.16).lerp(Vec3::new(1.0, 0.93, 0.82), warm) * 1.05 * sun_k;
    // Full moon: enough to find your way; a new moon gives none at all.
    let moon = Vec3::new(0.06, 0.07, 0.1) * moon_k * sky.moonlight;
    let (dir, color) = if s >= 0.0 { (sky.sun_dir, sun) } else { (-sky.sun_dir, moon) };
    let gold = Vec3::ONE.lerp(Vec3::new(1.10, 0.94, 0.70), if s >= 0.0 { sky.golden } else { 0.0 });
    let color = color * gold * (1.0 - sky.overcast * 0.9);
    // Ambient follows the sky's colour, part-desaturated. At night that's
    // the moonlit sky, down to faint starlight under a new moon.
    let sky_avg = sky.zenith * 0.6 + sky.horizon * 0.4;
    let lum = sky_avg.dot(Vec3::new(0.2126, 0.7152, 0.0722));
    let day = smoothstep(0.12, 1.0, sky.daylight);
    let night_glow = Vec3::new(0.008, 0.0095, 0.014) * sky.moonlight + Vec3::new(0.0005, 0.0006, 0.0009);
    let ambient = Vec3::splat(lum).lerp(sky_avg, 0.6) * 0.95 + night_glow * (1.0 - day);
    LightEnv { dir, color, ambient }
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[allow(clippy::too_many_arguments)]
fn globals_bind_group(
    device: &wgpu::Device,
    layouts: &Layouts,
    globals: &wgpu::Buffer,
    tex: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    offsets: &wgpu::Buffer,
    voxels: &VoxelGrid,
    points: &wgpu::Buffer,
    mask: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("globals"),
        layout: &layouts.globals,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(tex) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: offsets.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&voxels.vox_view) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&voxels.bricks_view) },
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&voxels.heights_view) },
            wgpu::BindGroupEntry { binding: 7, resource: points.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(mask) },
        ],
    })
}

const _: () = assert!(GBUFFER_FORMATS.len() == 3);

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
