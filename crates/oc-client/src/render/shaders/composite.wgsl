// Deferred composite: lights every pixel of the G-buffer once, using the
// traced light pass (upsampled with depth and normal awareness), and draws
// the sky where nothing was rendered.

@group(1) @binding(0) var depth_tex: texture_depth_2d;
@group(1) @binding(1) var albedo_tex: texture_2d<f32>;
@group(1) @binding(2) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var flood_tex: texture_2d<f32>;
@group(1) @binding(4) var traced_tex: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u)) * 2.0 - 1.0;
    return vec4<f32>(p, 0.0, 1.0);
}

fn face_normal(px: vec2<i32>) -> vec3<f32> {
    let n = textureLoad(normal_tex, px, 0).xyz * 2.0 - 1.0;
    return select(vec3<f32>(0.0), sign(n), abs(n) > vec3<f32>(0.5));
}

// Joint bilateral upsample of the traced light.
fn traced_light(px: vec2<i32>, z: f32, n: vec3<f32>) -> vec4<f32> {
    let s = i32(g.extra.x);
    if s <= 1 {
        return textureLoad(traced_tex, px, 0);
    }
    let lsize = vec2<i32>(textureDimensions(traced_tex));
    let full = vec2<i32>(textureDimensions(depth_tex));
    let f = (vec2<f32>(px) + 0.5) / f32(s) - 0.5;
    let i0 = vec2<i32>(floor(f));
    let fr = f - vec2<f32>(i0);
    var sum = vec4<f32>(0.0);
    var wsum = 0.0;
    var best = vec4<f32>(0.0);
    var best_w = -1.0;
    for (var k = 0; k < 4; k++) {
        let o = vec2<i32>(k & 1, k >> 1);
        let hi = clamp(i0 + o, vec2<i32>(0), lsize - vec2<i32>(1));
        let src = min(hi * s, full - vec2<i32>(1));
        let d = textureLoad(depth_tex, src, 0);
        let zs = NEAR / max(d, 1e-9);
        let bw = select(1.0 - fr.x, fr.x, o.x == 1) * select(1.0 - fr.y, fr.y, o.y == 1);
        let dz = abs(zs - z) / max(z, 1e-3);
        let nw = select(0.02, 1.0, dot(face_normal(src), n) > 0.9);
        let w = (bw + 1e-3) * nw * exp(-dz * 40.0);
        let v = textureLoad(traced_tex, hi, 0);
        sum += v * w;
        wsum += w;
        if w > best_w {
            best_w = w;
            best = v;
        }
    }
    if wsum < 1e-4 {
        return best;
    }
    return sum / wsum;
}

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(frag.xy);
    let depth = textureLoad(depth_tex, px, 0);
    if depth <= 0.0 {
        return vec4<f32>(sky_color(view_dir(frag.xy)), 1.0);
    }
    let rel = reconstruct(frag.xy, depth);
    let dist = length(rel);
    let albedo = textureLoad(albedo_tex, px, 0);
    let n = face_normal(px);
    let flood = textureLoad(flood_tex, px, 0);
    let sky = flood.x;
    let t = traced_light(px, NEAR / depth, n);

    var sun_vis = sun_from_sky(sky);
    if g.shadow.x > 0.5 {
        sun_vis = t.a * sky_gate(sky);
    }
    var point = t.rgb;
    if g.shadow.y < 0.5 {
        point = hand_light(rel, n);
    }
    let l = surface_light(n, sky, flood.yzw, sun_vis, point, flood_share(dist), sea_light(rel));
    var c = albedo.rgb * l;
    if albedo.a > 0.5 {
        c += emissive_glow(albedo.rgb);
    }
    return vec4<f32>(apply_fog(c, rel), 1.0);
}
