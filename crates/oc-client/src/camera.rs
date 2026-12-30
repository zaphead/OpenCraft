//! Camera modes: first person, an over-the-shoulder third person built for
//! actually playing (the crosshair stays true, see `aim_dir`), and a front
//! view. Third-person cameras slide in when terrain gets between them and
//! the player, and ease back out.

use std::f64::consts::PI;

use glam::DVec3;
use oc_core::raycast::raycast;
use oc_core::world::BlockAccess;

use crate::render::Camera;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CameraMode {
    #[default]
    FirstPerson,
    /// Behind the player, over a shoulder.
    Shoulder,
    /// In front of the player, looking back at them.
    Front,
}

impl CameraMode {
    pub fn next(self) -> Self {
        match self {
            CameraMode::FirstPerson => CameraMode::Shoulder,
            CameraMode::Shoulder => CameraMode::Front,
            CameraMode::Front => CameraMode::FirstPerson,
        }
    }

    /// Parses `first`, `shoulder` or `front`.
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "first" | "first-person" => Some(CameraMode::FirstPerson),
            "shoulder" | "third" | "back" => Some(CameraMode::Shoulder),
            "front" => Some(CameraMode::Front),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CameraMode::FirstPerson => "First person",
            CameraMode::Shoulder => "Over the shoulder",
            CameraMode::Front => "Front view",
        }
    }
}

/// Distance behind the head.
const SHOULDER_DIST: f64 = 3.1;
/// Sideways offset to the shoulder.
const SHOULDER_SIDE: f64 = 0.72;
const SHOULDER_RAISE: f64 = 0.38;
const FRONT_DIST: f64 = 3.0;
/// The camera is treated as a ball this big, so it never shows the inside
/// of a block at the edge of the screen.
const RADIUS: f64 = 0.22;
/// Closer than this, the body hides so the camera doesn't sit inside it.
const HIDE_BODY_WITHIN: f64 = 0.55;

pub struct CameraRig {
    pub mode: CameraMode,
    /// +1 for the right shoulder, -1 for the left.
    shoulder: f64,
    side: f64,
    dist: f64,
}

impl Default for CameraRig {
    fn default() -> Self {
        Self { mode: CameraMode::FirstPerson, shoulder: 1.0, side: 1.0, dist: 0.0 }
    }
}

/// The view for this frame.
#[derive(Clone, Copy)]
pub struct View {
    pub camera: Camera,
    /// The player's own body should be drawn.
    pub body_visible: bool,
}

pub fn look_dir(yaw: f32, pitch: f32) -> DVec3 {
    Camera { pos: DVec3::ZERO, yaw, pitch, fov_y: 1.0 }.forward().as_dvec3()
}

fn approach(current: f64, target: f64, rate: f64, dt: f64) -> f64 {
    current + (target - current) * (1.0 - (-rate * dt).exp())
}

/// How far a camera ball can move from `from` along `dir` (normalised)
/// before touching a solid block, up to `max`.
fn clearance(world: &impl BlockAccess, from: DVec3, dir: DVec3, max: f64) -> f64 {
    let side = dir.cross(DVec3::Y).normalize_or(DVec3::X);
    let up = side.cross(dir).normalize_or(DVec3::Y);
    let solid = |p: DVec3| world.block(p.floor().as_ivec3()).is_some_and(|b| b.def().solid);
    let mut best = max;
    for offset in [DVec3::ZERO, side * RADIUS, -side * RADIUS, up * RADIUS, -up * RADIUS] {
        let o = from + offset;
        // A probe that starts inside a wall says nothing about the path.
        if offset != DVec3::ZERO && solid(o) {
            continue;
        }
        if let Some(hit) = raycast(world, o, dir, max + RADIUS, |b| b.def().solid) {
            best = best.min(hit.distance - RADIUS);
        }
    }
    best.max(0.0)
}

/// How far a held light stays from the face of a block it would poke into.
const LIGHT_MARGIN: f64 = 0.2;

