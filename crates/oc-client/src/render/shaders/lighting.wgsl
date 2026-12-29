// Traced light pass (deferred path), at half or full resolution.
//
// Per pixel: sun/moon visibility by a voxel ray toward the light, and direct
// light from nearby point lights with a shadow ray each. Point lights are
// culled per 8×8 tile against the tile's bounding box first, so a pixel only
// considers lights that can reach its neighbourhood; a tile keeps the
// brightest MAX_TILE_LIGHTS, chosen the same way every frame. Lights combine
// as the flood fill does, the brightest wins rather than adding up, so a
// crowd of torches is no brighter than one; and a light that can't beat what
// a pixel already has needs no shadow ray.
//
// Output: rgb = direct point light (to be multiplied by albedo), a = sun
// visibility.

@group(1) @binding(0) var depth_tex: texture_depth_2d;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(2) var flood_tex: texture_2d<f32>;
@group(1) @binding(3) var out_tex: texture_storage_2d<rgba16float, write>;

const MAX_TILE_LIGHTS: u32 = 16u;
// Importance buckets: light levels (0..15) left when a light reaches the tile.
const LEVELS: u32 = 16u;
const BIG: i32 = 0x3fffffff;

var<workgroup> tile_min: array<atomic<i32>, 3>;
var<workgroup> tile_max: array<atomic<i32>, 3>;
var<workgroup> tile_count: atomic<u32>;
var<workgroup> tile_lights: array<u32, MAX_TILE_LIGHTS>;
var<workgroup> tile_hist: array<atomic<u32>, LEVELS>;
var<workgroup> tile_cut: u32;
// Next free slot per importance bucket: the list comes out brightest first.
var<workgroup> tile_off: array<atomic<u32>, LEVELS>;

