// Traced light pass (deferred path), at half or full resolution.
//
// Per pixel: sun/moon visibility by a voxel ray toward the light, and direct
// light from nearby point lights with a shadow ray each. Point lights are
// culled per 8×8 tile against the tile's bounding box first, so a pixel only
// considers lights that can reach its neighbourhood; a tile keeps the
// brightest MAX_TILE_LIGHTS, chosen the same way every frame. Lights combine
// nearly as the flood fill does, the brightest counting most (`from_cubes`), so
// a crowd of torches is little brighter than one; and a light much dimmer
// than what a pixel already has needs no shadow ray.
//
// Neighbouring pixels aim at different points of the sun or flame, sixteen in
// a repeating 4×4 pattern. `cs_soften` then averages each 4×4 neighbourhood
// on the same surface, which gives shadows soft edges that widen with
// distance for one ray a pixel.
//
// Output: rgb = direct point light (to be multiplied by albedo), a = sun
// visibility.

@group(1) @binding(0) var depth_tex: texture_depth_2d;
@group(1) @binding(1) var albedo_tex: texture_2d<f32>;
@group(1) @binding(2) var flood_tex: texture_2d<f32>;
@group(1) @binding(3) var out_tex: texture_storage_2d<rgba16float, write>;
// Which surface each pixel is on (`surface_id`).
@group(1) @binding(4) var surface_out: texture_storage_2d<r32uint, write>;

// Radius of the sun's disc as seen from the ground (much larger than life).
const SUN_SPREAD: f32 = 0.022;

// Sixteen points spread over the unit disc in a spiral, one for each pixel of
// a 4×4 block, ordered so that neighbours are far apart on the disc.
const DISC = array<vec2<f32>, 16>(
    vec2<f32>(0.1768, 0.0000), vec2<f32>(0.6846, 0.2500),
    vec2<f32>(0.0346, -0.3938), vec2<f32>(0.3433, -0.7337),
    vec2<f32>(-0.7648, -0.4432), vec2<f32>(-0.5222, -0.0924),
    vec2<f32>(-0.5475, 0.7788), vec2<f32>(-0.1655, 0.6155),
    vec2<f32>(0.2846, 0.3712), vec2<f32>(0.2538, 0.8089),
    vec2<f32>(-0.2258, 0.2068), vec2<f32>(-0.7122, 0.2940),
    vec2<f32>(-0.1265, -0.9761), vec2<f32>(-0.3156, -0.6076),
    vec2<f32>(0.8971, -0.1973), vec2<f32>(0.4947, -0.3147),
);

fn disc_point(px: vec2<u32>) -> vec2<f32> {
    return DISC[(px.y & 3u) * 4u + (px.x & 3u)];
}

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
const FEW_LIGHTS: u32 = 8u;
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
    let full = min(gid.xy * scale, full_size - vec2<u32>(1u));
    var depth = 0.0;
    if inside {
        depth = textureLoad(depth_tex, full, 0);
    }
    var p = vec3<f32>(0.0);
    var n = vec3<f32>(0.0, 1.0, 0.0);
    var cam_dist = 1e9;
    var id = NO_SURFACE;
    if depth > 0.0 {
        let rel = reconstruct(vec2<f32>(full) + vec2<f32>(0.5), depth);
        cam_dist = length(rel);
        p = rel + g.cam_frac.xyz;
        let face = surface_face(textureLoad(albedo_tex, full, 0).a);
        n = SURFACE_NORMAL[face];
        id = surface_id(p, face);
    }
    let wants_points = depth > 0.0 && cam_dist < g.params.y;
    // Picking takes longer than looking at a handful of them.
    let count = u32(g.grid_min.w);
    let few = count <= FEW_LIGHTS;
    if !few {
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
        let any_points = lo.x <= hi.x;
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
    }

    if !inside {
        return;
    }
    textureStore(surface_out, gid.xy, vec4<u32>(id));
    if depth <= 0.0 {
        textureStore(out_tex, gid.xy, vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }

    let spot = disc_point(gid.xy);
    var sun = 0.0;
    // At new moon there's nothing to trace.
    if g.light_color.g > 1e-4 && textureLoad(flood_tex, full, 0).x > 0.0 {
        var d = normalize(g.light_dir.xyz + on_disc(g.light_dir.xyz, spot) * SUN_SPREAD);
        if dot(n, d) <= 0.0 {
            d = g.light_dir.xyz;
        }
        sun = trace_sky_light(p, n, d);
        if sun > 0.0 && occluded(p + n * 0.02, d, 1e6) {
            sun = 0.0;
        }
    }

    var point = vec3<f32>(0.0);
    if wants_points && count > 0u {
        let traced_share = 1.0 - flood_share(cam_dist);
        let o = p + n * 0.02;
        var kept = count;
        if !few {
            kept = min(atomicLoad(&tile_count), MAX_TILE_LIGHTS);
        }
        var sum = vec3<f32>(0.0);
        for (var i = 0u; i < kept; i++) {
            // The list runs roughly brightest first, so most later lights
            // are too dim to need their rays.
            var at = i;
            if !few {
                at = tile_lights[i];
            }
            let l = point_lights[at];
            let a = aim_at(l, o, n, spot, traced_share);
            let m = matters(a.light, sum);
            if m > 0.0 && !blocked(l, a, o, true) {
                let c = a.light * m;
                sum += c * c * c;
            }
        }
        point = from_cubes(sum) * g.ambient.w;
    }
    textureStore(out_tex, gid.xy, vec4<f32>(point, sun));
}

// --- soften ------------------------------------------------------------------

@group(1) @binding(0) var raw_tex: texture_2d<f32>;
@group(1) @binding(1) var surface_tex: texture_2d<u32>;
@group(1) @binding(2) var linear_sampler: sampler;

// Whether the 4×4 pixels around one see all of the sun or none of it, and no
// torchlight: true of most of the screen, and there's nothing to soften.
fn is_flat(px: vec2<i32>, here: vec4<f32>) -> bool {
    if here.r > 0.0 {
        return false;
    }
    let texel = 1.0 / vec2<f32>(textureDimensions(raw_tex));
    // The corners between the four pixels each gather reads.
    let uv = vec2<f32>(px) * texel;
    var same = true;
    for (var i = 0; i < 4; i++) {
        let at = uv + vec2<f32>(vec2<i32>(i & 1, i >> 1u) * 2) * texel;
        same = same && all(textureGather(3, raw_tex, linear_sampler, at) == vec4<f32>(here.a));
        if g.grid_min.w > 0 {
            same = same && all(textureGather(0, raw_tex, linear_sampler, at) == vec4<f32>(0.0));
        }
    }
    return same;
}

// Averages the 4×4 neighbourhood, on the same surface only.
@compute @workgroup_size(8, 8, 1)
fn cs_soften(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = vec2<i32>(textureDimensions(out_tex));
    let px = vec2<i32>(gid.xy);
    if any(px >= size) {
        return;
    }
    var sum = textureLoad(raw_tex, px, 0);
    let id = textureLoad(surface_tex, px, 0).r;
    if id != NO_SURFACE && !is_flat(px, sum) {
        var count = 1.0;
        for (var i = 0; i < 16; i++) {
            let q = px + vec2<i32>(i & 3, i >> 2u) - vec2<i32>(1);
            if i != 5 && all(q >= vec2<i32>(0)) && all(q < size) && textureLoad(surface_tex, q, 0).r == id {
                sum += textureLoad(raw_tex, q, 0);
                count += 1.0;
            }
        }
        sum /= count;
    }
    textureStore(out_tex, px, sum);
}
