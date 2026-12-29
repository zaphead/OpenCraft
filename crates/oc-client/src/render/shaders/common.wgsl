// Shared by every pass. Rendering is camera-relative: the camera sits at the
// origin and per-chunk offsets are computed on the CPU in f64, so precision
// holds anywhere in an unbounded world.
//
// Lighting model (linear, scene-referred units; full daylight on an upward
// face is about 1):
// * sky ambient: flood-filled sky light × the sky's ambient colour
// * direct sun or moon: N·L × visibility (traced shadows, or an estimate from
//   sky light when tracing is off)
// * block light: flood-filled RGB light; with traced point lights on, part of
//   it is replaced by shadowed direct light from nearby sources
// * emissive surfaces glow on top.
struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // xyz: direction towards the sun, w: daylight factor 0..1
    sun: vec4<f32>,
    // rgb, w: sky radiance multiplier
    sky_zenith: vec4<f32>,
    sky_horizon: vec4<f32>,
    // x: fog start, y: fog end, z: seconds, w: underwater (0/1)
    fog: vec4<f32>,
    // x: width, y: height, z: 1/width, w: 1/height
    screen: vec4<f32>,
    // x: brightness setting 0..1, y: HDR output (0/1), z: emissive strength,
    // w: exposure applied in the shader (forward LDR output only)
    params: vec4<f32>,
    // Camera basis for billboards.
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    // Direction to the light that casts shadows (sun by day, moon by night).
    light_dir: vec4<f32>,
    // Its radiance.
    light_color: vec4<f32>,
    // rgb: sky ambient colour, w: block light intensity
    ambient: vec4<f32>,
    // Held light: camera-relative position, w: level 0..15 (0 = none)
    hand: vec4<f32>,
    // rgb: held light emission 0..15 per channel
    hand_color: vec4<f32>,
    // x: sun shadows traced, y: point lights traced, z: flood share kept
    // near traced lights, w: distance where traced lights fade out
    shadow: vec4<f32>,
    // x: frame time, y: bloom strength, z/w: auto exposure range
    post: vec4<f32>,
    // x: light pass downscale (1 or 2), y: light shaft steps, z: light shaft
    // density, w: number of occluder boxes
    extra: vec4<f32>,
    // Camera position minus `cam_floor`.
    cam_frac: vec4<f32>,
    // floor(camera position); w: frame counter
    cam_floor: vec4<i32>,
    // Voxel window min corner relative to cam_floor; w: point light count
    grid_min: vec4<i32>,
    // Heightmap window min corner (x, z) relative to cam_floor, y unused;
    // w: highest column top in the window, relative to cam_floor
    height_min: vec4<i32>,
    // Bounding sphere of the occluder boxes: centre relative to cam_floor, w: radius
    occ_sphere: vec4<f32>,
    occ: array<OccBox, 16>,
    // x: sea level relative to the camera, y: storm 0..1, z: there is a sea
    // (0/1), w: texture layer of falling water
    sea: vec4<f32>,
    // Haze start and end for the far island (x, y) and the sea (z, w)
    sea_fog: vec4<f32>,
    // x, z: lowest corner of the sea mask relative to cam_floor; w: water's
    // texture layer
    mask_min: vec4<i32>,
    // x: radius and y: half height of the loaded chunks; z: overcast 0..1
    loaded: vec4<f32>,
    // The island's middle relative to the camera
    far_origin: vec4<f32>,
};

