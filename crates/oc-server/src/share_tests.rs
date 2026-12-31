//! A world with several people in it, ticked by hand.

use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::DVec3;
use oc_core::physics::{InputCmd, PlayerState};
use oc_core::{GameMode, ViewDistance};
use oc_protocol::{ChatKind, ClientEndpoint, ClientMsg, Connection, PROTOCOL_VERSION, PlayerId, Role, ServerMsg};

use crate::access::{Access, Key};
use crate::{Door, Flow, Guest, Order, Server, ServerConfig};

struct World {
    s: Server,
    door: Door,
    dir: tempfile::TempDir,
}

struct Guy {
    c: ClientEndpoint,
    got: Vec<ServerMsg>,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            world_dir: dir.path().join("Home"),
            seed: Some(7),
            terrain: oc_core::Terrain::Cells,
            worker_threads: 2,
            autosave_interval: Duration::from_secs(3600),
            game_mode: GameMode::Creative,
        };
        let access = Arc::new(Access::open(&config.world_dir).unwrap());
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut s = crate::open(config, rx).unwrap();
        let door = s.share(access, tx);
        Self { s, door, dir }
    }

    fn join(&mut self, name: &str, key: Key) -> Guy {
        let (name, role) = self.door.access.admit(name, &key).unwrap();
        let c = self.door.welcome(Guest { name, key, role, flow: Arc::new(Flow::default()) });
        c.send(ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: "whatever".into(), view: ViewDistance { horizontal: 40, vertical: 2 } });
        self.s.tick_once();
        let mut g = Guy { c, got: Vec::new() };
        g.read();
        g
    }

    fn tick(&mut self, n: usize) {
        (0..n).for_each(|_| self.s.tick_once());
    }

    fn names(&self) -> Vec<&str> {
        self.s.clients.iter().map(|c| c.name.as_str()).collect()
    }
}

impl Guy {
    fn read(&mut self) -> &[ServerMsg] {
        let from = self.got.len();
        while let Ok(Some(m)) = self.c.try_recv() {
            self.got.push(m);
        }
        &self.got[from..]
    }

    fn says(&mut self, w: &mut World, line: &str) -> Vec<(ChatKind, String)> {
        self.read();
        self.c.send(ClientMsg::Command(line.into()));
        w.tick(1);
        self.read().iter().filter_map(|m| if let ServerMsg::Chat { kind, text } = m { Some((*kind, text.clone())) } else { None }).collect()
    }

    fn goodbye(&mut self) -> Option<String> {
        self.read();
        self.got.iter().rev().find_map(|m| if let ServerMsg::Disconnect { reason } = m { Some(reason.clone()) } else { None })
    }
}

#[test]
fn guests_start_in_survival_without_commands() {
    let mut w = World::new();
    let mut ann = w.join("Ann", [1; 32]);
    let Some(ServerMsg::Welcome { state, role, view, .. }) = ann.got.first().cloned() else { panic!("no welcome") };
    assert_eq!((state.mode, role), (GameMode::Survival, Role::Player));
    assert_eq!(view, ViewDistance { horizontal: 12, vertical: 2 }, "as far as the server allows");
    for line in ["give planks 5", "gamemode creative", "tp 0 100 0", "kick Ann", "role owner Ann", "save", "fill 0 0 0 1 1 1 stone", "say hi"] {
        assert!(matches!(&ann.says(&mut w, line)[..], [(ChatKind::Error, _)]), "/{line}");
    }
    assert!(matches!(&ann.says(&mut w, "list")[..], [(ChatKind::Info, t)] if t.contains("1 online: Ann")));
    assert!(!ann.says(&mut w, "help").iter().any(|l| l.1.contains("/give")));

    // Trusted, then owner: from the server's own window, while they're on.
    w.door.order(Order::Command("role trusted Ann".into()));
    w.tick(1);
    assert!(ann.read().contains(&ServerMsg::Role(Role::Trusted)));
    assert!(matches!(&ann.says(&mut w, "gamemode creative")[..], [(ChatKind::Info, _)]));
    assert!(matches!(&ann.says(&mut w, "ban Ann")[..], [(ChatKind::Error, _)]));
    w.door.access.set_role("Ann", Role::Owner).unwrap();
    w.door.order(Order::Roles);
    w.tick(1);
    assert!(matches!(&ann.says(&mut w, "say hi")[..], [(ChatKind::Info, t)] if t == "[Ann] hi"));
}

#[test]
fn owners_send_people_away() {
    let mut w = World::new();
    let (mut ann, mut bob) = (w.join("Ann", [1; 32]), w.join("Bob", [2; 32]));
    w.door.access.set_role("Ann", Role::Owner).unwrap();
    w.door.order(Order::Roles);
    w.tick(1);
    ann.says(&mut w, "kick bob");
    assert_eq!(w.names(), ["Ann"]);
    assert!(bob.goodbye().unwrap().contains("rejoin"));
    let mut bob = w.join("Bob", [2; 32]);
    ann.says(&mut w, "ban Bob");
    assert!(bob.goodbye().unwrap().contains("banned"));
    assert!(w.door.access.admit("Bob", &[2; 32]).is_err());
    ann.says(&mut w, "unban Bob");
    assert!(w.door.access.admit("Bob", &[2; 32]).is_ok());
}

