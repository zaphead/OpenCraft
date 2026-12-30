//! Who may join a shared world, and what they may do there.
//!
//! It's kept in the world's `server` folder, away from the world itself:
//! going back to an older copy of the world doesn't let anyone back in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use oc_core::{GameMode, ViewDistance};
use oc_protocol::Role;
use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use serde::{Deserialize, Serialize};

/// A player's public key. It says who they are, whatever they call themselves.
pub type Key = [u8; 32];

pub const DEFAULT_PORT: u16 = 4747;
/// The longest a player's name can be.
pub const MAX_NAME: usize = 16;
/// How many can be waiting for an answer at once.
const MAX_ASKING: usize = 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub port: u16,
    /// What the server is called from the internet; blank until it's known.
    pub address: String,
    /// Scrambled; blank for none.
    password: String,
    /// Only people on the list may join. Others ask, and wait for an answer.
    pub invited_only: bool,
    /// What people play as when they first join.
    pub new_mode: GameMode,
    pub most_players: usize,
    /// The furthest anyone is shown.
    pub most_view: ViewDistance,
    pub update_when_empty: bool,
    pub people: BTreeMap<String, Person>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            address: String::new(),
            password: String::new(),
            invited_only: false,
            new_mode: GameMode::Survival,
            most_players: 8,
            most_view: ViewDistance { horizontal: 12, vertical: 6 },
            update_when_empty: true,
            people: BTreeMap::new(),
        }
    }
}

impl Rules {
    pub fn wants_password(&self) -> bool {
        !self.password.is_empty()
    }

    fn find(&self, name: &str) -> Option<String> {
        self.people.keys().find(|n| n.eq_ignore_ascii_case(name)).cloned()
    }
}

/// Somebody who has been here, or was let in ahead of time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    /// `None` until they first join.
    #[serde(with = "hex_key", skip_serializing_if = "Option::is_none")]
    pub key: Option<Key>,
    pub role: Role,
    pub banned: bool,
    /// When they last joined, in seconds since 1970.
    pub last_on: u64,
}

/// Why somebody can't come in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// There's a password, and it wasn't given or wasn't right.
    Password { wrong: bool },
    /// Too many wrong passwords from there.
    Wait { minutes: u32 },
    Banned,
    NameTaken,
    BadName,
    /// The owner has to say yes first.
    Asked,
    Full,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Password { wrong: false } => write!(f, "This server needs a password."),
            Refusal::Password { wrong: true } => write!(f, "Wrong password."),
            Refusal::Wait { minutes } => write!(f, "Too many wrong passwords. Try again in {minutes} minutes."),
            Refusal::Banned => write!(f, "You're banned from this server."),
            Refusal::NameTaken => write!(f, "Someone on this server already has your name. Change yours in Settings and try again."),
            Refusal::BadName => write!(f, "Names can have up to 16 letters, numbers, dashes and underscores. Change yours in Settings."),
            Refusal::Asked => write!(f, "The owner needs to approve you first. We've let them know, so try again in a bit."),
            Refusal::Full => write!(f, "The server is full."),
        }
    }
}

/// Somebody waiting to be let in.
#[derive(Clone, Debug, PartialEq)]
pub struct Asking {
    pub name: String,
    pub key: Key,
    /// There's a player of that name in the world, from before it was shared.
    pub has_things: bool,
}

pub struct Access {
    /// The world's name.
    pub world: String,
    file: PathBuf,
    inner: Mutex<Inner>,
}

struct Inner {
    rules: Rules,
    asking: Vec<Asking>,
    /// Everyone with things in the world, in small letters.
    in_world: FxHashSet<String>,
}

/// The part of a world's folder that has to do with sharing it.
pub fn folder(world: &Path) -> PathBuf {
    world.join("server")
}

