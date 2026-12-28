// Chunk geometry via vertex pulling: each quad is 4 u32 in a storage buffer
// (see mesher.rs); vertex_index / 4 selects the quad and vertex_index % 4
// the corner.

@group(0) @binding(1) var block_tex: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(0) @binding(3) var<storage, read> draw_offsets: array<vec4<f32>>;
@group(1) @binding(0) var<storage, read> quads: array<u32>;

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
};

const FACE_U = array<vec3<f32>, 6>(
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, 1.0),
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(1.0, 0.0, 0.0),
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(1.0, 0.0, 0.0),
);
const FACE_V = array<vec3<f32>, 6>(
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, 1.0),
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
);
const FACE_NORMAL = array<vec3<f32>, 6>(
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0),
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0),
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, -1.0),
);
// Matches FACE_FLIPPED in mesher.rs.
const FACE_FLIPPED = array<bool, 6>(true, false, true, false, false, true);

fn corner_duv(face: u32, k: u32) -> vec2<f32> {
    var std_order = array<vec2<f32>, 4>(vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
    var flip_order = array<vec2<f32>, 4>(vec2<f32>(0.0, 0.0), vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 1.0), vec2<f32>(1.0, 0.0));
    if FACE_FLIPPED[face] {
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
    if fine {
        // Small shapes, in sixteenths. Faces map onto the stick region of
        // their texture (columns 7.., rows ..16; caps at the top).
        face = (w1 >> 22u) & 7u;
        let origin = vec3<f32>(f32(w0 & 1023u), f32((w0 >> 10u) & 1023u), f32((w0 >> 20u) & 1023u)) / 16.0;
        let sw = f32((w1 & 15u) + 1u);
        let sh = f32(((w1 >> 4u) & 15u) + 1u);
        let duv = corner_duv(face, k);
        local = origin + (FACE_U[face] * duv.x * sw + FACE_V[face] * duv.y * sh) / 16.0;
        if face == 2u || face == 3u {
            out.uv = vec2<f32>(7.0 + duv.x * sw, select(14.0, 6.0, face == 2u) + duv.y * sh) / 16.0;
        } else {
            out.uv = vec2<f32>(7.0 + duv.x * sw, 16.0 - duv.y * sh) / 16.0;
        }
        out.ao = 1.0;
        out.emissive = (w1 >> 25u) & 1u;
    } else {
        face = (w0 >> 18u) & 7u;
        let origin = vec3<f32>(f32(w0 & 63u), f32((w0 >> 6u) & 63u), f32((w0 >> 12u) & 63u));
        let size = vec2<f32>(f32(((w0 >> 21u) & 31u) + 1u), f32(((w0 >> 26u) & 31u) + 1u));
        let duv = corner_duv(face, k);
        local = origin + FACE_U[face] * duv.x * size.x + FACE_V[face] * duv.y * size.y;
        if (w0 >> 31u) == 1u && (face == 2u || (face != 3u && duv.y > 0.5)) {
            local.y -= 0.125;
        }
        out.uv = face_uv(face, local);
        out.ao = f32((w1 >> (k * 2u)) & 3u) / 3.0;
        out.emissive = (w1 >> 22u) & 1u;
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

// Forward shading (Potato and Low): flood light only, sun estimated from sky
// light, the held light untraced. `traced` lets water use real shadows.
fn forward(albedo: vec3<f32>, in: VsOut, traced: bool) -> vec3<f32> {
    let n = FACE_NORMAL[in.face];
    let sky = in.light.x;
    var sun_vis = sun_from_sky(sky);
    if traced && g.shadow.x > 0.5 {
        sun_vis = trace_sun(in.rel + g.cam_frac.xyz, n) * sky_gate(sky);
    }
    let l = surface_light(n, sky, in.light.yzw, sun_vis, hand_light(in.rel, n), length(in.rel));
    var c = albedo * (0.5 + 0.5 * in.ao) * l;
    if in.emissive == 1u {
        c += emissive_glow(albedo);
    }
    return finish(apply_fog(c, in.rel));
}

@fragment
fn fs_opaque(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    return vec4<f32>(forward(c.rgb, in, false), 1.0);
}

@fragment
fn fs_cutout(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    if c.a < 0.5 {
        discard;
    }
    return vec4<f32>(forward(c.rgb, in, false), 1.0);
}

@fragment
fn fs_translucent(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    let f = smoothstep(g.fog.x, g.fog.y, length(in.rel));
    return vec4<f32>(forward(c.rgb, in, false), mix(c.a, 1.0, f));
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
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    return gbuffer(c.rgb, in);
}

@fragment
fn gs_cutout(in: VsOut) -> GBuffer {
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    if c.a < 0.5 {
        discard;
    }
    return gbuffer(c.rgb, in);
}