#[test]
fn the_server_takes_commands_without_a_body() {
    let mut w = World::new();
    let mut ann = w.join("Ann", [1; 32]);
    let (seen, _) = w.door.board.news(0);
    for line in ["time set noon", "weather rain", "seed", "list", "gamemode creative Ann", "spawn", "tp 1 2 3", "give planks", "nonsense"] {
        w.door.order(Order::Command(line.into()));
    }
    w.tick(1);
    let kinds: Vec<_> = w.door.board.news(seen).1.into_iter().map(|n| n.0).collect();
    use ChatKind::*;
    assert_eq!(kinds, [Info, Info, Info, Info, Info, Error, Error, Error, Error]);
    assert!(ann.read().iter().any(|m| matches!(m, ServerMsg::PlayerState { state: PlayerState { mode: GameMode::Creative, .. }, .. })));
}

#[test]
fn someone_back_before_their_old_connection_is_missed_takes_its_place() {
    let mut w = World::new();
    let mut old = w.join("Ann", [1; 32]);
    let mut new = w.join("Ann", [1; 32]);
    assert_eq!(w.names(), ["Ann"]);
    assert!(old.goodbye().is_some() && new.goodbye().is_none());
}

#[test]
fn players_see_each_other_come_move_and_go() {
    let mut w = World::new();
    let (mut ann, mut bob) = (w.join("Ann", [1; 32]), w.join("Bob", [2; 32]));
    w.tick(1);
    let id = |g: &Guy| g.got.iter().find_map(|m| if let ServerMsg::Welcome { player, .. } = m { Some(*player) } else { None }).unwrap();
    let (a, b): (PlayerId, PlayerId) = (id(&ann), id(&bob));
    ann.read();
    bob.read();
    assert!(ann.got.iter().any(|m| matches!(m, ServerMsg::BodySpawn { id, name, .. } if *id == b && name == "Bob")));
    assert!(bob.got.iter().any(|m| matches!(m, ServerMsg::BodySpawn { id, name, .. } if *id == a && name == "Ann")));

    bob.c.send(ClientMsg::Input(InputCmd { seq: 1, yaw: 1.25, ..Default::default() }));
    w.tick(1);
    assert!(ann.read().iter().any(|m| matches!(m, ServerMsg::BodyMoves(l) if l.len() == 1 && l[0].0 == b && l[0].1.yaw == 1.25)));
    assert!(!bob.read().iter().any(|m| matches!(m, ServerMsg::BodyMoves(l) if l.iter().any(|l| l.0 == b))), "not of themselves");

    let bi = w.s.clients.iter().position(|c| c.id == b).unwrap();
    w.s.give(bi, crate::play_tests::item("planks"), 1);
    w.tick(1);
    assert!(ann.read().iter().any(|m| matches!(m, ServerMsg::BodyHeld { id, held: Some(_) } if *id == b)));

    // Too far off, and back; a spectator; gone altogether.
    let home = w.s.clients[bi].state.pos;
    let gone = |g: &mut Guy| g.read().iter().any(|m| matches!(m, ServerMsg::BodyGone { id } if *id == b));
    let came = |g: &mut Guy| g.read().iter().any(|m| matches!(m, ServerMsg::BodySpawn { id, .. } if *id == b));
    w.s.teleport(bi, home + DVec3::X * 500.0);
    w.tick(1);
    assert!(gone(&mut ann));
    w.s.teleport(bi, home);
    w.tick(1);
    assert!(came(&mut ann));
    w.s.set_mode(bi, GameMode::Spectator);
    w.tick(1);
    assert!(gone(&mut ann));
    w.s.set_mode(bi, GameMode::Survival);
    w.tick(1);
    assert!(came(&mut ann));
    drop(bob);
    w.tick(1);
    assert!(gone(&mut ann));
}

#[test]
fn land_waits_for_a_guest_who_is_slow_to_take_it() {
    let mut w = World::new();
    let mut ann = w.join("Ann", [1; 32]);
    let until = Instant::now() + Duration::from_secs(4);
    let mut land = 0;
    while Instant::now() < until {
        w.tick(1);
        land += ann.read().iter().map(|m| if let ServerMsg::Chunk { data, .. } = m { data.len() } else { 0 }).sum::<usize>();
        std::thread::sleep(Duration::from_millis(10));
    }
    // Nothing ever arrives, so there's only the first helping.
    assert!((1..400_000).contains(&land), "{land} bytes");
}

#[test]
fn backups_are_whole_worlds() {
    let mut w = World::new();
    let ann = w.join("Ann", [1; 32]);
    w.tick(20);
    w.door.order(Order::BackUp);
    w.tick(1);
    let until = Instant::now() + Duration::from_secs(20);
    let said = loop {
        w.tick(1);
        let news = w.door.board.news(0).1;
        if let Some(n) = news.iter().find(|n| n.1.contains("Backup")) {
            break n.clone();
        }
        assert!(Instant::now() < until, "no word of it");
        std::thread::sleep(Duration::from_millis(5));
    };
    let name = said.1.strip_prefix("Backup saved: ").expect("it worked");
    let copy = w.dir.path().join("Home/backups").join(name);
    let meta = crate::storage::read_level_meta(&copy).unwrap();
    assert!(meta.players.contains_key("Ann"));
    assert!(!copy.join("server").exists(), "who's banned isn't part of the world");
    drop(ann);
}
