//! The client's side of the two places: the sea between server messages,
//! the water surfaces of enclosed spaces, rafts and the lift, floating
//! bags, and how the player is doing.

use std::time::Instant;

use glam::{DVec3, IVec3, Vec3};
use oc_core::block::{RenderLayer, Shape};
use oc_core::sea::{Pocket, PocketId, SURGE_TOP, SeaState};
use oc_core::structure::Structure;
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, FACE_DIRS, blocks};
use oc_protocol::{EntityId, Vitals};
use rustc_hash::FxHashMap;

use crate::fx::{ItemArt, light_at};
use crate::render::sea::{MASK, SeaFrame, Sheet};
use crate::render::{BOX_BLOCK, BoxInstance, ModelBatch, ModelInstance};

/// Water sheets further off than this aren't drawn.
const SHEET_RANGE: f64 = 160.0;
/// Longest to carry motion on without word from the server (seconds).
const STALE: f64 = 0.6;

/// A flat run of cells or cell faces.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Run {
    cell: IVec3,
    len: i32,
}

/// What a pocket looks like, worked out when its cells change.
#[derive(Default)]
struct PocketView {
    /// Cells at each height, as runs along x.
    layers: FxHashMap<i32, Vec<Run>>,
    /// Faces towards the sea seen through glass or a hole: (cell, direction).
    walls: Vec<(IVec3, u8)>,
}

struct Bag {
    target: DVec3,
    pos: DVec3,
    chest: bool,
    phase: f32,
}

pub struct Shore {
    /// The seed when this world has two places.
    pub seed: Option<u64>,
    sea_at: Instant,
    /// The sea as last sent.
    sea: SeaState,
    views: FxHashMap<PocketId, PocketView>,
    stale_views: Vec<PocketId>,
    seen_version: u64,
    mask: Vec<u8>,
    mask_key: Option<(IVec3, u64)>,
    mask_version: u64,
    sheets: Vec<Sheet>,
    bags: FxHashMap<EntityId, Bag>,
    pub vitals: Vitals,
    /// When health last dropped, and by how much.
    pub hurt: Option<(Instant, f32)>,
    pub died: Option<(Instant, String)>,
}

impl Default for Shore {
    fn default() -> Self {
        Self {
            seed: None,
            sea_at: Instant::now(),
            sea: SeaState::default(),
            views: FxHashMap::default(),
            stale_views: Vec::new(),
            seen_version: u64::MAX,
            mask: vec![0; (MASK * MASK) as usize],
            mask_key: None,
            mask_version: 0,
            sheets: Vec::new(),
            bags: FxHashMap::default(),
            vitals: Vitals::FULL,
            hurt: None,
            died: None,
        }
    }
}

impl Shore {
    pub fn set_sea(&mut self, world: &mut VoxelWorld, s: SeaState) {
        self.sea = s;
        self.sea_at = Instant::now();
        // Small differences are taken up over the next moments.
        let old = world.sea.state;
        world.sea.state = s;
        if old.enabled && (old.level - s.level).abs() < 0.3 {
            world.sea.state.level = old.level;
        }
    }

    pub fn put_pocket(&mut self, world: &mut VoxelWorld, id: PocketId, pocket: Pocket) {
        world.sea.put(id, pocket);
        self.stale_views.push(id);
    }

    pub fn set_vitals(&mut self, v: Vitals) {
        let lost = self.vitals.health - v.health;
        if lost > 0.4 {
            self.hurt = Some((Instant::now(), lost));
        }
        self.vitals = v;
    }

    /// Carries the sea on between messages.
    pub fn advance_sea(&mut self, world: &mut VoxelWorld, dt: f64) {
        if !self.sea.enabled {
            return;
        }
        let ahead = self.sea_at.elapsed().as_secs_f64().min(2.0);
        let want = self.sea.level + self.sea.rate * ahead;
        let s = &mut world.sea.state;
        s.level += (want - s.level) * (1.0 - (-dt * 6.0).exp());
    }

    /// Carries rafts and the lift on by one physics step.
    pub fn advance_structures(world: &mut VoxelWorld, moved: &FxHashMap<u32, Instant>, dt: f64) {
        for (id, s) in &mut world.structures {
            if s.vel != 0.0 && moved.get(id).is_some_and(|t| t.elapsed().as_secs_f64() < STALE) {
                s.pos.y += s.vel * dt;
            }
        }
    }

    // --- bags ------------------------------------------------------------

    pub fn spawn_bag(&mut self, id: EntityId, pos: DVec3, chest: bool) {
        let phase = (id.wrapping_mul(0x9E37_79B9) % 628) as f32 / 100.0;
        self.bags.insert(id, Bag { target: pos, pos, chest, phase });
    }

    pub fn move_bag(&mut self, id: EntityId, pos: DVec3) {
        if let Some(b) = self.bags.get_mut(&id) {
            b.target = pos;
        }
    }

