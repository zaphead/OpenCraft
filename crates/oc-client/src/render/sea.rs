//! Drawing the sea and what is too far off to be loaded: the water's
//! surface, the water in enclosed spaces, the island from afar with its
//! falls, and rain.

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3, Vec3};
use wgpu::util::DeviceExt;

use super::GrowBuffer;
use super::gpu::{Layouts, Pipelines};
use crate::far::{FarIsland, FarVertex};

/// Size of the window of columns the sea is kept out of; matches `MASK` in
/// common.wgsl.
pub const MASK: i32 = 256;
const RAIN_STREAKS: f32 = 16000.0;

/// One flat piece of water: a run of cells on the surface, or an upright
/// face seen through a window.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Sheet {
    /// Lowest corner, camera-relative.
    corner: [f32; 3],
    /// Face direction (see `FACE_DIRS`) | packed light << 8.
    info: u32,
    size: [f32; 2],
}

impl Sheet {
    pub fn new(corner: Vec3, dir: u32, w: f32, h: f32, light: u32) -> Self {
        Self { corner: corner.to_array(), info: dir | light << 8, size: [w, h] }
    }

    #[cfg(test)]
    pub fn dir(&self) -> u32 {
        self.info & 255
    }
}

/// The sea this frame.
pub struct SeaFrame<'a> {
    pub level: f64,
    /// How wild the water and weather are, 0..1.
    pub storm: f32,
    /// `MASK`² columns, non-zero where the sea's surface is kept out.
    pub mask: &'a [u8],
    /// Lowest corner of the mask in the world (y unused).
    pub mask_min: IVec3,
    pub mask_version: u64,
    pub sheets: &'a [Sheet],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FallInstance {
    top: [f32; 3],
    half_width: f32,
}

struct FarMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    falls: wgpu::Buffer,
    fall_count: u32,
    /// Which island this is (its vertices' address).
    key: usize,
}

pub struct SeaRenderer {
    mask: wgpu::Texture,
    pub mask_view: wgpu::TextureView,
    mask_version: u64,
    sheets: GrowBuffer,
    sheet_count: u32,
    far: Option<FarMesh>,
    draws_sea: bool,
    rain: u32,
}

impl SeaRenderer {
    pub fn new(device: &wgpu::Device) -> Self {
        let mask = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sea mask"),
            size: wgpu::Extent3d { width: MASK as u32, height: MASK as u32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Self {
            mask_view: mask.create_view(&Default::default()),
            mask,
            mask_version: 0,
            sheets: GrowBuffer::new(device, "water sheets", wgpu::BufferUsages::VERTEX, 16 * 1024),
            sheet_count: 0,
            far: None,
            draws_sea: false,
            rain: 0,
        }
    }

    pub fn update(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, sea: Option<&SeaFrame>, far: Option<&FarIsland>, rain: f32) {
        self.draws_sea = sea.is_some();
        self.sheet_count = 0;
        self.rain = (rain * RAIN_STREAKS) as u32;
        if let Some(s) = sea {
            if s.mask_version != self.mask_version {
                self.mask_version = s.mask_version;
                queue.write_texture(
                    self.mask.as_image_copy(),
                    s.mask,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(MASK as u32), rows_per_image: Some(MASK as u32) },
                    self.mask.size(),
                );
            }
            self.sheets.write(device, queue, bytemuck::cast_slice(s.sheets));
            self.sheet_count = s.sheets.len() as u32;
        } else {
            self.mask_version = 0;
        }
        match far {
            None => self.far = None,
            Some(f) if self.far.as_ref().is_none_or(|m| m.key != f.vertices.as_ptr() as usize) => self.far = Some(upload(device, f)),
            Some(_) => {}
        }
    }

    pub fn active(&self) -> bool {
        self.draws_sea
    }

    /// The island where it isn't loaded: solid, so before any water.
    pub fn draw_far<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, p: &'a Pipelines) {
        if let Some(f) = &self.far {
            pass.set_pipeline(&p.far);
            pass.set_vertex_buffer(0, f.vertices.slice(..));
            pass.set_index_buffer(f.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..f.index_count, 0, 0..1);
        }
    }

    /// Everything see-through. Needs the scene's depth in bind group 1.
    pub fn draw_water<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, p: &'a Pipelines, depth: &'a wgpu::BindGroup) {
        pass.set_bind_group(1, depth, &[]);
        if self.draws_sea {
            pass.set_pipeline(&p.sea);
            pass.draw(0..6, 0..1);
        }
        if let Some(f) = self.far.as_ref().filter(|f| f.fall_count > 0) {
            pass.set_pipeline(&p.falls);
            pass.set_vertex_buffer(0, f.falls.slice(..));
            pass.draw(0..12, 0..f.fall_count);
        }
        if self.sheet_count > 0 {
            pass.set_pipeline(&p.sheets);
            pass.set_vertex_buffer(0, self.sheets.buffer.slice(..));
            pass.draw(0..6, 0..self.sheet_count);
        }
        if self.rain > 0 {
            pass.set_pipeline(&p.rain);
            pass.draw(0..6, 0..self.rain);
        }
    }
}

fn upload(device: &wgpu::Device, f: &FarIsland) -> FarMesh {
    let buffer = |label, contents: &[u8], usage| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage });
    let falls: Vec<FallInstance> = f.falls.iter().map(|f| FallInstance { top: f.top.to_array(), half_width: f.half_width }).collect();
    FarMesh {
        vertices: buffer("far island", bytemuck::cast_slice(&f.vertices), wgpu::BufferUsages::VERTEX),
        indices: buffer("far island indices", bytemuck::cast_slice(&f.indices), wgpu::BufferUsages::INDEX),
        index_count: f.indices.len() as u32,
        falls: buffer("far falls", bytemuck::cast_slice(&falls), wgpu::BufferUsages::VERTEX),
        fall_count: falls.len() as u32,
        key: f.vertices.as_ptr() as usize,
    }
}

/// How far the sea can be seen from this height: looking down from the
/// island it's a haze, not a hole.
pub fn sea_fog(fog: (f32, f32), above: f64) -> (f32, f32) {
    let up = above.max(0.0) as f32;
    (fog.0.max(up * 0.8), fog.1.max(up * 3.2))
}

pub fn depth_bind_group(device: &wgpu::Device, layouts: &Layouts, depth: &wgpu::TextureView) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene depth"),
        layout: &layouts.scene_depth,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(depth) }],
    })
}

pub const FAR_LAYOUT: wgpu::VertexBufferLayout = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<FarVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4, 2 => Unorm8x4],
};
pub const SHEET_LAYOUT: wgpu::VertexBufferLayout = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<Sheet>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32, 2 => Float32x2],
};
pub const FALL_LAYOUT: wgpu::VertexBufferLayout = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<FallInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32],
};

/// Where the far mesh's origin is, relative to the camera.
pub fn far_origin(cam: DVec3) -> Vec3 {
    (DVec3::new(0.0, oc_server::places::MEADOW_Y as f64, 0.0) - cam).as_vec3()
}
