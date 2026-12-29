//! GPU objects of the renderer: bind group layouts, pipelines for the
//! current lighting configuration, and the screen-sized render targets.

use std::borrow::Cow;

use super::LineVertex;
use super::{BoxInstance, ModelInstance};
use super::config::LightingConfig;
use super::ui::UiVertex;

pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const GBUFFER_FORMATS: [wgpu::TextureFormat; 3] =
    [wgpu::TextureFormat::Rgba8UnormSrgb, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Rgba8Unorm];
pub const BLOOM_LEVELS: usize = 6;
/// Bloom level read for automatic exposure (1/32 of the screen).
pub const EXPOSURE_LEVEL: usize = 4;

fn wgsl(device: &wgpu::Device, label: &str, body: &str) -> wgpu::ShaderModule {
    let source = format!("{}\n{}", include_str!("shaders/common.wgsl"), body);
    device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(Cow::Owned(source)) })
}

// --- layouts -------------------------------------------------------------------

fn entry(binding: u32, visibility: wgpu::ShaderStages, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None }
}

fn tex(sample_type: wgpu::TextureSampleType, dim: wgpu::TextureViewDimension) -> wgpu::BindingType {
    wgpu::BindingType::Texture { sample_type, view_dimension: dim, multisampled: false }
}

fn float_tex(filterable: bool) -> wgpu::BindingType {
    tex(wgpu::TextureSampleType::Float { filterable }, wgpu::TextureViewDimension::D2)
}

fn depth_tex() -> wgpu::BindingType {
    tex(wgpu::TextureSampleType::Depth, wgpu::TextureViewDimension::D2)
}

fn storage_tex() -> wgpu::BindingType {
    wgpu::BindingType::StorageTexture {
        access: wgpu::StorageTextureAccess::WriteOnly,
        format: HDR_FORMAT,
        view_dimension: wgpu::TextureViewDimension::D2,
    }
}

fn buffer(ty: wgpu::BufferBindingType) -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None }
}

fn sampler() -> wgpu::BindingType {
    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)
}

pub struct Layouts {
    pub globals: wgpu::BindGroupLayout,
    pub page: wgpu::BindGroupLayout,
    pub ui: wgpu::BindGroupLayout,
    pub light_pass: wgpu::BindGroupLayout,
    pub composite: wgpu::BindGroupLayout,
    pub shafts: wgpu::BindGroupLayout,
    pub shafts_apply: wgpu::BindGroupLayout,
    pub post_src: wgpu::BindGroupLayout,
    pub tonemap: wgpu::BindGroupLayout,
    pub exposure: wgpu::BindGroupLayout,
    pub scene_depth: wgpu::BindGroupLayout,
}