    pub fn remove_bag(&mut self, id: EntityId) {
        self.bags.remove(&id);
    }

    pub fn update(&mut self, dt: f32) {
        let k = 1.0 - (-dt as f64 * 12.0).exp();
        for b in self.bags.values_mut() {
            b.pos += (b.target - b.pos) * k;
        }
    }

    // --- drawing -----------------------------------------------------------

    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3, secs: f32) {
        for s in world.structures.values() {
            draw_structure(out, art, world, s, eye);
        }
        for b in self.bags.values() {
            let [top, bottom, side] = art.faces(if b.chest { blocks::CHEST } else { blocks::THATCH });
            let half = if b.chest { 0.45 } else { 0.26 };
            let bob = (secs * 1.7 + b.phase).sin() * 0.05;
            let center = (b.pos + DVec3::Y * (half + bob) as f64 - eye).as_vec3();
            out.cubes.push(ModelInstance {
                center: center.to_array(),
                size: half,
                rot: b.phase + (secs * 0.3 + b.phase).sin() * 0.2,
                kind: crate::render::MODEL_CUBE,
                layers: ModelInstance::pack_layers(top, bottom, side),
                light: light_at(world, b.pos + DVec3::Y * 0.5),
                uv_rect: [0.0, 0.0, 1.0, 1.0],
            });
        }
    }

    /// Everything the renderer needs to draw the sea this frame.
    pub fn sea_frame(&mut self, world: &VoxelWorld, cam: DVec3) -> Option<SeaFrame<'_>> {
        let sea = &world.sea;
        if !sea.state.enabled {
            return None;
        }
        self.refresh_views(world);
        let level = sea.state.level;
        let slice = (level - 1e-6).floor() as i32;
        self.update_mask(sea.version, slice, cam);

        self.sheets.clear();
        for (id, view) in &self.views {
            let Some(p) = sea.pockets.get(id) else { continue };
            // The water standing inside.
            let y = (p.level - 1e-6).floor() as i32;
            if p.level.is_finite()
                && let Some(runs) = view.layers.get(&y)
            {
                for r in runs {
                    let at = DVec3::new(r.cell.x as f64, p.level, r.cell.z as f64);
                    if at.distance_squared(cam) < SHEET_RANGE * SHEET_RANGE && p.level > y as f64 + 1e-3 {
                        let light = light_at(world, at + DVec3::new(0.5, 0.6, 0.5));
                        self.sheets.push(Sheet::new((at - cam).as_vec3(), 2, r.len as f32, 1.0, light));
                    }
                }
            }
            // The sea beyond a window or a hole, down to the water inside.
            for &(c, d) in &view.walls {
                let at = c.as_dvec3();
                let (lo, hi) = (p.level.max(c.y as f64), level.min(c.y as f64 + 1.0));
                if hi - lo > 0.01 && at.distance_squared(cam) < SHEET_RANGE * SHEET_RANGE {
                    let light = light_at(world, at + DVec3::splat(0.5));
                    let n = FACE_DIRS[d as usize].as_dvec3();
                    let corner = DVec3::new(at.x + n.x.max(0.0) + n.x * 0.002, lo, at.z + n.z.max(0.0) + n.z * 0.002);
                    self.sheets.push(Sheet::new((corner - cam).as_vec3(), d as u32, 1.0, (hi - lo) as f32, light));
                }
            }
        }
        let (origin, version) = self.mask_key.map_or((IVec3::ZERO, 0), |(o, _)| (o, self.mask_version));
        Some(SeaFrame {
            level,
            storm: sea.state.storm.max(sea.state.warning * 0.45),
            mask: &self.mask,
            mask_min: origin,
            mask_version: version,
            sheets: &self.sheets,
        })
    }

    fn refresh_views(&mut self, world: &VoxelWorld) {
        let sea = &world.sea;
        if self.seen_version == sea.version {
            return;
        }
        self.seen_version = sea.version;
        self.views.retain(|id, _| sea.pockets.contains_key(id));
        let stale = std::mem::take(&mut self.stale_views);
        for (id, p) in &sea.pockets {
            let known = self.views.get(id).is_some_and(|v| v.layers.values().flatten().map(|r| r.len as usize).sum::<usize>() == p.cells.len());
            if !known || stale.contains(id) {
                self.views.insert(*id, view_pocket(world, p));
            }
        }
    }

    /// Marks the columns whose cell at the sea's surface belongs to a pocket.
    fn update_mask(&mut self, version: u64, slice: i32, cam: DVec3) {
        let snap = |v: f64| (v / 32.0).floor() as i32 * 32 - MASK / 2;
        let origin = IVec3::new(snap(cam.x), slice, snap(cam.z));
        if self.mask_key == Some((origin, version)) {
            return;
        }
        self.mask_key = Some((origin, version));
        self.mask_version += 1;
        self.mask.fill(0);
        for r in self.views.values().filter_map(|v| v.layers.get(&slice)).flatten() {
            let z = r.cell.z - origin.z;
            if !(0..MASK).contains(&z) {
                continue;
            }
            for x in (r.cell.x - origin.x).max(0)..(r.cell.x - origin.x + r.len).min(MASK) {
                self.mask[(z * MASK + x) as usize] = 255;
            }
        }
    }
}

