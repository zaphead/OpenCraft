//! Client-side visuals for gameplay: dropped items, pickup animations,
//! block particles, crack overlays, and item icons for the UI.

use std::time::Instant;

use glam::{DVec3, IVec3, Vec3};
use oc_core::item::ItemKind;
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, ItemId, ItemStack};
use oc_protocol::EntityId;
use rustc_hash::FxHashMap;

use crate::render::textures::{CRACK_NAMES, CRACK_STAGES, TextureSet};
use crate::render::ui::UiBatch;
use crate::render::{MODEL_BILLBOARD, MODEL_CUBE, MODEL_SPRITE, ModelBatch, ModelInstance};

/// Texture layers for drawing blocks and items outside the terrain mesh.
#[derive(Clone, Default)]
pub struct ItemArt {
    /// Per block: top, bottom, side.
    pub block_faces: Vec<[u16; 3]>,
    /// Per item: its sprite layer (block items use their faces instead).
    pub sprites: Vec<u16>,
    pub cracks: [u16; CRACK_STAGES],
    /// First of the player skin's 16 layers.
    pub skin: u16,
}

impl ItemArt {
    pub fn new(t: &TextureSet) -> Self {
        let block_faces = BlockId::all()
            .map(|b| {
                let f = &b.def().textures;
                [t.layer(f.top), t.layer(f.bottom), t.layer(f.side)]
            })
            .collect();
        let sprites = ItemId::all()
            .map(|i| match i.def().kind {
                ItemKind::Block => 0,
                _ => t.layer(i.def().texture),
            })
            .collect();
        Self { block_faces, sprites, cracks: CRACK_NAMES.map(|n| t.layer(n)), skin: t.layer("skin_0") }
    }

    pub fn faces(&self, b: BlockId) -> [u16; 3] {
        self.block_faces.get(b.0 as usize).copied().unwrap_or_default()
    }

    pub fn sprite(&self, i: ItemId) -> u16 {
        self.sprites.get(i.0 as usize).copied().unwrap_or_default()
    }

    /// Draws an item icon filling `size`: block items as small isometric
    /// cubes, everything else as its flat sprite.
    pub fn icon(&self, ui: &mut UiBatch, x: f32, y: f32, size: f32, item: ItemId, alpha: u8) {
        match item.block() {
            Some(b) => {
                let [top, _, side] = self.faces(b);
                let (cx, s) = (x + size / 2.0, size);
                let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
                // Top, left and right faces of a cube seen from above.
                ui.textured_quad(
                    [[cx, y], [x + s, y + s * 0.25], [cx, y + s * 0.5], [x, y + s * 0.25]],
                    uv,
                    [255, 255, 255, alpha],
                    top,
                );
                ui.textured_quad(
                    [[x, y + s * 0.25], [cx, y + s * 0.5], [cx, y + s], [x, y + s * 0.75]],
                    uv,
                    [200, 200, 200, alpha],
                    side,
                );
                ui.textured_quad(
                    [[cx, y + s * 0.5], [x + s, y + s * 0.25], [x + s, y + s * 0.75], [cx, y + s]],
                    uv,
                    [158, 158, 158, alpha],
                    side,
                );
            }
            None => ui.icon(x, y, size, self.sprite(item), [255, 255, 255, alpha]),
        }
    }

    /// An item icon with its stack size and durability bar.
    pub fn stack(&self, ui: &mut UiBatch, x: f32, y: f32, size: f32, s: f32, stack: &ItemStack) {
        self.icon(ui, x, y, size, stack.item, 255);
        if let Some(tool) = stack.item.tool()
            && stack.damage > 0
        {
            let left = 1.0 - stack.damage as f32 / tool.durability as f32;
            let (bx, by, bw) = (x + s, y + size - 2.0 * s, size - 2.0 * s);
            ui.rect(bx, by, bw, 2.0 * s, [16, 16, 16, 255]);
            let color = [((1.0 - left) * 255.0) as u8, (left * 230.0) as u8 + 25, 40, 255];
            ui.rect(bx, by, (bw * left).max(s), s, color);
        }
        if stack.count > 1 {
            // Small digits tucked into the corner, so neighbours don't touch.
            let ts = (s * 0.75).max(1.0);
            let text = stack.count.to_string();
            let tw = UiBatch::text_width(&text, ts);
            ui.label(x + size - tw + ts * 0.5, y + size - 6.5 * ts, ts, [255, 255, 255, 255], &text);
        }
    }
}

