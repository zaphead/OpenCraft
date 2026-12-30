//! Sharing a world: the ways in for players elsewhere, and for whoever runs
//! the server.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use oc_core::GameMode;
use oc_protocol::{ChatKind, ClientEndpoint, Role, ServerEndpoint, ServerMsg, local_pair};
use parking_lot::Mutex;

use crate::access::{Access, Key};
use crate::{Client, Server, ServerStats, TICK_RATE};

/// The least and the most land on its way to one player, in bytes.
const LEAST: u64 = 64 << 10;
const MOST: u64 = 4 << 20;
/// How long land may hold up whatever is sent after it.
const HOLD_UP: Duration = Duration::from_millis(100);
/// Backups made this often while people play, and when the last one leaves if
/// the newest is older than that.
const BACKUP_EVERY: Duration = Duration::from_secs(2 * 3600);
const BACKUP_AFTER_PLAY: Duration = Duration::from_secs(20 * 60);
const NEWS: usize = 200;

/// Paces the land sent to a player elsewhere. Only so much is on its way at
/// once that their own movement, sent after it, still arrives promptly.
pub struct Flow {
    /// Bytes of land given to the connection that it hasn't sent yet.
    waiting: AtomicU64,
    /// Bytes sent and bytes that arrived, of anything.
    sent: AtomicU64,
    arrived: AtomicU64,
    /// How much may be on its way.
    window: AtomicU64,
    pace: Mutex<Pace>,
}

struct Pace {
    /// How much had been sent, and when.
    marks: VecDeque<(u64, Instant)>,
    /// The quickest there and back, lately and in the stretch before that.
    best: [Duration; 2],
    since: Instant,
    latest: Duration,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            waiting: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            arrived: AtomicU64::new(0),
            window: AtomicU64::new(LEAST * 4),
            pace: Mutex::new(Pace { marks: VecDeque::new(), best: [Duration::MAX; 2], since: Instant::now(), latest: Duration::ZERO }),
        }
    }
}

impl Flow {
    /// Bytes of land that may be sent now.
    pub(crate) fn room(&self) -> u64 {
        let on_its_way = self.sent.load(Ordering::Relaxed).saturating_sub(self.arrived.load(Ordering::Relaxed));
        self.window.load(Ordering::Relaxed).saturating_sub(on_its_way + self.waiting.load(Ordering::Relaxed))
    }

    pub(crate) fn wait(&self, land: usize) {
        self.waiting.fetch_add(land as u64, Ordering::Relaxed);
    }

    /// The connection has sent `bytes`, with `land` among them.
    pub fn sent(&self, bytes: usize, land: usize, now: Instant) {
        let total = self.sent.fetch_add(bytes as u64, Ordering::Relaxed) + bytes as u64;
        self.waiting.fetch_sub(land as u64, Ordering::Relaxed);
        self.pace.lock().marks.push_back((total, now));
    }

    /// The other end says how much it has received by now, in all.
    pub fn arrived(&self, total: u64, now: Instant) {
        let total = total.min(self.sent.load(Ordering::Relaxed));
        let before = self.arrived.fetch_max(total, Ordering::Relaxed);
        let mut p = self.pace.lock();
        let mut at = None;
        while p.marks.front().is_some_and(|m| m.0 <= total) {
            at = p.marks.pop_front().map(|m| m.1);
        }
        let Some(at) = at else { return };
        let took = now.saturating_duration_since(at);
        p.latest = took;
        // The route may change, so the best counts for half a minute or so.
        if now.saturating_duration_since(p.since) > Duration::from_secs(20) {
            p.since = now;
            p.best = [Duration::MAX, p.best[0]];
        }
        p.best[0] = p.best[0].min(took);
        let late = took - p.best[0].min(p.best[1]).min(took);
        let w = self.window.load(Ordering::Relaxed);
        let new = if late > HOLD_UP { w - w / 8 } else { w + total.saturating_sub(before) / 2 };
        self.window.store(new.clamp(LEAST, MOST), Ordering::Relaxed);
    }

    /// How long something sent takes to be known to have arrived.
    pub fn delay(&self) -> Duration {
        self.pace.lock().latest
    }
}

