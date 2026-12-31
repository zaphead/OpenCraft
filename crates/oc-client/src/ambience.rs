//! Small life around you, by the kind of island you're on or the part of the
//! stony world you're in: falling leaves, butterflies, fireflies, spores,
//! flurries, dust, embers. And the tint of its air.

use std::f64::consts::TAU;

use glam::{DVec2, DVec3, Vec3};
use oc_core::blocks::*;
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_worldgen::islands::Kind;
use oc_worldgen::stony::Area;
use oc_worldgen::surface::Below;

use crate::far::FarLand;
use crate::fx::{Drift, ItemArt, Particles, light_at};
use crate::render::{BOX_PART, BoxInstance, ModelBatch};

const BUTTERFLIES: usize = 7;
/// Nothing further from you than this stays around.
const NEAR: f64 = 26.0;

struct Butterfly {
    pos: DVec3,
    way: Vec3,
    wings: &'static str,
    clock: f32,
    turn: f32,
}

/// Below this you're in the air of the ground under the islands.
const LOW_AIR: f64 = 240.0;

/// What the air is like where you are.
#[derive(Clone, Copy)]
pub struct Air {
    /// What to multiply the haze's colour and reach by.
    pub tint: Vec3,
    pub clear: f32,
    /// How much cloud or fog dulls the sun, 0..1.
    pub dull: f32,
    /// How well you see up out of the haze when it lies low, 0..1.
    pub open: f32,
}

/// The air in a part of the stony world.
fn low_air(area: Area) -> Air {
    let air = |tint: [f32; 3], clear, dull, open| Air { tint: tint.into(), clear, dull, open };
    match area {
        // Far and clear.
        Area::Plains => air([1.04, 1.0, 0.94], 1.35, 0.0, 1.0),
        Area::Terraces => air([1.05, 1.0, 0.92], 1.05, 0.0, 1.0),
        Area::Vents => air([1.05, 1.02, 0.80], 0.55, 0.1, 0.9),
        // Its fog closes in overhead as well.
        Area::Gloom => air([0.32, 0.36, 0.40], 0.17, 0.85, 0.0),
        Area::Crater => air([1.0, 1.0, 0.96], 1.0, 0.0, 1.0),
        Area::Cracks => air([1.10, 0.96, 0.84], 0.85, 0.1, 1.0),
    }
}

/// The tint of the air over an island, and how far you see through it.
fn air(kind: Option<Kind>) -> (Vec3, f32) {
    match kind {
        Some(Kind::Wildwood) => (Vec3::new(0.95, 1.03, 0.97), 0.9),
        Some(Kind::Amberwood) => (Vec3::new(1.07, 1.0, 0.91), 1.0),
        Some(Kind::Mesa) => (Vec3::new(1.12, 1.0, 0.84), 0.95),
        Some(Kind::Frostpeaks) => (Vec3::new(0.95, 1.0, 1.07), 0.95),
        Some(Kind::Toadstool) => (Vec3::new(0.98, 0.88, 1.12), 0.75),
        Some(Kind::Crystal) => (Vec3::new(1.0, 0.96, 1.07), 1.05),
        Some(Kind::Cloud) => (Vec3::new(1.06, 0.99, 1.02), 1.1),
        Some(Kind::Meadow | Kind::Plains | Kind::Hills | Kind::Sands) | None => (Vec3::ONE, 1.0),
    }
}