impl Layouts {
    pub fn new(device: &wgpu::Device) -> Self {
        let all = wgpu::ShaderStages::VERTEX_FRAGMENT | wgpu::ShaderStages::COMPUTE;
        let fs = wgpu::ShaderStages::FRAGMENT;
        let cs = wgpu::ShaderStages::COMPUTE;
        let layout = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries })
        };
        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        Self {
            globals: layout(
                "globals",
                &[
                    entry(0, all, buffer(wgpu::BufferBindingType::Uniform)),
                    entry(1, all, tex(wgpu::TextureSampleType::Float { filterable: true }, wgpu::TextureViewDimension::D2Array)),
                    entry(2, all, sampler()),
                    entry(3, all, buffer(ro)),
                    entry(4, all, tex(wgpu::TextureSampleType::Uint, wgpu::TextureViewDimension::D3)),
                    entry(5, all, tex(wgpu::TextureSampleType::Uint, wgpu::TextureViewDimension::D3)),
                    entry(6, all, tex(wgpu::TextureSampleType::Sint, wgpu::TextureViewDimension::D2)),
                    entry(7, all, buffer(ro)),
                    entry(8, all, tex(wgpu::TextureSampleType::Uint, wgpu::TextureViewDimension::D2)),
                ],
            ),
            page: layout("quad page", &[entry(0, wgpu::ShaderStages::VERTEX, buffer(ro))]),
            ui: layout(
                "ui",
                &[
                    entry(0, fs, float_tex(true)),
                    entry(1, fs, sampler()),
                    entry(2, fs, tex(wgpu::TextureSampleType::Float { filterable: true }, wgpu::TextureViewDimension::D2Array)),
                ],
            ),
            light_pass: layout(
                "light pass",
                &[entry(0, cs, depth_tex()), entry(1, cs, float_tex(false)), entry(2, cs, float_tex(false)), entry(3, cs, storage_tex())],
            ),
            composite: layout(
                "composite",
                &[
                    entry(0, fs, depth_tex()),
                    entry(1, fs, float_tex(false)),
                    entry(2, fs, float_tex(false)),
                    entry(3, fs, float_tex(false)),
                    entry(4, fs, float_tex(false)),
                ],
            ),
            shafts: layout("light shafts", &[entry(0, cs, depth_tex()), entry(1, cs, storage_tex())]),
            shafts_apply: layout("light shafts apply", &[entry(2, fs, float_tex(true)), entry(3, fs, sampler())]),
            post_src: layout("post source", &[entry(0, fs, float_tex(true)), entry(1, fs, sampler())]),
            tonemap: layout(
                "tonemap",
                &[entry(0, fs, float_tex(true)), entry(1, fs, sampler()), entry(2, fs, float_tex(true)), entry(3, fs, buffer(ro))],
            ),
            scene_depth: layout("scene depth", &[entry(0, fs, depth_tex())]),
            exposure: layout(
                "exposure",
                &[entry(4, cs, float_tex(false)), entry(5, cs, buffer(wgpu::BufferBindingType::Storage { read_only: false }))],
            ),
        }
    }
}

// --- pipelines -----------------------------------------------------------------

pub struct Pipelines {
    pub sky: wgpu::RenderPipeline,
    pub opaque: wgpu::RenderPipeline,
    pub cutout: wgpu::RenderPipeline,
    pub translucent: wgpu::RenderPipeline,
    pub model: wgpu::RenderPipeline,
    pub boxes: wgpu::RenderPipeline,
    pub crack: wgpu::RenderPipeline,
    pub lines: wgpu::RenderPipeline,
    pub sea: wgpu::RenderPipeline,
    pub sheets: wgpu::RenderPipeline,
    pub far: wgpu::RenderPipeline,
    pub falls: wgpu::RenderPipeline,
    pub rain: wgpu::RenderPipeline,
    pub ui: wgpu::RenderPipeline,
    pub deferred: Option<DeferredPipelines>,
    pub post: Option<PostPipelines>,
    pub shafts: Option<(wgpu::ComputePipeline, wgpu::RenderPipeline)>,
}

pub struct DeferredPipelines {
    pub g_opaque: wgpu::RenderPipeline,
    pub g_cutout: wgpu::RenderPipeline,
    pub light_pass: wgpu::ComputePipeline,
    pub composite: wgpu::RenderPipeline,
}

pub struct PostPipelines {
    pub down_first: wgpu::RenderPipeline,
    pub down: wgpu::RenderPipeline,
    pub up: wgpu::RenderPipeline,
    pub exposure: wgpu::ComputePipeline,
    pub tonemap: wgpu::RenderPipeline,
}

fn depth_state(write: bool, compare: wgpu::CompareFunction) -> Option<wgpu::DepthStencilState> {
    Some(wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(compare),
        stencil: Default::default(),
        bias: Default::default(),
    })
}

fn targets(format: wgpu::TextureFormat, blend: Option<wgpu::BlendState>) -> [Option<wgpu::ColorTargetState>; 1] {
    [Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })]
}

const ADDITIVE: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
    alpha: wgpu::BlendComponent::OVER,
};

struct Builder<'a> {
    device: &'a wgpu::Device,
}

