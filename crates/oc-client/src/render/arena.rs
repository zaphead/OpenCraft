//! GPU memory for chunk meshes.
//!
//! Quads live in a few large storage-buffer pages rather than one buffer per
//! chunk, which keeps bind-group switches to one per page and lets every
//! chunk in a page be drawn with a single multi-draw-indirect call.

use std::collections::BTreeMap;

use crate::mesher::Quad;

pub const QUAD_BYTES: u64 = std::mem::size_of::<Quad>() as u64;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Alloc {
    pub page: usize,
    /// First quad index within the page.
    pub start: u32,
    pub len: u32,
}

/// First-fit free-list allocator over a range of quad slots, with coalescing.
#[derive(Debug)]
pub struct FreeList {
    capacity: u32,
    /// start -> len of free runs.
    free: BTreeMap<u32, u32>,
    used: u32,
}

impl FreeList {
    pub fn new(capacity: u32) -> Self {
        let mut free = BTreeMap::new();
        free.insert(0, capacity);
        Self { capacity, free, used: 0 }
    }

    pub fn alloc(&mut self, len: u32) -> Option<u32> {
        let (&start, &run) = self.free.iter().find(|(_, run)| **run >= len)?;
        self.free.remove(&start);
        if run > len {
            self.free.insert(start + len, run - len);
        }
        self.used += len;
        Some(start)
    }

    pub fn free(&mut self, start: u32, len: u32) {
        debug_assert!(start + len <= self.capacity);
        self.used -= len;
        let mut start = start;
        let mut len = len;
        // Merge with the following run.
        if let Some(&next_len) = self.free.get(&(start + len)) {
            self.free.remove(&(start + len));
            len += next_len;
        }
        // Merge with the preceding run.
        if let Some((&prev_start, &prev_len)) = self.free.range(..start).next_back()
            && prev_start + prev_len == start {
                self.free.remove(&prev_start);
                start = prev_start;
                len += prev_len;
            }
        self.free.insert(start, len);
    }

    pub fn used(&self) -> u32 {
        self.used
    }
}

pub struct Page {
    pub buffer: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    pub slots: FreeList,
}

pub struct QuadArena {
    pub pages: Vec<Page>,
    page_quads: u32,
}

impl QuadArena {
    pub fn new(device: &wgpu::Device, max_binding: u64) -> Self {
        // 48 MiB pages by default, never more than the device allows in one binding.
        let page_bytes = (48u64 << 20).min(max_binding / QUAD_BYTES * QUAD_BYTES);
        let _ = device;
        Self { pages: Vec::new(), page_quads: (page_bytes / QUAD_BYTES) as u32 }
    }

    pub fn alloc(&mut self, device: &wgpu::Device, layout: &wgpu::BindGroupLayout, quads: u32) -> Option<Alloc> {
        assert!(quads > 0);
        if quads > self.page_quads {
            tracing::error!(quads, "mesh larger than a whole arena page");
            return None;
        }
        for (i, p) in self.pages.iter_mut().enumerate() {
            if let Some(start) = p.slots.alloc(quads) {
                return Some(Alloc { page: i, start, len: quads });
            }
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("chunk quad page"),
            size: self.page_quads as u64 * QUAD_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("chunk quad page"),
            layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
        });
        let mut slots = FreeList::new(self.page_quads);
        let start = slots.alloc(quads).unwrap();
        self.pages.push(Page { buffer, bind_group, slots });
        tracing::info!(pages = self.pages.len(), "allocated chunk mesh page");
        Some(Alloc { page: self.pages.len() - 1, start, len: quads })
    }

    pub fn free(&mut self, a: Alloc) {
        self.pages[a.page].slots.free(a.start, a.len);
    }

    pub fn upload(&self, queue: &wgpu::Queue, a: Alloc, data: &[u8]) {
        queue.write_buffer(&self.pages[a.page].buffer, a.start as u64 * QUAD_BYTES, data);
    }

    pub fn used_bytes(&self) -> u64 {
        self.pages.iter().map(|p| p.slots.used() as u64 * QUAD_BYTES).sum()
    }

    pub fn capacity_bytes(&self) -> u64 {
        self.pages.len() as u64 * self.page_quads as u64 * QUAD_BYTES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_list_coalesces() {
        let mut f = FreeList::new(100);
        let a = f.alloc(10).unwrap();
        let b = f.alloc(20).unwrap();
        let c = f.alloc(30).unwrap();
        assert_eq!((a, b, c), (0, 10, 30));
        f.free(b, 20);
        assert_eq!(f.alloc(25).unwrap(), 60); // gap of 20 too small
        f.free(a, 10);
        f.free(c, 30);
        // 0..60 is now one run.
        assert_eq!(f.alloc(60).unwrap(), 0);
        assert_eq!(f.used(), 85);
        assert!(f.alloc(16).is_none());
        assert_eq!(f.alloc(15).unwrap(), 85);
    }
}