fn view_pocket(world: &VoxelWorld, p: &Pocket) -> PocketView {
    let mut view = PocketView::default();
    for (start, len) in oc_protocol::cell_runs(p.cells.iter().copied()) {
        view.layers.entry(start.y).or_default().push(Run { cell: start, len: len as i32 });
    }
    let sea_at = |c: IVec3| {
        c.y < SURGE_TOP && !world.sea.owner.contains_key(&c) && world.block(c).is_some_and(|b| !b.holds_water())
    };
    for c in &p.cells {
        for d in [0u8, 1, 4, 5] {
            let n = *c + FACE_DIRS[d as usize];
            if p.cells.contains(&n) {
                continue;
            }
            if sea_at(n) {
                view.walls.push((*c, d));
            } else if world.block(n) == Some(blocks::GLASS) && sea_at(n + FACE_DIRS[d as usize]) {
                view.walls.push((n, d));
            }
        }
    }
    view
}

fn draw_structure(out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, s: &Structure, eye: DVec3) {
    let b = s.bounds();
    if ((b.min + b.max) * 0.5).distance_squared(eye) > SHEET_RANGE * SHEET_RANGE {
        return;
    }
    let covered = |c: IVec3| s.blocks.get(&c).is_some_and(|b| b.is_opaque());
    for (cell, block) in &s.blocks {
        if FACE_DIRS.iter().all(|d| covered(*cell + *d)) {
            continue;
        }
        let at = s.pos + cell.as_dvec3();
        let light = light_at(world, at + DVec3::new(0.5, 1.3, 0.5));
        push_block(out, art, *block, (at - eye).as_vec3(), light);
    }
}

/// One block of something that moves, as boxes; `at` is its lower corner,
/// relative to the camera.
pub(crate) fn push_block(out: &mut ModelBatch, art: &ItemArt, block: BlockId, at: Vec3, light: u32) {
    if block.def().layer == RenderLayer::Invisible {
        return;
    }
    let [top, bottom, side] = art.faces(block);
    let tex = [BOX_BLOCK, ModelInstance::pack_layers(top, bottom, side), 0, 0];
    let shape = block.def().shape;
    let boxes = if shape == Shape::Cube { Shape::Cube.boxes() } else { shape.boxes() };
    for (lo, hi) in boxes {
        let v = |c: &[u8; 3]| Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32) / 16.0;
        let (lo, hi) = (v(lo), v(hi));
        let half = (hi - lo) * 0.5;
        out.boxes.push(BoxInstance::new(at + (lo + hi) * 0.5, [Vec3::X * half.x, Vec3::Y * half.y, Vec3::Z * half.z], light, tex));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::light::LightChanges;
    use oc_core::{BlockStorage, CHUNK_VOLUME, ChunkPos, ColumnPos, LightStorage};
    use std::sync::Arc;

    /// Open water below a level, with a pocket walled partly in glass.
    #[test]
    fn dry_pockets_are_cut_out_of_the_sea_and_windows_show_it() {
        let mut w = VoxelWorld::new();
        let mut ch = LightChanges::default();
        w.set_column(ColumnPos::new(0, 0), Box::new([-100; oc_core::CHUNK_AREA]), &mut ch);
        let air = Arc::new(BlockStorage::from_dense(&vec![blocks::AIR; CHUNK_VOLUME]));
        w.insert_chunk(ChunkPos::new(0, -1, 0), air, Arc::new(LightStorage::default()), &mut ch);
        w.set_block(IVec3::new(9, -5, 8), blocks::GLASS, &mut ch);
        w.set_block(IVec3::new(7, -5, 8), blocks::STONE, &mut ch);
        let mut shore = Shore::default();
        shore.set_sea(&mut w, SeaState { enabled: true, level: -4.5, ..Default::default() });
        let mut p = Pocket::new([IVec3::new(8, -5, 8)].into_iter().collect(), oc_core::sea::SEALED);
        p.level = -5.0;
        shore.put_pocket(&mut w, 1, p);

        let f = shore.sea_frame(&w, DVec3::new(8.5, -3.0, 8.5)).unwrap();
        let i = (8 - f.mask_min.z) * MASK + 8 - f.mask_min.x;
        assert_eq!(f.mask[i as usize], 255);
        assert_eq!(f.mask.iter().filter(|m| **m > 0).count(), 1);
        // Seen through the glass to +X, not the stone to -X; and through the
        // two open sides along z.
        let mut dirs: Vec<u32> = f.sheets.iter().map(|s| s.dir()).collect();
        dirs.sort();
        assert_eq!(dirs, [0, 4, 5]);
    }
}