/// Light at a world position, packed for a model instance.
pub fn light_at(world: &VoxelWorld, p: DVec3) -> u32 {
    world.light(p.floor().as_ivec3()).unwrap_or(oc_core::pack_light(15, [0, 0, 0])) as u32
}

// ----------------------------------------------------------------------------
// Dropped items
// ----------------------------------------------------------------------------

struct DroppedItem {
    stack: ItemStack,
    /// Latest position from the server.
    target: DVec3,
    /// Smoothed position drawn.
    pos: DVec3,
    born: Instant,
    phase: f32,
}

struct Pickup {
    stack: ItemStack,
    from: DVec3,
    started: Instant,
}

const PICKUP_SECS: f32 = 0.18;

#[derive(Default)]
pub struct DroppedItems {
    items: FxHashMap<EntityId, DroppedItem>,
    pickups: Vec<Pickup>,
}

impl DroppedItems {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn spawn(&mut self, id: EntityId, stack: ItemStack, pos: DVec3) {
        match self.items.get_mut(&id) {
            // A re-spawn updates the stack (merges, partial pickups).
            Some(e) => {
                e.stack = stack;
                e.target = pos;
            }
            None => {
                let phase = (id.wrapping_mul(0x9E37_79B9) % 628) as f32 / 100.0;
                self.items.insert(id, DroppedItem { stack, target: pos, pos, born: Instant::now(), phase });
            }
        }
    }

    pub fn moved(&mut self, id: EntityId, pos: DVec3) {
        if let Some(e) = self.items.get_mut(&id) {
            e.target = pos;
        }
    }

    /// Removes an item; if we collected it, it flies to us first.
    pub fn remove(&mut self, id: EntityId, collected_by_me: bool) {
        if let Some(e) = self.items.remove(&id)
            && collected_by_me
        {
            self.pickups.push(Pickup { stack: e.stack, from: e.pos, started: Instant::now() });
        }
    }

    pub fn update(&mut self, dt: f32) {
        // Server updates arrive at 20 Hz; ease towards them.
        let k = 1.0 - (-dt as f64 * 18.0).exp();
        for e in self.items.values_mut() {
            if e.pos.distance_squared(e.target) > 64.0 {
                e.pos = e.target;
            } else {
                e.pos += (e.target - e.pos) * k;
            }
        }
        self.pickups.retain(|p| p.started.elapsed().as_secs_f32() < PICKUP_SECS);
    }

    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3, collector: DVec3) {
        let now = Instant::now();
        for e in self.items.values() {
            let age = (now - e.born).as_secs_f32();
            let bob = ((age * 2.6 + e.phase).sin() * 0.5 + 0.5) * 0.12 + 0.04;
            let rot = age * 1.7 + e.phase;
            push_item(out, art, &e.stack, e.pos + DVec3::Y * bob as f64, rot, 1.0, light_at(world, e.pos), eye);
        }
        for p in &self.pickups {
            let t = (p.started.elapsed().as_secs_f32() / PICKUP_SECS).clamp(0.0, 1.0);
            let ease = t * t;
            let pos = p.from.lerp(collector, ease as f64);
            push_item(out, art, &p.stack, pos, t * 4.0, 1.0 - 0.6 * t, light_at(world, pos), eye);
        }
    }
}

