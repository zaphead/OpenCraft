// Chunk geometry via vertex pulling: each quad is 4 u32 in a storage buffer
// (see mesher.rs); vertex_index / 4 selects the quad and vertex_index % 4
// the corner.

@group(0) @binding(1) var block_tex: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(0) @binding(3) var<storage, read> draw_offsets: array<vec4<f32>>;
@group(1) @binding(0) var<storage, read> quads: array<u32>;
// Only for water, drawn once everything solid is in.
@group(2) @binding(0) var scene_depth: texture_depth_2d;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    // sky, red, green, blue (0..1)
    @location(2) light: vec4<f32>,
    @location(3) ao: f32,
    @location(4) @interpolate(flat) face: u32,
    @location(5) rel: vec3<f32>,
    @location(6) @interpolate(flat) emissive: u32,
    // TINT | SHUFFLE | RIVER | its course << 3 | SPILL
    @location(7) @interpolate(flat) flags: u32,
};

// Greenery: its colour drifts from place to place.
const TINT: u32 = 1u;
// Loose ground: each block shows its texture another way round.
const SHUFFLE: u32 = 2u;
// Water running from the island's middle to its edge.
const RIVER: u32 = 4u;
// Water on its way downhill, with a sloping surface.
const SPILL: u32 = 64u;

// Faces 6 and 7 are the crossed sheets of plants.
const FACE_U = array<vec3<f32>, 8>(
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, 1.0),
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(1.0, 0.0, 0.0),
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(1.0, 0.0, 0.0),
    vec3<f32>(1.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, -1.0),
);
const FACE_V = array<vec3<f32>, 8>(
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, 1.0),
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
);
// Plants are lit like the ground they stand on.
const FACE_NORMAL = array<vec3<f32>, 8>(
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0),
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0),
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, -1.0),
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
);
// Matches FACE_FLIPPED in mesher.rs.
const FACE_FLIPPED = array<bool, 8>(true, false, true, false, false, true, false, false);

fn corner_duv(face: u32, k: u32, back: bool) -> vec2<f32> {
    var std_order = array<vec2<f32>, 4>(vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
    var flip_order = array<vec2<f32>, 4>(vec2<f32>(0.0, 0.0), vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 1.0), vec2<f32>(1.0, 0.0));
    if FACE_FLIPPED[face] != back {
        return flip_order[k];
    }
    return std_order[k];
}

fn face_uv(face: u32, p: vec3<f32>) -> vec2<f32> {
    switch face {
        case 0u: { return vec2<f32>(-p.z, -p.y); }
        case 1u: { return vec2<f32>(p.z, -p.y); }
        case 2u: { return vec2<f32>(p.x, p.z); }
        case 3u: { return vec2<f32>(p.x, -p.z); }
        case 4u: { return vec2<f32>(p.x, -p.y); }
        default: { return vec2<f32>(-p.x, -p.y); }
    }
}

fn unpack_light(l: u32) -> vec4<f32> {
    return vec4<f32>(f32((l >> 12u) & 15u), f32((l >> 8u) & 15u), f32((l >> 4u) & 15u), f32(l & 15u)) / 15.0;
}

