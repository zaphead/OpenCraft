//! Real servers, real sockets, on this computer.

use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use glam::IVec3;
use oc_core::inventory::Button;
use oc_core::physics::InputCmd;
use oc_core::{ChunkPos, GameMode, InvAction, ItemId, SlotRef, ViewDistance, Window};
use oc_protocol::{ClientEndpoint, ClientMsg, Connection, PROTOCOL_VERSION, ServerMsg};
use oc_server::access::Refusal;
use oc_server::{Order, ServerConfig, ServerHandle};

use crate::*;

struct Shared {
    server: Option<ServerHandle>,
    host: Option<Host>,
    invite: Invite,
    dir: tempfile::TempDir,
}

fn share(dir: tempfile::TempDir) -> Shared {
    let world = dir.path().join("Home");
    let server = oc_server::start_shared(ServerConfig {
        world_dir: world.clone(),
        seed: Some(12345),
        terrain: oc_core::Terrain::Cells,
        worker_threads: 3,
        autosave_interval: Duration::from_secs(3600),
        game_mode: GameMode::Survival,
    })
    .unwrap();
    let key = server_key(&world).unwrap();
    let host = Host::open(server.door().unwrap().clone(), key, 0, "1.0.0").unwrap();
    let invite = Invite { host: "127.0.0.1".into(), port: host.port, key: host.key };
    Shared { server: Some(server), host: Some(host), invite, dir }
}

fn fresh() -> Shared {
    share(tempfile::tempdir().unwrap())
}

impl Shared {
    fn door(&self) -> &oc_server::Door {
        self.server.as_ref().unwrap().door().unwrap()
    }

    fn join(&self, me: &KeyPair, name: &str, password: Option<&str>) -> Result<ClientEndpoint, NoEntry> {
        visit(&self.invite, me, name, "1.0.0", password).map(|j| j.conn)
    }
}

const NEAR: ViewDistance = ViewDistance { horizontal: 4, vertical: 2 };

fn hello(c: &ClientEndpoint, view: ViewDistance) {
    c.send(ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: "x".into(), view });
}

/// Reads until something is what's wanted.
fn wait<T>(c: &ClientEndpoint, secs: u64, mut want: impl FnMut(ServerMsg) -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if let Some(t) = c.recv_timeout(Duration::from_millis(50)).expect("still connected").and_then(&mut want) {
            return t;
        }
    }
    panic!("it never came");
}

fn goodbye(m: ServerMsg) -> Option<String> {
    if let ServerMsg::Disconnect { reason } = m { Some(reason) } else { None }
}

#[test]
fn a_world_comes_through_whole() {
    let s = fresh();
    let me = KeyPair::new().unwrap();
    let c = s.join(&me, "Ann", None).unwrap();
    hello(&c, NEAR);
    let center = wait(&c, 10, |m| if let ServerMsg::Welcome { state, .. } = m { Some(ChunkPos::from_block(state.pos.floor().as_ivec3())) } else { None });
    let mut want: std::collections::HashSet<_> = NEAR.positions_by_distance(center).into_iter().collect();
    wait(&c, 40, |m| {
        if let ServerMsg::Chunk { pos, data } = m {
            oc_core::codec::decode_blocks(&data, None).expect("undamaged");
            want.remove(&pos);
        }
        want.is_empty().then_some(())
    });
    c.send(ClientMsg::Chat("hello there".into()));
    wait(&c, 5, |m| matches!(m, ServerMsg::Chat { text, .. } if text == "<Ann> hello there").then_some(()));
    // Stopping says why, and saves.
    let mut s = s;
    s.door().say_when_stopping("Back in a minute.");
    s.host.take();
    s.server.take().unwrap().shutdown();
    assert_eq!(wait(&c, 5, goodbye), "Back in a minute.");
    // The same key and invite still fit after a restart, and she's known.
    let old = s.invite.key;
    let s = share(s.dir);
    assert_eq!(s.invite.key, old);
    assert!(s.join(&KeyPair::new().unwrap(), "ann", None).is_err_and(|e| e == NoEntry::Refused(Refusal::NameTaken)));
    assert!(s.join(&me, "Ann", None).is_ok());
}

