//! Draws the sheets and curtains of water kept by [`crate::waters`].

use bytemuck::cast_slice;
use glam::{DVec3, IVec2, Vec3};
use oc_core::CHUNK_SIZE;
use rustc_hash::FxHashMap;

use super::gpu::Pipelines;
use super::{GrowBuffer, RenderStats, aabb_visible};
use crate::waters::{CurtainInstance, SheetInstance, Waters};

/// Pieces a curtain is made of from top to bottom; as in sheets.wgsl.
const PIECES: u32 = 14;

struct PatchBuffers {
    version: u64,
    sheets: GrowBuffer,
    curtains: GrowBuffer,
    counts: (u32, u32),
}

#[derive(Default)]
pub struct WaterRenderer {
    patches: FxHashMap<IVec2, PatchBuffers>,
    /// What's in view, furthest first.
    visible: Vec<(f32, IVec2)>,
}

impl WaterRenderer {
    pub fn clear(&mut self) {
        self.patches.clear();
        self.visible.clear();
    }

    pub fn update(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, waters: Option<&Waters>, eye: DVec3, planes: &[glam::Vec4; 5]) {
        self.visible.clear();
        let Some(waters) = waters else { return self.clear() };
        self.patches.retain(|at, _| waters.patches.contains_key(at));
        for (at, p) in &waters.patches {
            if p.sheets.is_empty() && p.curtains.is_empty() {
                self.patches.remove(at);
                continue;
            }
            let size = CHUNK_SIZE as f64;
            let low = (DVec3::new(at.x as f64 * size, p.reach.0 as f64, at.y as f64 * size) - eye).as_vec3();
            let high = low + Vec3::new(size as f32, p.reach.1 - p.reach.0, size as f32);
            if !aabb_visible(planes, low - 1.0, high + 1.0) {
                continue;
            }
            let b = self.patches.entry(*at).or_insert_with(|| PatchBuffers {
                version: 0,
                sheets: GrowBuffer::new(device, "water sheets", wgpu::BufferUsages::VERTEX, 4096),
                curtains: GrowBuffer::new(device, "water curtains", wgpu::BufferUsages::VERTEX, 256),
                counts: (0, 0),
            });
            if b.version != p.version {
                b.sheets.write(device, queue, cast_slice(&p.sheets));
                b.curtains.write(device, queue, cast_slice(&p.curtains));
                (b.version, b.counts) = (p.version, (p.sheets.len() as u32, p.curtains.len() as u32));
            }
            let near = Vec3::ZERO.clamp(low, high);
            self.visible.push((near.length_squared(), *at));
        }
        self.visible.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    }

    pub fn any(&self) -> bool {
        !self.visible.is_empty()
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass, p: &Pipelines, depth: &wgpu::BindGroup, stats: &mut RenderStats) {
        if self.visible.is_empty() {
            return;
        }
        pass.set_bind_group(1, depth, &[]);
        for (_, at) in &self.visible {
            let b = &self.patches[at];
            if b.counts.0 > 0 {
                pass.set_pipeline(&p.sheets);
                pass.set_vertex_buffer(0, b.sheets.buffer.slice(..));
                pass.draw(0..6, 0..b.counts.0);
                stats.draws += 1;
            }
            if b.counts.1 > 0 {
                pass.set_pipeline(&p.curtains);
                pass.set_vertex_buffer(0, b.curtains.buffer.slice(..));
                pass.draw(0..PIECES * 6, 0..b.counts.1);
                stats.draws += 1;
            }
        }
    }
}

pub const SHEET_LAYOUT: wgpu::VertexBufferLayout = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<SheetInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![
        0 => Sint32x3, 1 => Float32x4, 2 => Snorm8x4, 3 => Snorm8x4, 4 => Uint16x4, 5 => Unorm8x4, 6 => Unorm8x4, 7 => Snorm8x4, 8 => Snorm8x4, 9 => Uint32, 10 => Float32
    ],
};

pub const CURTAIN_LAYOUT: wgpu::VertexBufferLayout = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<CurtainInstance>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![
        0 => Sint32x3, 1 => Float32x2, 2 => Sint8x4, 3 => Snorm8x4, 4 => Float32x2, 5 => Uint16x2, 6 => Uint32
    ],
};
