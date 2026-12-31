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
    // x: brightness setting 0..1, y: distance from the eye where traced
    // lights have faded into flood light, z: how much of the haze is only low
    // down, so that it thins out looking up, 0..1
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
    occ: array<OccBox, 24>,
    // x: wind and y: rain, 0..1; z: texture layer of still water, w: of
    // falling water
    weather: vec4<f32>,
    // x: radius and y: half height of the loaded chunks; z: overcast 0..1;
    // w: whether there's far land to take over from them (0/1)
    loaded: vec4<f32>,
    // Where distant falls and rising air are placed from, relative to the camera
    far_origin: vec4<f32>,
    // rgb: what greenery is tinted by; w: 1 if rain is snow, plus 2 if falls
    // are frozen
    season: vec4<f32>,
};

// An oriented box that casts traced shadows (the player's body), as three
// rows mapping a point relative to cam_floor into the box's [-1, 1]^3.
struct OccBox {
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

const NEAR: f32 = 0.05;

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Tone curve used by every output path. Rolls off highlights like film but
// leaves dark tones where they are, so shade keeps its detail, and eases
// colours back a little.
fn tonemap(x: vec3<f32>) -> vec3<f32> {
    let c = max(x, vec3<f32>(0.0));
    let o = clamp((c * (2.0 * c + 0.25)) / (c * (1.95 * c + 0.9) + 0.25), vec3<f32>(0.0), vec3<f32>(1.0));
    return mix(vec3<f32>(luminance(o)), o, 0.88);
}

// Seeing in the dark: eyes lose colour in dim light, so moonlit scenes turn
// grey-blue while torchlit ones keep their colour. `c` is raw radiance,
// before exposure.
fn night_vision(c: vec3<f32>) -> vec3<f32> {
    let l = luminance(c);
    let dim = 1.0 - smoothstep(0.004, 0.05, l);
    return mix(c, l * vec3<f32>(0.88, 0.97, 1.1), dim * 0.75);
}

// ---------------------------------------------------------------------------
// Sky and fog
// ---------------------------------------------------------------------------

fn fog_color(dir: vec3<f32>) -> vec3<f32> {
    if g.fog.w > 0.5 {
        // As bright as the daylight that gets down here.
        let day = min(luminance(g.ambient.rgb) * 2.0, 1.0);
        return vec3<f32>(0.07, 0.24, 0.42) * day * g.sky_zenith.w;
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
    if dir.y < 0.0 {
        // Looking down through a lot of air, it's blue as well.
        c = mix(horizon, g.sky_zenith.rgb * g.sky_zenith.w * 1.25, min(-dir.y * 1.1, 0.42));
    }
    return c;
}

fn sky_color(dir: vec3<f32>) -> vec3<f32> {
    var c = sky_base(dir);
    if g.fog.w > 0.5 {
        return c;
    }
    // Sun disc and glow: far brighter than the sky so it blooms.
    // Storm clouds hide all of it.
    let clear = max(1.0 - g.loaded.z * 1.6, 0.0);
    let s = dot(dir, g.sun.xyz);
    c += vec3<f32>(1.0, 0.95, 0.8) * smoothstep(0.9993, 0.9996, s) * 24.0 * clear;
    c += vec3<f32>(1.0, 0.8, 0.5) * pow(max(s, 0.0), 300.0) * 2.0 * clear;
    let night = (1.0 - g.sun.w) * clear;
    let phase = g.sky_horizon.w;
    let moonlight = pow((1.0 + cos(phase * 6.2832)) * 0.5, 1.7);
    // Stars: more and brighter on dark nights, each its own brightness.
    let cell = floor(dir * 180.0);
    let h = hash3(cell);
    let star = step(0.9985 - 0.0012 * (1.0 - moonlight), h) * fract(h * 917.0) * smoothstep(0.72, 0.87, night) * smoothstep(0.0, 0.2, dir.y);
    c += vec3<f32>(0.9, 0.93, 1.0) * star * 2.0;
    c += moon_disc(dir, phase) * night;
    // A faint halo around a bright moon.
    let m = max(dot(dir, -g.sun.xyz), 0.0);
    c += vec3<f32>(0.5, 0.55, 0.65) * pow(m, 3000.0) * 0.03 * moonlight * night;
    return c;
}

// What haze turns into in some direction: the sky there, so that whatever is
// lost in it leaves no outline.
fn haze(rel: vec3<f32>) -> vec3<f32> {
    return sky_base(normalize(rel));
}

// How much of what's over there is lost in the haze, 0..1.
fn haze_share(rel: vec3<f32>) -> f32 {
    let d = length(rel);
    let up = smoothstep(0.12, 0.62, rel.y / max(d, 1e-3)) * g.params.z;
    // Where there's little of it, it still has to hide where the land ends.
    let edge = smoothstep(FAR_RANGE * 0.72, FAR_RANGE * 0.98, d);
    return max(smoothstep(g.fog.x, g.fog.y, d * (1.0 - 0.8 * up)), edge);
}

fn apply_fog(c: vec3<f32>, rel: vec3<f32>) -> vec3<f32> {
    let d = length(rel);
    if d <= g.fog.x && g.fog.w < 0.5 {
        return c;
    }
    let f = haze_share(rel);
    if g.fog.w > 0.5 {
        // Seen through water: clear up close, then a gentle blue-green tint
        // builds before the fog closes in far out.
        let tint = mix(vec3<f32>(1.0), vec3<f32>(0.62, 0.9, 1.0), smoothstep(2.0, 24.0, d));
        return mix(c * tint, fog_color(rel), f);
    }
    return mix(c, haze(rel), f);
}

// ---------------------------------------------------------------------------
// Light
// ---------------------------------------------------------------------------

// Flood-fill level (0..1) to light. Each level is noticeably dimmer than the
// last; the brightness setting flattens the curve.
fn light_curve(x: f32) -> f32 {
    let moody = x / (2.6 - 1.6 * x);
    let bright = 1.0 - pow(1.0 - x, 2.2);
    return mix(moody, bright, g.params.x * 0.8);
}

// Coloured block light (0..1 per channel). Flooding takes a level off every
// channel per block, which would turn a torch from yellow to deep red on the
// way out: brightness comes from the strongest channel, and the hue from the
// levels as they were at the source.
fn block_light(x: vec3<f32>) -> vec3<f32> {
    let m = max(x.r, max(x.g, x.b));
    var c = x + (1.0 - m);
    if x.r >= m {
        // Firelight runs out of blue first, and what it had is lost: keep it
        // amber rather than pink.
        c.b = min(c.b, mix(c.g * 0.65, 1.0, smoothstep(0.0, 0.1, x.b)));
    }
    return light_curve(m) * pow(c, vec3<f32>(1.3));
}

// Directional shading of the sky's ambient light: tops brightest, sides
// distinct, bottoms darkest. Works for any normal.
fn ambient_shade(n: vec3<f32>) -> f32 {
    let a = abs(n);
    return 0.86 * a.x + 0.77 * a.z + select(0.68, 1.0, n.y > 0.0) * a.y;
}

// Torches, lanterns and the like light only what they can see: what they
// can't is dark. Flood-filled light stands in for the ones too far off to
// trace, taking over with distance from the eye.
fn flood_share(dist: f32) -> f32 {
    return smoothstep(g.params.y * 0.75, g.params.y, dist);
}

// Traced sun visibility is gated by sky light so that nothing deep in a
// sealed cave catches the sun through unloaded or out-of-window terrain.
fn sky_gate(sky: f32) -> f32 {
    return smoothstep(0.0, 0.3, sky);
}

// Incoming light (to be multiplied by albedo). `blk` is RGB flood light 0..1,
// `point` direct light from torches and other traced lights, `kept` the
// `flood_share` there.
fn surface_light(n: vec3<f32>, sky: f32, blk: vec3<f32>, sun_vis: f32, point: vec3<f32>, kept: f32) -> vec3<f32> {
    var l = g.ambient.rgb * light_curve(sky) * ambient_shade(n);
    l += g.light_color.rgb * max(dot(n, g.light_dir.xyz), 0.0) * sun_vis;
    if kept > 0.0 {
        l += block_light(blk) * g.ambient.w * kept * ambient_shade(n);
    }
    l += point;
    // The brightness setting also lifts the darkest areas a little.
    l += vec3<f32>(0.8, 0.86, 1.0) * (g.params.x * g.params.x * 0.05);
    return l;
}

// Light from a point source of `emission` (0..15 per channel) at distance
// `d`, mimicking the flood fill's falloff (one level per block).
fn point_falloff(emission: vec3<f32>, d: f32) -> vec3<f32> {
    let m = max(emission.r, max(emission.g, emission.b));
    let x = clamp((m - d) / 15.0, 0.0, 1.0);
    // Ease out the last levels so a light's reach has no visible rim.
    return light_curve(x) * smoothstep(0.0, 0.25, x) * pow((emission + (15.0 - m)) / 15.0, vec3<f32>(1.3));
}

// Wrapped Lambert so light still reaches faces turned slightly away, as flood
// light does.
fn wrap_lambert(n: vec3<f32>, l: vec3<f32>) -> f32 {
    return clamp(dot(n, l) * 0.65 + 0.35, 0.0, 1.0);
}

// How strongly an emissive surface glows: its bright pixels light up (a
// lamp's panes, a crystal's facets) while darker frames don't.
fn glow_strength(albedo: vec3<f32>) -> f32 {
    return smoothstep(0.3, 0.55, luminance(albedo));
}

// The least any pixel of a flame glows, down to its dark red tips.
const FLAME_GLOW: f32 = 0.35;
const GLOW: f32 = 2.5;

// ---------------------------------------------------------------------------
// Voxel tracing
//
// A window of the world around the camera lives on the GPU as one byte per
// block (0 clear, 1 solid, more: a shape made of boxes), one bit per block
// (anything there?) and one byte per 4³ brick: how many bricks off the
// nearest with anything in it is, 0 where that's this one, 255 if it's solid
// through. All are toroidal: a block's texel is its world position modulo the
// texture size, so moving the window only uploads new chunks.
// Beyond the window a column heightmap catches distant terrain.
// ---------------------------------------------------------------------------

@group(0) @binding(4) var vox: texture_3d<u32>;
@group(0) @binding(5) var vox_bricks: texture_3d<u32>;
@group(0) @binding(8) var vox_masks: texture_3d<u32>;
// Where each shape's boxes start | how many << 16; then the boxes, in
// sixteenths, five bits a coordinate: least x, y, z, greatest x, y, z.
@group(0) @binding(9) var<storage, read> shapes: array<u32>;
@group(0) @binding(6) var heights: texture_2d<i32>;

struct PointLight {
    // xyz: position relative to cam_floor, w: half size of a glowing cube
    // (rays aim at its nearest point), 0 for a small flame
    pos: vec4<f32>,
    // rgb: emission 0..15, w: reach (blocks); negative for the held light,
    // which moves with the body and so is never shadowed by it
    color: vec4<f32>,
    // x: brightness, 1 but for the flicker of a flame
    glow: vec4<f32>,
};
@group(0) @binding(7) var<storage, read> point_lights: array<PointLight>;

const GRID = vec3<i32>(256, 128, 256);
const BRICKS = vec3<i32>(64, 32, 64);
const HEIGHT_SIZE: i32 = 1024;

fn in_grid(c: vec3<i32>) -> bool {
    let w = c - g.grid_min.xyz;
    return all(w >= vec3<i32>(0)) && all(w < GRID);
}

// Whether a ray meets one of the boxes of a shape before `max_t`. `o` is
// relative to the corner of its block.
fn hits_shape(shape: u32, o: vec3<f32>, inv_d: vec3<f32>, max_t: f32) -> bool {
    let first = shapes[shape] & 0xffffu;
    let end = first + (shapes[shape] >> 16u);
    for (var i = first; i < end; i++) {
        let b = shapes[i];
        let lo = vec3<f32>(vec3<u32>(b, b >> 5u, b >> 10u) & vec3<u32>(31u)) / 16.0;
        let hi = vec3<f32>(vec3<u32>(b >> 15u, b >> 20u, b >> 25u) & vec3<u32>(31u)) / 16.0;
        let t0 = (lo - o) * inv_d;
        let t1 = (hi - o) * inv_d;
        let near = min(t0, t1);
        let far = max(t0, t1);
        let enter = max(max(near.x, near.y), max(near.z, 0.0));
        if enter < min(min(far.x, far.y), min(far.z, max_t)) {
            return true;
        }
    }
    return false;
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
// to `max_t`, crossing open air in strides.
fn trace_grid(o: vec3<f32>, d: vec3<f32>, max_t: f32) -> TraceResult {
    var res = TraceResult(1.0, 0.0, false);
    let safe_d = select(d, vec3<f32>(1e-6), abs(d) < vec3<f32>(1e-6));
    let inv_d = 1.0 / safe_d;
    let ahead = safe_d > vec3<f32>(0.0);
    let step = select(vec3<i32>(-1), vec3<i32>(1), ahead);
    let t_delta = abs(inv_d);
    // Above the highest terrain in the window and climbing: nothing left to
    // hit.
    let top = f32(g.height_min.w) + 1.0;
    var t = 0.0;
    for (var iter = 0; iter < 64; iter++) {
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
        let brick = (c + g.cam_floor.xyz) >> vec3<u32>(2u);
        let texel = brick & (BRICKS - vec3<i32>(1));
        let stride = textureLoad(vox_bricks, texel, 0).r;
        let corner = brick * 4 - g.cam_floor.xyz;
        if stride == 255u {
            res.vis = 0.0;
            res.t = t;
            return res;
        }
        if stride > 0u {
            let reach = i32(stride) * 4;
            t = box_exit(o, inv_d, vec3<f32>(corner + 4 - reach), vec3<f32>(corner + reach));
            continue;
        }
        // Block by block through this brick.
        let mask = textureLoad(vox_masks, texel, 0).rg;
        var cell = c - corner;
        var t_max = (vec3<f32>(c) + select(vec3<f32>(0.0), vec3<f32>(1.0), ahead) - o) * inv_d;
        for (var k = 0; k < 10; k++) {
            let bit = u32(cell.x + cell.y * 4 + (cell.z & 1) * 16);
            if ((select(mask.x, mask.y, cell.z > 1) >> bit) & 1u) == 1u {
                let at = cell + corner;
                let v = textureLoad(vox, (at + g.cam_floor.xyz) & (GRID - vec3<i32>(1)), 0).r;
                if v == 1u || hits_shape(v, o - vec3<f32>(at), inv_d, max_t) {
                    res.vis = 0.0;
                    res.t = t;
                    return res;
                }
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
            if t >= max_t || any((cell & vec3<i32>(3)) != cell) {
                break;
            }
        }
    }
    res.t = t;
    return res;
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

// A direction or point spread over a small disc facing `d`: `s` is a point of
// the unit disc.
fn on_disc(d: vec3<f32>, s: vec2<f32>) -> vec3<f32> {
    let u = normalize(cross(d, select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(d.y) > 0.9)));
    return u * s.x + cross(d, u) * s.y;
}

// Visibility of the sun (or moon) from surface point `p` (relative to
// cam_floor) with normal `n`.
fn trace_sun(p: vec3<f32>, n: vec3<f32>) -> f32 {
    return trace_sky_light(p, n, g.light_dir.xyz);
}

// The same towards `d`, some point of the sun's disc.
fn trace_sky_light(p: vec3<f32>, n: vec3<f32>, d: vec3<f32>) -> f32 {
    if dot(n, d) <= 0.0 {
        return 0.0;
    }
    let o = p + n * 0.02;
    let r = trace_grid(o, d, 320.0);
    if r.vis <= 0.0 {
        return 0.0;
    }
    if r.left {
        // Far land is only about as high as the real ground, so its rays
        // start clear of that.
        let clear = max(length(p - g.cam_frac.xyz) - 110.0, 0.0) / 110.0;
        return trace_heights(o + (n + vec3<f32>(0.0, 1.0, 0.0)) * clear, d, r.t, 900.0);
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

// Lights add up as their cubes, so that where their shadows overlap one fades
// into the other without two torches being twice as bright.
fn from_cubes(sum: vec3<f32>) -> vec3<f32> {
    return pow(sum, vec3<f32>(1.0 / 3.0));
}

// Radius of a flame in blocks, for the softness of its shadows.
const FLAME_SPREAD: f32 = 0.11;

// What a light would give a surface if nothing stood in the way, and the ray
// that finds out.
struct Aim {
    light: vec3<f32>,
    dir: vec3<f32>,
    reach: f32,
};

// Aims at a light from `o`, just off a surface facing `n` (relative to
// cam_floor). `spot` picks a point of the flame (0 for its middle).
fn aim_at(l: PointLight, o: vec3<f32>, n: vec3<f32>, spot: vec2<f32>, share: f32) -> Aim {
    var a: Aim;
    // A glowing cube shines from its whole surface, and a merged group of
    // flames from all of them: aim at the nearest point, so blocks beside a
    // lamp don't shadow it.
    let half = abs(l.pos.w);
    let away = l.pos.xyz - o;
    let far = abs(l.color.w) + half * 1.7321 + 1.0;
    if dot(away, away) > far * far {
        return a;
    }
    let shift = on_disc(normalize(away), spot) * FLAME_SPREAD;
    var target_p = clamp(o + shift * 2.0, l.pos.xyz - vec3<f32>(half), l.pos.xyz + vec3<f32>(half));
    if l.pos.w <= 0.0 {
        target_p += shift;
    }
    let extra = select(0.0, 0.5, l.pos.w > 0.0);
    let v = target_p - o;
    let d = length(v);
    a.dir = v / max(d, 1e-4);
    a.reach = d - 0.03;
    // The held light has no flood light to fade into.
    let w = select(share, 1.0, l.color.w < 0.0);
    a.light = min(point_falloff(l.color.rgb, d + extra) * wrap_lambert(n, a.dir) * w, vec3<f32>(1.0)) * l.glow.x;
    return a;
}

// How much a light matters beside what's there already (as cubes): one too
// dim isn't worth a ray. It fades out, so there's no edge where it stops.
fn matters(light: vec3<f32>, there: vec3<f32>) -> f32 {
    let most = max(light.r, max(light.g, light.b));
    if most <= 0.004 {
        return 0.0;
    }
    return smoothstep(0.16, 0.5, most * most * most / max(max(there.r, max(there.g, there.b)), 1e-9));
}

// Whether something stands in the way; `body` is whether bodies' boxes count.
fn blocked(l: PointLight, a: Aim, o: vec3<f32>, body: bool) -> bool {
    if a.reach <= 0.0 {
        return false;
    }
    return trace_grid(o, a.dir, a.reach).vis <= 0.0 || (body && l.color.w >= 0.0 && occluded(o, a.dir, a.reach));
}

// The light of every torch and lantern around on a surface at `rel` facing
// `n`, for what isn't in the G-buffer. `o` is where to look for the lights
// from, relative to cam_floor.
fn direct_light(rel: vec3<f32>, o: vec3<f32>, n: vec3<f32>, body: bool) -> vec3<f32> {
    let share = 1.0 - flood_share(length(rel));
    var sum = vec3<f32>(0.0);
    for (var i = 0; i < g.grid_min.w; i++) {
        let l = point_lights[i];
        let a = aim_at(l, o, n, vec2<f32>(0.0), share);
        let m = matters(a.light, sum);
        // Boxes shadow each other, but not their own far sides.
        if m > 0.0 && !blocked(l, a, o, body && dot(n, l.pos.xyz - o) > 0.0) {
            let c = a.light * m;
            sum += c * c * c;
        }
    }
    return from_cubes(sum) * g.ambient.w;
}

// ---------------------------------------------------------------------------
// What the G-buffer holds
// ---------------------------------------------------------------------------

// Faces as in world.wgsl; plants and flames are all 6, lit like the ground.
const SURFACE_NORMAL = array<vec3<f32>, 8>(
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0),
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0),
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, -1.0),
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
);

// The albedo's alpha carries the face and how strongly the pixel glows.
fn pack_surface(face: u32, glow: f32) -> f32 {
    return f32(min(face, 6u) | (u32(clamp(glow, 0.0, 1.0) * 31.0 + 0.5) << 3u)) / 255.0;
}

fn surface_face(a: f32) -> u32 {
    return u32(a * 255.0 + 0.5) & 7u;
}

fn surface_glow(a: f32) -> f32 {
    return f32(u32(a * 255.0 + 0.5) >> 3u) / 31.0;
}

const NO_SURFACE: u32 = 0xffffffffu;

// A number for the flat surface `p` (relative to cam_floor) lies on, the same
// all over it and different on every other: its face, and how far along in
// sixteenths. Plants have no flat of their own and go by height.
fn surface_id(p: vec3<f32>, face: u32) -> u32 {
    let along = select(dot(p, abs(SURFACE_NORMAL[face])) * 16.0, p.y * 2.0, face == 6u);
    return u32(i32(floor(along + 0.5)) + 0x100000) << 3u | face;
}

// Which of its four drawings a flame shows now. `phase` tells flames apart.
fn flame_frame(phase: f32) -> u32 {
    let beat = floor(g.fog.z * 9.0 + phase * 7.0);
    return u32(hash3(vec3<f32>(beat % 512.0, floor(phase * 64.0), 3.0)) * 3.999);
}

// Interleaved gradient noise, for dithering ray-march offsets.
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

// ---------------------------------------------------------------------------
// Handing over from the loaded chunks to far land, and from each size of its
// cells to the next (see far.rs)
// ---------------------------------------------------------------------------

// How far off cells of 1, 2, 4 and 8 blocks give way to the next size, and over
// what share of that distance (`SIZES` and `BLUR` in far.rs).
const SIZES = vec4<f32>(220.0, 480.0, 960.0, 1560.0);
// How far off land is made, as in far.rs.
const FAR_RANGE = 3000.0;
const BLUR: f32 = 0.07;
// Over how many blocks, across and up, the loaded chunks give way.
const EDGE = vec2<f32>(56.0, 28.0);

// Below -1 where the loaded chunks are all there is, above 0 beyond them.
fn loaded_edge(rel: vec3<f32>) -> f32 {
    return max((length(rel.xz) - g.loaded.x) / EDGE.x, (abs(rel.y) - g.loaded.y) / EDGE.y);
}

// Whether a pixel is left to whatever takes over there. `note` is positive on
// loaded chunks; on far land its negative holds the size of the cells and, in
// what's after the point, half of how much is yet to appear. Both sides go by
// the same noise, and keep a little more than their share so that no gap shows
// where their surfaces don't quite meet.
fn dissolved(frag: vec2<f32>, rel: vec3<f32>, note: f32) -> bool {
    if g.loaded.w < 0.5 {
        return false;
    }
    let n = ign(floor(frag));
    let edge = loaded_edge(rel) + n;
    if note >= 0.0 {
        return edge > 0.05;
    }
    let cell = floor(-note);
    let d = length(rel) / (1.0 + BLUR * (n * 2.0 - 1.0));
    // Which of the sizes it is: 0 for cells of 1 block, 4 for those of 16.
    let i = firstLeadingBit(u32(cell));
    let nearest = SIZES[max(i, 1u) - 1u];
    let furthest = SIZES[min(i, 3u)];
    return edge < -0.05 || n < 2.0 * fract(-note) || (cell > 1.5 && d < nearest - cell) || (cell < 15.0 && d > furthest + 2.0 * cell);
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

// Blocks in the plane, wrapped where the noise and the waves repeat.
fn plane_pos(rel: vec3<f32>) -> vec2<f32> {
    return rel.xz + g.cam_frac.xz + vec2<f32>(g.cam_floor.xz & vec2<i32>(1023));
}

fn cell_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = p - i;
    let u = f * f * (3.0 - 2.0 * f);
    let h = vec3<f32>(0.0, 1.0, 7.0);
    let a = hash3(vec3<f32>(i, 7.0));
    let b = hash3(vec3<f32>(i + h.yx, 7.0));
    let c = hash3(vec3<f32>(i + h.xy, 7.0));
    let d = hash3(vec3<f32>(i + h.yy, 7.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}