#[test]
fn a_password_keeps_strangers_out_and_guessing_gets_slow() {
    let s = fresh();
    s.door().access.set_password(Some("open sesame")).unwrap();
    let me = KeyPair::new().unwrap();
    let no = |r: Result<ClientEndpoint, NoEntry>| r.err().expect("kept out");
    assert_eq!(no(s.join(&me, "Ann", None)), NoEntry::Refused(Refusal::Password { wrong: false }));
    assert!(s.join(&me, "Ann", Some("open sesame")).is_ok());
    for i in 0..5 {
        assert_eq!(no(s.join(&me, "Ann", Some(&format!("guess {i}")))), NoEntry::Refused(Refusal::Password { wrong: true }));
    }
    // From now on even the right one has to wait.
    assert!(matches!(no(s.join(&me, "Ann", Some("open sesame"))), NoEntry::Refused(Refusal::Wait { minutes: 1..=5 })));
}

#[test]
fn an_invite_to_another_server_doesnt_work() {
    let s = fresh();
    let mut wrong = s.invite.clone();
    wrong.key = KeyPair::new().unwrap().public;
    assert_eq!(visit(&wrong, &KeyPair::new().unwrap(), "Ann", "1.0.0", None).err(), Some(NoEntry::WrongKey));
    // And nobody's there at all once it stops.
    let (invite, port) = (s.invite.clone(), s.invite.port);
    drop(s.host);
    assert!(matches!(visit(&invite, &KeyPair::new().unwrap(), "Ann", "1.0.0", None), Err(NoEntry::Unreachable(_))));
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("the port is free again");
}

#[test]
fn another_version_is_told_which_one_the_server_has() {
    let s = fresh();
    let me = KeyPair::new().unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", s.invite.port)).unwrap();
    let b = snow::Builder::new(NOISE.parse().unwrap()).prologue(PROLOGUE).unwrap();
    let mut noise = b.local_private_key(&me.secret).unwrap().remote_public_key(&s.invite.key).unwrap().build_initiator().unwrap();
    let mut buf = vec![0; 1024];
    // From a later game, with more to say than this one knows of.
    let mut later = postcard::to_allocvec(&Greeting { protocol: PROTOCOL_VERSION + 1, version: "9.0.0".into(), name: "Ann".into() }).unwrap();
    later.extend([1, 2, 3]);
    let n = noise.write_message(&later, &mut buf).unwrap();
    link::write_piece(&mut stream, &buf[..n]).unwrap();
    let got = link::read_piece(&mut stream, 1024, Some(Instant::now() + Duration::from_secs(5))).unwrap();
    let n = noise.read_message(&got, &mut buf).unwrap();
    let reply: Reply = postcard::from_bytes(&buf[..n]).unwrap();
    assert_eq!((reply.protocol, reply.version.as_str()), (PROTOCOL_VERSION, "1.0.0"));
    assert!(s.door().board.here().is_empty());
}