impl Access {
    pub fn open(world: &Path) -> Result<Self> {
        let file = folder(world).join("server.json");
        let rules = match std::fs::read(&file) {
            // Better not to start at all than to start with nobody banned.
            Ok(b) => serde_json::from_slice(&b).with_context(|| format!("reading {}", file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Rules::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        let name = world.file_name().and_then(|n| n.to_str()).unwrap_or("world").to_string();
        Ok(Self { world: name, file, inner: Mutex::new(Inner { rules, asking: Vec::new(), in_world: Default::default() }) })
    }

    pub fn rules(&self) -> Rules {
        self.inner.lock().rules.clone()
    }

    /// Changes the rules and writes them down.
    pub fn change<T>(&self, f: impl FnOnce(&mut Rules) -> T) -> T {
        let mut inner = self.inner.lock();
        let before = inner.rules.clone();
        let out = f(&mut inner.rules);
        if inner.rules != before {
            self.save(&inner.rules);
        }
        out
    }

    fn save(&self, rules: &Rules) {
        let write = || -> Result<()> {
            std::fs::create_dir_all(self.file.parent().unwrap())?;
            crate::storage::write_atomic(&self.file, &serde_json::to_vec_pretty(rules)?)?;
            Ok(())
        };
        if let Err(e) = write() {
            tracing::error!("writing {}: {e:#}", self.file.display());
        }
    }

    pub fn asking(&self) -> Vec<Asking> {
        self.inner.lock().asking.clone()
    }

    pub(crate) fn has_things(&self, name: &str) {
        self.inner.lock().in_world.insert(name.to_ascii_lowercase());
    }

    /// `None` or a blank one takes the password away.
    pub fn set_password(&self, password: Option<&str>) -> Result<()> {
        use argon2::password_hash::PasswordHasher;
        let hash = match password.filter(|p| !p.is_empty()) {
            Some(p) => argon2::Argon2::default().hash_password(p.as_bytes()).map_err(|e| anyhow!("scrambling the password: {e}"))?.to_string(),
            None => String::new(),
        };
        self.change(|r| r.password = hash);
        Ok(())
    }

    /// Takes a moment, on purpose.
    pub fn password_fits(&self, given: &str) -> bool {
        use argon2::password_hash::{PasswordVerifier, phc::PasswordHash};
        let hash = self.inner.lock().rules.password.clone();
        hash.is_empty() || PasswordHash::new(&hash).is_ok_and(|h| argon2::Argon2::default().verify_password(given.as_bytes(), &h).is_ok())
    }

    /// Lets somebody in, or says why not. Returns the name they go by here:
    /// whoever has been here before keeps the one they had.
    pub fn admit(&self, name: &str, key: &Key) -> Result<(String, Role), Refusal> {
        if !fits(name) {
            return Err(Refusal::BadName);
        }
        let mut inner = self.inner.lock();
        let Inner { rules, asking, in_world } = &mut *inner;
        let theirs = rules.people.iter().find(|(_, p)| p.key.as_ref() == Some(key)).map(|(n, _)| n.clone());
        let name = match theirs.or_else(|| rules.find(name)) {
            Some(n) => n,
            None => {
                let has_things = in_world.contains(&name.to_ascii_lowercase());
                if rules.invited_only || has_things {
                    if !asking.iter().any(|a| a.key == *key) {
                        if asking.len() >= MAX_ASKING {
                            asking.remove(0);
                        }
                        asking.push(Asking { name: name.to_string(), key: *key, has_things });
                    }
                    return Err(Refusal::Asked);
                }
                name.to_string()
            }
        };
        let p = rules.people.entry(name.clone()).or_default();
        if p.banned {
            return Err(Refusal::Banned);
        }
        if p.key.is_some_and(|k| k != *key) {
            return Err(Refusal::NameTaken);
        }
        p.key = Some(*key);
        p.last_on = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let role = p.role;
        self.save(&inner.rules);
        Ok((name, role))
    }

    /// Lets in somebody who is asking, or whoever first comes by that name.
    pub fn allow(&self, name: &str) -> Result<String, String> {
        if !fits(name) {
            return Err(format!("'{name}' isn't a valid player name"));
        }
        let mut inner = self.inner.lock();
        let asked = inner.asking.iter().position(|a| a.name.eq_ignore_ascii_case(name)).map(|i| inner.asking.remove(i));
        if inner.rules.find(name).is_some() {
            return Err(format!("{name} is already allowed"));
        }
        let name = asked.as_ref().map_or(name, |a| &a.name).to_string();
        inner.rules.people.insert(name.clone(), Person { key: asked.map(|a| a.key), ..Default::default() });
        self.save(&inner.rules);
        Ok(name)
    }

    /// Stops asking about somebody. They may ask again.
    pub fn turn_down(&self, name: &str) {
        self.inner.lock().asking.retain(|a| a.name != name);
    }

    pub fn set_role(&self, name: &str, role: Role) -> Result<String, String> {
        self.edit(name, |p| p.role = role)
    }

    pub fn set_banned(&self, name: &str, banned: bool) -> Result<String, String> {
        self.edit(name, |p| p.banned = banned)
    }

    /// Lets the name go, for somebody who comes back with another key (a new
    /// computer, say). They have to be let in again.
    pub fn forget(&self, name: &str) -> Result<String, String> {
        let known = self.change(|r| r.find(name).inspect(|n| {
            r.people.remove(n);
        }));
        known.inspect(|n| self.has_things(n)).ok_or_else(|| format!("no player named {name} has been here"))
    }

    fn edit(&self, name: &str, f: impl FnOnce(&mut Person)) -> Result<String, String> {
        self.change(|r| {
            let name = r.find(name).ok_or_else(|| format!("no player named {name} has been here"))?;
            f(r.people.get_mut(&name).unwrap());
            Ok(name)
        })
    }
}

fn fits(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn to_hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(s: &str) -> Option<Key> {
    let s = s.trim().as_bytes();
    let digit = |b: u8| (b as char).to_digit(16);
    let mut out = Key::default();
    if s.len() != 64 {
        return None;
    }
    for (o, p) in out.iter_mut().zip(s.chunks(2)) {
        *o = (digit(p[0])? << 4 | digit(p[1])?) as u8;
    }
    Some(out)
}

mod hex_key {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(k: &Option<super::Key>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&k.map(|k| super::to_hex(&k)).unwrap_or_default())
    }

    pub fn deserialize<'d, D: Deserializer<'d>>(d: D) -> Result<Option<super::Key>, D::Error> {
        let s = String::deserialize(d)?;
        super::from_hex(&s).map(Some).ok_or_else(|| D::Error::custom("not a key"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANN: Key = [1; 32];
    const BOB: Key = [2; 32];

    #[test]
    fn a_name_belongs_to_whoever_first_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let a = Access::open(dir.path()).unwrap();
        assert_eq!(a.admit("Ann", &ANN), Ok(("Ann".into(), Role::Player)));
        assert_eq!(a.admit("ann", &BOB), Err(Refusal::NameTaken));
        assert_eq!(a.admit("Anna", &ANN), Ok(("Ann".into(), Role::Player)), "she keeps her things");
        for bad in ["", "two words", "seventeen-letters", "né"] {
            assert_eq!(a.admit(bad, &BOB), Err(Refusal::BadName));
        }
        a.set_role("ANN", Role::Owner).unwrap();
        // All of it is still so after a restart.
        let a = Access::open(dir.path()).unwrap();
        assert_eq!(a.admit("Ann", &ANN), Ok(("Ann".into(), Role::Owner)));
        assert_eq!(a.admit("Ann", &BOB), Err(Refusal::NameTaken));
    }

    #[test]
    fn a_ban_holds_whatever_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let a = Access::open(dir.path()).unwrap();
        a.admit("Bob", &BOB).unwrap();
        a.set_banned("bob", true).unwrap();
        let a = Access::open(dir.path()).unwrap();
        assert_eq!(a.admit("Bob", &BOB), Err(Refusal::Banned));
        assert_eq!(a.admit("Robert", &BOB), Err(Refusal::Banned));
        a.set_banned("Bob", false).unwrap();
        assert!(a.admit("Bob", &BOB).is_ok());
        assert!(a.set_banned("Nobody", true).is_err());
    }

    #[test]
    fn strangers_wait_for_an_answer_when_only_the_invited_may_join() {
        let dir = tempfile::tempdir().unwrap();
        let a = Access::open(dir.path()).unwrap();
        a.change(|r| r.invited_only = true);
        assert_eq!(a.admit("Ann", &ANN), Err(Refusal::Asked));
        assert_eq!(a.admit("Ann", &ANN), Err(Refusal::Asked));
        assert_eq!(a.asking().len(), 1);
        // Someone else asking by her name doesn't get in on her yes.
        a.allow("Ann").unwrap();
        assert_eq!(a.admit("Ann", &BOB), Err(Refusal::NameTaken));
        assert!(a.admit("Ann", &ANN).is_ok() && a.asking().is_empty());
    }

    #[test]
    fn nobody_walks_off_with_the_things_of_someone_from_before() {
        let dir = tempfile::tempdir().unwrap();
        let a = Access::open(dir.path()).unwrap();
        a.has_things("Spencer");
        assert_eq!(a.admit("spencer", &BOB), Err(Refusal::Asked));
        assert!(a.asking()[0].has_things);
        a.turn_down("spencer");
        assert_eq!(a.admit("Spencer", &ANN), Err(Refusal::Asked));
        a.allow("Spencer").unwrap();
        assert!(a.admit("Spencer", &ANN).is_ok());
        // A new computer: let go of the name, then let them in again.
        a.forget("Spencer").unwrap();
        assert_eq!(a.admit("Spencer", &BOB), Err(Refusal::Asked));
    }

    #[test]
    fn the_password_is_kept_scrambled() {
        let dir = tempfile::tempdir().unwrap();
        let a = Access::open(dir.path()).unwrap();
        assert!(!a.rules().wants_password() && a.password_fits("anything"));
        a.set_password(Some("open sesame")).unwrap();
        let text = std::fs::read_to_string(folder(dir.path()).join("server.json")).unwrap();
        assert!(!text.contains("sesame") && text.contains("$argon2id$"));
        let a = Access::open(dir.path()).unwrap();
        assert!(a.rules().wants_password() && a.password_fits("open sesame"));
        assert!(!a.password_fits("open  sesame") && !a.password_fits(""));
        a.set_password(None).unwrap();
        assert!(!a.rules().wants_password());
    }

    #[test]
    fn rules_that_cant_be_read_stop_the_server() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder(dir.path())).unwrap();
        std::fs::write(folder(dir.path()).join("server.json"), "{ \"port\": ").unwrap();
        assert!(Access::open(dir.path()).is_err());
    }
}
