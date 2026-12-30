//! Region files: fixed-slot containers of variable-length records.
//!
//! Layout:
//! ```text
//! [ header: magic "OCRG" | version u32 | slots u32 | reserved u32 | slots × (sector u32, bytes u32) ]
//! [ sectors of SECTOR bytes ... ]
//! ```
//! A record is `len u32 | crc32 u32 | payload` written into a run of free
//! sectors. Updates are copy-on-write: the new record is written to free space
//! first and only then is the 8-byte header slot updated, so a crash leaves
//! either the old or the new record intact, never a torn one.
//!
//! The top bits of a slot's length are flags: one marks the record, for
//! whatever its owner wants to know, and one says that the record is no more
//! than 16 bits, which are in the slot itself and take no sectors.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

const MAGIC: &[u8; 4] = b"OCRG";
const VERSION: u32 = 1;
pub const SECTOR: u64 = 1024;
const PREAMBLE: u64 = 16;
const RECORD_HEADER: u64 = 8;
/// In a slot's length: there's no record, only the two bytes left of it.
const TINY: u32 = 1 << 31;
/// In a slot's length: the record is marked.
const MARK: u32 = 1 << 30;
/// Records larger than this are rejected as corrupt.
const MAX_RECORD: u64 = 16 * 1024 * 1024;

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.read_exact_at(buf, off)
}
#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.write_all_at(buf, off)
}
#[cfg(windows)]
fn read_at(f: &File, mut buf: &mut [u8], mut off: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = f.seek_read(buf, off)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[n..];
        off += n as u64;
    }
    Ok(())
}
#[cfg(windows)]
fn write_at(f: &File, mut buf: &[u8], mut off: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = f.seek_write(buf, off)?;
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

#[derive(Copy, Clone, Default, Debug, PartialEq, Eq)]
struct Slot {
    sector: u32,
    bytes: u32,
}

impl Slot {
    fn len(&self) -> u64 {
        if self.bytes & TINY != 0 { 0 } else { (self.bytes & !MARK) as u64 }
    }

    fn sectors(&self) -> u32 {
        self.len().div_ceil(SECTOR) as u32
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Data {
    Bytes(Vec<u8>),
    Tiny(u16),
}

/// What a slot holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub data: Data,
    pub mark: bool,
}

pub struct RegionFile {
    file: File,
    slots: Vec<Slot>,
    /// Sector occupancy, including header sectors.
    used: Vec<bool>,
    header_sectors: u32,
}

impl RegionFile {
    pub fn open(path: &Path, slot_count: usize) -> io::Result<Self> {
        let header_bytes = PREAMBLE + slot_count as u64 * 8;
        let header_sectors = header_bytes.div_ceil(SECTOR) as u32;
        let exists = path.exists();
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let len = file.metadata()?.len();
        let mut slots = vec![Slot::default(); slot_count];
        if !exists || len == 0 {
            let mut header = vec![0u8; (header_sectors as u64 * SECTOR) as usize];
            header[0..4].copy_from_slice(MAGIC);
            header[4..8].copy_from_slice(&VERSION.to_le_bytes());
            header[8..12].copy_from_slice(&(slot_count as u32).to_le_bytes());
            write_at(&file, &header, 0)?;
            file.sync_all()?;
        } else {
            let mut header = vec![0u8; header_bytes as usize];
            read_at(&file, &mut header, 0)?;
            if &header[0..4] != MAGIC {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "bad region magic"));
            }
            let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
            let count = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
            if version != VERSION || count != slot_count {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "region version/slot mismatch"));
            }
            for (i, s) in slots.iter_mut().enumerate() {
                let o = PREAMBLE as usize + i * 8;
                s.sector = u32::from_le_bytes(header[o..o + 4].try_into().unwrap());
                s.bytes = u32::from_le_bytes(header[o + 4..o + 8].try_into().unwrap());
            }
        }
        let total_sectors = len.div_ceil(SECTOR).max(header_sectors as u64) as usize;
        let mut used = vec![false; total_sectors];
        used[..header_sectors as usize].fill(true);
        let mut region = Self { file, slots, used, header_sectors };
        // Validate slots; drop any that point outside the file or overlap.
        for i in 0..slot_count {
            let s = region.slots[i];
            if s.bytes == 0 || s.bytes & TINY != 0 {
                continue;
            }
            let start = s.sector as usize;
            let end = start + s.sectors() as usize;
            let valid = s.sector >= region.header_sectors
                && s.len() >= RECORD_HEADER
                && end <= region.used.len()
                && !region.used[start..end].iter().any(|&u| u);
            if valid {
                region.used[start..end].fill(true);
            } else {
                tracing::warn!(slot = i, "dropping invalid region slot");
                region.slots[i] = Slot::default();
                region.write_slot(i)?;
            }
        }
        Ok(region)
    }

    fn write_slot(&self, i: usize) -> io::Result<()> {
        let s = self.slots[i];
        let mut b = [0u8; 8];
        b[0..4].copy_from_slice(&s.sector.to_le_bytes());
        b[4..8].copy_from_slice(&s.bytes.to_le_bytes());
        write_at(&self.file, &b, PREAMBLE + i as u64 * 8)
    }

    pub fn contains(&self, i: usize) -> bool {
        self.slots[i].bytes != 0
    }

    /// Whether a record is there without its mark.
    pub fn unmarked(&self, i: usize) -> bool {
        self.contains(i) && self.slots[i].bytes & MARK == 0
    }

    /// Reads a record. Corrupt records return `InvalidData`.
    pub fn read(&self, i: usize) -> io::Result<Option<Record>> {
        let s = self.slots[i];
        let mark = s.bytes & MARK != 0;
        if s.bytes == 0 {
            return Ok(None);
        }
        if s.bytes & TINY != 0 {
            return Ok(Some(Record { data: Data::Tiny(s.bytes as u16), mark }));
        }
        let mut buf = vec![0u8; s.len() as usize];
        read_at(&self.file, &mut buf, s.sector as u64 * SECTOR)?;
        let len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as u64;
        let crc = u32::from_le_bytes(buf[4..8].try_into().unwrap());
        if len + RECORD_HEADER != s.len() || len > MAX_RECORD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "record length mismatch"));
        }
        let payload = buf.split_off(RECORD_HEADER as usize);
        if crc32fast::hash(&payload) != crc {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "record checksum mismatch"));
        }
        Ok(Some(Record { data: Data::Bytes(payload), mark }))
    }

    fn allocate(&mut self, n: usize) -> usize {
        let mut run = 0;
        for i in self.header_sectors as usize..self.used.len() {
            if self.used[i] {
                run = 0;
            } else {
                run += 1;
                if run == n {
                    return i + 1 - n;
                }
            }
        }
        // Extend the file, reusing a trailing free run if there is one.
        let start = self.used.len() - run;
        self.used.resize(start + n, false);
        start
    }

    pub fn write(&mut self, i: usize, payload: &[u8], mark: bool) -> io::Result<()> {
        let bytes = RECORD_HEADER + payload.len() as u64;
        if bytes > MAX_RECORD {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "record too large"));
        }
        let n = bytes.div_ceil(SECTOR) as usize;
        let start = self.allocate(n);
        let mut buf = Vec::with_capacity(n * SECTOR as usize);
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(&crc32fast::hash(payload).to_le_bytes());
        buf.extend_from_slice(payload);
        buf.resize(n * SECTOR as usize, 0);
        write_at(&self.file, &buf, start as u64 * SECTOR)?;
        self.used[start..start + n].fill(true);

        self.replace(i, Slot { sector: start as u32, bytes: bytes as u32 | if mark { MARK } else { 0 } })
    }

    /// Writes a record that takes up no more than its slot.
    pub fn write_tiny(&mut self, i: usize, value: u16, mark: bool) -> io::Result<()> {
        self.replace(i, Slot { sector: 0, bytes: TINY | if mark { MARK } else { 0 } | value as u32 })
    }

    pub fn remove(&mut self, i: usize) -> io::Result<()> {
        self.replace(i, Slot::default())
    }

    /// Points a slot elsewhere, and frees what it had.
    fn replace(&mut self, i: usize, new: Slot) -> io::Result<()> {
        let old = self.slots[i];
        if old == new {
            return Ok(());
        }
        self.slots[i] = new;
        self.write_slot(i)?;
        let s = old.sector as usize;
        self.used[s..s + old.sectors() as usize].fill(false);
        Ok(())
    }

    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_read_reopen_and_reuse_space() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.bin");
        let big = vec![7u8; 5000];
        {
            let mut r = RegionFile::open(&path, 64).unwrap();
            r.write(0, b"hello", false).unwrap();
            r.write(5, &big, false).unwrap();
            r.write(0, b"hello again, longer this time", false).unwrap();
            assert_eq!(r.read(0).unwrap().unwrap().data, Data::Bytes(b"hello again, longer this time".to_vec()));
            r.remove(5).unwrap();
            r.write(6, &big, false).unwrap(); // should reuse the freed sectors
            r.sync().unwrap();
        }
        let len_before = std::fs::metadata(&path).unwrap().len();
        let r = RegionFile::open(&path, 64).unwrap();
        assert_eq!(r.read(0).unwrap().unwrap().data, Data::Bytes(b"hello again, longer this time".to_vec()));
        assert!(r.read(5).unwrap().is_none());
        assert_eq!(r.read(6).unwrap().unwrap().data, Data::Bytes(big));
        assert!(len_before <= SECTOR * 16);
    }

    #[test]
    fn tiny_and_marked_records_are_kept_apart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.bin");
        let tiny = |v, mark| Record { data: Data::Tiny(v), mark };
        {
            let mut r = RegionFile::open(&path, 512).unwrap();
            let empty = r.used.len();
            for i in 0..500 {
                r.write_tiny(i, i as u16, i % 2 == 0).unwrap();
            }
            assert_eq!(r.used.len(), empty, "they take no room");
            // One grows into a real record, and one shrinks out of it.
            r.write(3, b"more", true).unwrap();
            r.write(4, b"more", false).unwrap();
            r.write_tiny(4, u16::MAX, true).unwrap();
        }
        let mut r = RegionFile::open(&path, 512).unwrap();
        assert_eq!(r.read(3).unwrap().unwrap(), Record { data: Data::Bytes(b"more".to_vec()), mark: true });
        assert_eq!((r.read(4).unwrap().unwrap(), r.read(0).unwrap().unwrap()), (tiny(u16::MAX, true), tiny(0, true)));
        assert_eq!(r.read(499).unwrap().unwrap(), tiny(499, false));
        assert!(r.contains(0) && !r.contains(500));
        r.remove(3).unwrap();
        assert_eq!(r.used.iter().filter(|u| **u).count(), r.header_sectors as usize);
    }

    #[test]
    fn detects_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.bin");
        {
            let mut r = RegionFile::open(&path, 8).unwrap();
            r.write(1, &[1, 2, 3, 4, 5, 6, 7, 8], false).unwrap();
        }
        // Flip a payload byte.
        let mut data = std::fs::read(&path).unwrap();
        let header_sectors = (PREAMBLE + 8 * 8).div_ceil(SECTOR) as usize;
        data[header_sectors * SECTOR as usize + 10] ^= 0xFF;
        std::fs::write(&path, data).unwrap();
        let r = RegionFile::open(&path, 8).unwrap();
        assert!(r.read(1).is_err());
    }
}