// Light level (0..15) left at the nearest point of the tile box [lo, hi], or
// -1 when the light doesn't reach it.
fn tile_level(l: PointLight, lo: vec3<f32>, hi: vec3<f32>) -> i32 {
    let reach = abs(l.color.w);
    let c = clamp(l.pos.xyz, lo, hi);
    // A merged light spans a box: measure from its nearest corner.
    let d = max(length(l.pos.xyz - c) - abs(l.pos.w) * 1.7321, 0.0);
    if d >= reach {
        return -1;
    }
    return i32(min(reach - d, 15.0));
}

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(local_invocation_index) li: u32) {
    let scale = u32(g.extra.x);
    let size = textureDimensions(out_tex);
    let full_size = textureDimensions(depth_tex);
    let inside = gid.x < size.x && gid.y < size.y;
    let traced_points = g.shadow.y > 0.5;
    if li == 0u {
        for (var k = 0; k < 3; k++) {
            atomicStore(&tile_min[k], BIG);
            atomicStore(&tile_max[k], -BIG);
        }
        atomicStore(&tile_count, 0u);
    }
    if li < LEVELS {
        atomicStore(&tile_hist[li], 0u);
    }
    workgroupBarrier();

    let full = min(gid.xy * scale, full_size - vec2<u32>(1u));
    var depth = 0.0;
    if inside {
        depth = textureLoad(depth_tex, full, 0);
    }
    var p = vec3<f32>(0.0);
    var n = vec3<f32>(0.0, 1.0, 0.0);
    var cam_dist = 1e9;
    if depth > 0.0 {
        let rel = reconstruct(vec2<f32>(full) + vec2<f32>(0.5), depth);
        cam_dist = length(rel);
        p = rel + g.cam_frac.xyz;
        n = normalize(textureLoad(normal_tex, full, 0).xyz * 2.0 - 1.0);
        // Snap to the face plane: depth precision shifts points a hair off
        // the surface, which would start rays inside the block.
        n = select(vec3<f32>(0.0), sign(n), abs(n) > vec3<f32>(0.5));
    }
    let wants_points = traced_points && depth > 0.0 && cam_dist < g.shadow.w;
    if wants_points {
        let q = vec3<i32>(floor(p * 4.0));
        for (var k = 0; k < 3; k++) {
            atomicMin(&tile_min[k], q[k]);
            atomicMax(&tile_max[k], q[k] + 1);
        }
    }
    workgroupBarrier();

    // Pick the tile's lights: histogram by importance, find the cut that
    // keeps at most MAX_TILE_LIGHTS, then collect everything above it. The
    // chosen set doesn't depend on thread timing, so nothing flickers.
    let lo = vec3<f32>(f32(atomicLoad(&tile_min[0])), f32(atomicLoad(&tile_min[1])), f32(atomicLoad(&tile_min[2]))) * 0.25;
    let hi = vec3<f32>(f32(atomicLoad(&tile_max[0])), f32(atomicLoad(&tile_max[1])), f32(atomicLoad(&tile_max[2]))) * 0.25;
    let count = u32(g.grid_min.w);
    let any_points = traced_points && lo.x <= hi.x;
    if any_points {
        for (var i = li; i < count; i += 64u) {
            let lv = tile_level(point_lights[i], lo, hi);
            if lv >= 0 {
                atomicAdd(&tile_hist[lv], 1u);
            }
        }
    }
    workgroupBarrier();
    if li == 0u {
        var total = 0u;
        var cut = 0u;
        for (var lv = i32(LEVELS) - 1; lv >= 0; lv--) {
            let c = atomicLoad(&tile_hist[lv]);
            if total + c > MAX_TILE_LIGHTS {
                // If even the brightest bucket overflows, take what fits of it:
                // those lights saturate the tile whichever are chosen.
                if total == 0u {
                    cut = u32(lv);
                    atomicStore(&tile_off[lv], 0u);
                    total = c;
                } else {
                    cut = u32(lv) + 1u;
                }
                break;
            }
            atomicStore(&tile_off[lv], total);
            total += c;
        }
        tile_cut = cut;
        atomicStore(&tile_count, min(total, MAX_TILE_LIGHTS));
    }
    workgroupBarrier();
    if any_points {
        for (var i = li; i < count; i += 64u) {
            let lv = tile_level(point_lights[i], lo, hi);
            if lv >= i32(tile_cut) {
                let slot = atomicAdd(&tile_off[lv], 1u);
                if slot < MAX_TILE_LIGHTS {
                    tile_lights[slot] = i;
                }
            }
        }
    }
    workgroupBarrier();

    if !inside {
        return;
    }
    if depth <= 0.0 {
        textureStore(out_tex, gid.xy, vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }

    var sun = 0.0;
    if g.shadow.x > 0.5 {
        let sky = textureLoad(flood_tex, full, 0).x;
        if sky > 0.0 {
            sun = trace_sun(p, n);
            if sun > 0.0 && occluded(p + n * 0.02, g.light_dir.xyz, 1e6) {
                sun = 0.0;
            }
        }
    }

    var point = vec3<f32>(0.0);
    if wants_points {
        let traced_share = 1.0 - flood_share(cam_dist);
        let o = p + n * 0.02;
        let count = min(atomicLoad(&tile_count), MAX_TILE_LIGHTS);
        for (var i = 0u; i < count; i++) {
            let l = point_lights[tile_lights[i]];
            // A glowing cube shines from its whole surface, and a merged
            // group of flames from all of them: aim at the nearest point, so
            // blocks beside a lamp don't shadow it.
            let half = abs(l.pos.w);
            let target_p = clamp(o, l.pos.xyz - vec3<f32>(half), l.pos.xyz + vec3<f32>(half));
            let extra = select(0.0, 0.5, l.pos.w > 0.0);
            let v = target_p - o;
            let d = length(v);
            let f = point_falloff(l.color.rgb, d + extra);
            if max(f.r, max(f.g, f.b)) < 0.004 {
                continue;
            }
            let dir = v / max(d, 1e-4);
            let lam = wrap_lambert(n, dir);
            if lam <= 0.0 {
                continue;
            }
            let w = select(traced_share, 1.0, l.color.w < 0.0);
            // The list runs roughly brightest first: most later lights
            // can't beat what the pixel already has, so skip their rays.
            let c = min(f * lam * w, vec3<f32>(1.0));
            if all(c <= point + vec3<f32>(0.004)) {
                continue;
            }
            var vis = 1.0;
            let reach = d - 0.03;
            if reach > 0.0 {
                vis = trace_grid(o, dir, reach).vis;
                // The held light moves with the body, so the body can't shadow it.
                if vis > 0.0 && l.color.w >= 0.0 && occluded(o, dir, reach) {
                    vis = 0.0;
                }
            }
            point = max(point, c * vis);
        }
        point *= g.ambient.w;
    }
    textureStore(out_tex, gid.xy, vec4<f32>(point, sun));
}
