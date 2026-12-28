// Instanced models: small cubes (dropped block items, crack overlays) and
// sprites (particles, dropped tools). Vertices are generated from the
// vertex index: 36 per cube, 6 per sprite.

@group(0) @binding(1) var block_tex: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;

struct Instance {
    // Camera-relative centre.
    @location(0) center: vec3<f32>,
    // Half extent.
    @location(1) size: f32,
    // Rotation about +Y in radians.
    @location(2) rot: f32,
    // 0: cube, 1: camera-facing sprite, 2: sprite turning about Y.
    @location(3) kind: u32,
    // Texture layers: top | bottom << 10 | side << 20.
    @location(4) layers: u32,
    // Sky light | block light << 8 (0..15 each).
    @location(5) light: u32,
    // u0, v0 (top), u1, v1 (bottom) of the texture rect to show.
    @location(6) uv_rect: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) light: vec2<f32>,
    @location(3) shade: f32,
    @location(4) rel: vec3<f32>,
};

// Per face: normal, u axis, v axis (u x v = normal, so textures read
// upright from outside). Order: +X, -X, +Y, -Y, +Z, -Z.
const NORMALS = array<vec3<f32>, 6>(
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
    vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, -1.0),
);
const US = array<vec3<f32>, 6>(
    vec3<f32>(0.0, 0.0, -1.0), vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 0.0),
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0),
);
const VS = array<vec3<f32>, 6>(
    vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, -1.0),
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
);
const SHADE = array<f32, 6>(0.80, 0.80, 1.0, 0.55, 0.68, 0.68);
// Two triangles over corners (0,0) (1,0) (1,1) (0,1).
const CORNERS = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
);

fn rotate_y(p: vec3<f32>, a: f32) -> vec3<f32> {
    let s = sin(a);
    let c = cos(a);
    return vec3<f32>(c * p.x + s * p.z, p.y, -s * p.x + c * p.z);
}

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: Instance) -> VsOut {
    var out: VsOut;
    var local: vec3<f32>;
    var corner: vec2<f32>;
    var layer: u32;
    var shade = 1.0;
    if inst.kind == 0u {
        let face = vi / 6u;
        corner = CORNERS[vi % 6u];
        let n = rotate_y(NORMALS[face], inst.rot);
        let u = rotate_y(US[face], inst.rot);
        let v = rotate_y(VS[face], inst.rot);
        local = (n + u * (corner.x * 2.0 - 1.0) + v * (corner.y * 2.0 - 1.0)) * inst.size;
        if face == 2u {
            layer = inst.layers & 1023u;
        } else if face == 3u {
            layer = (inst.layers >> 10u) & 1023u;
        } else {
            layer = (inst.layers >> 20u) & 1023u;
        }
        // Directional shading per face, matching the terrain.
        shade = SHADE[face];
    } else {
        corner = CORNERS[vi % 6u];
        let xy = (corner * 2.0 - 1.0) * inst.size;
        if inst.kind == 1u {
            local = g.cam_right.xyz * xy.x + g.cam_up.xyz * xy.y;
        } else {
            local = rotate_y(vec3<f32>(xy.x, xy.y, 0.0), inst.rot);
        }
        layer = (inst.layers >> 20u) & 1023u;
    }
    let rel = inst.center + local;
    out.clip = g.view_proj * vec4<f32>(rel, 1.0);
    out.uv = vec2<f32>(mix(inst.uv_rect.x, inst.uv_rect.z, corner.x), mix(inst.uv_rect.w, inst.uv_rect.y, corner.y));
    out.layer = layer;
    out.light = vec2<f32>(f32(inst.light & 255u), f32((inst.light >> 8u) & 255u)) / 15.0;
    out.shade = shade;
    out.rel = rel;
    return out;
}

@fragment
fn fs_model(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    if c.a < 0.5 {
        discard;
    }
    return vec4<f32>(shade_surface(c.rgb, in.light, in.shade, 1.0, in.rel), 1.0);
}

// Multiplied over the framebuffer: white leaves it alone, cracks darken.
@fragment
fn fs_crack(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(block_tex, block_sampler, in.uv, in.layer, 0.0);
    return vec4<f32>(c.rgb, 1.0);
}
