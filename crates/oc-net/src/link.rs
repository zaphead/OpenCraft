//! An encrypted connection, once both ends know each other's keys.
//!
//! On the wire: pieces, each with its length in two bytes. Inside, a piece
//! starts with what it is. Messages run on from one piece to the next, each
//! with its own length (see `oc_protocol::wire`).

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Serialize, de::DeserializeOwned};
use snow::StatelessTransportState;

/// Noise allows this much in one piece, its seal of 16 bytes included.
const MOST: usize = 65_535;
const ROOM: usize = MOST - 16 - 1;

/// Part of the messages.
const MESSAGES: u8 = 0;
/// How many bytes of messages have arrived so far.
const ARRIVED: u8 = 1;

/// A connection counts as lost when nothing is heard for this long. Both ends
/// have something to say every second.
pub const SILENCE: Duration = Duration::from_secs(20);

pub fn bad(what: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

/// Reads one piece of at most `most` bytes, giving up at `until`.
pub fn read_piece(s: &mut TcpStream, most: usize, until: Option<Instant>) -> io::Result<Vec<u8>> {
    let mut len = [0; 2];
    read_all(s, &mut len, until)?;
    let len = u16::from_le_bytes(len) as usize;
    if len > most {
        return Err(bad("too much at once"));
    }
    let mut piece = vec![0; len];
    read_all(s, &mut piece, until)?;
    Ok(piece)
}

/// However slowly the bytes trickle in, there's no going past `until`.
fn read_all(s: &mut TcpStream, mut buf: &mut [u8], until: Option<Instant>) -> io::Result<()> {
    while !buf.is_empty() {
        if let Some(t) = until {
            let left = t.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // It fails if the other end has gone, and then so does reading.
            let _ = s.set_read_timeout(Some(left));
        }
        match s.read(buf) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => buf = &mut buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn write_piece(s: &mut TcpStream, piece: &[u8]) -> io::Result<()> {
    let mut out = Vec::with_capacity(piece.len() + 2);
    out.extend_from_slice(&(piece.len() as u16).to_le_bytes());
    out.extend_from_slice(piece);
    s.write_all(&out)
}

/// Both halves of a new connection.
pub fn open(stream: TcpStream, noise: StatelessTransportState) -> io::Result<(Sender, Receiver)> {
    let noise = Arc::new(noise);
    stream.set_read_timeout(Some(SILENCE))?;
    stream.set_write_timeout(Some(SILENCE))?;
    let write = Mutex::new(Writing { stream: stream.try_clone()?, n: 0 });
    let own = stream.try_clone()?;
    Ok((Sender { noise: Arc::clone(&noise), write, stream: own }, Receiver { noise, stream, n: 0, buf: Vec::new(), arrived: 0 }))
}

/// The sending half. Threads may share it.
pub struct Sender {
    noise: Arc<StatelessTransportState>,
    write: Mutex<Writing>,
    /// For closing it even while somebody is stuck sending.
    stream: TcpStream,
}

struct Writing {
    stream: TcpStream,
    /// Pieces sent: each is sealed with its number, so none can be left out,
    /// repeated or moved.
    n: u64,
}

impl Sender {
    fn piece(&self, kind: u8, body: &[u8]) -> io::Result<()> {
        let mut plain = Vec::with_capacity(body.len() + 1);
        plain.push(kind);
        plain.extend_from_slice(body);
        let mut w = self.write.lock();
        let mut sealed = vec![0; plain.len() + 16];
        let len = self.noise.write_message(w.n, &plain, &mut sealed).map_err(bad)?;
        w.n += 1;
        write_piece(&mut w.stream, &sealed[..len])
    }

    /// Sends messages that `wire::encode` has written one after another.
    pub fn messages(&self, encoded: &[u8]) -> io::Result<()> {
        encoded.chunks(ROOM).try_for_each(|c| self.piece(MESSAGES, c))
    }

    pub fn one<T: Serialize>(&self, msg: &T) -> io::Result<()> {
        let mut out = Vec::new();
        oc_protocol::wire::encode(msg, &mut out).map_err(bad)?;
        self.messages(&out)
    }

    pub fn arrived(&self, bytes: u64) -> io::Result<()> {
        self.piece(ARRIVED, &bytes.to_le_bytes())
    }

    pub fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    /// Lets the other end read what was sent before it finds the end.
    pub fn finish(&self) {
        let _ = self.stream.shutdown(Shutdown::Write);
    }
}

/// The receiving half.
pub struct Receiver {
    noise: Arc<StatelessTransportState>,
    stream: TcpStream,
    n: u64,
    /// Messages that haven't all arrived.
    buf: Vec<u8>,
    /// Bytes of messages, ever.
    pub arrived: u64,
}

/// What a piece turned out to be.
pub enum Piece {
    Messages,
    Arrived(u64),
}

impl Receiver {
    /// Waits for one piece. The messages it finishes can be had from `next`.
    pub fn piece(&mut self, most: usize, until: Option<Instant>) -> io::Result<Piece> {
        let sealed = read_piece(&mut self.stream, most.min(MOST), until)?;
        let mut plain = vec![0; sealed.len()];
        let len = self.noise.read_message(self.n, &sealed, &mut plain).map_err(|_| bad("a piece was tampered with"))?;
        self.n += 1;
        match plain[..len].split_first() {
            Some((&MESSAGES, body)) => {
                self.buf.extend_from_slice(body);
                self.arrived += body.len() as u64;
                Ok(Piece::Messages)
            }
            Some((&ARRIVED, body)) => Ok(Piece::Arrived(u64::from_le_bytes(body.try_into().map_err(bad)?))),
            _ => Err(bad("a piece of an unknown kind")),
        }
    }

    /// Hands over every message that's complete, none longer than `most`.
    pub fn drain<T: DeserializeOwned>(&mut self, most: usize, mut take: impl FnMut(T)) -> io::Result<()> {
        let mut at = 0;
        while let Some(len) = self.buf.get(at..at + 4) {
            if u32::from_le_bytes(len.try_into().unwrap()) as usize > most {
                return Err(bad("too long a message"));
            }
            let Some((msg, n)) = oc_protocol::wire::decode(&self.buf[at..]).map_err(bad)? else { break };
            at += n;
            take(msg);
        }
        self.buf.drain(..at);
        Ok(())
    }

    /// Waits for a single message, of those that come before the game's own.
    pub fn one<T: DeserializeOwned>(&mut self, until: Instant) -> io::Result<T> {
        loop {
            // Nothing else may follow until it's been answered.
            let mut got = None;
            self.drain(4096, |m| got = Some(m))?;
            if let Some(m) = got {
                self.stream.set_read_timeout(Some(SILENCE))?;
                return Ok(m);
            }
            self.piece(4096, Some(until))?;
        }
    }
}
