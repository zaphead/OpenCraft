//! Binary encodings for chunk payloads, shared by the network protocol and
//! the on-disk region format. All decoders treat input as untrusted.

use crate::storage::PalettedStorage;
use crate::world::Heights;
use crate::{BlockId, BlockStorage, CHUNK_AREA, CHUNK_VOLUME};

const BLOCKS_FORMAT: u8 = 1;
const HEIGHTS_FORMAT: u8 = 2;
const KIND_UNIFORM: u8 = 0;
const KIND_PALETTED: u8 = 1;
/// Upper bound on a decompressed block payload (16-bit palette worst case).
const MAX_RAW_BLOCKS: usize = 4 + 2 * 65536 + 1 + CHUNK_VOLUME * 2 + 16;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CodecError {
    #[error("payload truncated")]
    Truncated,
    #[error("unsupported format version {0}")]
    Version(u8),
    #[error("invalid payload: {0}")]
    Invalid(&'static str),
    #[error("decompression failed")]
    Decompress,
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], CodecError> {
        let end = self.pos.checked_add(n).ok_or(CodecError::Truncated)?;
        let s = self.buf.get(self.pos..end).ok_or(CodecError::Truncated)?;
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, CodecError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    #[allow(dead_code)]
    fn u32(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, CodecError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, CodecError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn finish(&self) -> Result<(), CodecError> {
        if self.pos == self.buf.len() { Ok(()) } else { Err(CodecError::Invalid("trailing bytes")) }
    }
}

fn compress(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() / 2 + 8);
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&lz4_flex::block::compress(raw));
    out
}

fn decompress(data: &[u8], max: usize) -> Result<Vec<u8>, CodecError> {
    if data.len() < 4 {
        return Err(CodecError::Truncated);
    }
    let size = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
    if size > max {
        return Err(CodecError::Invalid("declared size too large"));
    }
    lz4_flex::block::decompress(&data[4..], size).map_err(|_| CodecError::Decompress)
}

/// Encodes chunk blocks into a compact, compressed payload.
pub fn encode_blocks(storage: &BlockStorage) -> Vec<u8> {
    let mut compacted;
    let s = if matches!(storage, BlockStorage::Paletted(_)) {
        compacted = storage.clone();
        compacted.compact();
        &compacted
    } else {
        storage
    };
    let mut raw = Vec::with_capacity(64);
    raw.push(BLOCKS_FORMAT);
    match s {
        BlockStorage::Uniform(b) => {
            raw.push(KIND_UNIFORM);
            raw.extend_from_slice(&b.0.to_le_bytes());
        }
        BlockStorage::Paletted(p) => {
            raw.push(KIND_PALETTED);
            raw.extend_from_slice(&(p.palette().len() as u16).wrapping_sub(1).to_le_bytes());
            for b in p.palette() {
                raw.extend_from_slice(&b.0.to_le_bytes());
            }
            raw.push(p.log_bits() as u8);
            raw.reserve(p.words().len() * 8);
            for w in p.words() {
                raw.extend_from_slice(&w.to_le_bytes());
            }
        }
    }
    compress(&raw)
}

/// Decodes a block payload. `remap` translates stored ids into current ids
/// (pass `None` when ids are already current); unknown ids become air.
pub fn decode_blocks(data: &[u8], remap: Option<&[BlockId]>) -> Result<BlockStorage, CodecError> {
    decode_with(data, remap.is_some(), |id| {
        let b = match remap {
            Some(table) => table.get(id as usize).copied().unwrap_or(crate::blocks::AIR),
            None => BlockId(id),
        };
        if b.is_valid() { b } else { crate::blocks::AIR }
    })
}

/// A payload with its blocks numbered as `table` says. Those numbers may be
/// beyond any that are blocks today.
pub fn renumber(data: &[u8], table: &[BlockId]) -> Result<Vec<u8>, CodecError> {
    Ok(encode_blocks(&decode_with(data, true, |id| table.get(id as usize).copied().unwrap_or(crate::blocks::AIR))?))
}

