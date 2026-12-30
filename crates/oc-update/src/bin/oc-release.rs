//! Makes the files that announce a release. Used by `scripts/`.
//!
//!     oc-release manifest <version> <world format> <zip> < notes > latest.json
//!     oc-release sign <latest.json>       with the secret in $UPDATE_KEY
//!     oc-release new-key <secret file> <public file>

use std::io::{Read, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use oc_update::manifest::{self, Manifest};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["manifest", version, world_format, zip] => {
            let zip = Path::new(zip);
            let mut notes = String::new();
            std::io::stdin().read_to_string(&mut notes)?;
            let m = Manifest {
                version: version.into(),
                // The game's font has these letters and no others.
                notes: notes.lines().map(|l| l.chars().filter(|c| (' '..='~').contains(c)).collect::<String>().trim().to_string()).filter(|l| !l.is_empty()).collect(),
                world_format: world_format.parse().context("world format")?,
                file: zip.file_name().and_then(|n| n.to_str()).context("zip name")?.into(),
                size: std::fs::metadata(zip)?.len(),
                sha256: manifest::sha256(zip)?,
            };
            println!("{}", serde_json::to_string_pretty(&m)?);
        }
        ["sign", json] => {
            let secret = std::env::var("UPDATE_KEY").context("UPDATE_KEY isn't set")?;
            std::fs::write(format!("{json}.sig"), manifest::sign(&std::fs::read(json)?, &secret)?)?;
        }
        ["new-key", secret, public] => {
            // One that exists is kept: games out there only know that one.
            let key = if Path::new(secret).exists() {
                manifest::public_key(&std::fs::read_to_string(secret)?)?
            } else {
                let (s, p) = manifest::new_key()?;
                let mut file = std::fs::OpenOptions::new();
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
                file.write(true).create_new(true).open(secret)?.write_all(s.as_bytes())?;
                p
            };
            std::fs::write(public, key + "\n")?;
        }
        _ => bail!("see the top of oc-release.rs"),
    }
    Ok(())
}
