//! GPU pass timings from timestamp queries, read back a few frames late
//! without ever stalling, and smoothed for display.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

pub const MAX_PASSES: usize = 12;
const RING: usize = 3;
const FREE: u8 = 0;
const MAPPING: u8 = 1;
const READY: u8 = 2;

struct Slot {
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    state: Arc<AtomicU8>,
    names: Vec<&'static str>,
}

pub struct GpuTimer {
    queries: wgpu::QuerySet,
    slots: Vec<Slot>,
    current: usize,
    names: Vec<&'static str>,
    period_ns: f32,
    /// Smoothed milliseconds per pass name.
    pub smoothed: Vec<(&'static str, f32)>,
    /// Every frame's times in turn, if set (for benchmarks).
    pub history: Option<Vec<Vec<(&'static str, f32)>>>,
}

impl GpuTimer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let count = (MAX_PASSES * 2) as u32;
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("pass timestamps"), ty: wgpu::QueryType::Timestamp, count });
        let size = count as u64 * 8;
        let slots = (0..RING)
            .map(|_| Slot {
                resolve: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("timestamp resolve"),
                    size,
                    usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                }),
                readback: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("timestamp readback"),
                    size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(FREE)),
                names: Vec::new(),
            })
            .collect();
        Self { queries, slots, current: 0, names: Vec::new(), period_ns: queue.get_timestamp_period(), smoothed: Vec::new(), history: None }
    }

    pub fn begin_frame(&mut self) {
        self.names.clear();
    }

    /// Reserves a begin/end pair of queries for a pass (or group of passes)
    /// named `name`.
    pub fn reserve(&mut self, name: &'static str) -> Option<u32> {
        if self.slots[self.current].state.load(Ordering::Acquire) != FREE || self.names.len() >= MAX_PASSES {
            return None;
        }
        self.names.push(name);
        Some((self.names.len() as u32 - 1) * 2)
    }

    /// Timestamp writes for a render pass: the start of the pair if `begin`,
    /// its end if `end`.
    pub fn render_ts(&self, pair: Option<u32>, begin: bool, end: bool) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let i = pair.filter(|_| begin || end)?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: begin.then_some(i),
            end_of_pass_write_index: end.then_some(i + 1),
        })
    }

    pub fn compute_ts(&self, pair: Option<u32>, begin: bool, end: bool) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let i = pair.filter(|_| begin || end)?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: begin.then_some(i),
            end_of_pass_write_index: end.then_some(i + 1),
        })
    }

    /// Resolves this frame's queries; call before submitting.
    pub fn resolve(&mut self, encoder: &mut wgpu::CommandEncoder) -> bool {
        let slot = &mut self.slots[self.current];
        if self.names.is_empty() || slot.state.load(Ordering::Acquire) != FREE {
            return false;
        }
        let n = self.names.len() as u32 * 2;
        encoder.resolve_query_set(&self.queries, 0..n, &slot.resolve, 0);
        encoder.copy_buffer_to_buffer(&slot.resolve, 0, &slot.readback, 0, n as u64 * 8);
        slot.names = std::mem::take(&mut self.names);
        true
    }

    /// Starts reading this frame's results back; call after submitting.
    pub fn after_submit(&mut self, resolved: bool) {
        if resolved {
            let slot = &self.slots[self.current];
            slot.state.store(MAPPING, Ordering::Release);
            let state = Arc::clone(&slot.state);
            slot.readback.map_async(wgpu::MapMode::Read, .., move |r| {
                state.store(if r.is_ok() { READY } else { FREE }, Ordering::Release);
            });
            self.current = (self.current + 1) % RING;
        }
        for slot in &mut self.slots {
            if slot.state.load(Ordering::Acquire) != READY {
                continue;
            }
            let n = slot.names.len();
            if let Ok(view) = slot.readback.slice(..n as u64 * 16).get_mapped_range() {
                let stamps: &[u64] = bytemuck::cast_slice(&view);
                // Passes overlap on tile-based GPUs, so each is charged from
                // where the previous one finished.
                let mut prev_end = 0u64;
                let mut all = Vec::new();
                for (i, name) in slot.names.iter().enumerate() {
                    let (a, b) = (stamps[i * 2], stamps[i * 2 + 1]);
                    let start = if prev_end == 0 { a } else { a.max(prev_end) };
                    prev_end = prev_end.max(b);
                    let ms = b.saturating_sub(start) as f32 * self.period_ns / 1e6;
                    all.push((*name, ms));
                    match self.smoothed.iter_mut().find(|(n, _)| n == name) {
                        Some((_, v)) => *v += (ms - *v) * 0.1,
                        None => self.smoothed.push((name, ms)),
                    }
                }
                if let Some(h) = &mut self.history {
                    h.push(all);
                }
            }
            // Passes that stopped running fade out of the list.
            let names = slot.names.clone();
            self.smoothed.retain(|(n, _)| names.contains(n));
            slot.readback.unmap();
            slot.state.store(FREE, Ordering::Release);
        }
    }

    /// Time of each pass over the last `n` frames of the history, and
    /// of the whole frame, with the GPU at full speed.
    pub fn typical(&self, n: usize) -> Option<(f32, Vec<(&'static str, f32)>)> {
        let h = self.history.as_ref()?;
        let h = &h[h.len().saturating_sub(n)..];
        let typical = |mut v: Vec<f32>| {
            v.sort_by(f32::total_cmp);
            // The chip slows its clock whenever it catches a breath: the
            // quicker frames are the ones at full speed.
            v[v.len() / 5]
        };
        let names = h.last()?.iter().map(|p| p.0);
        let passes = names.map(|name| (name, typical(h.iter().flatten().filter(|p| p.0 == name).map(|p| p.1).collect()))).collect();
        Some((typical(h.iter().map(|f| f.iter().map(|p| p.1).sum()).collect()), passes))
    }
}
