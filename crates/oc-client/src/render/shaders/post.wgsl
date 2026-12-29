// Post processing: bloom (a mip chain of downsamples then additive
// upsamples), automatic exposure and the final tonemap.

@group(1) @binding(0) var src_tex: texture_2d<f32>;
@group(1) @binding(1) var linear_sampler: sampler;
// Tonemap only.
@group(1) @binding(2) var bloom_tex: texture_2d<f32>;
@group(1) @binding(3) var<storage, read> exposure: array<f32, 4>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u)) * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn tap(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(src_tex, linear_sampler, uv, 0.0).rgb;
}

// 13-tap downsample (a box of boxes) that avoids aliasing as the image
// shrinks.
fn down13(uv: vec2<f32>, t: vec2<f32>, karis: bool) -> vec3<f32> {
    let a = tap(uv + t * vec2<f32>(-2.0, -2.0));
    let b = tap(uv + t * vec2<f32>(0.0, -2.0));
    let c = tap(uv + t * vec2<f32>(2.0, -2.0));
    let d = tap(uv + t * vec2<f32>(-2.0, 0.0));
    let e = tap(uv);
    let f = tap(uv + t * vec2<f32>(2.0, 0.0));
    let gg = tap(uv + t * vec2<f32>(-2.0, 2.0));
    let h = tap(uv + t * vec2<f32>(0.0, 2.0));
    let i = tap(uv + t * vec2<f32>(2.0, 2.0));
    let j = tap(uv + t * vec2<f32>(-1.0, -1.0));
    let k = tap(uv + t * vec2<f32>(1.0, -1.0));
    let l = tap(uv + t * vec2<f32>(-1.0, 1.0));
    let m = tap(uv + t * vec2<f32>(1.0, 1.0));
    if karis {
        // Weight each group by inverse brightness on the first step so a
        // single very bright pixel cannot flicker the whole bloom.
        let g0 = (j + k + l + m) * 0.25;
        let g1 = (a + b + d + e) * 0.25;
        let g2 = (b + c + e + f) * 0.25;
        let g3 = (d + e + gg + h) * 0.25;
        let g4 = (e + f + h + i) * 0.25;
        let w0 = 1.0 / (1.0 + luma(g0));
        let w1 = 1.0 / (1.0 + luma(g1));
        let w2 = 1.0 / (1.0 + luma(g2));
        let w3 = 1.0 / (1.0 + luma(g3));
        let w4 = 1.0 / (1.0 + luma(g4));
        return (g0 * w0 * 0.5 + (g1 * w1 + g2 * w2 + g3 * w3 + g4 * w4) * 0.125) / (w0 * 0.5 + (w1 + w2 + w3 + w4) * 0.125);
    }
    return e * 0.125 + (a + c + gg + i) * 0.03125 + (b + d + f + h) * 0.0625 + (j + k + l + m) * 0.125;
}

@fragment
fn fs_down_first(in: VsOut) -> @location(0) vec4<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(src_tex));
    return vec4<f32>(down13(in.uv, t, true), 1.0);
}

@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(src_tex));
    return vec4<f32>(down13(in.uv, t, false), 1.0);
}

// 3×3 tent upsample, added onto the next larger mip.
@fragment
fn fs_up(in: VsOut) -> @location(0) vec4<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(src_tex));
    var c = tap(in.uv) * 4.0;
    c += (tap(in.uv + vec2<f32>(t.x, 0.0)) + tap(in.uv - vec2<f32>(t.x, 0.0)) + tap(in.uv + vec2<f32>(0.0, t.y)) + tap(in.uv - vec2<f32>(0.0, t.y))) * 2.0;
    c += tap(in.uv + t) + tap(in.uv - t) + tap(in.uv + vec2<f32>(t.x, -t.y)) + tap(in.uv + vec2<f32>(-t.x, t.y));
    return vec4<f32>(c / 16.0, 1.0);
}

@fragment
fn fs_tonemap(in: VsOut) -> @location(0) vec4<f32> {
    var c = textureLoad(src_tex, vec2<i32>(in.clip.xy), 0).rgb;
    if g.post.y > 0.0 {
        // The bloom chain sums five levels.
        let b = textureSampleLevel(bloom_tex, linear_sampler, in.uv, 0.0).rgb / 5.0;
        c = mix(c, b, g.post.y);
    }
    var o = tonemap(night_vision(c) * exposure[0]);
    // Dither away banding in dark gradients (night sky, fog).
    let n = ign(in.clip.xy + vec2<f32>(f32(g.cam_floor.w % 64) * 7.0)) - 0.5;
    o += vec3<f32>(n / 255.0) * (1.0 - o);
    return vec4<f32>(o, 1.0);
}

// --- automatic exposure (compute) --------------------------------------------

@group(1) @binding(4) var lum_tex: texture_2d<f32>;
@group(1) @binding(5) var<storage, read_write> exposure_rw: array<f32, 4>;

var<workgroup> partial_sum: array<f32, 256>;
var<workgroup> partial_w: array<f32, 256>;

// Reads the scene at 64×48 points spread over it.
@compute @workgroup_size(16, 16, 1)
fn cs_exposure(@builtin(local_invocation_index) li: u32, @builtin(local_invocation_id) lid: vec3<u32>) {
    let size = vec2<u32>(64u, 48u);
    let scale = vec2<f32>(textureDimensions(lum_tex)) / vec2<f32>(size);
    var s = 0.0;
    var w = 0.0;
    for (var y = lid.y; y < size.y; y += 16u) {
        for (var x = lid.x; x < size.x; x += 16u) {
            let c = textureLoad(lum_tex, vec2<u32>((vec2<f32>(f32(x), f32(y)) + 0.5) * scale), 0).rgb;
            let uv = (vec2<f32>(f32(x), f32(y)) + 0.5) / vec2<f32>(size) - 0.5;
            // Centre-weighted: what you look at matters most.
            let cw = 1.0 - smoothstep(0.1, 0.75, length(uv * vec2<f32>(1.0, 1.4)));
            let wt = 0.25 + cw;
            s += log2(luma(c) + 1e-4) * wt;
            w += wt;
        }
    }
    partial_sum[li] = s;
    partial_w[li] = w;
    workgroupBarrier();
    for (var stride = 128u; stride > 0u; stride >>= 1u) {
        if li < stride {
            partial_sum[li] += partial_sum[li + stride];
            partial_w[li] += partial_w[li + stride];
        }
        workgroupBarrier();
    }
    if li == 0u {
        let avg = exp2(partial_sum[0] / max(partial_w[0], 1e-4));
        // Under storm clouds things stay gloomy.
        // So do dusk and the night.
        let late = mix(0.72, 1.0, smoothstep(0.2, 0.8, g.sun.w));
        let key = 0.16 * (1.0 - 0.55 * g.loaded.z) * late;
        let target_e = clamp(key / max(avg, 1e-4), g.post.z, g.post.w);
        let current = exposure_rw[0];
        var e = target_e;
        if current > 0.0 {
            // Eyes adapt to the dark more slowly than to the light.
            let speed = select(1.2, 3.0, target_e < current);
            let k = 1.0 - exp(-g.post.x * speed);
            e = exp2(mix(log2(current), log2(target_e), k));
        }
        exposure_rw[0] = e;
    }
}
