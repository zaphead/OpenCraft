// Deferred composite: lights every pixel of the G-buffer once, using the
// traced light pass (upsampled with depth and normal awareness), and draws
// the sky where nothing was rendered.

@group(1) @binding(0) var depth_tex: texture_depth_2d;
@group(1) @binding(1) var albedo_tex: texture_2d<f32>;
@group(1) @binding(2) var flood_tex: texture_2d<f32>;
@group(1) @binding(3) var traced_tex: texture_2d<f32>;
@group(1) @binding(4) var surface_tex: texture_2d<u32>;
@group(1) @binding(5) var linear_sampler: sampler;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    // Where this pixel would be one block in front of the camera.
    @location(0) ray: vec3<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u)) * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4<f32>(p, 0.0, 1.0);
    let w = g.inv_view_proj * vec4<f32>(p, NEAR, 1.0);
    out.ray = w.xyz / w.w;
    return out;
}

// The traced light at a pixel on surface `id`: blended from the traced pixels
// around it that are on the same surface, or else on one facing the same way.
fn traced_light(px: vec2<i32>, id: u32) -> vec4<f32> {
    let s = i32(g.extra.x);
    if s <= 1 {
        return textureLoad(traced_tex, px, 0);
    }
    let last = vec2<i32>(textureDimensions(traced_tex)) - vec2<i32>(1);
    // Traced pixel q stands for full pixel q * s.
    let i0 = px / s;
    let fr = vec2<f32>(px - i0 * s) / f32(s);
    var ids: vec4<u32>;
    for (var k = 0; k < 4; k++) {
        ids[k] = textureLoad(surface_tex, min(i0 + vec2<i32>(k & 1, k >> 1u), last), 0).r;
    }
    if all(ids == vec4<u32>(id)) {
        let uv = (vec2<f32>(i0) + fr + 0.5) / vec2<f32>(textureDimensions(traced_tex));
        return textureSampleLevel(traced_tex, linear_sampler, uv, 0.0);
    }
    var sum = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var k = 0; k < 4; k++) {
        let o = vec2<i32>(k & 1, k >> 1u);
        let bw = select(1.0 - fr.x, fr.x, o.x == 1) * select(1.0 - fr.y, fr.y, o.y == 1);
        let q = min(i0 + o, last);
        let other = ids[k];
        var w = bw + 1e-2;
        if other != id {
            w *= select(1e-6, 1e-3, ((other ^ id) & 7u) == 0u && other != NO_SURFACE);
        }
        sum += textureLoad(traced_tex, q, 0) * w;
        wsum += w;
    }
    return sum / wsum;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let px = vec2<i32>(in.clip.xy);
    let depth = textureLoad(depth_tex, px, 0);
    if depth <= 0.0 {
        return vec4<f32>(sky_color(normalize(in.ray)), 1.0);
    }
    let rel = in.ray * (NEAR / depth);
    let albedo = textureLoad(albedo_tex, px, 0);
    let face = surface_face(albedo.a);
    let flood = textureLoad(flood_tex, px, 0);
    let t = traced_light(px, surface_id(rel + g.cam_frac.xyz, face));
    let l = surface_light(SURFACE_NORMAL[face], flood.x, flood.yzw, t.a * sky_gate(flood.x), t.rgb, flood_share(length(rel)));
    let c = albedo.rgb * (l + surface_glow(albedo.a) * GLOW);
    return vec4<f32>(apply_fog(c, rel), 1.0);
}
