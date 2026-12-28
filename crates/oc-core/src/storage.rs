//! Chunk voxel storage.
//!
//! Blocks use a palette with bit-packed indices: most chunks contain only a
//! handful of distinct blocks, so a 32³ chunk usually costs 4–16 KiB instead
//! of 64 KiB, and fully uniform chunks (sky, solid rock) cost nothing.
//! Light is stored as one byte per voxel (sky light in the high nibble, block
//! light in the low nibble), with the same uniform fast path.

use crate::{BlockId, CHUNK_VOLUME};

const WORD_BITS: u32 = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockStorage {
    Uniform(BlockId),
    Paletted(PalettedStorage),
}

impl Default for BlockStorage {
    fn default() -> Self {
        BlockStorage::Uniform(crate::blocks::AIR)
    }
}

/// Palette + packed indices. `log_bits` is 0..=4, i.e. 1, 2, 4, 8 or 16 bits
/// per entry; power-of-two widths never straddle word boundaries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PalettedStorage {
    palette: Vec<BlockId>,
    log_bits: u32,
    data: Box<[u64]>,
}

#[inline(always)]
fn words_for(log_bits: u32) -> usize {
    CHUNK_VOLUME >> (6 - log_bits)
}

impl PalettedStorage {
    fn new(palette: Vec<BlockId>, log_bits: u32) -> Self {
        debug_assert!(log_bits <= 4);
        debug_assert!(palette.len() <= 1 << (1 << log_bits));
        Self { palette, log_bits, data: vec![0u64; words_for(log_bits)].into_boxed_slice() }
    }

    pub fn palette(&self) -> &[BlockId] {
        &self.palette
    }

    pub fn log_bits(&self) -> u32 {
        self.log_bits
    }

    pub fn words(&self) -> &[u64] {
        &self.data
    }

    /// Reconstructs storage from raw parts, validating every index.
    pub fn from_parts(palette: Vec<BlockId>, log_bits: u32, data: Box<[u64]>) -> Option<Self> {
        if log_bits > 4 || palette.is_empty() || palette.len() > (1usize << (1u32 << log_bits)) {
            return None;
        }
        if data.len() != words_for(log_bits) {
            return None;
        }
        let s = Self { palette, log_bits, data };
        let n = s.palette.len() as u32;
        if (0..CHUNK_VOLUME).any(|i| s.index(i) >= n) {
            return None;
        }
        Some(s)
    }

    #[inline(always)]
    fn index(&self, i: usize) -> u32 {
        let bits = 1u32 << self.log_bits;
        let epw_log = 6 - self.log_bits;
        let word = self.data[i >> epw_log];
        let shift = ((i as u32) & ((1 << epw_log) - 1)) * bits;
        let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
        ((word >> shift) & mask) as u32
    }

    #[inline(always)]
    fn set_index(&mut self, i: usize, v: u32) {
        let bits = 1u32 << self.log_bits;
        let epw_log = 6 - self.log_bits;
        let shift = ((i as u32) & ((1 << epw_log) - 1)) * bits;
        let mask = ((1u64 << bits) - 1) << shift;
        let w = &mut self.data[i >> epw_log];
        *w = (*w & !mask) | (((v as u64) << shift) & mask);
    }

    #[inline(always)]
    pub fn get(&self, i: usize) -> BlockId {
        self.palette[self.index(i) as usize]
    }

    fn palette_index_or_insert(&mut self, b: BlockId) -> u32 {
        if let Some(p) = self.palette.iter().position(|&x| x == b) {
            return p as u32;
        }
        let capacity = 1usize << (1u32 << self.log_bits);
        if self.palette.len() == capacity {
            self.grow();
        }
        self.palette.push(b);
        (self.palette.len() - 1) as u32
    }

    fn grow(&mut self) {
        let mut next = PalettedStorage::new(Vec::new(), self.log_bits + 1);
        for i in 0..CHUNK_VOLUME {
            next.set_index(i, self.index(i));
        }
        next.palette = std::mem::take(&mut self.palette);
        *self = next;
    }

    pub fn set(&mut self, i: usize, b: BlockId) {
        let p = self.palette_index_or_insert(b);
        self.set_index(i, p);
    }
}

impl BlockStorage {
    #[inline(always)]
    pub fn get(&self, i: usize) -> BlockId {
        match self {
            BlockStorage::Uniform(b) => *b,
            BlockStorage::Paletted(p) => p.get(i),
        }
    }

    pub fn set(&mut self, i: usize, b: BlockId) {
        match self {
            BlockStorage::Uniform(u) => {
                if *u == b {
                    return;
                }
                let mut p = PalettedStorage::new(vec![*u], 0);
                p.set(i, b);
                *self = BlockStorage::Paletted(p);
            }
            BlockStorage::Paletted(p) => p.set(i, b),
        }
    }

