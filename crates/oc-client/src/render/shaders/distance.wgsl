// What is too far off to be loaded: other islands with their falls and the
// stony ground below. And rain.

@group(0) @binding(1) var block_tex: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(1) @binding(0) var scene_depth: texture_depth_2d;

// How far down a fall is drawn before it has turned to mist.
const FALL_LENGTH: f32 = 110.0;

const QUAD = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
);

// --- far away ---------------------------------------------------------------------

// Real blocks are there instead.
fn is_loaded(rel: vec3<f32>) -> bool {
    return length(rel.xz) < g.loaded.x && abs(rel.y) < g.loaded.y;
}

struct FarOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
};

@vertex
fn vs_far(@location(0) pos: vec3<f32>, @location(1) normal: vec4<f32>, @location(2) color: vec4<f32>) -> FarOut {
    var out: FarOut;
    out.rel = pos + g.far_origin.xyz;
    out.clip = g.view_proj * vec4<f32>(out.rel, 1.0);
    out.normal = normal.xyz;
    out.color = pow(color.rgb, vec3<f32>(2.2));
    return out;
}

@fragment
fn fs_far(in: FarOut) -> @location(0) vec4<f32> {
    if is_loaded(in.rel) {
        discard;
    }
    let n = normalize(in.normal);
    // Undersides see only the sky below (`UNDER_LIGHT` where loaded).
    let open = mix(light_curve(11.0 / 15.0), 1.0, smoothstep(-0.4, 0.1, n.y));
    let l = g.ambient.rgb * open * ambient_shade(n) + g.light_color.rgb * max(dot(n, g.light_dir.xyz), 0.0);
    if g.fog.w > 0.5 {
        return vec4<f32>(fog_color(in.rel), 1.0);
    }
    let f = smoothstep(g.fog.x, g.fog.y, length(in.rel));
    return vec4<f32>(mix(in.color * l, fog_color(in.rel), f), 1.0);
}

struct FallOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
    @location(1) st: vec2<f32>,
};

@vertex
fn vs_fall(@builtin(vertex_index) vi: u32, @location(0) top: vec3<f32>, @location(1) half_width: f32) -> FallOut {
    let c = QUAD[vi % 6u];
    let head = top + g.far_origin.xyz;
    // Two crossed sheets, spreading a little on the way down.
    let w = (c.x * 2.0 - 1.0) * half_width * (1.0 + 0.5 * (1.0 - c.y));
    var out: FallOut;
    out.rel = vec3<f32>(head.x, head.y - FALL_LENGTH * (1.0 - c.y), head.z);
    if vi < 6u {
        out.rel.x += w;
    } else {
        out.rel.z += w;
    }
    out.clip = g.view_proj * vec4<f32>(out.rel, 1.0);
    out.st = vec2<f32>(c.x * half_width * 2.0, head.y - out.rel.y);
    return out;
}

@fragment
fn fs_fall(in: FallOut) -> @location(0) vec4<f32> {
    if is_loaded(in.rel) || g.fog.w > 0.5 {
        discard;
    }
    let p = vec2<f32>(in.st.x * 1.4, in.st.y * 0.05 - g.fog.z * 0.9);
    let streak = cell_noise(p) * 0.6 + cell_noise(p * vec2<f32>(3.0, 2.3)) * 0.4;
    let c = mix(vec3<f32>(0.26, 0.42, 0.57), vec3<f32>(0.62, 0.74, 0.82), streak) * open_light();
    let f = smoothstep(g.fog.x, g.fog.y, length(in.rel));
    return vec4<f32>(mix(c, fog_color(in.rel), f), (0.45 + streak * 0.4) * (1.0 - smoothstep(0.3, 1.0, in.st.y / FALL_LENGTH)));
}

// --- rain ------------------------------------------------------------------------

struct RainOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) alpha: f32,
};

const RAIN_BOX: f32 = 32.0;

@vertex
fn vs_rain(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> RainOut {
    let id = f32(ii);
    let h = vec3<f32>(hash3(vec3<f32>(id, 1.0, 3.0)), hash3(vec3<f32>(id, 5.0, 7.0)), hash3(vec3<f32>(id, 11.0, 13.0)));
    let cam = vec3<f32>(g.cam_floor.xyz & vec3<i32>(31)) + g.cam_frac.xyz;
    let fall = vec3<f32>(g.fog.z * 5.0, -g.fog.z * (24.0 + h.x * 6.0), 0.0);
    let p = (fract((h * RAIN_BOX - cam + fall) / RAIN_BOX) - 0.5) * RAIN_BOX;
    let c = QUAD[vi];
    let along = normalize(vec3<f32>(5.0, -26.0, 0.0));
    let across = normalize(cross(along, normalize(p + vec3<f32>(0.001))));
    let rel = p + along * (c.y - 0.5) * 0.9 + across * (c.x - 0.5) * 0.016;
    var out: RainOut;
    out.clip = g.view_proj * vec4<f32>(rel, 1.0);
    out.alpha = 0.32 * (1.0 - smoothstep(8.0, 16.0, length(p))) * smoothstep(0.8, 3.5, length(p));
    // Not under a roof.
    var open = true;
    if textureDimensions(heights).x > 1u {
        let cell = vec3<i32>(floor(p + g.cam_frac.xyz)) + g.cam_floor.xyz;
        open = open && textureLoad(heights, cell.xz & vec2<i32>(HEIGHT_SIZE - 1), 0).r < cell.y;
    }
    if !open {
        out.clip = vec4<f32>(0.0, 0.0, -1.0, 1.0);
    }
    return out;
}

@fragment
fn fs_rain(in: RainOut) -> @location(0) vec4<f32> {
    return vec4<f32>((g.ambient.rgb * 1.6 + vec3<f32>(0.002)), in.alpha);
}