// Where the wind has pushed the top of a plant.
// The same for everything at one spot, so stacked stems stay joined.
fn sway(rel: vec3<f32>) -> vec2<f32> {
    let p = plane_pos(rel);
    let t = g.fog.z;
    // Gusts wander over the meadow as long waves.
    let gust = 0.35 + 0.65 * smoothstep(-0.2, 1.0, sin(p.x * 0.0982 + p.y * 0.0491 - t * 1.1));
    let storm = 1.0 + g.weather.x * 2.0;
    return vec2<f32>(0.10 + 0.07 * sin(t * 2.7 + p.x * 1.3 + p.y * 0.7), 0.05 * sin(t * 2.1 + p.y * 1.7)) * gust * storm;
}

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    let q = vi >> 2u;
    let w0 = quads[q * 4u];
    let w1 = quads[q * 4u + 1u];
    let w2 = quads[q * 4u + 2u];
    let w3 = quads[q * 4u + 3u];

    var k = vi & 3u;
    if ((w1 >> 20u) & 1u) == 1u {
        k = (k + 1u) & 3u;
    }
    let fine = ((w1 >> 21u) & 1u) == 1u;
    var out: VsOut;
    var local: vec3<f32>;
    var face: u32;
    var flame = 0u;
    if ((w1 >> 30u) & 1u) == 1u {
        // Running water: a cell whose corners each have their own height.
        face = (w1 >> 22u) & 7u;
        let duv = corner_duv(face, k, false);
        let level = (w0 >> (15u + k * 4u)) & 15u;
        local = vec3<f32>(f32(w0 & 31u), f32((w0 >> 5u) & 31u), f32((w0 >> 10u) & 31u));
        local += FACE_U[face] * duv.x + vec3<f32>(FACE_V[face].x, 0.0, FACE_V[face].z) * duv.y;
        local += max(vec3<f32>(FACE_NORMAL[face].x, 0.0, FACE_NORMAL[face].z), vec3<f32>(0.0));
        local.y += select(f32(level) / 16.0, 1.0, level == 15u);
        out.uv = face_uv(face, local);
        out.ao = 1.0;
        out.emissive = 0u;
        out.flags = SPILL;
    } else if fine {
        // Small shapes, in sixteenths. Faces map onto the stick region of
        // their texture (columns 7.., rows ..16; caps at the top).
        face = (w1 >> 22u) & 7u;
        let origin = vec3<f32>(f32(w0 & 1023u), f32((w0 >> 10u) & 1023u), f32((w0 >> 20u) & 1023u)) / 16.0;
        let sw = f32((w1 & 15u) + 1u);
        let sh = f32(((w1 >> 4u) & 15u) + 1u);
        let u0 = select(7.0, 0.0, sw > 4.0);
        let duv = corner_duv(face, k, ((w1 >> 26u) & 1u) == 1u);
        local = origin + (FACE_U[face] * duv.x * sw + FACE_V[face] * duv.y * sh) / 16.0;
        out.ao = 1.0;
        out.emissive = (w1 >> 25u) & 1u;
        let burning = face >= 6u && out.emissive == 1u;
        if (w1 >> 31u) == 1u {
            // A wall torch leans out (`TORCH_LEAN`); its flame still
            // stands upright.
            let up = select(local.y, origin.y, burning) - floor(origin.y) - 2.0 / 16.0;
            let away = up * 0.4 - 1.0 / 16.0;
            let side = w0 >> 30u;
            let s = select(-away, away, (side & 1u) == 1u);
            local += select(vec3<f32>(0.0, 0.0, s), vec3<f32>(s, 0.0, 0.0), side < 2u);
        }
        if burning {
            let cell = floor(origin);
            let home = plane_pos(draw_offsets[ii].xyz + cell + vec3<f32>(0.5));
            flame = flame_frame(hash3(vec3<f32>(floor(home), cell.y)));
            out.uv = vec2<f32>(duv.x, 1.0 - duv.y);
        } else if face >= 6u {
            out.uv = vec2<f32>(duv.x, 1.0 - duv.y);
            let rooted = ((w1 >> 28u) & 1u) == 1u;
            if duv.y > 0.5 || !rooted {
                let push = sway(draw_offsets[ii].xyz + local);
                local += vec3<f32>(push.x, 0.0, push.y);
            }
            // Sinks into the ground with distance instead of vanishing.
            let range = draw_offsets[ii].w;
            local.y -= duv.y * sh / 16.0 * smoothstep(range * 0.7, range, length(draw_offsets[ii].xyz + local));
            // Darker down among the stems.
            out.ao = select(1.0, 0.25, rooted && duv.y < 0.5);
        } else if ((w1 >> 27u) & 1u) == 1u {
            out.uv = face_uv(face, local);
        } else if face == 2u || face == 3u {
            out.uv = vec2<f32>(u0 + duv.x * sw, select(14.0, 6.0, face == 2u) + duv.y * sh) / 16.0;
        } else {
            out.uv = vec2<f32>(u0 + duv.x * sw, 16.0 - duv.y * sh) / 16.0;
        }
        out.flags = (w1 >> 29u) & 1u;
    } else {
        face = (w0 >> 18u) & 7u;
        let origin = vec3<f32>(f32(w0 & 63u), f32((w0 >> 6u) & 63u), f32((w0 >> 12u) & 63u));
        let size = vec2<f32>(f32(((w0 >> 21u) & 31u) + 1u), f32(((w0 >> 26u) & 31u) + 1u));
        let duv = corner_duv(face, k, false);
        local = origin + FACE_U[face] * duv.x * size.x + FACE_V[face] * duv.y * size.y;
        if (w0 >> 31u) == 1u && (face == 2u || (face != 3u && duv.y > 0.5)) {
            local.y -= 0.125;
        }
        out.uv = face_uv(face, local);
        out.ao = f32((w1 >> (k * 2u)) & 3u) / 3.0;
        out.emissive = (w1 >> 22u) & 1u;
        out.flags = (w1 >> 23u) & 63u;
    }

    var l: u32;
    if k < 2u {
        l = (w2 >> (k * 16u)) & 0xFFFFu;
    } else {
        l = (w3 >> ((k - 2u) * 16u)) & 0xFFFFu;
    }
    let rel = draw_offsets[ii].xyz + local;
    out.clip = g.view_proj * vec4<f32>(rel, 1.0);
    out.layer = ((w1 >> 8u) & 4095u) + flame;
    out.light = unpack_light(l);
    out.face = face;
    out.rel = rel;
    return out;
}

