//! Shows players to each other.

use oc_core::ItemId;
use oc_protocol::{BodyPose, PlayerId, ServerMsg};

use crate::Server;

/// How far off other players are shown, in blocks: a little further off than
/// they can be made out.
const RANGE: f64 = 192.0;

/// How a player was last shown to the others.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Shown {
    pose: BodyPose,
    held: Option<ItemId>,
}

impl Server {
    /// Called once a tick.
    pub(crate) fn sync_bodies(&mut self) {
        if self.clients.len() < 2 && self.clients.iter().all(|c| c.known_bodies.is_empty()) {
            return;
        }
        struct Body {
            id: PlayerId,
            name: String,
            now: Shown,
            moved: bool,
            swapped: bool,
            hidden: bool,
        }
        let bodies: Vec<Body> = self
            .clients
            .iter_mut()
            .map(|c| {
                let now = Shown { pose: BodyPose::new(&c.state, c.yaw, c.pitch), held: c.inv.held().map(|s| s.item) };
                let before = std::mem::replace(&mut c.shown, now);
                Body {
                    id: c.id,
                    name: c.name.clone(),
                    now,
                    moved: now.pose != before.pose,
                    swapped: now.held != before.held,
                    hidden: c.state.is_spectator() || c.disconnected,
                }
            })
            .collect();
        for c in &mut self.clients {
            let mut moves = Vec::new();
            let me = c.id;
            for b in bodies.iter().filter(|b| b.id != me) {
                let near = !b.hidden && b.now.pose.pos.distance_squared(c.state.pos) < RANGE * RANGE;
                match (near, c.known_bodies.contains(&b.id)) {
                    (true, false) => {
                        c.known_bodies.insert(b.id);
                        c.send(ServerMsg::BodySpawn { id: b.id, name: b.name.clone(), held: b.now.held, pose: b.now.pose });
                    }
                    (true, true) => {
                        if b.moved {
                            moves.push((b.id, b.now.pose));
                        }
                        if b.swapped {
                            c.send(ServerMsg::BodyHeld { id: b.id, held: b.now.held });
                        }
                    }
                    (false, true) => {
                        c.known_bodies.remove(&b.id);
                        c.send(ServerMsg::BodyGone { id: b.id });
                    }
                    (false, false) => {}
                }
            }
            if !moves.is_empty() {
                c.send(ServerMsg::BodyMoves(moves));
            }
        }
    }

    pub(crate) fn show_swing(&mut self, ci: usize) {
        let id = self.clients[ci].id;
        self.tell_onlookers(id, ServerMsg::BodySwing { id });
    }

    pub(crate) fn show_hurt(&mut self, ci: usize) {
        let id = self.clients[ci].id;
        self.tell_onlookers(id, ServerMsg::BodyHurt { id });
    }

    fn tell_onlookers(&mut self, id: PlayerId, msg: ServerMsg) {
        for c in self.clients.iter_mut().filter(|c| c.known_bodies.contains(&id)) {
            c.send(msg.clone());
        }
    }

    pub(crate) fn body_gone(&mut self, id: PlayerId) {
        for c in &mut self.clients {
            if c.known_bodies.remove(&id) {
                c.send(ServerMsg::BodyGone { id });
            }
        }
    }
}