/// A player elsewhere who has been let in.
pub struct Guest {
    pub name: String,
    pub key: Key,
    pub role: Role,
    pub flow: Arc<Flow>,
}

pub(crate) struct Arrival {
    pub conn: ServerEndpoint,
    /// `None` for whoever sits at this computer.
    pub guest: Option<Guest>,
}

/// Something whoever runs the server wants done.
pub enum Order {
    Command(String),
    Kick { name: String, reason: String },
    /// Roles have changed.
    Roles,
    BackUp,
}

/// Somebody who's on.
#[derive(Clone, Debug, PartialEq)]
pub struct Present {
    pub name: String,
    pub role: Role,
    pub mode: GameMode,
    /// `None` for whoever sits at the server.
    pub delay: Option<Duration>,
}

/// What a shared world lets whoever runs it see.
#[derive(Default)]
pub struct Board {
    pub(crate) here: Mutex<Vec<Present>>,
    news: Mutex<(u64, VecDeque<(ChatKind, String)>)>,
    backing_up: AtomicBool,
}

impl Board {
    pub fn here(&self) -> Vec<Present> {
        self.here.lock().clone()
    }

    /// Adds a line to the news.
    pub fn tell(&self, kind: ChatKind, text: &str) {
        let mut n = self.news.lock();
        n.0 += 1;
        n.1.push_back((kind, text.to_string()));
        if n.1.len() > NEWS {
            n.1.pop_front();
        }
    }

    /// What has been said since `seen` lines ago, and how many there have been
    /// in all.
    pub fn news(&self, seen: u64) -> (u64, Vec<(ChatKind, String)>) {
        let n = self.news.lock();
        let fresh = (n.0.saturating_sub(seen) as usize).min(n.1.len());
        (n.0, n.1.iter().skip(n.1.len() - fresh).cloned().collect())
    }
}

/// Everything a shared world has beyond its game: held by the server, and by
/// those who let people in.
#[derive(Clone)]
pub struct Door {
    pub(crate) incoming: Sender<Arrival>,
    pub(crate) orders: Sender<Order>,
    pub access: Arc<Access>,
    pub board: Arc<Board>,
    pub stats: Arc<ServerStats>,
    /// What players are told when the server stops.
    pub(crate) farewell: Arc<Mutex<String>>,
}

impl Door {
    /// Lets a player in. They still have to say hello.
    pub fn welcome(&self, guest: Guest) -> ClientEndpoint {
        let (client, server) = local_pair();
        let _ = self.incoming.send(Arrival { conn: server, guest: Some(guest) });
        client
    }

    pub fn order(&self, order: Order) {
        let _ = self.orders.send(order);
    }

    pub fn say_when_stopping(&self, why: &str) {
        *self.farewell.lock() = why.to_string();
    }

    pub fn world_name(&self) -> String {
        self.access.world.clone()
    }
}

impl Server {
    pub(crate) fn take_orders(&mut self) {
        let Some(orders) = self.shared.as_ref().map(|s| s.orders.clone()) else { return };
        while let Ok(o) = orders.try_recv() {
            match o {
                Order::Command(line) => self.console_command(line),
                Order::Kick { name, reason } => {
                    self.send_away(&name, &reason);
                }
                Order::Roles => self.give_roles(),
                Order::BackUp => self.back_up_now(),
            }
        }
    }

    /// Gives everyone who's on the role they now have.
    pub(crate) fn give_roles(&mut self) {
        let Some(s) = &self.shared else { return };
        let people = s.door.access.rules().people;
        for c in self.clients.iter_mut().filter(|c| c.flow.is_some()) {
            let role = people.get(&c.name).map_or(Role::Player, |p| p.role);
            if role != c.role {
                c.role = role;
                c.send(ServerMsg::Role(role));
            }
        }
        self.show_who_is_on();
    }

    /// Returns whether there was anyone to send away.
    pub(crate) fn send_away(&mut self, name: &str, reason: &str) -> bool {
        let Some(c) = self.clients.iter_mut().find(|c| c.name.eq_ignore_ascii_case(name) && !c.disconnected) else { return false };
        c.send(ServerMsg::Disconnect { reason: reason.to_string() });
        c.disconnected = true;
        true
    }