// The block's texture, turned another way in each block where that hides
// the pattern.
fn block_color(in: VsOut) -> vec4<f32> {
    var uv = in.uv;
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    if (in.flags & SHUFFLE) != 0u {
        let h = hash3(vec3<f32>(floor(in.uv) + vec2<f32>(64.0), f32(in.face) + 3.0));
        uv *= vec2<f32>(select(-1.0, 1.0, h > 0.5), select(-1.0, 1.0, fract(h * 8.0) > 0.5));
    }
    // The level is worked out by hand: turning blocks round leaves jumps
    // between them that would throw off the usual sampling.
    let level = 0.5 * log2(max(max(dot(dx, dx), dot(dy, dy)), 1e-12)) + 4.0;
    return textureSampleLevel(block_tex, block_sampler, uv, in.layer, level);
}

// Sunnier and lusher stretches of meadow.
fn tinted(c: vec3<f32>, in: VsOut) -> vec3<f32> {
    if (in.flags & TINT) == 0u {
        return c;
    }
    // Leave earth, bark and fruit alone.
    let green = smoothstep(0.0, 0.25, (c.g - max(c.r, c.b)) / max(c.g, 0.01));
    if green <= 0.0 {
        return c;
    }
    let p = plane_pos(in.rel);
    let broad = cell_noise(p / 32.0);
    let fine = cell_noise(p / 8.0 + vec2<f32>(17.0));
    let k = broad * 0.7 + fine * 0.3;
    let t = mix(vec3<f32>(0.90, 0.97, 0.98), vec3<f32>(1.16, 1.06, 0.92), smoothstep(0.25, 0.75, k));
    return c * mix(vec3<f32>(1.0), t, green);
}

