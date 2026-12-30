//! Running a server: a world that others may join over the network, whether
//! it has a window or not.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use oc_net::{Host, Invite, KeyPair};
use oc_protocol::ClientEndpoint;
use oc_server::storage::backups;
use oc_server::{Door, Order, ServerHandle};
use oc_update::{Status, Updater, VERSION};
use serde::{Deserialize, Serialize};

use crate::menu::PlayRequest;
use crate::platform::Awake;

/// How often to look for a new version.
const LOOK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// How long nobody may have been on before the server updates itself.
const QUIET: Duration = Duration::from_secs(2 * 60);

pub struct Hosting {
    pub name: String,
    pub dir: PathBuf,
    /// `None` only while it stops.
    server: Option<ServerHandle>,
    host: Option<Host>,
    key: KeyPair,
    pub door: Door,
    /// Why nobody else can join, if nobody can.
    pub shut: Option<String>,
    pub opened: Instant,
    /// Nobody has been on since.
    quiet_since: Instant,
    tended: Instant,
    looked: Instant,
    told_of: Option<String>,
    threads: usize,
    _awake: Awake,
}

/// Left in the world's `server` folder while a new version takes over.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Updating {
    from: String,
    to: String,
    /// The world just before.
    backup: String,
}

fn note(world: &Path) -> PathBuf {
    oc_server::access::folder(world).join("updating.json")
}

fn updating(world: &Path) -> Option<Updating> {
    serde_json::from_slice(&std::fs::read(note(world)).ok()?).ok()
}

/// Whether this version is only just taking over a world's server. If it
/// can't open the world it has to quit, for the old one to come back.
pub fn on_trial(world: &Path) -> bool {
    updating(world).is_some_and(|u| u.to == VERSION)
}

/// If the new version came to nothing, this one is back: with the world as it
/// left it. Returns the version that didn't work.
fn come_back(world: &Path) -> Result<Option<String>> {
    let Some(u) = updating(world).filter(|u| u.from == VERSION && u.to != VERSION) else { return Ok(None) };
    backups::restore(world, &u.backup).context("putting the world back to how it was before the update")?;
    std::fs::remove_file(note(world))?;
    Ok(Some(u.to))
}

impl Hosting {
    pub fn open(req: &PlayRequest, threads: usize) -> Result<Self> {
        let undone = come_back(&req.dir)?;
        let server = oc_server::start_shared(oc_server::ServerConfig {
            world_dir: req.dir.clone(),
            seed: req.seed,
            worker_threads: threads,
            autosave_interval: Duration::from_secs(30),
            game_mode: req.mode,
        })?;
        let door = server.door().context("the world isn't shared")?.clone();
        let key = oc_net::server_key(&req.dir)?;
        let now = Instant::now();
        let mut me = Self {
            name: req.name.clone(),
            dir: req.dir.clone(),
            server: Some(server),
            host: None,
            key,
            door,
            shut: None,
            opened: now,
            quiet_since: now,
            tended: now,
            looked: now,
            told_of: None,
            threads,
            _awake: Awake::stay(),
        };
        me.open_door();
        // The world opens in this version: there's no going back now.
        let _ = std::fs::remove_file(note(&req.dir));
        if let Some(v) = undone {
            me.tell(&format!("Version {v} didn't work here, so this is {VERSION} again, with the world as it was before"));
        }
        Ok(me)
    }

    /// Starts listening, or again after the port has changed.
    pub fn open_door(&mut self) {
        // The old one has to be closed first.
        self.host = None;
        let port = self.door.access.rules().port;
        match Host::open(self.door.clone(), self.key.clone(), port, VERSION) {
            Ok(h) => (self.host, self.shut) = (Some(h), None),
            Err(e) => {
                tracing::error!("opening to players: {e:#}");
                self.shut = Some(format!("Nobody can join: {}", e.root_cause()));
                if e.to_string().contains("port") {
                    self.shut = Some(format!("Nobody can join: port {port} is taken. Is another server running? If not, choose another port."));
                }
            }
        }
    }

    /// Shown and written down as news of the server.
    pub fn tell(&self, text: &str) {
        self.door.board.tell(oc_protocol::ChatKind::Info, text);
    }

    pub fn command(&self, line: impl Into<String>) {
        self.door.order(Order::Command(line.into()));
    }

    /// What to send to friends, and whether it works outside this network.
    pub fn invite(&self) -> (Invite, bool) {
        let rules = self.door.access.rules();
        let everywhere = !rules.address.is_empty();
        let host = if everywhere { rules.address } else { oc_net::local_address().unwrap_or_else(|| "127.0.0.1".into()) };
        (Invite { host, port: self.host.as_ref().map_or(rules.port, |h| h.port), key: self.key.public }, everywhere)
    }

    /// Joins as the owner, without leaving the computer.
    pub fn play(&self) -> Option<ClientEndpoint> {
        self.server.as_ref().map(|s| s.connect())
    }

