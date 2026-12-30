// Instanced models: small cubes (dropped block items, crack overlays),
// sprites (particles, dropped tools) and oriented boxes (the player's body,
// first-person arm and held items). Vertices are generated from the vertex
// index: 36 per cube or box, 6 per sprite.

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
    // Packed light: sky << 12 | red << 8 | green << 4 | blue (0..15 each).
    @location(5) light: u32,
    // u0, v0 (top), u1, v1 (bottom) of the texture rect to show.
    @location(6) uv_rect: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    // sky, red, green, blue
    @location(2) light: vec4<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) rel: vec3<f32>,
    // Light from torches and lanterns, per corner like the sun on boxes.
    @location(5) torch: vec3<f32>,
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
    var normal = vec3<f32>(0.0, 1.0, 0.0);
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
        normal = n;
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
    let l = inst.light;
    out.light = vec4<f32>(f32((l >> 12u) & 15u), f32((l >> 8u) & 15u), f32((l >> 4u) & 15u), f32(l & 15u)) / 15.0;
    out.normal = normal;
    out.rel = rel;
    if inst.kind == 0u {
        out.torch = direct_light(rel, rel + g.cam_frac.xyz + normal * 0.02, normal, false);
    } else {
        // A sprite is lit from its middle, evenly and from every side.
        out.torch = direct_light(inst.center, inst.center + g.cam_frac.xyz, vec3<f32>(0.0), false) * 2.0;
    }
    return out;
}

@fragment
fn fs_model(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_tex, block_sampler, in.uv, in.layer);
    if c.a < 0.5 {
        discard;
    }
    let n = normalize(in.normal);
    let sky = in.light.x;
    let sun_vis = trace_sun(in.rel + g.cam_frac.xyz, n) * sky_gate(sky);
    let l = surface_light(n, sky, in.light.yzw, sun_vis, in.torch, flood_share(length(in.rel)));
    return vec4<f32>(apply_fog(c.rgb * l, in.rel), 1.0);
}

// Multiplied over the framebuffer: white leaves it alone, cracks darken.
@fragment
fn fs_crack(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSampleLevel(block_tex, block_sampler, in.uv, in.layer, 0.0);
    return vec4<f32>(c.rgb, 1.0);
}

// ----------------------------------------------------------------------------
// Oriented boxes
// ----------------------------------------------------------------------------

struct BoxIn {
    // Camera-relative centre.
    @location(0) center: vec3<f32>,
    // Packed light, as for `Instance`.
    @location(1) light: u32,
    // The box's local axes scaled by its half extents.
    @location(2) ax: vec4<f32>,
    @location(3) ay: vec4<f32>,
    @location(4) az: vec4<f32>,
    // x: mode | flags << 8; y: skin texel origin u | v << 8, or block layers
    // top | bottom << 10 | side << 20; z: skin dims w | h << 8 | d << 16, or
    // a part's size; w: first skin layer | jacket colour << 16, or a part's
    // lowest corner.
    @location(5) tex: vec4<u32>,
};

const BOX_SKIN: u32 = 0u;
const BOX_BLOCK: u32 = 1u;
const BOX_PART: u32 = 2u;
const BOX_ITEM: u32 = 3u;
const FLAG_VIEWMODEL: u32 = 1u;
const FLAG_EMISSIVE: u32 = 2u;
// Skin textures are 64x64, stored as 4x4 tiles of 16x16 array layers.
const SKIN_TILES: u32 = 4u;

// Three lengths of 0..63.
fn sixes(v: u32) -> vec3<f32> {
    return vec3<f32>(f32(v & 63u), f32((v >> 6u) & 63u), f32((v >> 12u) & 63u));
}

struct BoxOut {
    @builtin(position) clip: vec4<f32>,
    // Skin: texel coordinates within the face, clamped in the fragment
    // shader. Block and sprite: 0..1 UV.
    @location(0) st: vec2<f32>,
    // Skin: face origin and size in texels.
    @location(1) @interpolate(flat) face_rect: vec4<f32>,
    @location(2) @interpolate(flat) info: vec4<u32>,
    @location(3) light: vec4<f32>,
    @location(4) normal: vec3<f32>,
    @location(5) rel: vec3<f32>,
    // Traced sun visibility, per corner: the body is small, so a few
    // hundred rays a frame stand in for one per pixel.
    @location(6) sun: f32,
    // Light from torches and lanterns, the same way.
    @location(7) torch: vec3<f32>,
};