/// A dropped stack as a few small spinning cubes or a turning sprite.
fn push_item(out: &mut ModelBatch, art: &ItemArt, stack: &ItemStack, pos: DVec3, rot: f32, scale: f32, light: u32, eye: DVec3) {
    let copies = match stack.count {
        0..=1 => 1,
        2..=16 => 2,
        _ => 3,
    };
    for k in 0..copies {
        let offset = DVec3::new(k as f64 * 0.07, k as f64 * 0.05, -(k as f64) * 0.06);
        match stack.item.block() {
            Some(b) => {
                let [top, bottom, side] = art.faces(b);
                let half = 0.125 * scale;
                let center = (pos + offset + DVec3::Y * half as f64 - eye).as_vec3();
                out.cubes.push(ModelInstance {
                    center: center.to_array(),
                    size: half,
                    rot,
                    kind: MODEL_CUBE,
                    layers: ModelInstance::pack_layers(top, bottom, side),
                    light,
                    uv_rect: [0.0, 0.0, 1.0, 1.0],
                });
            }
            None => {
                let half = 0.22 * scale;
                let center = (pos + offset + DVec3::Y * half as f64 - eye).as_vec3();
                let layer = art.sprite(stack.item);
                out.sprites.push(ModelInstance {
                    center: center.to_array(),
                    size: half,
                    rot,
                    kind: MODEL_SPRITE,
                    layers: ModelInstance::pack_layers(layer, layer, layer),
                    light,
                    uv_rect: [0.0, 0.0, 1.0, 1.0],
                });
            }
        }
    }
}

/// Crack overlay for a block being mined (`stage` 0..=9).
pub fn push_crack(out: &mut ModelBatch, art: &ItemArt, pos: IVec3, stage: u8, eye: DVec3) {
    let layer = art.cracks[(stage as usize).min(CRACK_STAGES - 1)];
    let center = (pos.as_dvec3() + DVec3::splat(0.5) - eye).as_vec3();
    out.cracks.push(ModelInstance {
        center: center.to_array(),
        size: 0.5025,
        rot: 0.0,
        kind: MODEL_CUBE,
        layers: ModelInstance::pack_layers(layer, layer, layer),
        light: 0,
        uv_rect: [0.0, 0.0, 1.0, 1.0],
    });
}

// ----------------------------------------------------------------------------
// Particles
// ----------------------------------------------------------------------------

struct Particle {
    pos: DVec3,
    vel: Vec3,
    age: f32,
    life: f32,
    size: f32,
    layer: u16,
    uv: [f32; 4],
}

const MAX_PARTICLES: usize = 4096;
const GRAVITY: f32 = 16.0;

pub struct Particles {
    list: Vec<Particle>,
    rng: u64,
}

impl Default for Particles {
    fn default() -> Self {
        Self { list: Vec::new(), rng: 0x2545_F491_4F6C_DD1D }
    }
}

impl Particles {
    pub fn len(&self) -> usize {
        self.list.len()
    }

    fn rand(&mut self) -> f32 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        ((self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u64 << 24) as f32
    }

    /// A random patch of the texture, so fragments look like bits of it.
    fn patch(&mut self) -> [f32; 4] {
        let size = 0.25;
        let u = (self.rand() * 12.0).floor() / 16.0;
        let v = (self.rand() * 12.0).floor() / 16.0;
        [u, v, u + size, v + size]
    }

    fn push(&mut self, p: Particle) {
        if self.list.len() >= MAX_PARTICLES {
            self.list.swap_remove(0);
        }
        self.list.push(p);
    }

    /// Fragments bursting out of a broken block.
    pub fn burst(&mut self, pos: IVec3, block: BlockId, art: &ItemArt) {
        let layer = art.faces(block)[2];
        let center = pos.as_dvec3() + DVec3::splat(0.5);
        const N: i32 = 4;
        for x in 0..N {
            for y in 0..N {
                for z in 0..N {
                    let cell = (Vec3::new(x as f32, y as f32, z as f32) + 0.5) / N as f32 - 0.5;
                    let jitter = Vec3::new(self.rand(), self.rand(), self.rand()) - 0.5;
                    let offset = cell + jitter * (0.5 / N as f32);
                    let speed = 1.2 + self.rand() * 2.2;
                    let vel = offset.normalize_or(Vec3::Y) * speed + Vec3::Y * (1.5 + self.rand() * 1.5);
                    let uv = self.patch();
                    let p = Particle {
                        pos: center + offset.as_dvec3(),
                        vel,
                        age: 0.0,
                        life: 0.55 + self.rand() * 0.6,
                        size: 0.045 + self.rand() * 0.04,
                        layer,
                        uv,
                    };
                    self.push(p);
                }
            }
        }
    }

