//! Letting players in.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use oc_protocol::{ClientEndpoint, ClientMsg, Connection, PROTOCOL_VERSION, ServerMsg, wire};
use oc_server::access::{Key, Refusal};
use oc_server::{Door, Flow, Guest};
use parking_lot::Mutex;
use socket2::{Domain, Protocol, Socket, Type};

use crate::link::{self, Piece};
use crate::{Greeting, KeyPair, Login, NOISE, PROLOGUE, Reply, Verdict};

/// How long somebody has to say who they are, and then the password.
const PATIENCE: Duration = Duration::from_secs(10);
/// How many may be doing that at once: in all, and from one place.
const GREETING: usize = 32;
const GREETING_EACH: usize = 4;
/// Wrong passwords before a place has to wait, and for how long at first.
const GUESSES: u32 = 5;
const FIRST_WAIT: Duration = Duration::from_secs(5 * 60);
/// Messages a second from one player, and how many may come in a burst. Their
/// movement alone is 60.
const RATE: f64 = 300.0;
const BURST: f64 = 1200.0;
/// The longest message a player has any reason to send.
const LONGEST: usize = 16 << 10;
/// Messages are sent together, up to about this many bytes.
const BATCH: usize = 32 << 10;

/// Listens on a port and lets players in, until it's dropped.
pub struct Host {
    pub key: Key,
    pub port: u16,
    stop: Arc<AtomicBool>,
    threads: Vec<(SocketAddr, JoinHandle<()>)>,
}

struct Shared {
    door: Door,
    key: KeyPair,
    version: String,
    greeting: Mutex<HashMap<IpAddr, usize>>,
    waiting: AtomicUsize,
    guesses: Mutex<HashMap<IpAddr, Guesses>>,
    /// Checking a password is slow on purpose, so it's one at a time.
    checking: Mutex<()>,
}

#[derive(Default)]
struct Guesses {
    wrong: u32,
    until: Option<Instant>,
}

