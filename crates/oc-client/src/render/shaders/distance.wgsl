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
    let c = shade_fall(in.clip.xyz, in.rel, vec3<f32>(-normalize(in.rel).x, 0.05, -normalize(in.rel).z), Lit(open_light(), 1.0), in.st, 99.0, false);
    return vec4<f32>(c.rgb, c.a * (1.0 - smoothstep(0.35, 1.0, in.st.y / FALL_LENGTH)));
}

// --- rising air ------------------------------------------------------------------

const DRAFT_RADIUS: f32 = 6.5;

struct DraftOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
    @location(1) st: vec2<f32>,
    @location(2) alpha: f32,
};

// One broad, faint column, then streaks winding up through it.
@vertex
fn vs_draft(@builtin(vertex_index) vi: u32, @location(0) foot_at: vec3<f32>, @location(1) tall: f32) -> DraftOut {
    let c = QUAD[vi % 6u];
    let foot = foot_at + g.far_origin.xyz;
    var out: DraftOut;
    out.st = c * 2.0 - 1.0;
    let i = vi / 6u;
    if i == 0u {
        let across = normalize(vec3<f32>(-foot.z, 0.0, foot.x) + vec3<f32>(0.001, 0.0, 0.0));
        out.rel = foot + vec3<f32>(0.0, c.y * tall, 0.0) + across * out.st.x * DRAFT_RADIUS;
        // Not when you're in it or right beside it.
        out.alpha = 0.10 * smoothstep(12.0, 60.0, length(foot.xz));
    } else {
        let id = f32(i);
        let h = vec3<f32>(hash3(vec3<f32>(id, 2.0, 3.0)), hash3(vec3<f32>(id, 5.0, 8.0)), hash3(vec3<f32>(id, 13.0, 21.0)));
        let up = fract(h.x + g.fog.z * (9.0 + 5.0 * h.y) / tall);
        let long = 3.0 + 5.0 * h.z;
        let y = up * tall + c.y * long;
        let turn = h.y * 6.283 + y * 0.035;
        let r = DRAFT_RADIUS * sqrt(0.08 + 0.92 * h.z);
        let p = foot + vec3<f32>(cos(turn) * r, y, sin(turn) * r);
        let across = normalize(cross(vec3<f32>(0.0, 1.0, 0.0), p + vec3<f32>(0.001)));
        // Never thinner than about a pixel.
        out.rel = p + across * out.st.x * max(0.045, length(p) * 0.0011);
        out.alpha = 0.42 * smoothstep(0.0, 0.08, up) * (1.0 - smoothstep(0.85, 1.0, up)) * smoothstep(1.0, 4.0, length(p));
    }
    out.clip = g.view_proj * vec4<f32>(out.rel, 1.0);
    return out;
}

@fragment
fn fs_draft(in: DraftOut) -> @location(0) vec4<f32> {
    if g.fog.w > 0.5 {
        discard;
    }
    let soft = (1.0 - in.st.x * in.st.x) * (1.0 - in.st.y * in.st.y * in.st.y * in.st.y);
    let far = 1.0 - smoothstep(g.fog.x, g.fog.y, length(in.rel)) * 0.85;
    let color = g.ambient.rgb * 1.5 + g.light_color.rgb * 0.35 + vec3<f32>(0.004);
    return vec4<f32>(color, in.alpha * soft * far);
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