    /// Called often. True once the server should make way for a new version,
    /// which is ready and waiting.
    pub fn tend(&mut self, updater: &Updater) -> bool {
        let now = Instant::now();
        if !self.door.board.here().is_empty() {
            self.quiet_since = now;
        }
        if now - self.tended < Duration::from_secs(1) {
            return false;
        }
        self.tended = now;
        if now - self.looked > LOOK_EVERY {
            self.looked = now;
            updater.check();
        }
        let Some(news) = updater.news() else { return false };
        let by_itself = self.door.access.rules().update_when_empty && updater.stuck().is_none();
        if self.told_of.as_ref() != Some(&news.version) {
            let what = if by_itself { "The server will change to it once nobody is on" } else { "Update whenever it suits you" };
            self.tell(&format!("OpenCraft {} is out. {what}.", news.version));
            self.told_of = Some(news.version);
        }
        match updater.status() {
            Status::Available if by_itself => updater.download(),
            Status::Ready => return by_itself && now - self.quiet_since > QUIET,
            _ => {}
        }
        false
    }

    /// Stops the server, with the world set aside, for a new version to start
    /// it again.
    pub fn make_way(mut self, to: &str) -> Result<()> {
        self.stop("The server is being updated. Try again in a minute.");
        let backup = backups::back_up(&self.dir).context("backing the world up")?;
        let note_text = serde_json::to_vec_pretty(&Updating { from: VERSION.into(), to: to.into(), backup })?;
        std::fs::write(note(&self.dir), note_text).context("noting down the update")
    }

    /// Puts the world back to a backup and opens it again.
    pub fn go_back(mut self, backup: &str) -> Result<Self> {
        self.stop("The server is going back to a backup. Try again in a minute.");
        let done = backups::restore(&self.dir, backup);
        let me = Self::open(&self.again(), self.threads)?;
        match done {
            Ok(()) => me.tell(&format!("The world is as it was in the backup {backup}. How it was until now is kept beside the backups.")),
            Err(e) => me.tell(&format!("Couldn't go back to the backup: {e:#}")),
        }
        Ok(me)
    }

    /// What to put after `--serve` to start it again.
    pub fn argument(&self, worlds: &Path) -> String {
        if worlds.join(&self.name) == self.dir { self.name.clone() } else { self.dir.display().to_string() }
    }

    /// For opening it again.
    pub fn again(&self) -> PlayRequest {
        PlayRequest { name: self.name.clone(), dir: self.dir.clone(), seed: None, mode: oc_core::GameMode::Survival, serve: true }
    }

    pub fn stop(&mut self, why: &str) {
        let Some(server) = self.server.take() else { return };
        let playing = self.door.board.here().iter().any(|p| p.delay.is_some());
        self.door.say_when_stopping(why);
        server.shutdown();
        if playing {
            // For that to reach them.
            std::thread::sleep(Duration::from_millis(300));
        }
        self.host = None;
    }
}

impl Drop for Hosting {
    fn drop(&mut self) {
        self.stop("The server was stopped.");
    }
}

/// An update that isn't going to happen after all.
pub fn stay(world: &Path) {
    let _ = std::fs::remove_file(note(world));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(dir: &Path) -> PlayRequest {
        PlayRequest { name: "Home".into(), dir: dir.join("Home"), seed: Some(7), mode: oc_core::GameMode::Survival, serve: true }
    }

    fn open(req: &PlayRequest) -> Hosting {
        // Port 0: any that's free, for tests to run side by side.
        let access = oc_server::access::Access::open(&req.dir).unwrap();
        access.change(|r| r.port = 0);
        Hosting::open(req, 1).unwrap()
    }

    fn said(h: &Hosting) -> String {
        h.door.board.news(0).1.into_iter().map(|n| n.1 + "\n").collect()
    }

    #[test]
    fn a_new_version_that_doesnt_work_leaves_the_world_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let req = request(dir.path());
        let h = open(&req);
        assert_eq!(h.shut, None);
        h.make_way("99.0.0").unwrap();
        assert!(!on_trial(&req.dir), "it's the other one's turn");
        // It gets some way into changing the world, and fails.
        let level = req.dir.join("level.json");
        let before = std::fs::read(&level).unwrap();
        std::fs::write(&level, "{ \"format\": 1000 }").unwrap();
        let h = open(&req);
        assert!(said(&h).contains("99.0.0 didn't work"), "{}", said(&h));
        drop(h);
        assert_eq!(oc_server::storage::read_level_meta(&req.dir).unwrap().seed, 7);
        assert!(!before.is_empty() && !note(&req.dir).exists());
        // And that's told only once.
        assert_eq!(said(&open(&req)), "");
    }

    #[test]
    fn a_new_version_that_works_keeps_its_changes() {
        let dir = tempfile::tempdir().unwrap();
        let req = request(dir.path());
        drop(open(&req));
        let u = Updating { from: "0.0.1".into(), to: VERSION.into(), backup: "2020-01-01 00-00 UTC".into() };
        std::fs::write(note(&req.dir), serde_json::to_vec(&u).unwrap()).unwrap();
        assert!(on_trial(&req.dir));
        drop(open(&req));
        assert!(!on_trial(&req.dir) && !note(&req.dir).exists());
    }

    #[test]
    fn the_owner_can_go_back_to_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let req = request(dir.path());
        drop(open(&req));
        let name = backups::back_up(&req.dir).unwrap();
        let h = open(&req).go_back(&name).unwrap();
        assert!(said(&h).contains("as it was"), "{}", said(&h));
        let h = h.go_back("no such thing").unwrap();
        assert!(said(&h).contains("Couldn't"), "{}", said(&h));
    }
}
