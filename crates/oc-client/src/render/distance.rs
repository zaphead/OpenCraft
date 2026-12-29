//! Drawing what is too far off to be loaded (other islands and their falls,
//! the stony ground below) and rain.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use super::gpu::Pipelines;
use crate::far::{FarLand, FarVertex};

const RAIN_STREAKS: f32 = 16000.0;
/// In each column of rising air.
const DRAFT_STREAKS: u32 = 130;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FallInstance {
    top: [f32; 3],
    half_width: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DraftInstance {
    foot: [f32; 3],
    tall: f32,
}

struct FarMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    falls: wgpu::Buffer,
    fall_count: u32,
    drafts: wgpu::Buffer,
    draft_count: u32,
    version: u64,
}

#[derive(Default)]
pub struct DistanceRenderer {
    far: Option<FarMesh>,
    rain: u32,
}

impl DistanceRenderer {
    /// `rain`: how hard, 0..1.
    pub fn update(&mut self, device: &wgpu::Device, far: Option<&FarLand>, rain: f32) {
        self.rain = (rain * RAIN_STREAKS) as u32;
        match far {
            None => self.far = None,
            Some(f) if self.far.as_ref().is_none_or(|m| m.version != f.version) => self.far = Some(upload(device, f)),
            Some(_) => {}
        }
    }

    /// Whether there is anything see-through to draw.
    pub fn misty(&self) -> bool {
        self.rain > 0 || self.far.as_ref().is_some_and(|f| f.fall_count + f.draft_count > 0)
    }

    /// The land where it isn't loaded: solid, so before any water.
    pub fn draw_far<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, p: &'a Pipelines) {
        if let Some(f) = &self.far {
            pass.set_pipeline(&p.far);
            pass.set_vertex_buffer(0, f.vertices.slice(..));
            pass.set_index_buffer(f.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..f.index_count, 0, 0..1);
        }
    }

    /// Needs the scene's depth in bind group 1, as does the rain.
    pub fn draw_falls<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, p: &'a Pipelines, depth: &'a wgpu::BindGroup) {
        if let Some(f) = self.far.as_ref().filter(|f| f.fall_count > 0) {
            pass.set_bind_group(1, depth, &[]);
            pass.set_pipeline(&p.falls);
            pass.set_vertex_buffer(0, f.falls.slice(..));
            pass.draw(0..12, 0..f.fall_count);
        }
    }

    /// Rising air, as streaks. Needs what the falls do.
    pub fn draw_drafts<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, p: &'a Pipelines, depth: &'a wgpu::BindGroup) {
        if let Some(f) = self.far.as_ref().filter(|f| f.draft_count > 0) {
            pass.set_bind_group(1, depth, &[]);
            pass.set_pipeline(&p.drafts);
            pass.set_vertex_buffer(0, f.drafts.slice(..));
            pass.draw(0..6 * (DRAFT_STREAKS + 1), 0..f.draft_count);
        }
    }

    pub fn draw_rain<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, p: &'a Pipelines, depth: &'a wgpu::BindGroup) {
        if self.rain > 0 {
            pass.set_bind_group(1, depth, &[]);
            pass.set_pipeline(&p.rain);
            pass.draw(0..6, 0..self.rain);
        }
    }
}

fn upload(device: &wgpu::Device, f: &FarLand) -> FarMesh {
    let buffer = |label, contents: &[u8], usage| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage });
    let falls: Vec<FallInstance> = f.falls.iter().map(|f| FallInstance { top: f.top.to_array(), half_width: f.half_width }).collect();
    let drafts: Vec<DraftInstance> = f.drafts.iter().map(|d| DraftInstance { foot: d.foot.to_array(), tall: d.tall }).collect();
    FarMesh {
        vertices: buffer("far land", bytemuck::cast_slice(&f.vertices), wgpu::BufferUsages::VERTEX),
        indices: buffer("far land indices", bytemuck::cast_slice(&f.indices), wgpu::BufferUsages::INDEX),
        index_count: f.indices.len() as u32,
        falls: buffer("far falls", bytemuck::cast_slice(&falls), wgpu::BufferUsages::VERTEX),
        fall_count: falls.len() as u32,
        drafts: buffer("rising air", bytemuck::cast_slice(&drafts), wgpu::BufferUsages::VERTEX),
        draft_count: drafts.len() as u32,
        version: f.version,
    }
}

pub const FAR_LAYOUT: wgpu::VertexBufferLayout = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<FarVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4, 2 => Unorm8x4],
};
pub const FALL_LAYOUT: wgpu::VertexBufferLayout = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<FallInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32],
};
pub const DRAFT_LAYOUT: wgpu::VertexBufferLayout = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<DraftInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32],
};