fn decode_with(data: &[u8], renumbered: bool, map: impl Fn(u16) -> BlockId) -> Result<BlockStorage, CodecError> {
    let raw = decompress(data, MAX_RAW_BLOCKS)?;
    let mut r = Reader::new(&raw);
    let version = r.u8()?;
    if version != BLOCKS_FORMAT {
        return Err(CodecError::Version(version));
    }
    let storage = match r.u8()? {
        KIND_UNIFORM => BlockStorage::Uniform(map(r.u16()?)),
        KIND_PALETTED => {
            let len = r.u16()? as usize + 1;
            let mut palette = Vec::with_capacity(len);
            for _ in 0..len {
                palette.push(map(r.u16()?));
            }
            let log_bits = r.u8()? as u32;
            if log_bits > 4 {
                return Err(CodecError::Invalid("index width"));
            }
            let words = CHUNK_VOLUME >> (6 - log_bits);
            let mut data = Vec::with_capacity(words);
            for _ in 0..words {
                data.push(r.u64()?);
            }
            let p = PalettedStorage::from_parts(palette, log_bits, data.into_boxed_slice())
                .ok_or(CodecError::Invalid("palette indices"))?;
            let mut s = BlockStorage::Paletted(p);
            // Remapping can merge palette entries; normalise.
            if renumbered {
                s.compact();
            }
            s
        }
        _ => return Err(CodecError::Invalid("storage kind")),
    };
    r.finish()?;
    Ok(storage)
}

/// Encodes a column's heightmap.
pub fn encode_heights(heights: &Heights) -> Vec<u8> {
    let mut raw = Vec::with_capacity(1 + CHUNK_AREA * 8);
    raw.push(HEIGHTS_FORMAT);
    // Delta-encode so flat terrain compresses to almost nothing.
    let mut prev = 0i32;
    for &h in heights.top.iter().chain(heights.bottom.iter()) {
        raw.extend_from_slice(&h.wrapping_sub(prev).to_le_bytes());
        prev = h;
    }
    compress(&raw)
}

pub fn decode_heights(data: &[u8]) -> Result<Heights, CodecError> {
    let raw = decompress(data, 1 + CHUNK_AREA * 8)?;
    let mut r = Reader::new(&raw);
    let version = r.u8()?;
    if version != HEIGHTS_FORMAT {
        return Err(CodecError::Version(version));
    }
    let mut out = Heights::flat(0);
    let mut prev = 0i32;
    for h in out.top.iter_mut().chain(out.bottom.iter_mut()) {
        prev = prev.wrapping_add(r.i32()?);
        *h = prev;
    }
    r.finish()?;
    Ok(out)
}

/// Little helper for other fixed-layout formats in the workspace.
pub fn read_u32_le(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;

    #[test]
    fn roundtrip_uniform_and_paletted() {
        let u = BlockStorage::Uniform(STONE);
        assert_eq!(decode_blocks(&encode_blocks(&u), None).unwrap(), u);

        let mut p = BlockStorage::default();
        for i in (0..CHUNK_VOLUME).step_by(3) {
            p.set(i, BlockId((i % 7) as u16 + 1));
        }
        let mut expected = p.clone();
        expected.compact();
        let decoded = decode_blocks(&encode_blocks(&p), None).unwrap();
        assert_eq!(decoded, expected);
    }

    #[test]
    fn remap_translates_ids() {
        let mut p = BlockStorage::default();
        p.set(0, BlockId(1));
        p.set(1, BlockId(2));
        let enc = encode_blocks(&p);
        // Saved id 1 -> sand, 2 -> sand: palette should merge.
        let table = [AIR, SAND, SAND];
        let d = decode_blocks(&enc, Some(&table)).unwrap();
        assert_eq!(d.get(0), SAND);
        assert_eq!(d.get(1), SAND);
        assert_eq!(d.get(2), AIR);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode_blocks(&[], None).is_err());
        assert!(decode_blocks(&[255, 255, 255, 255, 0], None).is_err());
        let mut enc = encode_blocks(&BlockStorage::Uniform(DIRT));
        let last = enc.len() - 1;
        enc[last] ^= 0xFF;
        // Either fails to decompress or decodes to something valid; must not panic.
        let _ = decode_blocks(&enc, None);
    }

    #[test]
    fn heights_roundtrip() {
        let mut h = Heights::flat(0);
        for i in 0..CHUNK_AREA {
            h.top[i] = (i as i32 * 37) % 200 - 100;
            h.bottom[i] = [i32::MIN, i32::MAX, h.top[i] - 9][i % 3];
        }
        assert_eq!(decode_heights(&encode_heights(&h)).unwrap(), h);
    }
}
