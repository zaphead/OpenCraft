// The surface of water, one quad to a block with corners shared between
// them, and the curtains it makes going over an edge. See waters.rs.

@group(0) @binding(1) var block_tex: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(1) @binding(0) var scene_depth: texture_depth_2d;
@group(1) @binding(1) var water_light: texture_2d<f32>;

// Pixels to a side for each one of `water_light`; as in gpu.rs.
const LIGHT_SCALE: f32 = 4.0;

// Speed a corner's full deflection stands for; as in waters.rs.
const TOP_RUN: f32 = 8.0;
const PIECES: f32 = 14.0;

fn unpack_light(l: u32) -> vec4<f32> {
    return vec4<f32>(f32((l >> 12u) & 15u), f32((l >> 8u) & 15u), f32((l >> 4u) & 15u), f32(l & 15u)) / 15.0;
}

fn from_eye(cell: vec3<i32>) -> vec3<f32> {
    return vec3<f32>(cell - g.cam_floor.xyz) - g.cam_frac.xyz;
}

struct SheetOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
    @location(1) light: vec4<f32>,
    @location(2) run: vec2<f32>,
    @location(3) foam: f32,
    @location(4) deep: f32,
    @location(5) @interpolate(flat) upright: u32,
    @location(6) lean: vec2<f32>,
};

@vertex
fn vs_sheet(
    @builtin(vertex_index) vi: u32,
    @location(0) cell: vec3<i32>,
    @location(1) heights: vec4<f32>,
    @location(2) run_x: vec4<f32>,
    @location(3) run_z: vec4<f32>,
    @location(4) light: vec4<u32>,
    @location(5) foam: vec4<f32>,
    @location(6) deep: vec4<f32>,
    @location(7) lean_x: vec4<f32>,
    @location(8) lean_z: vec4<f32>,
    @location(9) kind: u32,
    @location(10) bed: f32,
) -> SheetOut {
    // Split along the diagonal whose ends are nearer in height, so slopes
    // fold the way water would.
    var across = array<u32, 6>(0u, 1u, 3u, 0u, 3u, 2u);
    var other = array<u32, 6>(1u, 3u, 2u, 1u, 2u, 0u);
    var k = select(across[vi], other[vi], abs(heights.x - heights.w) > abs(heights.y - heights.z));
    var y = heights[k];
    if kind > 0u {
        // A side of it, from the bed up to the surface's edge.
        var ends = array<vec2<u32>, 4>(vec2<u32>(1u, 3u), vec2<u32>(0u, 2u), vec2<u32>(2u, 3u), vec2<u32>(0u, 1u));
        let e = ends[kind - 1u];
        k = select(e.x, e.y, vi == 1u || vi == 2u || vi == 4u);
        y = select(-bed, heights[k], vi == 2u || vi == 4u || vi == 5u);
    }
    var out: SheetOut;
    out.rel = from_eye(cell) + vec3<f32>(f32(k & 1u), y, f32(k >> 1u));
    out.clip = g.view_proj * vec4<f32>(out.rel, 1.0);
    out.light = unpack_light(light[k]);
    out.run = vec2<f32>(run_x[k], run_z[k]) * TOP_RUN;
    out.foam = foam[k];
    out.deep = deep[k] * 4.0;
    out.upright = min(kind, 1u);
    out.lean = vec2<f32>(lean_x[k], lean_z[k]);
    return out;
}

// --- the light on it, for one pixel in sixteen ---------------------------------

// What sheets and curtains both begin with.
struct LightIn {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
    @location(1) light: vec4<f32>,
};

fn torchlight(rel: vec3<f32>) -> vec3<f32> {
    let up = vec3<f32>(0.0, 1.0, 0.0);
    return direct_light(rel, rel + g.cam_frac.xyz + up * 0.02, up, true);
}

// Torchlight, and how much of the sun gets there past banks and trees.
@fragment
fn fs_light(in: LightIn) -> @location(0) vec4<f32> {
    let up = vec3<f32>(0.0, 1.0, 0.0);
    let p = in.rel + g.cam_frac.xyz;
    let torch = torchlight(in.rel);
    var open = 1.0;
    if dot(in.rel, in.rel) < 6400.0 && in.light.x > 0.0 && g.light_color.g > 1e-4 {
        open = trace_sun(p, up) * sky_gate(in.light.x);
    }
    return vec4<f32>(torch, open);
}

// What it found, between the four nearest that lie on water. Where they don't
// agree about the torches a shadow ends, and that's worth a closer look: its
// edge is sharp.
fn found_light(frag: vec2<f32>, rel: vec3<f32>) -> vec4<f32> {
    let at = frag / LIGHT_SCALE - 0.5;
    let i = vec2<i32>(floor(at));
    let f = at - floor(at);
    let last = vec2<i32>(textureDimensions(water_light)) - 1;
    var sum = vec4<f32>(0.0);
    var all = 0.0;
    var least = 1e9;
    var most = 0.0;
    for (var k = 0; k < 4; k++) {
        let d = vec2<i32>(k & 1, k >> 1);
        let l = textureLoad(water_light, clamp(i + d, vec2<i32>(0), last), 0);
        if l.a >= 0.0 {
            let w = mix(1.0 - f.x, f.x, f32(d.x)) * mix(1.0 - f.y, f.y, f32(d.y)) + 1e-3;
            sum += l * w;
            all += w;
            least = min(least, l.r);
            most = max(most, l.r);
        }
    }
    if all == 0.0 {
        return vec4<f32>(torchlight(rel), 1.0);
    }
    let found = sum / all;
    if most - least > 0.2 * most + 0.002 {
        return vec4<f32>(torchlight(rel), found.a);
    }
    return found;
}