/// Where a light carried from `from` (the eyes) to `to` (the hand) can
/// shine from: `to` itself, or, when the hand pokes into a wall, the open
/// point just short of it. A light inside a block would be shadowed by
/// that block for every surface it reaches.
pub fn open_point(world: &impl BlockAccess, from: DVec3, to: DVec3) -> DVec3 {
    let v = to - from;
    let len = v.length();
    if len < 1e-6 {
        return to;
    }
    let blocks = |b: oc_core::BlockId| {
        let d = b.def();
        matches!(d.shape, oc_core::block::Shape::Cube) && d.opacity > 0
    };
    // Eyes already inside a block (a teleport into a wall): there is no
    // open path to judge by, so leave the light in the hand.
    if world.block(from.floor().as_ivec3()).is_some_and(blocks) {
        return to;
    }
    match raycast(world, from, v, len + LIGHT_MARGIN, blocks) {
        Some(hit) => from + v / len * (hit.distance - LIGHT_MARGIN).clamp(0.0, len),
        None => to,
    }
}

impl CameraRig {
    pub fn cycle(&mut self) {
        self.mode = self.mode.next();
        // Start a new third-person view close in, so it glides out.
        self.dist = 0.0;
    }

    pub fn swap_shoulder(&mut self) {
        self.shoulder = -self.shoulder;
    }

    /// Places the camera for a player whose eyes are at `eye`. `collide`
    /// keeps it out of terrain (off for spectators, who fly through walls).
    pub fn update(&mut self, dt: f64, eye: DVec3, yaw: f32, pitch: f32, fov_y: f32, world: &impl BlockAccess, collide: bool) -> View {
        let fwd = look_dir(yaw, pitch);
        let clear = |from: DVec3, dir: DVec3, max: f64| if collide { clearance(world, from, dir, max) } else { max };
        // Slides in at once, out gently.
        let settle = |allowed: f64, dist: &mut f64| {
            *dist = if allowed < *dist { allowed } else { approach(*dist, allowed, 5.0, dt) };
        };
        self.side = approach(self.side, self.shoulder, 10.0, dt);
        match self.mode {
            CameraMode::FirstPerson => View { camera: Camera { pos: eye, yaw, pitch, fov_y }, body_visible: false },
            CameraMode::Shoulder => {
                let right = DVec3::new(yaw.cos() as f64, 0.0, -yaw.sin() as f64);
                let to_shoulder = right * (SHOULDER_SIDE * self.side) + DVec3::Y * SHOULDER_RAISE;
                let len = to_shoulder.length();
                let shoulder = eye + to_shoulder * (clear(eye, to_shoulder / len, len) / len);
                let mut dist = self.dist;
                settle(clear(shoulder, -fwd, SHOULDER_DIST), &mut dist);
                self.dist = dist;
                let pos = shoulder - fwd * dist;
                View { camera: Camera { pos, yaw, pitch, fov_y }, body_visible: pos.distance(eye) > HIDE_BODY_WITHIN }
            }
            CameraMode::Front => {
                let mut dist = self.dist;
                settle(clear(eye, fwd, FRONT_DIST), &mut dist);
                self.dist = dist;
                let pos = eye + fwd * dist;
                let back_yaw = (yaw as f64 + PI) as f32;
                View { camera: Camera { pos, yaw: back_yaw, pitch: -pitch, fov_y }, body_visible: dist > HIDE_BODY_WITHIN }
            }
        }
    }
}