@vertex
fn vs_box(@builtin(vertex_index) vi: u32, b: BoxIn) -> BoxOut {
    var out: BoxOut;
    let face = vi / 6u;
    let corner = CORNERS[vi % 6u];
    let n = NORMALS[face];
    let l = n + US[face] * (corner.x * 2.0 - 1.0) + VS[face] * (corner.y * 2.0 - 1.0);
    let mode = b.tex.x & 255u;
    let flags = b.tex.x >> 8u;
    let offset = b.ax.xyz * l.x + b.ay.xyz * l.y + b.az.xyz * l.z;
    let rel = b.center + offset;
    var clip = g.view_proj * vec4<f32>(rel, 1.0);
    if (flags & FLAG_VIEWMODEL) != 0u {
        // Squeeze into the nearest sliver of depth so walls never cut the
        // first-person arm (reverse-Z: 1 is nearest).
        clip.z = clip.w * (0.9 + 0.1 * clip.z / clip.w);
    }
    out.clip = clip;
    out.normal = normalize(b.ax.xyz * n.x + b.ay.xyz * n.y + b.az.xyz * n.z);
    out.rel = rel;
    let lt = b.light;
    out.light = vec4<f32>(f32((lt >> 12u) & 15u), f32((lt >> 8u) & 15u), f32((lt >> 4u) & 15u), f32(lt & 15u)) / 15.0;
    let viewmodel = (flags & FLAG_VIEWMODEL) != 0u;
    // The first-person arm takes its light at the eyes: its corners can sit
    // inside a wall the arm is drawn over.
    let p = select(rel, vec3<f32>(0.0), viewmodel) + g.cam_frac.xyz;
    out.sun = trace_sun(p, out.normal) * sky_gate(out.light.x);
    // Off the face, then along the light: the ray starts outside this box
    // and only moves away from it, so it never shadows itself.
    if out.sun > 0.0 && !viewmodel && occluded(p + out.normal * 0.02 + g.light_dir.xyz * 0.02, g.light_dir.xyz, 1e6) {
        out.sun = 0.0;
    }
    out.torch = direct_light(rel, p + out.normal * 0.02, out.normal, !viewmodel);

    // Viewed from outside a face: s runs left to right, t top to bottom.
    let st = vec2<f32>(corner.x, 1.0 - corner.y);
    var layer = 0u;
    var dye = 0u;
    if mode == BOX_SKIN {
        let w = f32(b.tex.z & 255u);
        let h = f32((b.tex.z >> 8u) & 255u);
        let d = f32((b.tex.z >> 16u) & 255u);
        let o = vec2<f32>(f32(b.tex.y & 255u), f32((b.tex.y >> 8u) & 255u));
        // Box unwrap: top and bottom above a strip of +X, front (-Z), -X, back.
        var rect: vec4<f32>;
        switch face {
            case 0u: { rect = vec4<f32>(o.x, o.y + d, d, h); }
            case 1u: { rect = vec4<f32>(o.x + d + w, o.y + d, d, h); }
            case 2u: { rect = vec4<f32>(o.x + d, o.y, w, d); }
            case 3u: { rect = vec4<f32>(o.x + d + w, o.y, w, d); }
            case 4u: { rect = vec4<f32>(o.x + 2.0 * d + w, o.y + d, w, h); }
            default: { rect = vec4<f32>(o.x + d, o.y + d, w, h); }
        }
        out.face_rect = rect;
        out.st = st * rect.zw;
        layer = b.tex.w & 0xffffu;
        dye = b.tex.w >> 16u;
    } else if mode == BOX_ITEM {
        // Texel coordinates from the corner's place in the box: the broad
        // (±Z) faces show the whole rectangle, the others its edge pixels.
        let r = b.tex.z;
        let x0 = f32(r & 31u);
        let y0 = f32((r >> 5u) & 31u);
        let x1 = f32((r >> 10u) & 31u);
        let y1 = f32((r >> 15u) & 31u);
        out.st = vec2<f32>(mix(x0, x1, l.x * 0.5 + 0.5), mix(y1, y0, l.y * 0.5 + 0.5));
        let ex = select(0.01, 0.5, face < 2u);
        let ey = select(0.01, 0.5, face == 2u || face == 3u);
        out.face_rect = vec4<f32>(x0 + ex, y0 + ey, x1 - ex, y1 - ey);
        // A flame (the only whole drawing that glows) has four drawings.
        let flame = (flags & FLAG_EMISSIVE) != 0u && r == (16u << 10u | 16u << 15u);
        layer = b.tex.y + select(0u, flame_frame(0.37), flame);
    } else {
        out.st = st;
        if mode == BOX_PART {
            // Each face shows the part of the texture it covers, as in the
            // world (see `face_uv` in world.wgsl).
            let p = (l * 0.5 + 0.5) * sixes(b.tex.z) + sixes(b.tex.w);
            switch face {
                case 0u: { out.st = vec2<f32>(-p.z, -p.y); }
                case 1u: { out.st = vec2<f32>(p.z, -p.y); }
                case 2u: { out.st = vec2<f32>(p.x, p.z); }
                case 3u: { out.st = vec2<f32>(p.x, -p.z); }
                case 4u: { out.st = vec2<f32>(p.x, -p.y); }
                default: { out.st = vec2<f32>(-p.x, -p.y); }
            }
            out.st /= 16.0;
        }
        if face == 2u {
            layer = b.tex.y & 1023u;
        } else if face == 3u {
            layer = (b.tex.y >> 10u) & 1023u;
        } else {
            layer = (b.tex.y >> 20u) & 1023u;
        }
    }
    out.info = vec4<u32>(mode, flags, layer, dye);
    return out;
}