    pub(crate) fn show_who_is_on(&self) {
        if let Some(s) = &self.shared {
            let present = |c: &Client| Present { name: c.name.clone(), role: c.role, mode: c.state.mode, delay: c.flow.as_ref().map(|f| f.delay()) };
            *s.door.board.here.lock() = self.clients.iter().filter(|c| !c.disconnected).map(present).collect();
        }
    }

    /// Backs the world up now and then, if anyone has played since. Called
    /// once a second.
    pub(crate) fn tend_backups(&mut self) {
        let playing = !self.clients.is_empty();
        let Some(s) = &mut self.shared else { return };
        s.played |= playing;
        let old = s.last_backup.elapsed();
        if s.played && (old > BACKUP_EVERY || !playing && old > BACKUP_AFTER_PLAY) {
            self.back_up_now();
        }
    }

    pub(crate) fn back_up_now(&mut self) {
        let Some(s) = &mut self.shared else { return };
        let board = Arc::clone(&s.door.board);
        if board.backing_up.swap(true, Ordering::AcqRel) {
            return;
        }
        s.last_backup = Instant::now();
        s.played = !self.clients.is_empty();
        self.save(false);
        self.storage.back_up_dated(move |done| {
            board.backing_up.store(false, Ordering::Release);
            match done {
                Ok(name) => board.tell(ChatKind::Info, &format!("Backed the world up: {name}")),
                Err(e) => {
                    tracing::error!("backing the world up: {e:#}");
                    board.tell(ChatKind::Error, &format!("Couldn't back the world up: {e:#}"));
                }
            }
        });
    }

    pub(crate) fn tend_sharing(&mut self) {
        if self.shared.is_some() && self.tick.is_multiple_of(TICK_RATE as u64) {
            self.show_who_is_on();
            self.tend_backups();
        }
    }
}

/// What the server itself keeps for a shared world.
pub(crate) struct Shared {
    pub door: Door,
    pub orders: crossbeam_channel::Receiver<Order>,
    pub last_backup: Instant,
    /// Whether anyone has played since then.
    pub played: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line that carries `rate` bytes a second, `ms` there and back.
    fn run(rate: f64, ms: u64, secs: u64) -> (Flow, Duration, f64) {
        let f = Flow::default();
        let start = Instant::now();
        let back = Duration::from_millis(ms);
        let (mut free, mut acks, mut total) = (start, VecDeque::new(), 0u64);
        let mut worst = Duration::ZERO;
        for tick in 0..secs * 200 {
            let now = start + Duration::from_millis(tick * 5);
            while acks.front().is_some_and(|a: &(Instant, u64)| a.0 <= now) {
                let (at, n) = acks.pop_front().unwrap();
                f.arrived(n, at);
            }
            while f.room() > 0 {
                f.wait(8000);
                f.sent(8000, 8000, now);
                total += 8000;
                free = free.max(now) + Duration::from_secs_f64(8000.0 / rate);
                acks.push_back((free + back, total));
            }
            if tick > secs * 100 {
                worst = worst.max(free.saturating_duration_since(now));
            }
        }
        let arrived = f.arrived.load(Ordering::Relaxed) as f64 / secs as f64;
        (f, worst, arrived / rate)
    }

    #[test]
    fn land_fills_the_line_without_clogging_it() {
        // From a slow home upload to a quick one, near and far.
        for (rate, ms) in [(1.25e6, 20), (1.25e6, 150), (5e6, 60), (12e6, 30)] {
            let (_, queue, used) = run(rate, ms, 20);
            assert!(queue < Duration::from_millis(260), "{rate} B/s {ms} ms: {queue:?} behind");
            assert!(used > 0.75, "{rate} B/s {ms} ms: only {:.0}% used", used * 100.0);
        }
    }

    #[test]
    fn nothing_more_is_sent_to_someone_who_has_stopped_listening() {
        let f = Flow::default();
        let mut n = 0;
        while f.room() > 0 {
            f.wait(8000);
            f.sent(8000, 8000, Instant::now());
            n += 8000;
        }
        assert!(n <= LEAST * 4 + 8000);
        // Lies about what has arrived don't help.
        f.arrived(u64::MAX, Instant::now());
        assert!(f.room() <= MOST);
    }
}
