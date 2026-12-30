//! What a release says about itself: `latest.json`, and the signature over it.

use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The key releases are signed with, once there is one. A game built with it
/// takes nothing that isn't signed.
const PUBLIC_KEY: &str = include_str!("../update-key.pub");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    /// What changed, a line each.
    pub notes: Vec<String>,
    /// The oldest format of worlds it still opens. (Version 0.1.2 and before
    /// say worlds will be lost if this isn't the format they use, 3.)
    pub world_format: u32,
    /// The zipped app, or the program on Windows, beside this file in the release.
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

/// `1.2.3` as numbers that compare.
pub fn parse_version(v: &str) -> Option<[u32; 3]> {
    let mut parts = v.trim().split('.').map(|p| p.parse::<u32>().ok());
    let out = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(out)
}

pub fn is_newer(new: &str, than: &str) -> bool {
    matches!((parse_version(new), parse_version(than)), (Some(a), Some(b)) if a > b)
}

impl Manifest {
    /// Reads a manifest, once its signature is known to be good.
    pub fn open(json: &[u8], signature: Option<&str>) -> Result<Self> {
        Self::open_with(json, signature, PUBLIC_KEY)
    }

    fn open_with(json: &[u8], signature: Option<&str>, key: &str) -> Result<Self> {
        if !key.trim().is_empty() {
            let key = VerifyingKey::from_bytes(&unhex(key)?).context("the update key")?;
            let signature = Signature::from_bytes(&unhex(signature.context("the update isn't signed")?)?);
            key.verify(json, &signature).ok().context("the update's signature is wrong")?;
        }
        let m: Self = serde_json::from_slice(json).context("reading what the update is")?;
        ensure!(parse_version(&m.version).is_some(), "strange version {:?}", m.version);
        // It becomes part of a path and of an address.
        let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        ensure!(!m.file.is_empty() && !m.file.starts_with('.') && m.file.chars().all(plain), "strange file name {:?}", m.file);
        Ok(m)
    }
}

/// Whether releases must be signed.
pub fn signed_only() -> bool {
    !PUBLIC_KEY.trim().is_empty()
}

pub fn sha256(file: &Path) -> Result<String> {
    let mut f = std::fs::File::open(file).with_context(|| format!("opening {}", file.display()))?;
    let mut hash = Sha256::new();
    std::io::copy(&mut f, &mut hash)?;
    Ok(hex(&hash.finalize()))
}

/// A new pair of keys: secret, public.
pub fn new_key() -> Result<(String, String)> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    let key = SigningKey::from_bytes(&seed);
    Ok((hex(&seed), hex(key.verifying_key().as_bytes())))
}

/// The public key that goes with a secret one.
pub fn public_key(secret: &str) -> Result<String> {
    Ok(hex(SigningKey::from_bytes(&unhex(secret)?).verifying_key().as_bytes()))
}

/// Signs a manifest. The secret must go with the key in the game.
pub fn sign(json: &[u8], secret: &str) -> Result<String> {
    if public_key(secret)? != PUBLIC_KEY.trim() {
        bail!("UPDATE_KEY doesn't go with crates/oc-update/update-key.pub: no game would take this update");
    }
    sign_with(json, secret)
}

fn sign_with(json: &[u8], secret: &str) -> Result<String> {
    Ok(hex(&SigningKey::from_bytes(&unhex(secret)?).sign(json).to_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(text: &str) -> Result<[u8; N]> {
    let t = text.trim().as_bytes();
    ensure!(t.len() == N * 2 && t.iter().all(u8::is_ascii_hexdigit), "expected {} hex digits", N * 2);
    let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
    Ok(std::array::from_fn(|i| digit(t[i * 2]) << 4 | digit(t[i * 2 + 1])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Manifest {
        Manifest { version: "0.1.9".into(), notes: vec!["Things".into()], world_format: 2, file: "OpenCraft-0.1.9.zip".into(), size: 3, sha256: "00".into() }
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_newer("0.1.10", "0.1.9") && is_newer("0.2.0", "0.1.99"));
        assert!(!is_newer("0.1.9", "0.1.9") && !is_newer("0.1.8", "0.1.9"));
        assert!(!is_newer("0.1", "0.0.1") && !is_newer("0.1.2.3", "0.0.1") && !is_newer("x", "0.0.1"));
    }

    #[test]
    fn only_what_was_signed_with_the_right_key_is_taken() {
        let json = serde_json::to_vec(&some()).unwrap();
        let (secret, public) = new_key().unwrap();
        let sig = sign_with(&json, &secret).unwrap();
        assert_eq!(Manifest::open_with(&json, Some(&sig), &public).unwrap(), some());
        let mut other = json.clone();
        *other.iter_mut().find(|b| **b == b'9').unwrap() = b'8';
        assert!(Manifest::open_with(&other, Some(&sig), &public).is_err());
        assert!(Manifest::open_with(&json, None, &public).is_err());
        assert!(Manifest::open_with(&json, Some("zz"), &public).is_err());
        assert!(Manifest::open_with(&json, Some(&sig), &new_key().unwrap().1).is_err());
        // Before there is a key, anything goes.
        assert!(Manifest::open_with(&json, None, "\n").is_ok());
    }

    #[test]
    fn file_names_cannot_lead_elsewhere() {
        for file in ["../x.zip", "/etc/x", "a b", "", ".x", "a?b"] {
            let json = serde_json::to_vec(&Manifest { file: file.into(), ..some() }).unwrap();
            assert!(Manifest::open_with(&json, None, "").is_err(), "{file}");
        }
    }
}