    pub fn uniform(&self) -> Option<BlockId> {
        match self {
            BlockStorage::Uniform(b) => Some(*b),
            BlockStorage::Paletted(_) => None,
        }
    }

    /// Blocks that may be present (a superset after removals until `compact`).
    pub fn palette(&self) -> &[BlockId] {
        match self {
            BlockStorage::Uniform(b) => std::slice::from_ref(b),
            BlockStorage::Paletted(p) => &p.palette,
        }
    }

    /// Unpacks every voxel into `out` (len `CHUNK_VOLUME`).
    pub fn fill_dense(&self, out: &mut [BlockId]) {
        assert_eq!(out.len(), CHUNK_VOLUME);
        match self {
            BlockStorage::Uniform(b) => out.fill(*b),
            BlockStorage::Paletted(p) => {
                let bits = 1u32 << p.log_bits;
                let epw = (WORD_BITS / bits) as usize;
                let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
                for (w, chunk) in p.data.iter().zip(out.chunks_exact_mut(epw)) {
                    let mut word = *w;
                    for slot in chunk {
                        *slot = p.palette[(word & mask) as usize];
                        word >>= bits;
                    }
                }
            }
        }
    }

    /// Builds the most compact storage for a dense voxel array.
    pub fn from_dense(blocks: &[BlockId]) -> Self {
        assert_eq!(blocks.len(), CHUNK_VOLUME);
        let first = blocks[0];
        if blocks.iter().all(|&b| b == first) {
            return BlockStorage::Uniform(first);
        }
        let mut lookup: Vec<u32> = Vec::new();
        let mut palette: Vec<BlockId> = Vec::new();
        let mut indices = vec![0u32; CHUNK_VOLUME];
        for (i, &b) in blocks.iter().enumerate() {
            let id = b.0 as usize;
            if id >= lookup.len() {
                lookup.resize(id + 1, u32::MAX);
            }
            if lookup[id] == u32::MAX {
                lookup[id] = palette.len() as u32;
                palette.push(b);
            }
            indices[i] = lookup[id];
        }
        let log_bits = log_bits_for(palette.len());
        let mut p = PalettedStorage::new(palette, log_bits);
        for (i, &v) in indices.iter().enumerate() {
            p.set_index(i, v);
        }
        BlockStorage::Paletted(p)
    }

    /// Drops unused palette entries and shrinks index width; collapses to
    /// `Uniform` when only one block remains.
    pub fn compact(&mut self) {
        let BlockStorage::Paletted(p) = self else { return };
        let mut used = vec![0u32; p.palette.len()];
        for i in 0..CHUNK_VOLUME {
            used[p.index(i) as usize] += 1;
        }
        let live = used.iter().filter(|&&c| c > 0).count();
        if live == 1 {
            let idx = used.iter().position(|&c| c > 0).unwrap();
            *self = BlockStorage::Uniform(p.palette[idx]);
            return;
        }
        let log_bits = log_bits_for(live);
        if live == p.palette.len() && log_bits == p.log_bits {
            return;
        }
        let mut remap = vec![u32::MAX; p.palette.len()];
        let mut palette = Vec::with_capacity(live);
        for (old, &count) in used.iter().enumerate() {
            if count > 0 {
                remap[old] = palette.len() as u32;
                palette.push(p.palette[old]);
            }
        }
        let mut next = PalettedStorage::new(palette, log_bits);
        for i in 0..CHUNK_VOLUME {
            next.set_index(i, remap[p.index(i) as usize]);
        }
        *p = next;
    }

    pub fn heap_bytes(&self) -> usize {
        match self {
            BlockStorage::Uniform(_) => 0,
            BlockStorage::Paletted(p) => p.data.len() * 8 + p.palette.capacity() * 2,
        }
    }
}

fn log_bits_for(palette_len: usize) -> u32 {
    match palette_len {
        0..=2 => 0,
        3..=4 => 1,
        5..=16 => 2,
        17..=256 => 3,
        _ => 4,
    }
}

/// Packed light of one voxel: sky << 12 | red << 8 | green << 4 | blue, each
/// 0..=15. Sky light is colourless; block light carries an RGB colour.
pub type Light = u16;

#[inline(always)]
pub const fn pack_light(sky: u8, rgb: [u8; 3]) -> Light {
    ((sky as u16 & 15) << 12) | ((rgb[0] as u16 & 15) << 8) | ((rgb[1] as u16 & 15) << 4) | (rgb[2] as u16 & 15)
}

#[inline(always)]
pub const fn light_sky(l: Light) -> u8 {
    (l >> 12) as u8
}

#[inline(always)]
pub const fn light_rgb(l: Light) -> [u8; 3] {
    [((l >> 8) & 15) as u8, ((l >> 4) & 15) as u8, (l & 15) as u8]
}

/// Per-voxel light (see [`Light`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LightStorage {
    Uniform(Light),
    Dense(Box<[Light]>),
}