/// The kind of the island whose air you're in.
pub fn kind_around(land: &FarLand, pos: DVec3) -> Option<Kind> {
    land.isles
        .iter()
        .map(|i| (i, (i.middle - pos).with_y(0.0).length() / i.radius))
        .filter(|(i, d)| *d < 1.4 && (-60.0..170.0).contains(&(pos.y - i.middle.y)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i.kind)
}

pub struct Ambience {
    air: Air,
    butterflies: Vec<Butterfly>,
    /// Fractions of a thing still owed, for each of what drifts about.
    owed: f32,
}

impl Default for Ambience {
    fn default() -> Self {
        Self { air: Air { tint: Vec3::ONE, clear: 1.0, dull: 0.0, open: 1.0 }, butterflies: Vec::new(), owed: 0.0 }
    }
}

impl Ambience {
    pub fn air(&self) -> Air {
        self.air
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, dt: f32, eye: DVec3, land: Option<&FarLand>, below: Option<&Below>, night: f32, rain: f32, cold: bool, world: &VoxelWorld, particles: &mut Particles, art: &ItemArt) {
        let green = below.is_some_and(|b| b.stony().is_none());
        // Down on green ground it's as on a green island.
        let meadow = (green && eye.y < LOW_AIR).then_some(Kind::Meadow);
        let kind = land.and_then(|l| kind_around(l, eye)).or(meadow);
        let (tint, clear) = air(kind);
        let mut to = Air { tint, clear, dull: 0.0, open: 1.0 };
        // What there's little of doesn't show.
        let shares = below.filter(|_| eye.y < LOW_AIR).map(|b| b.shares(DVec2::new(eye.x, eye.z)));
        let low = shares.filter(|s| s.iter().any(|s| *s > 0.3));
        if let Some(shares) = &shares {
            // It changes as the ground does, and the fog lies low.
            let deep = ((LOW_AIR - eye.y) / 130.0).min(1.0) as f32;
            to = Air { tint: Vec3::ONE, clear: 1.0, dull: 0.0, open: 1.0 };
            for (area, share) in Area::ALL.into_iter().zip(shares) {
                let (a, share) = (low_air(area), *share as f32 * deep);
                to.tint += (a.tint - 1.0) * share;
                to.clear += (a.clear - 1.0) * share;
                to.dull += a.dull * share;
                to.open += (a.open - 1.0) * share;
            }
        }
        let ease = 1.0 - (-dt * 0.4).exp();
        self.air.tint += (to.tint - self.air.tint) * ease;
        self.air.clear += (to.clear - self.air.clear) * ease;
        self.air.dull += (to.dull - self.air.dull) * ease;
        self.air.open += (to.open - self.air.open) * ease;
        self.butterflies(dt, eye, kind, night < 0.3 && rain < 0.1 && !cold, world, particles);

        // Leaves let go of the trees near you.
        for _ in 0..8 {
            let p = particles.near(eye + DVec3::Y * 5.0, DVec3::new(15.0, 9.0, 15.0));
            let c = p.floor().as_ivec3();
            let Some(leaf) = world.block(c).filter(|b| b.is_leaves()) else { continue };
            // Autumn ones and blossom often, the rest hardly ever.
            let often = match leaf {
                AMBER_LEAVES | SCARLET_LEAVES | GOLDEN_LEAVES => 34.0,
                b if b.is_turned() => 34.0,
                BLOSSOM_LEAVES => 22.0,
                NEEDLES | SNOWY_NEEDLES => 0.0,
                _ => 1.5,
            };
            if world.block(c - glam::IVec3::Y) == Some(AIR) && particles.chance(often * dt) {
                particles.drift(p.with_y(c.y as f64 - 0.05), Drift::Leaf, art.faces(leaf)[2]);
            }
        }

        let day = 1.0 - night;
        // What drifts, how many a second, and what it looks like.
        let here = low.map(|s| Area::ALL.into_iter().zip(s).max_by(|a, b| a.1.total_cmp(&b.1)).expect("six areas").0);
        let (what, rate, layer) = match (here, kind) {
            (Some(Area::Plains | Area::Crater), _) => (Drift::Dust, 26.0, art.faces(CRACKED_EARTH)[0]),
            (Some(Area::Terraces), _) => (Drift::Dust, 10.0, art.faces(DRY_ROCK)[0]),
            (Some(Area::Vents), _) => (Drift::Wisp, 9.0, art.extra("spray")),
            (Some(Area::Gloom), _) => (Drift::Spore, 8.0, art.faces(VERDANT_CRYSTAL)[0]),
            (Some(Area::Cracks), _) if eye.y < 8.0 => (Drift::Ember, 9.0, art.extra("spark")),
            (Some(Area::Cracks), _) => (Drift::Dust, 10.0, art.faces(DRY_ROCK)[0]),
            (None, None) => return,
            (None, Some(kind)) => match kind {
            Kind::Frostpeaks => (Drift::Flake, 55.0, art.faces(SNOW)[0]),
            Kind::Toadstool => (Drift::Spore, 9.0, art.faces(GLOWCAP)[0]),
            Kind::Crystal => (Drift::Glint, 5.0, art.faces(DAWN_QUARTZ)[0]),
            Kind::Mesa => (Drift::Sand, 7.0 * day, art.faces(RED_SAND)[0]),
            Kind::Cloud => (Drift::Wisp, 7.0, art.extra("spray")),
            Kind::Meadow | Kind::Plains | Kind::Hills | Kind::Wildwood | Kind::Amberwood if night > 0.6 && rain < 0.1 && !cold => (Drift::Firefly, 11.0, art.extra("spark")),
            _ => return,
            },
        };
        self.owed += rate * dt;
        while self.owed >= 1.0 {
            self.owed -= 1.0;
            let size = if what == Drift::Flake { DVec3::new(18.0, 9.0, 18.0) } else { DVec3::new(13.0, 4.0, 13.0) };
            let p = particles.near(eye + DVec3::Y * if what == Drift::Flake { 4.0 } else { 0.0 }, size);
            let c = p.floor().as_ivec3();
            let open = world.block(c).is_some_and(|b| matches!(b, AIR | BAD_AIR));
            // Over land, and out in the open for what falls from the sky.
            let over = (1..9).any(|d| world.block(c - glam::IVec3::Y * d).is_some_and(|b| b.def().solid));
            let sky = world.light(c).is_some_and(|l| oc_core::light_sky(l) >= 14);
            if open && (over || what == Drift::Flake) && (sky || matches!(what, Drift::Spore | Drift::Firefly | Drift::Ember)) {
                particles.drift(p, what, layer);
            }
        }
    }

    fn butterflies(&mut self, dt: f32, eye: DVec3, kind: Option<Kind>, fair: bool, world: &VoxelWorld, rng: &mut Particles) {
        let wings: &[&str] = match kind {
            Some(Kind::Meadow | Kind::Plains) => &["wing_blue", "wing_gold", "feathers"],
            Some(Kind::Amberwood | Kind::Wildwood) => &["wing_gold", "comb"],
            Some(Kind::Cloud | Kind::Crystal) => &["wing_blue", "feathers"],
            _ => &[],
        };
        self.butterflies.retain(|b| b.pos.distance(eye) < NEAR);
        if fair && !wings.is_empty() && self.butterflies.len() < BUTTERFLIES && rng.chance(dt * 3.0) {
            let p = rng.near(eye, DVec3::new(12.0, 3.0, 12.0));
            let c = p.floor().as_ivec3();
            let low = (1..4).any(|d| world.block(c - glam::IVec3::Y * d).is_some_and(|b| b.is_turf() || b.is_cloud()));
            if low && p.distance(eye) > 4.0 && world.block(c) == Some(AIR) {
                let pick = (rng.unit() * wings.len() as f32) as usize;
                self.butterflies.push(Butterfly { pos: p, way: Vec3::X, wings: wings[pick.min(wings.len() - 1)], clock: rng.unit() * 9.0, turn: 0.0 });
            }
        }
        if !fair && rng.chance(dt * 0.5) {
            self.butterflies.pop();
        }
        for b in &mut self.butterflies {
            b.clock += dt;
            b.turn -= dt;
            let blocked = |p: DVec3| world.block(p.floor().as_ivec3()).is_none_or(|b| b.def().solid || b.is_water());
            if b.turn <= 0.0 || blocked(b.pos + b.way.as_dvec3() * 0.6) {
                b.turn = 0.5 + rng.unit() * 1.4;
                let a = rng.unit() * TAU as f32;
                // Keeps to within a few blocks of the ground, and off you.
                let high = (1..4).all(|d| !blocked(b.pos - DVec3::Y * d as f64));
                let away = (b.pos - eye).as_vec3().with_y(0.0);
                let shy = if away.length() < 2.5 { away.normalize_or_zero() * 2.0 } else { Vec3::ZERO };
                b.way = Vec3::new(a.cos(), if high { -0.6 } else { rng.unit() * 0.9 - 0.25 }, a.sin()) * 1.1 + shy;
            }
            let bob = (b.clock * 7.0).sin() * 0.5;
            let next = b.pos + ((b.way + Vec3::Y * bob) * dt).as_dvec3();
            if !blocked(next) {
                b.pos = next;
            }
        }
    }

    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3) {
        for b in &self.butterflies {
            let along = b.way.with_y(0.0).normalize_or(Vec3::X);
            let side = along.cross(Vec3::Y);
            let light = light_at(world, b.pos);
            let at = (b.pos - eye).as_vec3();
            let flap = (b.clock * 17.0).sin() * 1.05 + 0.25;
            let layer = art.extra(b.wings) as u32;
            let tex = |layer: u32| [BOX_PART, layer | layer << 10 | layer << 20, 2 | 1 << 6 | 3 << 12, 0];
            for s in [1.0f32, -1.0] {
                let out_way = side * s * flap.cos() + Vec3::Y * flap.sin();
                let normal = along.cross(out_way) * -s;
                out.boxes.push(BoxInstance::new(at + out_way * 0.095, [along * 0.08, normal * 0.006, out_way * 0.09 * s], light, tex(layer)));
            }
            out.boxes.push(BoxInstance::new(at, [along * 0.09, Vec3::Y * 0.014, side * 0.014], light, tex(art.extra("dark") as u32)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::far::FarIsle;
    use std::sync::Arc;

    use oc_core::light::LightChanges;
    use oc_core::{BlockStorage, LightStorage, pack_light, CHUNK_AREA, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, local_index};

    /// A flat place at y 0 with a roof of leaves over part of it.
    fn place(ground: oc_core::BlockId, leaves: oc_core::BlockId) -> VoxelWorld {
        let mut w = VoxelWorld::new();
        let dark = || Arc::new(LightStorage::Uniform(0));
        let lit = || Arc::new(LightStorage::Uniform(pack_light(15, [0; 3])));
        for (x, z) in (-2..2).flat_map(|z| (-2..2).map(move |x| (x, z))) {
            let mut above = vec![AIR; CHUNK_VOLUME];
            for i in 0..CHUNK_AREA as i32 {
                above[local_index(i % CHUNK_SIZE, 7, i / CHUNK_SIZE)] = if z >= 0 { leaves } else { AIR };
            }
            let changes = &mut LightChanges::new();
            w.insert_chunk(ChunkPos::new(x, -1, z), Arc::new(BlockStorage::Uniform(ground)), dark(), changes);
            w.insert_chunk(ChunkPos::new(x, 0, z), Arc::new(BlockStorage::from_dense(&above)), lit(), changes);
        }
        w
    }

    fn after(secs: f32, kind: Kind, night: f32, world: &VoxelWorld) -> (usize, usize) {
        let isle = FarIsle { middle: DVec3::ZERO, radius: 200.0, kind };
        let land = FarLand { isles: vec![isle], ..Default::default() };
        let (mut a, mut p) = (Ambience::default(), Particles::default());
        for _ in 0..(secs * 60.0) as usize {
            a.update(1.0 / 60.0, DVec3::new(0.5, 1.6, 0.5), Some(&land), None, night, 0.0, false, world, &mut p, &ItemArt::default());
            p.update(1.0 / 60.0, world);
        }
        (p.len(), a.butterflies.len())
    }

    #[test]
    fn each_kind_of_island_has_its_own_small_life() {
        let grass = place(GRASS, AIR);
        let (motes, butterflies) = after(20.0, Kind::Meadow, 0.0, &grass);
        assert!(motes == 0 && butterflies >= 3, "a meadow by day: {motes} and {butterflies} butterflies");
        let (flies, butterflies) = after(20.0, Kind::Meadow, 1.0, &grass);
        assert!((8..60).contains(&flies) && butterflies == 0, "by night: {flies} fireflies");
        let (leaves, _) = after(20.0, Kind::Amberwood, 0.0, &place(LEAF_LITTER, AMBER_LEAVES));
        assert!((4..60).contains(&leaves), "{leaves} falling leaves");
        let (spores, _) = after(20.0, Kind::Toadstool, 0.0, &place(SPORE_TURF, AIR));
        assert!((15..120).contains(&spores), "{spores} spores");
    }
}