    /// A few chips flying off the face being mined.
    pub fn chips(&mut self, pos: IVec3, normal: IVec3, block: BlockId, art: &ItemArt) {
        let layer = art.faces(block)[2];
        let n = normal.as_vec3();
        let face = pos.as_dvec3() + DVec3::splat(0.5) + (n * 0.51).as_dvec3();
        for _ in 0..3 {
            let mut spread = Vec3::new(self.rand(), self.rand(), self.rand()) - 0.5;
            spread -= n * spread.dot(n); // stay on the face
            let vel = n * (0.8 + self.rand()) + spread * 1.5 + Vec3::Y * self.rand();
            let uv = self.patch();
            let p = Particle {
                pos: face + (spread * 0.9).as_dvec3(),
                vel,
                age: 0.0,
                life: 0.3 + self.rand() * 0.35,
                size: 0.03 + self.rand() * 0.03,
                layer,
                uv,
            };
            self.push(p);
        }
    }

    pub fn update(&mut self, dt: f32, world: &impl BlockAccess) {
        let solid = |p: DVec3| world.block(p.floor().as_ivec3()).is_some_and(|b| b.def().solid);
        for p in &mut self.list {
            p.age += dt;
            p.vel.y -= GRAVITY * dt;
            p.vel *= 0.98f32.powf(dt * 60.0);
            // Axis-separated collision against solid blocks.
            for axis in 0..3 {
                let mut next = p.pos;
                next[axis] += (p.vel[axis] * dt) as f64;
                if solid(next) {
                    p.vel[axis] = if axis == 1 { 0.0 } else { -p.vel[axis] * 0.2 };
                    if axis == 1 {
                        // Friction while resting.
                        p.vel.x *= 0.7;
                        p.vel.z *= 0.7;
                    }
                } else {
                    p.pos = next;
                }
            }
        }
        self.list.retain(|p| p.age < p.life && !solid(p.pos));
    }

    pub fn draw(&self, out: &mut ModelBatch, world: &VoxelWorld, eye: DVec3) {
        for p in &self.list {
            // Shrink away at the end of life rather than pop.
            let fade = ((p.life - p.age) / 0.2).clamp(0.0, 1.0);
            out.sprites.push(ModelInstance {
                center: (p.pos - eye).as_vec3().to_array(),
                size: p.size * fade,
                rot: 0.0,
                kind: MODEL_BILLBOARD,
                layers: ModelInstance::pack_layers(p.layer, p.layer, p.layer),
                light: light_at(world, p.pos),
                uv_rect: p.uv,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;

    struct Floor;
    impl BlockAccess for Floor {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(if p.y < 0 { STONE } else { AIR })
        }
    }

    #[test]
    fn particles_burst_fall_settle_and_expire() {
        let mut ps = Particles::default();
        ps.burst(IVec3::new(0, 2, 0), DIRT, &ItemArt::default());
        assert_eq!(ps.len(), 64);
        for _ in 0..30 {
            ps.update(1.0 / 60.0, &Floor);
        }
        assert!(ps.list.iter().all(|p| p.pos.y >= 0.0), "nothing falls through the floor");
        for _ in 0..120 {
            ps.update(1.0 / 60.0, &Floor);
        }
        assert_eq!(ps.len(), 0, "particles expire");
    }

    #[test]
    fn dropped_items_ease_towards_server_positions_and_fly_to_collector() {
        let mut items = DroppedItems::default();
        let stack = ItemStack::new(ItemId::by_name("dirt").unwrap(), 3);
        items.spawn(1, stack, DVec3::ZERO);
        items.moved(1, DVec3::new(1.0, 0.0, 0.0));
        for _ in 0..30 {
            items.update(1.0 / 60.0);
        }
        assert!((items.items[&1].pos.x - 1.0).abs() < 0.01);
        items.remove(1, true);
        assert_eq!((items.len(), items.pickups.len()), (0, 1));
        items.spawn(2, stack, DVec3::ZERO);
        items.remove(2, false);
        assert_eq!(items.pickups.len(), 1, "others' pickups just vanish");
    }
}
