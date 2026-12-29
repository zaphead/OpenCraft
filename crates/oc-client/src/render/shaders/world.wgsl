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
    // TINT | SHUFFLE | RIVER | SPILL
    @location(7) @interpolate(flat) flags: u32,
};

// Greenery: its colour drifts from place to place.
const TINT: u32 = 1u;
// Loose ground: each block shows its texture another way round.
const SHUFFLE: u32 = 2u;
// Water running from the island's middle to its edge.
const RIVER: u32 = 4u;
// Water on its way downhill, with a sloping surface.
const SPILL: u32 = 8u;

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

// Where the wind, or the swell under water, has pushed the top of a plant.
// The same for everything at one spot, so stacked stems stay joined.
fn sway(rel: vec3<f32>) -> vec2<f32> {
    let p = plane_pos(rel);
    let t = g.fog.z;
    if g.sea.z > 0.5 && rel.y < g.sea.x {
        let h = rel.y + g.cam_frac.y + f32(g.cam_floor.y & 63);
        return vec2<f32>(sin(t * 0.9 + p.x * 0.4 + h * 0.6), cos(t * 0.7 + p.y * 0.4 + h * 0.5)) * 0.16;
    }
    // Gusts wander over the meadow as long waves.
    let gust = 0.35 + 0.65 * smoothstep(-0.2, 1.0, sin(p.x * 0.0982 + p.y * 0.0491 - t * 1.1));
    let storm = 1.0 + g.sea.y * 2.0;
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
        if face >= 6u {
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
        out.emissive = (w1 >> 25u) & 1u;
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
        out.flags = (w1 >> 23u) & 7u;
    }

    var l: u32;
    if k < 2u {
        l = (w2 >> (k * 16u)) & 0xFFFFu;
    } else {
        l = (w3 >> ((k - 2u) * 16u)) & 0xFFFFu;
    }
    let rel = draw_offsets[ii].xyz + local;
    out.clip = g.view_proj * vec4<f32>(rel, 1.0);
    out.layer = (w1 >> 8u) & 4095u;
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
    var side = vec2<f32>(1.0);
    if (in.flags & SHUFFLE) != 0u {
        let h = hash3(vec3<f32>(floor(in.uv) + vec2<f32>(64.0), f32(in.face) + 3.0));
        side = vec2<f32>(select(-1.0, 1.0, h > 0.5), select(-1.0, 1.0, fract(h * 8.0) > 0.5));
        uv *= side;
    }
    return textureSampleGrad(block_tex, block_sampler, uv, in.layer, dx * side.x, dy * side.y);
}

// Sunnier and lusher stretches of meadow.
fn tinted(c: vec3<f32>, in: VsOut) -> vec3<f32> {
    if (in.flags & TINT) == 0u {
        return c;
    }
    // Leave earth, bark and fruit alone.
    let green = smoothstep(0.0, 0.25, (c.g - max(c.r, c.b)) / max(c.g, 0.01));
    let p = plane_pos(in.rel);
    let broad = cell_noise(p / 32.0);
    let fine = cell_noise(p / 8.0 + vec2<f32>(17.0));
    let k = broad * 0.7 + fine * 0.3;
    let t = mix(vec3<f32>(0.80, 0.95, 0.92), vec3<f32>(1.32, 1.10, 0.80), smoothstep(0.25, 0.75, k));
    return c * mix(vec3<f32>(1.0), t, green);
}

// Forward shading (Potato and Low): flood light only, sun estimated from sky
// light, the held light untraced. `traced` lets water use real shadows.
fn forward(albedo: vec3<f32>, in: VsOut, traced: bool) -> vec3<f32> {
    let n = FACE_NORMAL[in.face];
    let sky = in.light.x;
    var sun_vis = sun_from_sky(sky);
    if traced && g.shadow.x > 0.5 {
        sun_vis = trace_sun(in.rel + g.cam_frac.xyz, n) * sky_gate(sky);
    }
    let l = surface_light(n, sky, in.light.yzw, sun_vis, hand_light(in.rel, n), 1.0, sea_light(in.rel));
    var c = albedo * (0.5 + 0.5 * in.ao) * l;
    if in.emissive == 1u {
        c += emissive_glow(albedo);
    }
    return finish(apply_fog(c, in.rel));
}

@fragment
fn fs_opaque(in: VsOut) -> @location(0) vec4<f32> {
    let c = block_color(in);
    return vec4<f32>(forward(tinted(c.rgb, in), in, false), 1.0);
}

@fragment
fn fs_cutout(in: VsOut) -> @location(0) vec4<f32> {
    let c = block_color(in);
    if c.a < 0.5 {
        discard;
    }
    return vec4<f32>(forward(tinted(c.rgb, in), in, false), 1.0);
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
    let c = mix(mix(vec3<f32>(0.26, 0.52, 0.66), vec3<f32>(0.62, 0.78, 0.90), far), vec3<f32>(0.92, 0.97, 1.0), smoothstep(0.28, 0.66, streak)) * l;
    let f = smoothstep(g.fog.x, g.fog.y, length(in.rel));
    return vec4<f32>(finish(apply_fog(c, in.rel)), mix(0.66 + streak * 0.34, 1.0, max(f, far * 0.7)));
}

@fragment
fn fs_translucent(in: VsOut) -> @location(0) vec4<f32> {
    let sky = light_curve(in.light.x);
    let glow = light_curve3(in.light.yzw) * g.ambient.w + hand_light(in.rel, vec3<f32>(0.0, 1.0, 0.0));
    var l = Lit(open_light() * sky + glow, sky);
    if in.layer == u32(g.sea.w) {
        // Falls end at the surface of the sea, on the side you see it from.
        if g.sea.z > 0.5 && (in.rel.y < g.sea.x) == (g.sea.x < 0.0) {
            discard;
        }
        return falling_water(in, l.body);
    }
    let dist = length(in.rel);
    if g.shadow.x > 0.5 && dist < 80.0 && sky > 0.0 {
        // The shade of banks and trees lies on the water too.
        let open = trace_sun(in.rel + g.cam_frac.xyz, vec3<f32>(0.0, 1.0, 0.0)) * sky_gate(in.light.x);
        l.body -= g.light_color.rgb * max(g.light_dir.y, 0.0) * 0.9 * sky * (1.0 - open);
    }
    var flow = vec2<f32>(0.0);
    var churn = 0.0;
    var up = vec3<f32>(0.0, 1.0, 0.0);
    if (in.flags & RIVER) != 0u {
        flow = normalize(in.rel.xz - g.far_origin.xz + vec2<f32>(0.001)) * 0.9;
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

// G-buffer output (Medium and up): lighting happens later, once per pixel.
struct GBuffer {
    // rgb: albedo with ambient occlusion applied, a: emissive
    @location(0) albedo: vec4<f32>,
    // xyz: normal * 0.5 + 0.5
    @location(1) normal: vec4<f32>,
    // sky, red, green, blue flood light
    @location(2) light: vec4<f32>,
};

fn gbuffer(albedo: vec3<f32>, in: VsOut) -> GBuffer {
    var o: GBuffer;
    o.albedo = vec4<f32>(albedo * (0.5 + 0.5 * in.ao), f32(in.emissive));
    o.normal = vec4<f32>(FACE_NORMAL[in.face] * 0.5 + 0.5, 1.0);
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
