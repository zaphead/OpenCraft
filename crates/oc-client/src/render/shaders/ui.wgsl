@group(1) @binding(0) var font_tex: texture_2d<f32>;
@group(1) @binding(1) var ui_sampler: sampler;
@group(1) @binding(2) var block_tex: texture_2d_array<f32>;
@group(1) @binding(3) var chart_tex: texture_2d<f32>;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    // 0: solid colour, 1: font glyph, 2+: block texture layer (mode - 2),
    // and the highest there is: a cannon's map
    @location(3) mode: u32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) mode: u32,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
    var out: VsOut;
    let ndc = vec2<f32>(v.pos.x * g.screen.z * 2.0 - 1.0, 1.0 - v.pos.y * g.screen.w * 2.0);
    out.clip = vec4<f32>(ndc, v.pos.z / 4096.0, 1.0);
    out.uv = v.uv;
    // UI colours are authored in sRGB; the framebuffer encodes linear values.
    out.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    out.mode = v.mode;
    return out;
}

// The map glides by less than a pixel at a time: crisp cells, with soft edges
// as wide as a pixel.
fn chart(uv: vec2<f32>, pixel: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(chart_tex));
    let at = uv * size - 0.5;
    let base = floor(at);
    let wide = clamp(pixel * size, vec2<f32>(0.001), vec2<f32>(1.0));
    let t = clamp((at - base - 0.5) / wide + 0.5, vec2<f32>(0.0), vec2<f32>(1.0));
    let last = vec2<i32>(size) - 1;
    let p = vec2<i32>(base);
    let a = textureLoad(chart_tex, clamp(p, vec2<i32>(0), last), 0);
    let b = textureLoad(chart_tex, clamp(p + vec2<i32>(1, 0), vec2<i32>(0), last), 0);
    let c = textureLoad(chart_tex, clamp(p + vec2<i32>(0, 1), vec2<i32>(0), last), 0);
    let d = textureLoad(chart_tex, clamp(p + vec2<i32>(1, 1), vec2<i32>(0), last), 0);
    let inside = all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
    return select(vec4<f32>(0.0), mix(mix(a, b, t.x), mix(c, d, t.x), t.y), inside);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let pixel = fwidth(in.uv);
    if in.mode == 0xffffffffu {
        return chart(in.uv, pixel);
    }
    if in.mode == 0u {
        return in.color;
    }
    if in.mode == 1u {
        let a = textureSampleLevel(font_tex, ui_sampler, in.uv, 0.0).r;
        return vec4<f32>(in.color.rgb, in.color.a * a);
    }
    // A balloon in a slot has more texels than pixels.
    let shrunk = max(log2(max(max(pixel.x, pixel.y) * 16.0, 1.0)), 0.0);
    let t = textureSampleLevel(block_tex, ui_sampler, in.uv, i32(in.mode - 2u), shrunk);
    if t.a < 0.05 {
        discard;
    }
    return vec4<f32>(t.rgb * in.color.rgb, t.a * in.color.a);
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}