impl Builder<'_> {
    fn layout(&self, label: &str, groups: &[&wgpu::BindGroupLayout]) -> wgpu::PipelineLayout {
        let groups: Vec<Option<&wgpu::BindGroupLayout>> = groups.iter().map(|g| Some(*g)).collect();
        self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &groups, immediate_size: 0 })
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        &self,
        label: &str,
        layout: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        vs: &str,
        fs: &str,
        buffers: &[Option<wgpu::VertexBufferLayout>],
        primitive: wgpu::PrimitiveState,
        depth: Option<wgpu::DepthStencilState>,
        targets: &[Option<wgpu::ColorTargetState>],
    ) -> wgpu::RenderPipeline {
        self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState { module, entry_point: Some(vs), compilation_options: Default::default(), buffers },
            primitive,
            depth_stencil: depth,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module, entry_point: Some(fs), compilation_options: Default::default(), targets }),
            multiview_mask: None,
            cache: None,
        })
    }

    fn compute(&self, label: &str, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule, entry: &str) -> wgpu::ComputePipeline {
        self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        })
    }
}

impl Pipelines {
    pub fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat, layouts: &Layouts, cfg: &LightingConfig) -> Self {
        let b = Builder { device };
        let scene_format = if cfg.hdr { HDR_FORMAT } else { surface_format };
        let world_module = wgsl(device, "world", concat!(include_str!("shaders/water.wgsl"), include_str!("shaders/world.wgsl")));
        let sky_module = wgsl(device, "sky", include_str!("shaders/sky.wgsl"));
        let lines_module = wgsl(device, "lines", include_str!("shaders/lines.wgsl"));
        let ui_module = wgsl(device, "ui", include_str!("shaders/ui.wgsl"));
        let model_module = wgsl(device, "model", include_str!("shaders/model.wgsl"));

        let world_layout = b.layout("world", &[&layouts.globals, &layouts.page]);
        let globals_only = b.layout("globals only", &[&layouts.globals]);
        let ui_layout = b.layout("ui", &[&layouts.globals, &layouts.ui]);
        let tri = |cull: Option<wgpu::Face>| wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: cull,
            ..Default::default()
        };
        let greater = wgpu::CompareFunction::Greater;
        let back = Some(wgpu::Face::Back);

        let world = |label: &str, fs: &str, cull, write: bool, blend| {
            b.render(label, &world_layout, &world_module, "vs_main", fs, &[], tri(cull), depth_state(write, greater), &targets(scene_format, blend))
        };
        let opaque = world("opaque", "fs_opaque", back, true, None);
        let cutout = world("cutout", "fs_cutout", back, true, None);
        let translucent = b.render(
            "translucent",
            &b.layout("world water", &[&layouts.globals, &layouts.page, &layouts.scene_depth]),
            &world_module,
            "vs_main",
            "fs_translucent",
            &[],
            tri(None),
            depth_state(false, greater),
            &targets(scene_format, Some(wgpu::BlendState::ALPHA_BLENDING)),
        );

        let sky = b.render(
            "sky",
            &globals_only,
            &sky_module,
            "vs_main",
            "fs_main",
            &[],
            Default::default(),
            depth_state(false, wgpu::CompareFunction::Always),
            &targets(scene_format, None),
        );
        let lines = b.render(
            "lines",
            &globals_only,
            &lines_module,
            "vs_main",
            "fs_main",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<LineVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
            })],
            wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::LineList, ..Default::default() },
            depth_state(false, wgpu::CompareFunction::GreaterEqual),
            &targets(scene_format, Some(wgpu::BlendState::ALPHA_BLENDING)),
        );
        let ui = b.render(
            "ui",
            &ui_layout,
            &ui_module,
            "vs_main",
            "fs_main",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<UiVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Unorm8x4, 3 => Uint32],
            })],
            Default::default(),
            None,
            &targets(surface_format, Some(wgpu::BlendState::ALPHA_BLENDING)),
        );
        let instance_layout = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<ModelInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3, 1 => Float32, 2 => Float32, 3 => Uint32,
                4 => Uint32, 5 => Uint32, 6 => Float32x4
            ],
        })];
        // Sprites are seen from both sides; cubes are closed, so culling
        // them would only save a little fill.
        let model = b.render(
            "models",
            &globals_only,
            &model_module,
            "vs_main",
            "fs_model",
            &instance_layout,
            tri(None),
            depth_state(true, greater),
            &targets(scene_format, None),
        );
        let box_layout = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<BoxInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3, 1 => Uint32, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Uint32x4
            ],
        })];
        // Back faces culled: every box is closed, item models included.
        let boxes = b.render(
            "boxes",
            &globals_only,
            &model_module,
            "vs_box",
            "fs_box",
            &box_layout,
            tri(Some(wgpu::Face::Back)),
            depth_state(true, greater),
            &targets(scene_format, None),
        );
        let multiply = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Dst, dst_factor: wgpu::BlendFactor::Zero, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent::OVER,
        };
        let crack = b.render(
            "cracks",
            &globals_only,
            &model_module,
            "vs_main",
            "fs_crack",
            &instance_layout,
            tri(None),
            depth_state(false, wgpu::CompareFunction::GreaterEqual),
            &targets(scene_format, Some(multiply)),
        );

        let sea_module = wgsl(device, "sea", concat!(include_str!("shaders/water.wgsl"), include_str!("shaders/sea.wgsl")));
        let water_layout = b.layout("water", &[&layouts.globals, &layouts.scene_depth]);
        let water = |label: &str, vs: &str, fs: &str, buffers: &[Option<wgpu::VertexBufferLayout>]| {
            let blend = targets(scene_format, Some(wgpu::BlendState::ALPHA_BLENDING));
            b.render(label, &water_layout, &sea_module, vs, fs, buffers, tri(None), depth_state(false, greater), &blend)
        };
        let sea = water("sea", "vs_sea", "fs_sea", &[]);
        let sheets = water("water sheets", "vs_sheet", "fs_sheet", &[Some(super::sea::SHEET_LAYOUT)]);
        let falls = water("falls", "vs_fall", "fs_fall", &[Some(super::sea::FALL_LAYOUT)]);
        let rain = water("rain", "vs_rain", "fs_rain", &[]);
        let far = b.render(
            "far island",
            &globals_only,
            &sea_module,
            "vs_far",
            "fs_far",
            &[Some(super::sea::FAR_LAYOUT)],
            tri(None),
            depth_state(true, greater),
            &targets(scene_format, None),
        );

        let deferred = cfg.deferred().then(|| {
            let g_targets: Vec<Option<wgpu::ColorTargetState>> = GBUFFER_FORMATS
                .iter()
                .map(|f| Some(wgpu::ColorTargetState { format: *f, blend: None, write_mask: wgpu::ColorWrites::ALL }))
                .collect();
            let g = |label: &str, fs: &str| {
                b.render(label, &world_layout, &world_module, "vs_main", fs, &[], tri(back), depth_state(true, greater), &g_targets)
            };
            let light_module = wgsl(device, "light pass", include_str!("shaders/lighting.wgsl"));
            let composite_module = wgsl(device, "composite", include_str!("shaders/composite.wgsl"));
            DeferredPipelines {
                g_opaque: g("gbuffer opaque", "gs_opaque"),
                g_cutout: g("gbuffer cutout", "gs_cutout"),
                light_pass: b.compute("light pass", &b.layout("light pass", &[&layouts.globals, &layouts.light_pass]), &light_module, "cs_main"),
                composite: b.render(
                    "composite",
                    &b.layout("composite", &[&layouts.globals, &layouts.composite]),
                    &composite_module,
                    "vs_main",
                    "fs_main",
                    &[],
                    Default::default(),
                    None,
                    &targets(HDR_FORMAT, None),
                ),
            }
        });

        let post = cfg.hdr.then(|| {
            let m = wgsl(device, "post", include_str!("shaders/post.wgsl"));
            let src = b.layout("post", &[&layouts.globals, &layouts.post_src]);
            let pass = |label: &str, fs: &str, layout: &wgpu::PipelineLayout, format, blend| {
                b.render(label, layout, &m, "vs_main", fs, &[], Default::default(), None, &targets(format, blend))
            };
            PostPipelines {
                down_first: pass("bloom first", "fs_down_first", &src, HDR_FORMAT, None),
                down: pass("bloom down", "fs_down", &src, HDR_FORMAT, None),
                up: pass("bloom up", "fs_up", &src, HDR_FORMAT, Some(ADDITIVE)),
                exposure: b.compute("exposure", &b.layout("exposure", &[&layouts.globals, &layouts.exposure]), &m, "cs_exposure"),
                tonemap: pass("tonemap", "fs_tonemap", &b.layout("tonemap", &[&layouts.globals, &layouts.tonemap]), surface_format, None),
            }
        });

        let shafts = (cfg.hdr && cfg.shafts != super::config::Shafts::Off).then(|| {
            let m = wgsl(device, "light shafts", include_str!("shaders/volumetric.wgsl"));
            (
                b.compute("light shafts", &b.layout("light shafts", &[&layouts.globals, &layouts.shafts]), &m, "cs_main"),
                b.render(
                    "light shafts apply",
                    &b.layout("light shafts apply", &[&layouts.globals, &layouts.shafts_apply]),
                    &m,
                    "vs_apply",
                    "fs_apply",
                    &[],
                    Default::default(),
                    None,
                    &targets(HDR_FORMAT, Some(ADDITIVE)),
                ),
            )
        });

        Self { sky, opaque, cutout, translucent, model, boxes, crack, lines, sea, sheets, far, falls, rain, ui, deferred, post, shafts }
    }
}

