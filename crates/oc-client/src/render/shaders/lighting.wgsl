// Traced light pass (deferred path), at half or full resolution.
//
// Per pixel: sun/moon visibility by a voxel ray toward the light, and direct
// light from nearby point lights with a shadow ray each. Point lights are
// culled per 8×8 tile against the tile's bounding box first, so a pixel only
// considers lights that can reach its neighbourhood.
//
// Output: rgb = direct point light (to be multiplied by albedo), a = sun
// visibility.

@group(1) @binding(0) var depth_tex: texture_depth_2d;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(2) var flood_tex: texture_2d<f32>;
@group(1) @binding(3) var out_tex: texture_storage_2d<rgba16float, write>;

const MAX_TILE_LIGHTS: u32 = 32u;
const BIG: i32 = 0x3fffffff;

var<workgroup> tile_min: array<atomic<i32>, 3>;
var<workgroup> tile_max: array<atomic<i32>, 3>;
var<workgroup> tile_count: atomic<u32>;
var<workgroup> tile_lights: array<u32, MAX_TILE_LIGHTS>;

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

    if traced_points {
        let lo = vec3<f32>(f32(atomicLoad(&tile_min[0])), f32(atomicLoad(&tile_min[1])), f32(atomicLoad(&tile_min[2]))) * 0.25;
        let hi = vec3<f32>(f32(atomicLoad(&tile_max[0])), f32(atomicLoad(&tile_max[1])), f32(atomicLoad(&tile_max[2]))) * 0.25;
        let count = u32(g.grid_min.w);
        if lo.x <= hi.x {
            for (var i = li; i < count; i += 64u) {
                let l = point_lights[i];
                let reach = abs(l.color.w);
                let c = clamp(l.pos.xyz, lo, hi);
                let d = l.pos.xyz - c;
                if dot(d, d) < reach * reach {
                    let slot = atomicAdd(&tile_count, 1u);
                    if slot < MAX_TILE_LIGHTS {
                        tile_lights[slot] = i;
                    }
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
            // A glowing cube shines from its whole surface: aim at its
            // nearest point, so blocks beside it don't shadow it.
            var target_p = l.pos.xyz;
            var extra = 0.0;
            if l.pos.w > 0.0 {
                target_p = clamp(o, l.pos.xyz - vec3<f32>(l.pos.w), l.pos.xyz + vec3<f32>(l.pos.w));
                extra = 0.5;
            }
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
            var vis = 1.0;
            let reach = d - 0.03;
            if reach > 0.0 {
                vis = trace_grid(o, dir, reach).vis;
                // The held light moves with the body, so the body can't shadow it.
                if vis > 0.0 && l.color.w >= 0.0 && occluded(o, dir, reach) {
                    vis = 0.0;
                }
            }
            let w = select(traced_share, 1.0, l.color.w < 0.0);
            point += f * lam * vis * w;
        }
        point *= g.ambient.w;
    }
    textureStore(out_tex, gid.xy, vec4<f32>(point, sun));
}
