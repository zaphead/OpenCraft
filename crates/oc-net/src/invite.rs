//! What a friend needs to find a server and be sure it's the right one, as a
//! line of text: `play.example.com:4747/<the server's public key>`.

use std::fmt;
use std::net::UdpSocket;
use std::str::FromStr;

use oc_server::access::{DEFAULT_PORT, Key};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    pub host: String,
    pub port: u16,
    pub key: Key,
}

/// Safe in links, and nothing in it ends a word when double-clicked but "-".
const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

impl fmt::Display for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.host.contains(':') {
            true => write!(f, "[{}]", self.host)?,
            false => write!(f, "{}", self.host)?,
        }
        write!(f, ":{}/", self.port)?;
        for three in self.key.chunks(3) {
            let n = three.iter().fold(0u32, |n, b| n << 8 | *b as u32) << (8 * (3 - three.len()));
            for i in 0..=three.len() {
                write!(f, "{}", DIGITS[(n >> (18 - 6 * i)) as usize & 63] as char)?;
            }
        }
        Ok(())
    }
}

impl FromStr for Invite {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        let (place, key) = s.rsplit_once('/').ok_or("That isn't a whole invite: the part after the slash is missing")?;
        let mut bits = 0u32;
        let mut n = 0;
        let mut bytes = Vec::new();
        for c in key.bytes() {
            let d = DIGITS.iter().position(|d| *d == c).ok_or("That isn't an invite: the part after the slash has something odd in it")?;
            bits = bits << 6 | d as u32;
            n += 6;
            if n >= 8 {
                n -= 8;
                bytes.push((bits >> n) as u8);
            }
        }
        let key: Key = bytes.try_into().map_err(|_| "That isn't a whole invite: some of its end is missing")?;
        let (host, port) = match place.strip_prefix('[').and_then(|p| p.split_once(']')) {
            Some((host, rest)) => (host, rest.strip_prefix(':')),
            None => place.split_once(':').map_or((place, None), |(h, p)| (h, Some(p))),
        };
        let port = port.map_or(Ok(DEFAULT_PORT), |p| p.parse().map_err(|_| "The port in that invite isn't a number"))?;
        if host.is_empty() {
            return Err("That invite doesn't say where the server is".into());
        }
        Ok(Self { host: host.to_string(), port, key })
    }
}

/// What this computer is called on the network it's in.
pub fn local_address() -> Option<String> {
    // Nothing is sent: this only asks which way it would go.
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:53").ok()?;
    Some(s.local_addr().ok()?.ip().to_string()).filter(|a| a != "0.0.0.0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invites_survive_being_copied_about() {
        for (host, text) in [("play.example.com", "play.example.com:4747/"), ("2001:db8::7", "[2001:db8::7]:4747/"), ("10.0.0.2", "10.0.0.2:4747/")] {
            let i = Invite { host: host.into(), port: 4747, key: std::array::from_fn(|i| (i * 37 + 200) as u8) };
            let s = i.to_string();
            assert!(s.starts_with(text) && s.len() == text.len() + 43, "{s}");
            assert_eq!(s.parse(), Ok(i.clone()));
            assert_eq!(format!("  {}\n {} ", &s[..20], &s[20..]).parse(), Ok(i));
        }
    }

    #[test]
    fn half_an_invite_says_whats_wrong() {
        let s = Invite { host: "a".into(), port: 1, key: [9; 32] }.to_string();
        for bad in ["", "example.com", &s[..s.len() - 3], &format!("{s}xx"), &s.replace("a:", ":"), &s.replace(":1/", ":banana/"), &s.replace("CQ", "C!")] {
            assert!(bad.parse::<Invite>().is_err(), "{bad}");
        }
    }
}