fn light_on(frag: vec2<f32>, rel: vec3<f32>, light: vec4<f32>) -> Lit {
    let sky = light_curve(light.x);
    let found = found_light(frag, rel);
    let glow = block_light(light.yzw) * g.ambient.w * flood_share(length(rel)) + found.rgb;
    let shade = g.light_color.rgb * max(g.light_dir.y, 0.0) * 0.9 * sky * (1.0 - found.a);
    return Lit(open_light() * sky + glow - shade, sky);
}

@fragment
fn fs_sheet(in: SheetOut) -> @location(0) vec4<f32> {
    if dissolved(in.clip.xy, in.rel, 1.0) {
        discard;
    }
    let dist = length(in.rel);
    let up = normalize(vec3<f32>(-in.lean.x, 1.0, -in.lean.y));
    let l = light_on(in.clip.xy, in.rel, in.light);
    let speed = length(in.run);
    // White where it hurries downhill and where a fall comes in.
    let churn = clamp(in.foam * 0.95 + smoothstep(1.6, 4.5, speed) * 0.35 + smoothstep(0.25, 0.7, length(up.xz)) * 0.45 * smoothstep(0.3, 1.5, speed), 0.0, 1.0);
    let n = normalize(flowing_ripple(floor(plane_pos(in.rel) * 16.0) / 16.0, dist, in.run) + vec3<f32>(up.x, 0.0, up.z) * 0.8);
    return shade_water(in.clip.xyz, in.rel, n, l, g.fog.xy, in.upright == 1u, in.run, churn, in.deep);
}

struct CurtainOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
    @location(1) light: vec4<f32>,
    // Along the edge (wrapped world position), and how far down.
    @location(2) st: vec2<f32>,
    // Height over the lip's foot, and the heights it hangs between.
    @location(3) y: f32,
    @location(4) @interpolate(flat) span: vec2<f32>,
    @location(5) normal: vec3<f32>,
    @location(6) @interpolate(flat) open: u32,
};

@vertex
fn vs_curtain(
    @builtin(vertex_index) vi: u32,
    @location(0) at: vec3<i32>,
    @location(1) lip: vec2<f32>,
    @location(2) along: vec4<i32>,
    @location(3) leaves: vec4<f32>,
    @location(4) span: vec2<f32>,
    @location(5) light: vec2<u32>,
    @location(6) open: u32,
) -> CurtainOut {
    var quad = array<vec2<f32>, 6>(vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
    let q = quad[vi % 6u];
    let s = (f32(vi / 6u) + q.y) / PIECES;
    let top = mix(lip.x, lip.y, q.x);
    let all = max(top - span.y, 0.01);
    // Most pieces go to the bend at the top.
    let bend = min(all, 2.5);
    let k = min(s / 0.6, 1.0);
    let down = k * k * bend + max(s - 0.6, 0.0) / 0.4 * (all - bend);
    // Thrown out by its own speed, but never past the middle of its column.
    let leave = mix(leaves.xy, leaves.zw, q.x);
    let far = 0.46 * (1.0 - exp(-2.6 * sqrt(down)));
    var out: CurtainOut;
    let foot = vec3<f32>(f32(along.x) * q.x + leave.x * far, top - down, f32(along.y) * q.x + leave.y * far);
    out.rel = from_eye(at) + foot;
    out.clip = g.view_proj * vec4<f32>(out.rel, 1.0);
    out.light = mix(unpack_light(light.x), unpack_light(light.y), clamp(down / max(all, 1.0), 0.0, 1.0));
    let home = vec2<f32>(at.xz & vec2<i32>(1023)) + vec2<f32>(along.xy) * q.x;
    out.st = vec2<f32>(home.x + home.y, down);
    out.y = top - down;
    out.span = span;
    // From lying flat to standing upright as it goes over.
    let upright = 1.0 - exp(-1.6 * down);
    out.normal = normalize(vec3<f32>(leave.x * upright, 1.02 - upright, leave.y * upright) + vec3<f32>(0.0, 1e-3, 0.0));
    out.open = open;
    return out;
}

@fragment
fn fs_curtain(in: CurtainOut) -> @location(0) vec4<f32> {
    if dissolved(in.clip.xy, in.rel, 1.0) {
        discard;
    }
    let q = floor(in.st * 16.0) / 16.0;
    // Neither end is cut off straight.
    let ragged = cell_noise(vec2<f32>(q.x * 2.0, 3.0)) * 1.4;
    if in.y > in.span.x + ragged - 0.5 && in.span.x < 0.5 {
        discard;
    }
    let over = in.y - in.span.y;
    let all = max(in.st.y + over, 0.01);
    var end = 1.0;
    if in.open == 1u {
        // It frays into mist.
        end = 1.0 - smoothstep(0.35, 1.0, in.st.y / all + (cell_noise(vec2<f32>(q.x * 1.3, q.y * 0.15 - g.fog.z * 1.5)) - 0.5) * 0.3);
    }
    let l = light_on(in.clip.xy, in.rel, in.light);
    let c = shade_fall(in.clip.xyz, in.rel, normalize(in.normal), l, q, over, in.open == 0u);
    return vec4<f32>(c.rgb, c.a * end);
}