// An oriented box that casts traced shadows (the player's body), as three
// rows mapping a point relative to cam_floor into the box's [-1, 1]^3.
struct OccBox {
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(8) var sea_mask: texture_2d<u32>;

const NEAR: f32 = 0.05;

// Filmic curve (a fit of ACES) used by every output path.
fn tonemap(x: vec3<f32>) -> vec3<f32> {
    let c = max(x, vec3<f32>(0.0));
    return clamp((c * (2.51 * c + 0.03)) / (c * (2.43 * c + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

// Seeing in the dark: eyes lose colour in dim light, so moonlit scenes turn
// grey-blue while torchlit ones keep their colour. `c` is raw radiance,
// before exposure.
fn night_vision(c: vec3<f32>) -> vec3<f32> {
    let l = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let dim = 1.0 - smoothstep(0.004, 0.05, l);
    return mix(c, l * vec3<f32>(0.78, 0.9, 1.15), dim * 0.75);
}

// Final colour of a forward-shaded pixel: raw radiance when an HDR pass
// follows, otherwise exposed and tonemapped right here.
fn finish(c: vec3<f32>) -> vec3<f32> {
    if g.params.y > 0.5 {
        return c;
    }
    return tonemap(night_vision(c) * g.params.w);
}

// ---------------------------------------------------------------------------
// Sky and fog
// ---------------------------------------------------------------------------

fn fog_color(dir: vec3<f32>) -> vec3<f32> {
    if g.fog.w > 0.5 {
        // As bright as the daylight that gets down here.
        let day = min(dot(g.ambient.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)) * 2.2, 1.0);
        let deep = exp(-clamp(g.sea.x, 0.0, 60.0) * vec3<f32>(0.06, 0.03, 0.02));
        return vec3<f32>(0.07, 0.24, 0.42) * day * deep * g.sky_zenith.w;
    }
    // Horizon colour warmed towards the sun at dawn/dusk.
    let sun_amount = max(dot(normalize(dir), g.sun.xyz), 0.0);
    let warm = vec3<f32>(1.0, 0.62, 0.35) * pow(sun_amount, 8.0) * (1.0 - g.sun.w) * 0.8 * smoothstep(-0.35, -0.05, g.sun.y);
    return (g.sky_horizon.rgb + warm) * g.sky_zenith.w;
}

fn hash3(p: vec3<f32>) -> f32 {
    let q = fract(p * vec3<f32>(0.1031, 0.1030, 0.0973));
    let r = q + dot(q, q.yxz + 33.33);
    return fract((r.x + r.y) * r.z);
}

// The moon (opposite the sun) in pixel art: grey maria on a pale disc, lit
// from one side by phase (0 = full, 0.5 = new). The unlit side shows faint
// earthshine.
fn moon_disc(dir: vec3<f32>, phase: f32) -> vec3<f32> {
    let md = -g.sun.xyz;
    let m = dot(dir, md);
    if m < 0.999 {
        return vec3<f32>(0.0);
    }
    let right = normalize(cross(md, vec3<f32>(0.0, 1.0, 0.0)));
    let up = cross(right, md);
    let rel = dir - md * m;
    // 16 texels across.
    let uv = (floor(vec2<f32>(dot(rel, right), dot(rel, up)) / 0.0283 * 8.0) + 0.5) / 8.0;
    let rr = dot(uv, uv);
    if rr > 1.0 {
        return vec3<f32>(0.0);
    }
    let maria = hash3(vec3<f32>(floor(uv * 3.0 + 7.0), 11.0));
    let speck = hash3(vec3<f32>(uv * 8.0 + 31.0, 5.0));
    let albedo = select(1.0, 0.72, maria > 0.6) * select(1.0, 0.86, speck > 0.82);
    // Lit where the disc, seen as a sphere, faces the sun.
    let th = phase * 6.2832;
    let lit = step(0.0, uv.x * sin(th) + sqrt(1.0 - rr) * cos(th));
    return vec3<f32>(0.78, 0.8, 0.86) * albedo * mix(0.0012, 1.0, lit);
}

// Sky radiance seen along `dir` (normalised): gradient, sun, moon, stars.
// The sky's gradient alone, without sun, moon or stars.
fn sky_base(dir: vec3<f32>) -> vec3<f32> {
    let horizon = fog_color(dir);
    if g.fog.w > 0.5 {
        return horizon;
    }
    let up = max(dir.y, 0.0);
    var c = mix(horizon, g.sky_zenith.rgb * g.sky_zenith.w, pow(up, 0.55));
    // Over the sea the haze meets the water without an edge.
    if dir.y < 0.0 && g.sea.z < 0.5 {
        c = horizon * (1.0 - min(-dir.y * 2.0, 0.35));
    }
    return c;
}

fn sky_color(dir: vec3<f32>) -> vec3<f32> {
    var c = sky_base(dir);
    if g.fog.w > 0.5 {
        return c;
    }
    // Sun disc and glow: far brighter than the sky so it blooms in HDR.
    let hdr = g.params.y;
    // Storm clouds hide all of it.
    let clear = max(1.0 - g.loaded.z * 1.6, 0.0);
    let s = dot(dir, g.sun.xyz);
    c += vec3<f32>(1.0, 0.95, 0.8) * smoothstep(0.9993, 0.9996, s) * mix(1.0, 24.0, hdr) * clear;
    c += vec3<f32>(1.0, 0.8, 0.5) * pow(max(s, 0.0), 300.0) * mix(0.4, 2.0, hdr) * clear;
    let night = (1.0 - g.sun.w) * clear;
    let phase = g.sky_horizon.w;
    let moonlight = pow((1.0 + cos(phase * 6.2832)) * 0.5, 1.7);
    // Stars: more and brighter on dark nights, each its own brightness.
    let cell = floor(dir * 180.0);
    let h = hash3(cell);
    let star = step(0.9985 - 0.0012 * (1.0 - moonlight), h) * fract(h * 917.0) * night * smoothstep(0.0, 0.2, dir.y);
    c += vec3<f32>(0.9, 0.93, 1.0) * star * mix(1.0, 2.0, hdr);
    c += moon_disc(dir, phase) * night;
    // A faint halo around a bright moon.
    let m = max(dot(dir, -g.sun.xyz), 0.0);
    c += vec3<f32>(0.5, 0.55, 0.65) * pow(m, 3000.0) * 0.03 * moonlight * night;
    return c;
}

fn apply_fog(c: vec3<f32>, rel: vec3<f32>) -> vec3<f32> {
    let d = length(rel);
    let f = smoothstep(g.fog.x, g.fog.y, d);
    if g.fog.w > 0.5 {
        // Seen through water: clear up close, then a gentle blue-green tint
        // builds before the fog closes in far out.
        let tint = mix(vec3<f32>(1.0), vec3<f32>(0.62, 0.9, 1.0), smoothstep(2.0, 24.0, d));
        return mix(c * tint, fog_color(rel), f);
    }
    return mix(c, fog_color(rel), f);
}

// ---------------------------------------------------------------------------
// Light
// ---------------------------------------------------------------------------

// Flood-fill level (0..1) to light. Each level is noticeably dimmer than the
// last; the brightness setting flattens the curve.
fn light_curve(x: f32) -> f32 {
    let moody = x / (4.0 - 3.0 * x);
    let bright = 1.0 - pow(1.0 - x, 2.2);
    return mix(moody, bright, g.params.x * 0.8);
}

fn light_curve3(x: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(light_curve(x.r), light_curve(x.g), light_curve(x.b));
}

// Directional shading of the sky's ambient light: tops brightest, sides
// distinct, bottoms darkest. Works for any normal.
fn ambient_shade(n: vec3<f32>) -> f32 {
    let a = abs(n);
    return 0.80 * a.x + 0.68 * a.z + select(0.55, 1.0, n.y > 0.0) * a.y;
}

// Share of flood-filled block light kept at camera distance `dist`: near
// the camera traced point lights replace most of it; further away they fade
// out and the flood fill takes over.
fn flood_share(dist: f32) -> f32 {
    if g.shadow.y < 0.5 {
        return 1.0;
    }
    return mix(g.shadow.z, 1.0, smoothstep(g.shadow.w * 0.75, g.shadow.w, dist));
}

// Sun visibility estimated from flood-filled sky light, for when shadows are
// not traced: open sky is lit, anything covered fades out quickly.
fn sun_from_sky(sky: f32) -> f32 {
    return smoothstep(0.72, 1.0, sky);
}

// Traced sun visibility is gated by sky light so that nothing deep in a
// sealed cave catches the sun through unloaded or out-of-window terrain.
fn sky_gate(sky: f32) -> f32 {
    return smoothstep(0.0, 0.3, sky);
}

const MASK: i32 = 256;

// The sea's surface at this column belongs to an enclosed space.
fn sea_kept_out(rel: vec3<f32>) -> bool {
    let c = vec2<i32>(floor(rel.xz + g.cam_frac.xz)) - g.mask_min.xz;
    if any(c < vec2<i32>(0)) || any(c >= vec2<i32>(MASK)) {
        return false;
    }
    return textureLoad(sea_mask, c, 0).r != 0u;
}

// Daylight left after passing through the sea above a point.
fn sea_light(rel: vec3<f32>) -> vec3<f32> {
    let depth = g.sea.x - rel.y;
    if g.sea.z < 0.5 || depth <= 0.0 || sea_kept_out(rel) {
        return vec3<f32>(1.0);
    }
    return exp(-depth * vec3<f32>(0.11, 0.05, 0.04));
}

// Incoming light (to be multiplied by albedo). `blk` is RGB flood light 0..1,
// `point` already-weighted direct light from traced point lights, `kept` the
// share of flood light they leave (1 for anything they don't reach: forward
// shading, models, water). `water` is the daylight left by the sea above
// (see `sea_light`).
fn surface_light(n: vec3<f32>, sky: f32, blk: vec3<f32>, sun_vis: f32, point: vec3<f32>, kept: f32, water: vec3<f32>) -> vec3<f32> {
    var l = g.ambient.rgb * light_curve(sky) * ambient_shade(n) * water;
    l += g.light_color.rgb * max(dot(n, g.light_dir.xyz), 0.0) * sun_vis * water;
    l += light_curve3(blk) * g.ambient.w * kept * ambient_shade(n);
    l += point;
    // The brightness setting also lifts the darkest areas a little.
    l += vec3<f32>(0.8, 0.86, 1.0) * (g.params.x * g.params.x * 0.05);
    return l;
}

// Light from a point source of `emission` (0..15 per channel) at distance
// `d`, mimicking the flood fill's falloff (one level per block).
fn point_falloff(emission: vec3<f32>, d: f32) -> vec3<f32> {
    let x = clamp((emission - vec3<f32>(d)) / 15.0, vec3<f32>(0.0), vec3<f32>(1.0));
    // Ease out the last levels so a light's reach has no visible rim.
    return light_curve3(x) * smoothstep(vec3<f32>(0.0), vec3<f32>(0.25), x);
}

// Wrapped Lambert so light still reaches faces turned slightly away, as flood
// light does.
fn wrap_lambert(n: vec3<f32>, l: vec3<f32>) -> f32 {
    return clamp(dot(n, l) * 0.65 + 0.35, 0.0, 1.0);
}

// Untraced held light, for the forward path.
fn hand_light(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    if g.hand.w <= 0.0 {
        return vec3<f32>(0.0);
    }
    let v = g.hand.xyz - p;
    let d = length(v);
    return point_falloff(g.hand_color.rgb, d) * wrap_lambert(n, v / max(d, 1e-4)) * g.ambient.w;
}

// Glow of an emissive surface: its bright pixels light up (a lamp's panes, a
// crystal's facets, a torch's flame) while darker frames and sticks don't.
fn emissive_glow(albedo: vec3<f32>) -> vec3<f32> {
    let lum = dot(albedo, vec3<f32>(0.2126, 0.7152, 0.0722));
    return albedo * smoothstep(0.3, 0.55, lum) * g.params.z;
}

// ---------------------------------------------------------------------------
// Voxel tracing
//
// A window of the world around the camera lives on the GPU as one byte per
// block (0 empty, 1 opaque, 2 leaves) plus a 4³ brick summary (0 empty,
// 1 partly filled, 2 completely opaque) used to skip empty space. Both are toroidal: a block's texel is its world position
// modulo the texture size, so moving the window only uploads new chunks.
// Beyond the window a column heightmap catches distant terrain.
// ---------------------------------------------------------------------------

@group(0) @binding(4) var vox: texture_3d<u32>;
@group(0) @binding(5) var vox_bricks: texture_3d<u32>;
@group(0) @binding(6) var heights: texture_2d<i32>;

struct PointLight {
    // xyz: position relative to cam_floor, w: half size of a glowing cube
    // (rays aim at its nearest point), 0 for a small flame
    pos: vec4<f32>,
    // rgb: emission 0..15, w: reach (blocks); negative for the held light,
    // which has no flood-filled counterpart
    color: vec4<f32>,
};
@group(0) @binding(7) var<storage, read> point_lights: array<PointLight>;

const GRID = vec3<i32>(256, 128, 256);
const BRICKS = vec3<i32>(64, 32, 64);
const HEIGHT_SIZE: i32 = 1024;

fn in_grid(c: vec3<i32>) -> bool {
    let w = c - g.grid_min.xyz;
    return all(w >= vec3<i32>(0)) && all(w < GRID);
}

fn leaf_blocks(abs_c: vec3<i32>) -> bool {
    // Stable dappling: about half of the leaf blocks stop light.
    let h = hash3(vec3<f32>(abs_c) + vec3<f32>(0.5));
    return h < 0.55;
}

// Box exit distance along the ray.
fn box_exit(o: vec3<f32>, inv_d: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>) -> f32 {
    let t0 = (lo - o) * inv_d;
    let t1 = (hi - o) * inv_d;
    let tf = max(t0, t1);
    return min(min(tf.x, tf.y), tf.z);
}

struct TraceResult {
    // 1 if unblocked, 0 if blocked
    vis: f32,
    // Distance travelled; if `left` the ray exited the window here.
    t: f32,
    left: bool,
};

// Walks the voxel window from `o` (relative to cam_floor) along unit `d` up
// to `max_t`. Empty bricks are skipped whole.
fn trace_grid(o: vec3<f32>, d: vec3<f32>, max_t: f32) -> TraceResult {
    var res = TraceResult(1.0, 0.0, false);
    let safe_d = select(d, vec3<f32>(1e-6), abs(d) < vec3<f32>(1e-6));
    let inv_d = 1.0 / safe_d;
    let step = vec3<i32>(sign(safe_d));
    let t_delta = abs(inv_d);
    // Above the highest terrain in the window and climbing: nothing left to
    // hit.
    let top = f32(g.height_min.w) + 1.0;
    var t = 0.0;
    for (var iter = 0; iter < 96; iter++) {
        if t >= max_t {
            res.t = max_t;
            return res;
        }
        let p = o + d * (t + 1e-3);
        if d.y >= 0.0 && p.y > top {
            res.t = max_t;
            return res;
        }
        let c = vec3<i32>(floor(p));
        if !in_grid(c) {
            res.t = t;
            res.left = true;
            return res;
        }
        let babs = (c + g.cam_floor.xyz) >> vec3<u32>(2u);
        let bv = textureLoad(vox_bricks, babs & (BRICKS - vec3<i32>(1)), 0).r;
        let lo = vec3<f32>(babs * 4 - g.cam_floor.xyz);
        let t_exit = box_exit(o, inv_d, lo, lo + vec3<f32>(4.0));
        if bv == 0u {
            t = t_exit;
            continue;
        }
        // Fine DDA through this brick.
        var cell = c;
        let next = vec3<f32>(cell) + select(vec3<f32>(0.0), vec3<f32>(1.0), step > vec3<i32>(0));
        var t_max = (next - o) * inv_d;
        for (var k = 0; k < 13; k++) {
            let abs_c = cell + g.cam_floor.xyz;
            let v = textureLoad(vox, abs_c & (GRID - vec3<i32>(1)), 0).r;
            if v == 1u || (v == 2u && leaf_blocks(abs_c)) {
                res.vis = 0.0;
                res.t = t;
                return res;
            }
            if t_max.x < t_max.y && t_max.x < t_max.z {
                t = t_max.x;
                cell.x += step.x;
                t_max.x += t_delta.x;
            } else if t_max.y < t_max.z {
                t = t_max.y;
                cell.y += step.y;
                t_max.y += t_delta.y;
            } else {
                t = t_max.z;
                cell.z += step.z;
                t_max.z += t_delta.z;
            }
            if t >= max_t || any(((cell + g.cam_floor.xyz) >> vec3<u32>(2u)) != babs) {
                break;
            }
        }
        t = max(t, t_exit);
    }
    res.t = t;
    return res;
}

// Visibility along a ray through the brick level only (blocky, but far
// cheaper): partly filled bricks dim the ray, full ones stop it. For light
// shafts, where blocky shadows are invisible.
fn trace_bricks(o: vec3<f32>, d: vec3<f32>, max_t: f32) -> f32 {
    // Brick space: brick boundaries are where absolute coordinates are
    // multiples of 4.
    let shift = vec3<f32>(g.cam_floor.xyz & vec3<i32>(3));
    let p = (o + shift) * 0.25;
    let base = g.cam_floor.xyz >> vec3<u32>(2u);
    let wmin = (g.cam_floor.xyz + g.grid_min.xyz) >> vec3<u32>(2u);
    let safe_d = select(d, vec3<f32>(1e-6), abs(d) < vec3<f32>(1e-6));
    let inv_d = 1.0 / safe_d;
    let step = vec3<i32>(sign(safe_d));
    let t_delta = abs(inv_d);
    var cell = vec3<i32>(floor(p));
    let next = vec3<f32>(cell) + select(vec3<f32>(0.0), vec3<f32>(1.0), step > vec3<i32>(0));
    var t_max = (next - p) * inv_d;
    let max_bt = max_t * 0.25;
    let top = (f32(g.height_min.w) + 1.0 + shift.y) * 0.25;
    var vis = 1.0;
    var t = 0.0;
    for (var i = 0; i < 40; i++) {
        let b = cell + base;
        let w = b - wmin;
        if any(w < vec3<i32>(0)) || any(w >= BRICKS) || t > max_bt {
            break;
        }
        let v = textureLoad(vox_bricks, b & (BRICKS - vec3<i32>(1)), 0).r;
        if v == 2u {
            return 0.0;
        }
        if v == 1u {
            vis *= 0.55;
            if vis < 0.05 {
                return 0.0;
            }
        }
        if d.y >= 0.0 && p.y + d.y * t > top {
            break;
        }
        if t_max.x < t_max.y && t_max.x < t_max.z {
            t = t_max.x;
            cell.x += step.x;
            t_max.x += t_delta.x;
        } else if t_max.y < t_max.z {
            t = t_max.y;
            cell.y += step.y;
            t_max.y += t_delta.y;
        } else {
            t = t_max.z;
            cell.z += step.z;
            t_max.z += t_delta.z;
        }
    }
    return vis;
}

// Continues a ray past the voxel window over the column heightmap, with
// growing steps. Returns visibility.
fn trace_heights(o: vec3<f32>, d: vec3<f32>, t0: f32, max_t: f32) -> f32 {
    var t = t0;
    var step = 2.0;
    let top = f32(g.height_min.w) + 1.0;
    for (var i = 0; i < 40; i++) {
        t += step;
        step *= 1.15;
        if t > max_t {
            break;
        }
        let p = o + d * t;
        if p.y > top {
            break;
        }
        let c = vec2<i32>(floor(p.xz));
        let w = c - g.height_min.xz;
        if any(w < vec2<i32>(0)) || any(w >= vec2<i32>(HEIGHT_SIZE)) {
            break;
        }
        let h = textureLoad(heights, (c + g.cam_floor.xz) & vec2<i32>(HEIGHT_SIZE - 1), 0).r - g.cam_floor.y;
        if p.y < f32(h) + 1.0 {
            return 0.0;
        }
    }
    return 1.0;
}

// Visibility of the sun (or moon) from surface point `p` (relative to
// cam_floor) with normal `n`.
fn trace_sun(p: vec3<f32>, n: vec3<f32>) -> f32 {
    let d = g.light_dir.xyz;
    if dot(n, d) <= 0.0 {
        return 0.0;
    }
    let o = p + n * 0.02;
    let r = trace_grid(o, d, 320.0);
    if r.vis <= 0.0 {
        return 0.0;
    }
    if r.left {
        return trace_heights(o, d, r.t, 900.0);
    }
    return 1.0;
}

// Whether the ray o + d t, 0 < t < max_t, hits one of the occluder boxes
// (the player's body). `o` is relative to cam_floor, `d` normalised.
fn occluded(o: vec3<f32>, d: vec3<f32>, max_t: f32) -> bool {
    let n = u32(g.extra.w);
    if n == 0u {
        return false;
    }
    // Cheap reject against the bounding sphere first.
    let oc = o - g.occ_sphere.xyz;
    let r = g.occ_sphere.w;
    let b = dot(oc, d);
    let c = dot(oc, oc) - r * r;
    let disc = b * b - c;
    if (c > 0.0 && b > 0.0) || disc < 0.0 || -b - sqrt(disc) > max_t {
        return false;
    }
    for (var i = 0u; i < n; i++) {
        let bx = g.occ[i];
        let lo = vec3<f32>(dot(bx.r0.xyz, o) + bx.r0.w, dot(bx.r1.xyz, o) + bx.r1.w, dot(bx.r2.xyz, o) + bx.r2.w);
        let ld = vec3<f32>(dot(bx.r0.xyz, d), dot(bx.r1.xyz, d), dot(bx.r2.xyz, d));
        let inv = 1.0 / select(ld, vec3<f32>(1e-8), abs(ld) < vec3<f32>(1e-8));
        let t1 = (vec3<f32>(-1.0) - lo) * inv;
        let t2 = (vec3<f32>(1.0) - lo) * inv;
        let tmin = max(max(min(t1.x, t2.x), min(t1.y, t2.y)), min(t1.z, t2.z));
        let tmax = min(min(max(t1.x, t2.x), max(t1.y, t2.y)), max(t1.z, t2.z));
        if tmax >= max(tmin, 1e-3) && tmin <= max_t {
            return true;
        }
    }
    return false;
}

// Interleaved gradient noise, for dithering ray-march offsets.
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

// Reconstructs a camera-relative position from a pixel and its depth.
fn reconstruct(px: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2<f32>(px.x * g.screen.z * 2.0 - 1.0, 1.0 - px.y * g.screen.w * 2.0);
    let w = g.inv_view_proj * vec4<f32>(ndc, depth, 1.0);
    return w.xyz / w.w;
}

// View ray direction through a pixel.
fn view_dir(px: vec2<f32>) -> vec3<f32> {
    let ndc = vec2<f32>(px.x * g.screen.z * 2.0 - 1.0, 1.0 - px.y * g.screen.w * 2.0);
    let w = g.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    return normalize(w.xyz / w.w);
}