// Falling water: streaks racing down, whiter towards the edges of the light.
fn falling_water(in: VsOut, l: vec3<f32>) -> vec4<f32> {
    let p = plane_pos(in.rel);
    let y = in.rel.y + g.cam_frac.y + f32(g.cam_floor.y & 1023);
    let across = select(select(p.x, p.y, in.face < 2u), p.x + p.y, in.face == 2u || in.face == 3u);
    let q = floor(vec2<f32>(across, y) * 16.0) / 16.0;
    let t = g.fog.z;
    let a = cell_noise(vec2<f32>(q.x * 2.5, q.y * 0.22 + t * 2.2));
    let b = cell_noise(vec2<f32>(q.x * 6.0 + 31.0, q.y * 0.5 + t * 3.4));
    let streak = a * 0.6 + b * 0.4;
    // Streaks blur into white with distance, as the far part of a fall is drawn.
    let far = smoothstep(20.0, 90.0, length(in.rel));
    let c = mix(mix(vec3<f32>(0.16, 0.36, 0.52), vec3<f32>(0.30, 0.47, 0.62), far), vec3<f32>(0.62, 0.74, 0.82), smoothstep(0.34, 0.74, streak)) * l;
    let f = smoothstep(g.fog.x, g.fog.y, length(in.rel));
    return vec4<f32>(apply_fog(c, in.rel), mix(0.66 + streak * 0.34, 1.0, max(f, far * 0.7)));
}

@fragment
fn fs_translucent(in: VsOut) -> @location(0) vec4<f32> {
    let sky = light_curve(in.light.x);
    let dist = length(in.rel);
    let glow = block_light(in.light.yzw) * g.ambient.w * flood_share(dist)
        + direct_light(in.rel, in.rel + g.cam_frac.xyz + vec3<f32>(0.0, 0.02, 0.0), vec3<f32>(0.0, 1.0, 0.0), true);
    var l = Lit(open_light() * sky + glow, sky);
    if in.layer == u32(g.weather.w) {
        return falling_water(in, l.body);
    }
    if dist < 80.0 && sky > 0.0 {
        // The shade of banks and trees lies on the water too.
        let open = trace_sun(in.rel + g.cam_frac.xyz, vec3<f32>(0.0, 1.0, 0.0)) * sky_gate(in.light.x);
        l.body -= g.light_color.rgb * max(g.light_dir.y, 0.0) * 0.9 * sky * (1.0 - open);
    }
    var flow = vec2<f32>(0.0);
    var churn = 0.0;
    var up = vec3<f32>(0.0, 1.0, 0.0);
    if (in.flags & RIVER) != 0u {
        let course = f32((in.flags >> 3u) & 7u) * 0.7853982;
        flow = vec2<f32>(cos(course), sin(course)) * 0.9;
        churn = 0.12;
    }
    if (in.flags & SPILL) != 0u {
        up = normalize(cross(dpdy(in.rel), dpdx(in.rel)));
        up *= sign(up.y + 1e-5);
        flow = up.xz * 3.5;
        churn = clamp(0.2 + length(up.xz) * 0.9, 0.0, 0.9);
    }
    let upright = in.face != 2u && in.face != 3u;
    let n = normalize(flowing_ripple(floor(plane_pos(in.rel) * 16.0) / 16.0, dist, flow) + vec3<f32>(up.x, 0.0, up.z));
    return shade_water(in.clip.xy, in.rel, n, l, g.fog.xy, upright, flow, churn);
}

// G-buffer output: lighting happens later, once per pixel.
struct GBuffer {
    // rgb: albedo with ambient occlusion applied, a: see `pack_surface`
    @location(0) albedo: vec4<f32>,
    // sky, red, green, blue flood light
    @location(1) light: vec4<f32>,
};

fn gbuffer(albedo: vec3<f32>, in: VsOut) -> GBuffer {
    var o: GBuffer;
    var glow = 0.0;
    if in.emissive == 1u {
        // Only flames glow among the crossed sheets.
        glow = max(glow_strength(albedo), select(0.0, FLAME_GLOW, in.face >= 6u));
    }
    o.albedo = vec4<f32>(albedo * (0.5 + 0.5 * in.ao), pack_surface(in.face, glow));
    o.light = in.light;
    return o;
}

@fragment
fn gs_opaque(in: VsOut) -> GBuffer {
    let c = block_color(in);
    return gbuffer(tinted(c.rgb, in), in);
}

@fragment
fn gs_cutout(in: VsOut) -> GBuffer {
    let c = block_color(in);
    if c.a < 0.5 {
        discard;
    }
    return gbuffer(tinted(c.rgb, in), in);
}