/// Over the shoulder, the crosshair marks where the camera looks, not where
/// the eyes do. Finds what the crosshair is on (ignoring anything between
/// the camera and the player) and returns the direction from the eyes to
/// it, so reach and line of sight stay the eyes' own.
pub fn aim_dir(world: &impl BlockAccess, eye: DVec3, cam: DVec3, cam_fwd: DVec3, pick: impl Fn(oc_core::BlockId) -> bool) -> DVec3 {
    const FAR: f64 = 96.0;
    let start = cam + cam_fwd * (eye - cam).dot(cam_fwd).max(0.0);
    let aim = match raycast(world, start, cam_fwd, FAR, pick) {
        Some(hit) => start + cam_fwd * (hit.distance + 0.02),
        None => start + cam_fwd * FAR,
    };
    (aim - eye).normalize_or(cam_fwd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::IVec3;
    use oc_core::BlockId;
    use std::collections::HashMap;

    struct Blocks(HashMap<IVec3, BlockId>);

    impl BlockAccess for Blocks {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(*self.0.get(&p).unwrap_or(&oc_core::blocks::AIR))
        }
    }

    fn empty() -> Blocks {
        Blocks(HashMap::new())
    }

    fn settle(rig: &mut CameraRig, world: &Blocks, eye: DVec3, yaw: f32, pitch: f32) -> View {
        let mut v = rig.update(0.0, eye, yaw, pitch, 1.0, world, true);
        for _ in 0..200 {
            v = rig.update(0.05, eye, yaw, pitch, 1.0, world, true);
        }
        v
    }

    #[test]
    fn held_light_stays_out_of_walls() {
        let stone = oc_core::blocks::STONE;
        let world = Blocks(HashMap::from([(IVec3::new(0, 10, -1), stone)]));
        let eye = DVec3::new(0.5, 10.5, 0.4);
        // Hand 0.8 ahead would sit inside the stone at z in [-1, 0].
        let p = open_point(&world, eye, eye - DVec3::Z * 0.8);
        assert!(world.block(p.floor().as_ivec3()) == Some(oc_core::blocks::AIR), "{p}");
        assert!((p.z - LIGHT_MARGIN).abs() < 1e-6, "{p}");
        // In the open it stays in the hand.
        let free = eye + DVec3::Z * 0.8;
        assert_eq!(open_point(&world, eye, free), free);
        // From inside a block there is nothing to judge by.
        let buried = DVec3::new(0.5, 10.5, -0.5);
        assert_eq!(open_point(&world, buried, buried + DVec3::Z * 0.8), buried + DVec3::Z * 0.8);
    }

    #[test]
    fn shoulder_camera_sits_behind_and_to_the_right() {
        let mut rig = CameraRig { mode: CameraMode::Shoulder, ..Default::default() };
        let eye = DVec3::new(0.5, 10.0, 0.5);
        // Looking along -Z: behind is +Z, right is +X.
        let v = settle(&mut rig, &empty(), eye, 0.0, 0.0);
        let d = v.camera.pos - eye;
        assert!((d.z - SHOULDER_DIST).abs() < 0.01 && (d.x - SHOULDER_SIDE).abs() < 0.01, "{d}");
        assert!(v.body_visible);
        rig.swap_shoulder();
        let v = settle(&mut rig, &empty(), eye, 0.0, 0.0);
        assert!(((v.camera.pos - eye).x + SHOULDER_SIDE).abs() < 0.01);
    }

    #[test]
    fn walls_pull_the_camera_in() {
        let mut rig = CameraRig { mode: CameraMode::Shoulder, ..Default::default() };
        let eye = DVec3::new(0.5, 10.0, 0.5);
        // A wall two blocks behind the player.
        let mut map = HashMap::new();
        for x in -3..4 {
            for y in 7..14 {
                map.insert(IVec3::new(x, y, 2), oc_core::blocks::STONE);
            }
        }
        let v = settle(&mut rig, &Blocks(map), eye, 0.0, 0.0);
        assert!(v.camera.pos.z <= 2.0 - RADIUS + 1e-6, "{}", v.camera.pos);
    }

    #[test]
    fn crosshair_aim_converges_on_what_the_camera_sees() {
        let eye = DVec3::new(0.5, 10.0, 0.5);
        // Right of the eyes' own line of sight, but on the camera's.
        let target = IVec3::new(1, 10, -4);
        let mut map = HashMap::new();
        map.insert(target, oc_core::blocks::STONE);
        let world = Blocks(map);
        let pick = |b: BlockId| b != oc_core::blocks::AIR;
        let mut rig = CameraRig { mode: CameraMode::Shoulder, ..Default::default() };
        let v = settle(&mut rig, &world, eye, 0.0, 0.0);
        let fwd = look_dir(0.0, 0.0);
        assert!(raycast(&world, eye, fwd, 5.0, pick).is_none(), "the eyes alone miss it");
        let dir = aim_dir(&world, eye, v.camera.pos, fwd, pick);
        assert_eq!(raycast(&world, eye, dir, 5.0, pick).map(|h| h.block), Some(target));
    }
}
