// Light shafts: at a sixth of the resolution, march each view ray through the air
// and gather sun (or moon) light scattered toward the eye wherever the air
// is lit, tracing toward the light through the voxel grid.
// The result is added over the scene, so shadowed air stays dark and the
// contrast draws the shafts.

const SCALE: u32 = 6u;

@group(1) @binding(0) var depth_tex: texture_depth_2d;
@group(1) @binding(1) var out_tex: texture_storage_2d<rgba16float, write>;

// Henyey-Greenstein phase function.
fn phase(cos_t: f32, k: f32) -> f32 {
    let d = 1.0 + k * k - 2.0 * k * cos_t;
    return (1.0 - k * k) / (12.566 * pow(d, 1.5));
}

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = textureDimensions(out_tex);
    if gid.x >= size.x || gid.y >= size.y {
        return;
    }
    let full_size = textureDimensions(depth_tex);
    let full = min(gid.xy * SCALE + vec2<u32>(SCALE / 2u), full_size - vec2<u32>(1u));
    let depth = textureLoad(depth_tex, full, 0);
    let px = vec2<f32>(full) + 0.5;
    let dir = view_dir(px);
    let underwater = g.fog.w > 0.5;
    // Under water the haze ends where the water fog does.
    var max_d = select(96.0, g.fog.y, underwater);
    if depth > 0.0 {
        max_d = min(length(reconstruct(px, depth)), max_d);
    }
    // Steps keep the spacing a full-length ray has, so a ray that stops at
    // nearby ground takes only a few (most of the screen, most of the time).
    let max_steps = max(g.extra.y, 1.0);
    let full_d = select(96.0, g.fog.y, underwater);
    let steps = clamp(ceil(max_d / full_d * max_steps), 2.0, max_steps);
    let dt = max_d / steps;
    let jitter = ign(vec2<f32>(gid.xy));
    let ph = phase(dot(dir, g.light_dir.xyz), 0.55) * 0.7 + 0.3 / 12.566;
    // Water absorbs: light scattered far away fades before it reaches the eye.
    let absorb = select(0.0, 3.0 / max(g.fog.y, 1.0), underwater);
    var lit = 0.0;
    for (var i = 0.0; i < steps; i += 1.0) {
        let t = (i + jitter) * dt;
        let p = dir * t + g.cam_frac.xyz;
        lit += trace_grid(p, g.light_dir.xyz, 32.0).vis * exp(-t * absorb);
    }
    var density = g.extra.z;
    var tint = vec3<f32>(1.0);
    if underwater {
        // Sunlight through water: denser, and blue-green rather than white.
        density *= 2.5;
        tint = vec3<f32>(0.18, 0.55, 0.85);
    }
    let inscatter = g.light_color.rgb * tint * ph * lit * dt * density;
    textureStore(out_tex, gid.xy, vec4<f32>(inscatter, 1.0));
}

// --- apply: added over the scene ---------------------------------------------

@group(1) @binding(2) var shafts_tex: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;

@vertex
fn vs_apply(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u)) * 2.0 - 1.0;
    return vec4<f32>(p, 0.0, 1.0);
}

@fragment
fn fs_apply(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = frag.xy * g.screen.zw;
    // A small blur on top of bilinear filtering hides the march noise.
    let ts = f32(SCALE) * g.screen.zw;
    var c = textureSampleLevel(shafts_tex, linear_sampler, uv, 0.0).rgb * 0.4;
    c += textureSampleLevel(shafts_tex, linear_sampler, uv + vec2<f32>(ts.x, ts.y) * 0.75, 0.0).rgb * 0.15;
    c += textureSampleLevel(shafts_tex, linear_sampler, uv + vec2<f32>(-ts.x, ts.y) * 0.75, 0.0).rgb * 0.15;
    c += textureSampleLevel(shafts_tex, linear_sampler, uv + vec2<f32>(ts.x, -ts.y) * 0.75, 0.0).rgb * 0.15;
    c += textureSampleLevel(shafts_tex, linear_sampler, uv + vec2<f32>(-ts.x, -ts.y) * 0.75, 0.0).rgb * 0.15;
    return vec4<f32>(c, 1.0);
}
