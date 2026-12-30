//! Lets players elsewhere join a world, over one TCP port.
//!
//! Everything is encrypted with the Noise protocol (the "IK" exchange). The
//! server's public key comes with the [`Invite`], so nobody can stand in for
//! the server, and each player has a key of their own that says who they are.
//! Once that's settled the password is checked, inside the encrypted link.
//! After that the same messages go back and forth as within one computer.

mod host;
mod invite;
mod keys;
mod link;
#[cfg(test)]
mod tests;
mod visit;

use oc_server::access::Refusal;
use serde::{Deserialize, Serialize};

pub use host::Host;
pub use invite::{Invite, local_address};
pub use keys::{KeyPair, server_key, write_private};
pub use visit::{Joined, NoEntry, visit};

/// The way of saying hello. Both ends have to have the same one to find out
/// anything else about each other, so it should never change.
const PROLOGUE: &[u8] = b"OpenCraft 1";
const NOISE: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";

/// What a player says first, encrypted to the server's key. New fields may
/// only go on the end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Greeting {
    protocol: u32,
    /// Of the game, for people to read.
    version: String,
    name: String,
}

/// And the server's answer. New fields may only go on the end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Reply {
    protocol: u32,
    version: String,
    world: String,
    wants_password: bool,
}

/// Then, if both speak the same protocol, the password...
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Login {
    password: Option<String>,
}

/// ...and whether that was good enough.
type Verdict = Result<(), Refusal>;