#[test]
fn the_uninvited_only_waste_their_own_time() {
    let s = fresh();
    let me = KeyPair::new().unwrap();
    let c = s.join(&me, "Ann", None).unwrap();
    hello(&c, NEAR);
    wait(&c, 10, |m| matches!(m, ServerMsg::Welcome { .. }).then_some(()));
    // Rubbish, half a greeting, a web browser, and nothing at all.
    let mut x = 88172645463325252u64;
    let mut rubbish = [0u8; 3000];
    for b in &mut rubbish {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
    let mut open = Vec::new();
    for i in 0..60 {
        let mut t = TcpStream::connect(("127.0.0.1", s.invite.port)).unwrap();
        let _ = match i % 4 {
            0 => t.write_all(&rubbish[i..]),
            1 => t.write_all(&[96, 0, 1, 2, 3]),
            2 => t.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"),
            _ => Ok(()),
        };
        open.push(t);
    }
    // She doesn't notice, and once they've been given up on, others can join.
    c.send(ClientMsg::Chat("still here".into()));
    wait(&c, 5, |m| matches!(m, ServerMsg::Chat { text, .. } if text.contains("still here")).then_some(()));
    let until = Instant::now() + Duration::from_secs(15);
    let bob = KeyPair::new().unwrap();
    while s.join(&bob, "Bob", None).is_err() {
        assert!(Instant::now() < until, "the door stays blocked");
        std::thread::sleep(Duration::from_millis(200));
    }
    for t in &mut open {
        let _ = t.set_read_timeout(Some(Duration::from_secs(12)));
        assert!(matches!(t.read(&mut [0; 16]), Ok(0) | Err(_)));
    }
}

#[test]
fn a_flood_of_messages_waits_its_turn() {
    let s = fresh();
    let c = s.join(&KeyPair::new().unwrap(), "Ann", None).unwrap();
    hello(&c, NEAR);
    wait(&c, 10, |m| matches!(m, ServerMsg::Welcome { .. }).then_some(()));
    for i in 0..4000 {
        c.send(ClientMsg::Command(format!("nonsense{i}")));
    }
    let (t, mut n) = (Instant::now(), 0);
    while t.elapsed() < Duration::from_secs(3) {
        if let Ok(Some(ServerMsg::Chat { .. })) = c.recv_timeout(Duration::from_millis(20)) {
            n += 1;
        }
    }
    assert!((100..3300).contains(&n), "{n} answers in three seconds");
}

#[test]
fn people_are_sent_away_and_let_in_from_the_server() {
    let s = fresh();
    s.door().access.change(|r| {
        r.invited_only = true;
        r.most_players = 1;
    });
    let (ann, bob) = (KeyPair::new().unwrap(), KeyPair::new().unwrap());
    assert_eq!(s.join(&ann, "Ann", None).err(), Some(NoEntry::Refused(Refusal::Asked)));
    s.door().access.allow("Ann").unwrap();
    s.door().access.allow("Bob").unwrap();
    let c = s.join(&ann, "Ann", None).unwrap();
    hello(&c, NEAR);
    wait(&c, 10, |m| matches!(m, ServerMsg::Welcome { .. }).then_some(()));
    assert_eq!(s.join(&bob, "Bob", None).err(), Some(NoEntry::Refused(Refusal::Full)));
    s.door().order(Order::Kick { name: "Ann".into(), reason: "Bedtime.".into() });
    assert_eq!(wait(&c, 5, goodbye), "Bedtime.");
    let until = Instant::now() + Duration::from_secs(5);
    while s.join(&bob, "Bob", None).is_err() {
        assert!(Instant::now() < until);
    }
}

#[test]
fn keys_are_kept_to_oneself() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("deep/down/key");
    let a = KeyPair::at(&file).unwrap();
    let b = KeyPair::at(&file).unwrap();
    assert_eq!((a.secret, a.public), (b.secret, b.public));
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
    std::fs::write(&file, "gibberish").unwrap();
    assert!(KeyPair::at(Path::new(&file)).is_err(), "never swapped for a new one unasked");
    let _: IpAddr = local_address().unwrap_or("127.0.0.1".into()).parse().unwrap();
}

const COMMANDS: [&str; 14] = [
    "gamemode survival",
    "gamemode creative",
    "gamemode creative",
    "spectator",
    "spawn",
    "tp ~ ~2 ~",
    "tp 1e300 0 -1e300",
    "tp 2147483647 -2147483648 2147483647",
    "setblock 2147483647 2147483647 -2147483648 water",
    "fill -2147483648 -2147483648 -2147483648 2147483647 2147483647 2147483647 stone",
    "fill ~ ~ ~ ~9999999 ~ ~ sand",
    "time add 18446744073709551615",
    "give dirt 4294967295",
    "goto island",
];

