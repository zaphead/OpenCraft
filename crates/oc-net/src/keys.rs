//! The keys that say who's who. Each is a small file that never leaves the
//! computer it was made on.

use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use oc_server::access::{self, Key};

/// A secret key, and the public one that goes with it.
#[derive(Clone)]
pub struct KeyPair {
    pub(crate) secret: Key,
    pub public: Key,
}

impl KeyPair {
    pub fn new() -> Result<Self> {
        let pair = snow::Builder::new(crate::NOISE.parse()?).generate_keypair()?;
        Ok(Self { secret: pair.private.as_slice().try_into()?, public: pair.public.as_slice().try_into()? })
    }

    /// Reads one from a file, or makes one and writes it there.
    pub fn at(file: &Path) -> Result<Self> {
        let known = match std::fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let new = Self::new()?;
                write_private(file, format!("{}\n{}\n", access::to_hex(&new.secret), access::to_hex(&new.public)).as_bytes())
                    .with_context(|| format!("writing {}", file.display()))?;
                return Ok(new);
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        let mut lines = known.lines().filter_map(access::from_hex);
        let (Some(secret), Some(public)) = (lines.next(), lines.next()) else { anyhow::bail!("{} is damaged", file.display()) };
        Ok(Self { secret, public })
    }
}

/// The key of a shared world.
pub fn server_key(world: &Path) -> Result<KeyPair> {
    KeyPair::at(&access::folder(world).join("key"))
}

/// Writes a file that only this user may read, all of it or nothing.
pub fn write_private(file: &Path, text: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))?;
    let part = file.with_extension("part");
    let _ = std::fs::remove_file(&part);
    let mut how = std::fs::OpenOptions::new();
    how.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    let mut f = how.open(&part)?;
    f.write_all(text)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(part, file)
}
