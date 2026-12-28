// Chunk geometry via vertex pulling: each quad is 3 u32 in a storage buffer;
// vertex_index / 4 selects the quad and vertex_index % 4 the corner.

@group(0) @binding(1) var block_tex: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(0) @binding(3) var<storage, read> draw_offsets: array<vec4<f32>>;
@group(1) @binding(0) var<storage, read> quads: array<u32>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) light: vec2<f32>,
    @location(3) ao: f32,
    @location(4) shade: f32,
    @location(5) rel: vec3<f32>,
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
// Directional shading baked per face: top bright, bottom dark, X/Z distinct.
const FACE_SHADE = array<f32, 6>(0.80, 0.80, 1.0, 0.55, 0.68, 0.68);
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

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    let q = vi >> 2u;
    let w0 = quads[q * 3u];
    let w1 = quads[q * 3u + 1u];
    let w2 = quads[q * 3u + 2u];

    var k = vi & 3u;
    if ((w1 >> 20u) & 1u) == 1u {
        k = (k + 1u) & 3u;
    }
    let origin = vec3<f32>(f32(w0 & 63u), f32((w0 >> 6u) & 63u), f32((w0 >> 12u) & 63u));
    let face = (w0 >> 18u) & 7u;
    let size = vec2<f32>(f32(((w0 >> 21u) & 31u) + 1u), f32(((w0 >> 26u) & 31u) + 1u));
    let duv = corner_duv(face, k);
    var local = origin + FACE_U[face] * duv.x * size.x + FACE_V[face] * duv.y * size.y;
    if (w0 >> 31u) == 1u && (face == 2u || (face != 3u && duv.y > 0.5)) {
        local.y -= 0.125;
    }

    let l = (w2 >> (k * 8u)) & 255u;
    var out: VsOut;
    let rel = draw_offsets[ii].xyz + local;
    out.clip = g.view_proj * vec4<f32>(rel, 1.0);
    out.uv = face_uv(face, local);
    out.layer = (w1 >> 8u) & 4095u;
    out.light = vec2<f32>(f32(l >> 4u), f32(l & 15u)) / 15.0;
    out.ao = f32((w1 >> (k * 2u)) & 3u) / 3.0;
    out.shade = FACE_SHADE[face];
    out.rel = rel;
    return out;
}

fn lit(albedo: vec3<f32>, in: VsOut) -> vec3<f32> {
    return shade_surface(albedo, in.light, in.shade, in.ao, in.rel);
}

@fragment
fn fs_opaque(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    return vec4<f32>(lit(c.rgb, in), 1.0);
}

@fragment
fn fs_cutout(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    if c.a < 0.5 {
        discard;
    }
    return vec4<f32>(lit(c.rgb, in), 1.0);
}

@fragment
fn fs_translucent(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    let dist = length(in.rel);
    let f = smoothstep(g.fog.x, g.fog.y, dist);
    return vec4<f32>(lit(c.rgb, in), mix(c.a, 1.0, f));
}