impl Host {
    pub fn open(door: Door, key: KeyPair, port: u16, version: &str) -> Result<Self> {
        let listen = |v6: bool, port: u16| -> io::Result<TcpListener> {
            let s = Socket::new(if v6 { Domain::IPV6 } else { Domain::IPV4 }, Type::STREAM, Some(Protocol::TCP))?;
            if v6 {
                s.set_only_v6(true)?;
            }
            // So that it can start again right after it stops. On Windows that
            // would let another program take the port.
            #[cfg(unix)]
            s.set_reuse_address(true)?;
            let any: IpAddr = if v6 { Ipv6Addr::UNSPECIFIED.into() } else { Ipv4Addr::UNSPECIFIED.into() };
            s.bind(&SocketAddr::new(any, port).into())?;
            s.listen(64)?;
            Ok(s.into())
        };
        let v4 = listen(false, port).with_context(|| format!("port {port} is already in use. Is another server running?"))?;
        let port = v4.local_addr()?.port();
        // Not every computer has the newer kind of address.
        let v6 = listen(true, port).inspect_err(|e| tracing::warn!("no IPv6: {e}")).ok();
        let shared = Arc::new(Shared {
            door,
            key,
            version: version.to_string(),
            greeting: Default::default(),
            waiting: AtomicUsize::new(0),
            guesses: Default::default(),
            checking: Mutex::new(()),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let mut host = Self { key: shared.key.public, port, stop, threads: Vec::new() };
        for (l, me) in [(Some(v4), IpAddr::from(Ipv4Addr::LOCALHOST)), (v6, Ipv6Addr::LOCALHOST.into())] {
            let Some(l) = l else { continue };
            let (shared, stop) = (Arc::clone(&shared), Arc::clone(&host.stop));
            let t = std::thread::Builder::new().name("net-door".into()).spawn(move || answer(l, shared, &stop))?;
            host.threads.push((SocketAddr::new(me, port), t));
        }
        tracing::info!(port, "open to players");
        Ok(host)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for (at, t) in self.threads.drain(..) {
            // It's waiting for somebody to knock.
            let _ = TcpStream::connect_timeout(&at, Duration::from_secs(1));
            let _ = t.join();
        }
    }
}

fn answer(l: TcpListener, shared: Arc<Shared>, stop: &AtomicBool) {
    loop {
        let got = l.accept();
        if stop.load(Ordering::Acquire) {
            return;
        }
        match got {
            Ok((s, from)) => {
                let Some(turn) = Turn::take(&shared, from.ip()) else { continue };
                let shared = Arc::clone(&shared);
                let t = std::thread::Builder::new().name("net-guest".into()).spawn(move || {
                    if let Err(e) = greet(s, &shared, turn) {
                        tracing::debug!(%from, "turned away: {e}");
                    }
                });
                if let Err(e) = t {
                    tracing::error!("no thread for a player: {e}");
                }
            }
            Err(e) => {
                // Such as when too many files are open.
                tracing::warn!("answering the door: {e}");
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

/// Everyone with one address, or with one household's worth of new ones.
fn place(a: IpAddr) -> IpAddr {
    match a {
        IpAddr::V6(v) => Ipv6Addr::from(u128::from(v) >> 64 << 64).into(),
        v4 => v4,
    }
}

/// One of the few who may be saying hello at any time.
struct Turn {
    shared: Arc<Shared>,
    place: IpAddr,
}

impl Turn {
    fn take(shared: &Arc<Shared>, from: IpAddr) -> Option<Self> {
        let place = place(from);
        let mut g = shared.greeting.lock();
        let n = g.get(&place).copied().unwrap_or(0);
        if n >= GREETING_EACH || shared.waiting.load(Ordering::Relaxed) >= GREETING {
            return None;
        }
        g.insert(place, n + 1);
        shared.waiting.fetch_add(1, Ordering::Relaxed);
        Some(Self { shared: Arc::clone(shared), place })
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut g = self.shared.greeting.lock();
        match g.get(&self.place) {
            Some(1) => drop(g.remove(&self.place)),
            Some(&n) => drop(g.insert(self.place, n - 1)),
            None => {}
        }
        self.shared.waiting.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Shared {
    /// Whether a password is right. Guessing gets slower and slower.
    fn check(&self, from: IpAddr, given: Option<&str>) -> Result<(), Refusal> {
        if !self.door.access.rules().wants_password() {
            return Ok(());
        }
        let Some(given) = given else { return Err(Refusal::Password { wrong: false }) };
        let place = place(from);
        let _one = self.checking.lock();
        {
            let mut all = self.guesses.lock();
            all.retain(|_, g| g.until.is_none_or(|t| t.elapsed() < FIRST_WAIT * 12));
            if let Some(left) = all.get(&place).and_then(|g| g.until).map(|t| t.saturating_duration_since(Instant::now())).filter(|l| !l.is_zero()) {
                return Err(Refusal::Wait { minutes: left.as_secs().div_ceil(60) as u32 });
            }
        }
        if self.door.access.password_fits(given) {
            self.guesses.lock().remove(&place);
            return Ok(());
        }
        let mut all = self.guesses.lock();
        // Enough to remember, however many places somebody guesses from.
        if all.len() >= 10_000 {
            all.clear();
        }
        let g = all.entry(place).or_default();
        g.wrong += 1;
        if g.wrong >= GUESSES {
            let wait = FIRST_WAIT * 2u32.pow((g.wrong - GUESSES).min(6));
            tracing::warn!(%from, "too many wrong passwords");
            g.until = Some(Instant::now() + wait);
        }
        Err(Refusal::Password { wrong: true })
    }
}

/// Finds out who's there, and lets them in or doesn't.
fn greet(mut stream: TcpStream, shared: &Arc<Shared>, turn: Turn) -> Result<()> {
    let from = stream.peer_addr()?.ip().to_canonical();
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let until = Instant::now() + PATIENCE;
    let mut noise = snow::Builder::new(NOISE.parse()?).prologue(PROLOGUE)?.local_private_key(&shared.key.secret)?.build_responder()?;
    let first = link::read_piece(&mut stream, 1024, Some(until))?;
    let mut buf = vec![0; 4096];
    let n = noise.read_message(&first, &mut buf).context("not somebody with an invite")?;
    let hello: Greeting = postcard::from_bytes(&buf[..n])?;
    let key: Key = noise.get_remote_static().context("no key")?.try_into()?;
    let reply = Reply { protocol: PROTOCOL_VERSION, version: shared.version.clone(), world: shared.door.world_name(), wants_password: shared.door.access.rules().wants_password() };
    let n = noise.write_message(&postcard::to_allocvec(&reply)?, &mut buf)?;
    link::write_piece(&mut stream, &buf[..n])?;
    if hello.protocol != PROTOCOL_VERSION {
        anyhow::bail!("has OpenCraft {}", hello.version.chars().filter(|c| !c.is_control()).take(20).collect::<String>());
    }

    let (tx, mut rx) = link::open(stream, noise.into_stateless_transport_mode()?)?;
    let login: Login = rx.one(until)?;
    let let_in = shared.check(from, login.password.as_deref()).and_then(|()| shared.door.access.admit(&hello.name, &key)).and_then(|(name, role)| {
        // Whoever comes back before they're missed takes their own place.
        let here = shared.door.board.here();
        let full = here.iter().filter(|p| p.delay.is_some() && p.name != name).count() >= shared.door.access.rules().most_players;
        if full && role < oc_protocol::Role::Owner { Err(Refusal::Full) } else { Ok((name, role)) }
    });
    let (name, role) = match let_in {
        Ok(who) => who,
        Err(why) => {
            tracing::info!(%from, name = ?hello.name, "turned away: {why}");
            tx.one(&Verdict::Err(why))?;
            tx.finish();
            // Leaving at once could take the answer away with it.
            let _ = rx.piece(1024, Some(Instant::now() + Duration::from_secs(2)));
            return Ok(());
        }
    };
    tx.one(&Verdict::Ok(()))?;
    drop(turn);
    tracing::info!(%from, %name, "let in");

    let flow = Arc::new(Flow::default());
    let game = Arc::new(shared.door.welcome(Guest { name, key, role, flow: Arc::clone(&flow) }));
    let tx = Arc::new(tx);
    let (game2, tx2, flow2) = (Arc::clone(&game), Arc::clone(&tx), Arc::clone(&flow));
    std::thread::Builder::new().name("net-write".into()).spawn(move || talk(&game2, &tx2, &flow2))?;
    let e = listen(&game, &mut rx, &flow);
    tracing::debug!(%from, "stopped listening: {e}");
    game.send(ClientMsg::Disconnect);
    tx.close();
    Ok(())
}

/// Passes on what the player says, until there's no more to hear.
fn listen(game: &ClientEndpoint, rx: &mut link::Receiver, flow: &Flow) -> io::Error {
    let (mut allowance, mut last) = (BURST, Instant::now());
    loop {
        let mut step = || -> io::Result<()> {
            match rx.piece(usize::MAX, None)? {
                Piece::Arrived(n) => flow.arrived(n, Instant::now()),
                Piece::Messages => {
                    let now = Instant::now();
                    allowance = (allowance + (now - last).as_secs_f64() * RATE).min(BURST);
                    last = now;
                    let mut here = true;
                    rx.drain(LONGEST, |m: ClientMsg| {
                        if allowance < 1.0 && here {
                            // What they send meanwhile waits at their end.
                            std::thread::sleep(Duration::from_secs_f64(1.0 / RATE));
                        }
                        allowance = (allowance - 1.0).max(0.0);
                        here = here && game.send(m);
                    })?;
                    if !here {
                        return Err(link::bad("the server let go of them"));
                    }
                }
            }
            Ok(())
        };
        if let Err(e) = step() {
            return e;
        }
    }
}

/// Passes on what the server says, until it has no more to say.
fn talk(game: &ClientEndpoint, tx: &link::Sender, flow: &Flow) {
    let mut out = Vec::new();
    while let Ok(first) = game.recv_timeout(Duration::from_secs(1)) {
        out.clear();
        let mut land = 0;
        let mut next = first;
        while let Some(m) = next {
            land += match &m {
                ServerMsg::Chunk { data, .. } => data.len(),
                ServerMsg::Column { heights, .. } => heights.len(),
                _ => 0,
            };
            if let Err(e) = wire::encode(&m, &mut out) {
                tracing::error!("a message that can't be sent: {e}");
            }
            next = if out.len() < BATCH { game.try_recv().ok().flatten() } else { None };
        }
        if out.is_empty() {
            continue;
        }
        flow.sent(out.len(), land, Instant::now());
        if tx.messages(&out).is_err() {
            break;
        }
    }
    // They may still be reading why.
    tx.finish();
    std::thread::sleep(Duration::from_secs(2));
    tx.close();
}