// --- render targets --------------------------------------------------------------

pub struct Target {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
}

fn target(device: &wgpu::Device, label: &str, w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> Target {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    Target { texture, view }
}

fn tv(view: &wgpu::TextureView) -> wgpu::BindingResource<'_> {
    wgpu::BindingResource::TextureView(view)
}

fn bind_group(device: &wgpu::Device, label: &str, layout: &wgpu::BindGroupLayout, entries: &[(u32, wgpu::BindingResource<'_>)]) -> wgpu::BindGroup {
    let entries: Vec<wgpu::BindGroupEntry> =
        entries.iter().map(|(binding, resource)| wgpu::BindGroupEntry { binding: *binding, resource: resource.clone() }).collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(label), layout, entries: &entries })
}

pub struct Bloom {
    pub levels: Vec<Target>,
    /// Bind group reading each level (for the next down or up step).
    pub read: Vec<wgpu::BindGroup>,
    /// Reading the HDR scene, for the first downsample.
    pub read_scene: wgpu::BindGroup,
}

pub struct Targets {
    pub depth: Target,
    pub depth_bg: wgpu::BindGroup,
    pub hdr: Option<Target>,
    pub gbuffer: Option<[Target; 3]>,
    pub traced: Option<Target>,
    pub shafts: Option<Target>,
    pub bloom: Option<Bloom>,
    pub light_pass_bg: Option<wgpu::BindGroup>,
    pub composite_bg: Option<wgpu::BindGroup>,
    pub shafts_bg: Option<wgpu::BindGroup>,
    pub shafts_apply_bg: Option<wgpu::BindGroup>,
    pub tonemap_bg: Option<wgpu::BindGroup>,
    pub exposure_bg: Option<wgpu::BindGroup>,
}