/// Everything a player could send, with anything at all in it.
fn nonsense(r: &mut impl FnMut() -> u64, seq: u32, me: IVec3) -> ClientMsg {
    let near = |r: &mut dyn FnMut() -> u64| {
        let any = |r: &mut dyn FnMut() -> u64| IVec3::new(r() as i32, r() as i32, r() as i32);
        match r() % 12 {
            0 => IVec3::MAX,
            1 => IVec3::MIN,
            2 => any(r),
            _ => me + any(r) % 5,
        }
    };
    let slot = match r() % 5 {
        0 => SlotRef::Inv(r() as u8),
        1 => SlotRef::Grid(r() as u8 % 12),
        2 => SlotRef::Output,
        3 => SlotRef::Chest(r() as u8 % 30),
        _ => SlotRef::Inv(r() as u8 % 36),
    };
    let item = ItemId(if r().is_multiple_of(6) { r() as u16 } else { r() as u16 % ItemId::all().count() as u16 });
    let yes = r().is_multiple_of(2);
    let button = if yes { Button::Left } else { Button::Right };
    let inv = |action| ClientMsg::Inventory { seq, action, item: yes.then_some(item) };
    let float = |r: &mut dyn FnMut() -> u64| f32::from_bits(r() as u32);
    match r() % 24 {
        0 | 1 => ClientMsg::Input(InputCmd {
            seq,
            yaw: float(r),
            pitch: float(r),
            forward: r() as i8,
            strafe: r() as i8,
            buttons: r() as u8,
            speed_level: r() as u8,
        }),
        2 => ClientMsg::StartDig { pos: near(r) },
        3 | 4 => ClientMsg::BreakBlock { seq, pos: near(r) },
        5 | 6 => ClientMsg::PlaceBlock { seq, hit: near(r), normal: if yes { near(r) } else { IVec3::Y }, look: r() as u8 % 6 },
        7 => ClientMsg::Use { seq, pos: near(r) },
        8 => ClientMsg::Strike { id: r() % 200 },
        9 => ClientMsg::Tend { id: r() % 200 },
        10 => inv(InvAction::Select(r() as u8)),
        11 => inv(InvAction::Click { slot, button, shift: r().is_multiple_of(2) }),
        12 => inv(InvAction::Collect { slot }),
        13 => inv(if yes { InvAction::Swap { slot, hotbar: r() as u8 % 12 } } else { InvAction::CreativeSend { item, hotbar: r() as u8 % 12 } }),
        14 => inv(InvAction::DropSlot { slot, all: yes }),
        15 => inv(InvAction::Spread { slots: vec![slot; r() as usize % 40], one_each: yes }),
        16 => inv(InvAction::CreativeTake { item, full: yes }),
        17 => inv(InvAction::CreativePick { item }),
        18 => inv(InvAction::Open(if yes { Window::Chest(near(r)) } else { Window::Furnace(near(r)) })),
        19 => inv(if yes { InvAction::Close } else { InvAction::Eat }),
        20 => ClientMsg::SetViewDistance(ViewDistance { horizontal: r() as u8, vertical: r() as u8 }),
        21 => ClientMsg::Hang { seq, from: near(r), to: near(r) },
        22 => ClientMsg::Watch(yes.then(|| near(r))),
        _ => match r() % 60 {
            0 | 2 | 3 => ClientMsg::Command(COMMANDS[r() as usize % COMMANDS.len()].into()),
            4 => ClientMsg::Aim(oc_core::cannon::Aim { turn: r() as u16, tilt: r() as i16, power: r() as u8 }),
            5 => ClientMsg::LockAim(yes),
            6 => ClientMsg::Light { id: r() % 200 },
            1 => ClientMsg::Chat("\u{1F600}\0\n".repeat(r() as usize % 300)),
            _ => ClientMsg::AbortDig,
        },
    }
}

#[test]
fn one_player_sending_nonsense_doesnt_spoil_it_for_another() {
    let s = fresh();
    s.door().access.change(|r| r.new_mode = GameMode::Creative);
    let (ann, bob) = (KeyPair::new().unwrap(), KeyPair::new().unwrap());
    let (a, b) = (s.join(&ann, "Ann", None).unwrap(), s.join(&bob, "Bob", None).unwrap());
    hello(&a, NEAR);
    hello(&b, NEAR);
    let mut me = wait(&b, 10, |m| if let ServerMsg::Welcome { state, .. } = m { Some(state.pos.floor().as_ivec3()) } else { None });
    s.door().access.set_role("Bob", oc_protocol::Role::Trusted).unwrap();
    s.door().order(Order::Roles);
    // Another number, another stream.
    let mut x = std::env::var("NONSENSE").ok().and_then(|n| n.parse().ok()).unwrap_or(0x9E37_79B9_7F4A_7C15u64);
    let mut random = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let (t, mut sent, mut chat) = (Instant::now(), 0u32, 0);
    // A slow machine takes longer to send as much.
    while t.elapsed() < Duration::from_secs(8) || sent <= 10_000 || chat <= 3 {
        assert!(t.elapsed() < Duration::from_secs(90), "{sent} sent, {chat} said");
        for _ in 0..20 {
            sent += 1;
            assert!(b.send(nonsense(&mut random, sent, me)));
        }
        while let Some(m) = b.try_recv().expect("still connected") {
            match m {
                ServerMsg::PlayerState { state, .. } => me = state.pos.floor().as_ivec3(),
                ServerMsg::Disconnect { reason } => panic!("sent away: {reason}"),
                _ => {}
            }
        }
        // And the other one's words come back promptly.
        if sent % 2000 == 0 {
            chat += 1;
            let (said, now) = (format!("still here {chat}"), Instant::now());
            a.send(ClientMsg::Chat(said.clone()));
            wait(&a, 5, |m| matches!(m, ServerMsg::Chat { text, .. } if text.contains(&said)).then_some(()));
            assert!(now.elapsed() < Duration::from_secs(2), "it took {:?}", now.elapsed());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