impl Default for LightStorage {
    fn default() -> Self {
        LightStorage::Uniform(0)
    }
}

impl LightStorage {
    pub const FULL_SKY: Light = pack_light(15, [0, 0, 0]);

    #[inline(always)]
    pub fn get(&self, i: usize) -> Light {
        match self {
            LightStorage::Uniform(v) => *v,
            LightStorage::Dense(d) => d[i],
        }
    }

    #[inline(always)]
    pub fn set(&mut self, i: usize, v: Light) {
        match self {
            LightStorage::Uniform(u) => {
                if *u != v {
                    let mut d = vec![*u; CHUNK_VOLUME].into_boxed_slice();
                    d[i] = v;
                    *self = LightStorage::Dense(d);
                }
            }
            LightStorage::Dense(d) => d[i] = v,
        }
    }

    pub fn dense_mut(&mut self) -> &mut [Light] {
        if let LightStorage::Uniform(u) = *self {
            *self = LightStorage::Dense(vec![u; CHUNK_VOLUME].into_boxed_slice());
        }
        match self {
            LightStorage::Dense(d) => d,
            LightStorage::Uniform(_) => unreachable!(),
        }
    }

    /// Collapses to `Uniform` if every voxel has the same value.
    pub fn compact(&mut self) {
        if let LightStorage::Dense(d) = self {
            let first = d[0];
            if d.iter().all(|&v| v == first) {
                *self = LightStorage::Uniform(first);
            }
        }
    }

    pub fn fill_dense(&self, out: &mut [Light]) {
        match self {
            LightStorage::Uniform(v) => out.fill(*v),
            LightStorage::Dense(d) => out.copy_from_slice(d),
        }
    }

    pub fn heap_bytes(&self) -> usize {
        match self {
            LightStorage::Uniform(_) => 0,
            LightStorage::Dense(d) => d.len() * std::mem::size_of::<Light>(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;

    fn pseudo_random(n: usize) -> impl Iterator<Item = u32> {
        let mut s = 0x9E3779B9u32;
        (0..n).map(move |_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s
        })
    }

    #[test]
    fn uniform_set_get() {
        let mut s = BlockStorage::Uniform(AIR);
        s.set(100, AIR);
        assert!(s.uniform().is_some());
        s.set(100, STONE);
        assert_eq!(s.get(100), STONE);
        assert_eq!(s.get(101), AIR);
    }

    #[test]
    fn palette_growth_preserves_contents() {
        let mut s = BlockStorage::default();
        let mut reference = vec![AIR; CHUNK_VOLUME];
        for (k, r) in pseudo_random(20_000).enumerate() {
            let i = (r as usize) % CHUNK_VOLUME;
            // Up to 300 distinct ids forces growth through every width.
            let b = BlockId(((k * 7 + r as usize) % 300) as u16);
            s.set(i, b);
            reference[i] = b;
        }
        for i in 0..CHUNK_VOLUME {
            assert_eq!(s.get(i), reference[i]);
        }
        let mut dense = vec![AIR; CHUNK_VOLUME];
        s.fill_dense(&mut dense);
        assert_eq!(dense, reference);
        assert_eq!(BlockStorage::from_dense(&reference).palette().len(), s.palette().len());
    }

    #[test]
    fn compact_shrinks_and_collapses() {
        let mut s = BlockStorage::default();
        for i in 0..CHUNK_VOLUME {
            s.set(i, BlockId((i % 20) as u16));
        }
        for i in 0..CHUNK_VOLUME {
            s.set(i, if i % 2 == 0 { STONE } else { DIRT });
        }
        s.compact();
        match &s {
            BlockStorage::Paletted(p) => {
                assert_eq!(p.palette().len(), 2);
                assert_eq!(p.log_bits(), 0);
            }
            _ => panic!("expected paletted"),
        }
        for i in 0..CHUNK_VOLUME {
            assert_eq!(s.get(i), if i % 2 == 0 { STONE } else { DIRT });
        }
        for i in 0..CHUNK_VOLUME {
            s.set(i, SAND);
        }
        s.compact();
        assert_eq!(s, BlockStorage::Uniform(SAND));
    }

    #[test]
    fn light_uniform_promotes_and_compacts() {
        let mut l = LightStorage::Uniform(LightStorage::FULL_SKY);
        l.set(5, pack_light(14, [3, 7, 15]));
        assert_eq!(l.get(5), pack_light(14, [3, 7, 15]));
        assert_eq!((light_sky(l.get(5)), light_rgb(l.get(5))), (14, [3, 7, 15]));
        assert_eq!(l.get(6), LightStorage::FULL_SKY);
        l.set(5, LightStorage::FULL_SKY);
        l.compact();
        assert_eq!(l, LightStorage::Uniform(LightStorage::FULL_SKY));
    }
}