impl Targets {
    pub fn new(
        device: &wgpu::Device,
        layouts: &Layouts,
        cfg: &LightingConfig,
        width: u32,
        height: u32,
        linear: &wgpu::Sampler,
        exposure: &wgpu::Buffer,
    ) -> Self {
        use wgpu::TextureUsages as U;
        let (w, h) = (width.max(1), height.max(1));
        let depth = target(device, "depth", w, h, DEPTH_FORMAT, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING);
        let hdr = cfg.hdr.then(|| target(device, "hdr scene", w, h, HDR_FORMAT, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING));
        
        let mut gbuffer = None;
        let mut traced = None;
        let mut light_pass_bg = None;
        let mut composite_bg = None;
        if cfg.deferred() {
            let names = ["gbuffer albedo", "gbuffer normal", "gbuffer light"];
            let g: [Target; 3] = std::array::from_fn(|i| target(device, names[i], w, h, GBUFFER_FORMATS[i], U::RENDER_ATTACHMENT | U::TEXTURE_BINDING));
            let s = if cfg.full_res { 1 } else { 2 };
            let t = target(device, "traced light", w.div_ceil(s), h.div_ceil(s), HDR_FORMAT, U::STORAGE_BINDING | U::TEXTURE_BINDING);
            light_pass_bg = Some(bind_group(
                device,
                "light pass",
                &layouts.light_pass,
                &[(0, tv(&depth.view)), (1, tv(&g[1].view)), (2, tv(&g[2].view)), (3, tv(&t.view))],
            ));
            composite_bg = Some(bind_group(
                device,
                "composite",
                &layouts.composite,
                &[(0, tv(&depth.view)), (1, tv(&g[0].view)), (2, tv(&g[1].view)), (3, tv(&g[2].view)), (4, tv(&t.view))],
            ));
            gbuffer = Some(g);
            traced = Some(t);
        }

        let mut shafts = None;
        let mut shafts_bg = None;
        let mut shafts_apply_bg = None;
        if cfg.hdr && cfg.shafts != super::config::Shafts::Off {
            let t = target(device, "light shafts", w.div_ceil(4), h.div_ceil(4), HDR_FORMAT, U::STORAGE_BINDING | U::TEXTURE_BINDING);
            shafts_bg = Some(bind_group(device, "light shafts", &layouts.shafts, &[(0, tv(&depth.view)), (1, tv(&t.view))]));
            shafts_apply_bg =
                Some(bind_group(device, "light shafts apply", &layouts.shafts_apply, &[(2, tv(&t.view)), (3, wgpu::BindingResource::Sampler(linear))]));
            shafts = Some(t);
        }

        let mut bloom = None;
        let mut tonemap_bg = None;
        let mut exposure_bg = None;
        if let Some(scene) = &hdr {
            let mut levels = Vec::new();
            let (mut bw, mut bh) = (w, h);
            for i in 0..BLOOM_LEVELS {
                bw = (bw / 2).max(1);
                bh = (bh / 2).max(1);
                levels.push(target(device, &format!("bloom {i}"), bw, bh, HDR_FORMAT, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING));
            }
            let sampler = wgpu::BindingResource::Sampler(linear);
            let read = levels.iter().map(|l| bind_group(device, "bloom read", &layouts.post_src, &[(0, tv(&l.view)), (1, sampler.clone())])).collect();
            let read_scene = bind_group(device, "bloom scene", &layouts.post_src, &[(0, tv(&scene.view)), (1, sampler.clone())]);
            tonemap_bg = Some(bind_group(
                device,
                "tonemap",
                &layouts.tonemap,
                &[(0, tv(&scene.view)), (1, sampler.clone()), (2, tv(&levels[0].view)), (3, exposure.as_entire_binding())],
            ));
            exposure_bg =
                Some(bind_group(device, "exposure", &layouts.exposure, &[(4, tv(&levels[EXPOSURE_LEVEL].view)), (5, exposure.as_entire_binding())]));
            bloom = Some(Bloom { levels, read, read_scene });
        }

        Self {
            depth_bg: super::sea::depth_bind_group(device, layouts, &depth.view),
            depth,
            hdr,
            gbuffer,
            traced,
            shafts,
            bloom,
            light_pass_bg,
            composite_bg,
            shafts_bg,
            shafts_apply_bg,
            tonemap_bg,
            exposure_bg,
        }
    }
}