@fragment
fn fs_box(in: BoxOut) -> @location(0) vec4<f32> {
    let mode = in.info.x;
    // Skin: pick the 16x16 tile, sampling with gradients of the continuous
    // coordinate so mip selection doesn't jump at tile seams.
    let texel = in.face_rect.xy + clamp(in.st, vec2<f32>(0.01), in.face_rect.zw - vec2<f32>(0.01));
    let tiled = texel / 16.0;
    let dx = dpdx(tiled);
    let dy = dpdy(tiled);
    let sdx = dpdx(in.st);
    let sdy = dpdy(in.st);
    var c: vec4<f32>;
    if mode == BOX_SKIN {
        let tile = vec2<u32>(floor(tiled));
        let layer = in.info.z + min(tile.y, SKIN_TILES - 1u) * SKIN_TILES + min(tile.x, SKIN_TILES - 1u);
        c = textureSampleGrad(block_tex, block_sampler, fract(tiled), layer, dx, dy);
        // Another player's jacket: the only teal there is on the skin.
        let dye = in.info.w;
        if dye != 0u && min(c.g, c.b) > c.r * 2.5 {
            let cloth = vec3<f32>(f32(dye & 31u) / 31.0, f32((dye >> 5u) & 63u) / 63.0, f32(dye >> 11u) / 31.0);
            c = vec4<f32>(cloth * (c.g / 0.147), c.a);
        }
    } else if mode == BOX_ITEM {
        let uv = clamp(in.st, in.face_rect.xy, in.face_rect.zw) / 16.0;
        c = textureSampleGrad(block_tex, block_sampler, uv, in.info.z, sdx / 16.0, sdy / 16.0);
    } else {
        c = textureSampleGrad(block_tex, block_sampler, in.st, in.info.z, sdx, sdy);
    }
    if c.a < 0.5 {
        discard;
    }
    let n = normalize(in.normal);
    let sky = in.light.x;
    let l = surface_light(n, sky, in.light.yzw, in.sun, in.torch, flood_share(length(in.rel)));
    var col = c.rgb * l;
    if (in.info.y & FLAG_EMISSIVE) != 0u {
        if max(c.r, max(c.g, c.b)) > 0.75 {
            // A torch's flame shines on its own...
            col += c.rgb * max(glow_strength(c.rgb), FLAME_GLOW) * GLOW;
        } else {
            // ...and lights the stick it sits on.
            col = c.rgb * max(l, vec3<f32>(0.5, 0.4, 0.28));
        }
    }
    return vec4<f32>(apply_fog(col, in.rel), 1.0);
}
