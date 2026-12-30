//! Joining somebody's server.

use std::fmt;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use oc_protocol::{ClientEndpoint, ClientMsg, Connection, PROTOCOL_VERSION, ServerEndpoint, ServerMsg, local_pair, wire};
use oc_server::access::Refusal;

use crate::link::{self, Piece};
use crate::{Greeting, Invite, KeyPair, Login, NOISE, PROLOGUE, Reply, Verdict};

const PATIENCE: Duration = Duration::from_secs(8);

/// Why there's no joining a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoEntry {
    /// Nobody answers there.
    Unreachable(String),
    /// Somebody does, but not the server that the invite is for.
    WrongKey,
    /// The two have different versions of the game.
    Version { theirs: String, server_is_older: bool },
    Refused(Refusal),
}

impl fmt::Display for NoEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NoEntry::Unreachable(why) => write!(f, "The server didn't answer ({why}). Is it running, and is its port open?"),
            NoEntry::WrongKey => write!(f, "That server didn't recognise the invite. Ask for a new one."),
            NoEntry::Version { theirs, server_is_older: true } => write!(f, "The server still has OpenCraft {theirs}, which is older than yours. It has to be updated first."),
            NoEntry::Version { theirs, .. } => write!(f, "The server has OpenCraft {theirs}, which is newer than yours. Update your game to join."),
            NoEntry::Refused(r) => r.fmt(f),
        }
    }
}

/// A server that let us in.
pub struct Joined {
    pub conn: ClientEndpoint,
    /// What its world is called.
    pub world: String,
}

/// Joins a server. Takes as long as it takes to be let in or turned away: up
/// to half a minute if nobody's there.
pub fn visit(invite: &Invite, me: &KeyPair, name: &str, version: &str, password: Option<&str>) -> Result<Joined, NoEntry> {
    let lost = |e: std::io::Error| NoEntry::Unreachable(e.to_string());
    let mut stream = connect(invite)?;
    let _ = stream.set_nodelay(true);
    let until = Instant::now() + PATIENCE;
    let odd = |e: snow::Error| NoEntry::Unreachable(e.to_string());
    let mut noise = snow::Builder::new(NOISE.parse().expect("a known pattern"))
        .prologue(PROLOGUE)
        .and_then(|b| b.local_private_key(&me.secret))
        .and_then(|b| b.remote_public_key(&invite.key))
        .and_then(|b| b.build_initiator())
        .map_err(odd)?;
    let hello = Greeting { protocol: PROTOCOL_VERSION, version: version.into(), name: name.into() };
    let mut buf = vec![0; 4096];
    let n = noise.write_message(&postcard::to_allocvec(&hello).expect("it's plain data"), &mut buf).map_err(odd)?;
    link::write_piece(&mut stream, &buf[..n]).map_err(lost)?;
    let answer = link::read_piece(&mut stream, 4096, Some(until)).map_err(|e| match e.kind() {
        // What a server does with an invite to another.
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted => NoEntry::WrongKey,
        _ => lost(e),
    })?;
    let n = noise.read_message(&answer, &mut buf).map_err(|_| NoEntry::WrongKey)?;
    let reply: Reply = postcard::from_bytes(&buf[..n]).map_err(|_| NoEntry::WrongKey)?;
    if reply.protocol != PROTOCOL_VERSION {
        return Err(NoEntry::Version { theirs: reply.version, server_is_older: reply.protocol < PROTOCOL_VERSION });
    }
    if reply.wants_password && password.is_none() {
        return Err(NoEntry::Refused(Refusal::Password { wrong: false }));
    }
    let (tx, mut rx) = link::open(stream, noise.into_stateless_transport_mode().map_err(odd)?).map_err(lost)?;
    tx.one(&Login { password: password.map(Into::into) }).map_err(lost)?;
    // The server may take its time over a password.
    rx.one::<Verdict>(until + PATIENCE).map_err(lost)?.map_err(NoEntry::Refused)?;

    let (mine, theirs) = local_pair();
    let (theirs, tx) = (Arc::new(theirs), Arc::new(tx));
    let (theirs2, tx2) = (Arc::clone(&theirs), Arc::clone(&tx));
    let threads = std::thread::Builder::new()
        .name("net-read".into())
        .spawn(move || {
            let e = listen(&theirs2, &tx2, &mut rx);
            theirs2.send(ServerMsg::Disconnect { reason: format!("The connection to the server was lost ({e}).") });
            tx2.close();
        })
        .and_then(|_| std::thread::Builder::new().name("net-write".into()).spawn(move || talk(&theirs, &tx)));
    threads.map_err(lost)?;
    Ok(Joined { conn: mine, world: reply.world })
}

fn connect(invite: &Invite) -> Result<TcpStream, NoEntry> {
    let all = (invite.host.as_str(), invite.port).to_socket_addrs().map_err(|_| NoEntry::Unreachable(format!("there's no {}", invite.host)))?;
    let mut why = format!("there's no {}", invite.host);
    for a in all.take(4) {
        match TcpStream::connect_timeout(&a, PATIENCE) {
            Ok(s) => return Ok(s),
            Err(e) => why = e.to_string(),
        }
    }
    Err(NoEntry::Unreachable(why))
}

/// Passes on what the server says, until there's no more to hear.
fn listen(game: &ServerEndpoint, tx: &link::Sender, rx: &mut link::Receiver) -> std::io::Error {
    loop {
        let mut step = || -> std::io::Result<()> {
            if let Piece::Messages = rx.piece(usize::MAX, None)? {
                tx.arrived(rx.arrived)?;
                rx.drain(wire::MAX_FRAME, |m: ServerMsg| {
                    game.send(m);
                })?;
            }
            Ok(())
        };
        if let Err(e) = step() {
            return e;
        }
    }
}

/// Passes on what the game says, until it has gone.
fn talk(game: &ServerEndpoint, tx: &link::Sender) {
    let mut out = Vec::new();
    while let Ok(first) = game.recv_timeout(Duration::from_secs(1)) {
        out.clear();
        let mut next: Option<ClientMsg> = first;
        while let Some(m) = next {
            if let Err(e) = wire::encode(&m, &mut out) {
                tracing::error!("a message that can't be sent: {e}");
            }
            next = game.try_recv().ok().flatten();
        }
        if !out.is_empty() && tx.messages(&out).is_err() {
            break;
        }
    }
    tx.close();
}
