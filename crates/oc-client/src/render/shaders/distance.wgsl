// Falls too far off to be loaded, rising air and rain.

@group(0) @binding(1) var block_tex: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(1) @binding(0) var scene_depth: texture_depth_2d;

// How far down a fall is drawn before it has turned to mist.
const FALL_LENGTH: f32 = 110.0;

const QUAD = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
);

// --- falls ------------------------------------------------------------------------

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
    if loaded_edge(in.rel) + ign(floor(in.clip.xy)) < 0.0 || g.fog.w > 0.5 {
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
    @location(3) @interpolate(flat) steam: f32,
};

const STEAM_PUFFS: f32 = 26.0;

// One of the puffs over a vent: it swells and thins as it climbs, and leans
// with the wind.
fn puff(i: u32, corner: vec2<f32>, foot: vec3<f32>, tall: f32) -> DraftOut {
    let id = f32(i);
    let own = hash3(vec3<f32>(id, floor(foot_seed(foot)), 4.0));
    let up = fract(id / STEAM_PUFFS + g.fog.z * 0.055 + own * 0.03 + foot_seed(foot) * 0.17);
    let lean = vec3<f32>(5.0, 0.0, 2.0) * up * up;
    let sway = vec3<f32>(sin(own * 40.0 + up * 7.0), 0.0, cos(own * 23.0 + up * 6.0)) * (0.25 + up * 1.8);
    let middle = foot + vec3<f32>(0.0, up * tall, 0.0) + lean + sway;
    let across = normalize(vec3<f32>(-middle.z, 0.0, middle.x) + vec3<f32>(0.001, 0.0, 0.0));
    let above = normalize(cross(across, normalize(middle + vec3<f32>(0.001))));
    let size = 0.8 + 3.6 * up;
    var out: DraftOut;
    out.st = corner;
    out.steam = 1.0;
    out.rel = middle + (across * corner.x + above * corner.y) * size;
    out.alpha = 0.34 * smoothstep(0.0, 0.05, up) * pow(1.0 - up, 1.3) * smoothstep(1.5, 7.0, length(middle));
    out.clip = g.view_proj * vec4<f32>(out.rel, 1.0);
    return out;
}

// The same for a vent wherever it's seen from.
fn foot_seed(foot: vec3<f32>) -> f32 {
    let at = foot - g.far_origin.xyz;
    return fract(at.x * 0.137 + at.z * 0.291) * 17.0;
}

// One broad, faint column, then streaks winding up through it.
@vertex
fn vs_draft(@builtin(vertex_index) vi: u32, @location(0) foot_at: vec3<f32>, @location(1) tall: f32) -> DraftOut {
    let c = QUAD[vi % 6u];
    let foot = foot_at + g.far_origin.xyz;
    let i = vi / 6u;
    if tall < 0.0 {
        return puff(i, c * 2.0 - 1.0, foot, -tall);
    }
    var out: DraftOut;
    out.steam = 0.0;
    out.st = c * 2.0 - 1.0;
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
    let far = 1.0 - haze_share(in.rel) * 0.85;
    if in.steam > 0.5 {
        let round = max(1.0 - dot(in.st, in.st), 0.0);
        let white = g.ambient.rgb * 1.7 + g.light_color.rgb * 0.45;
        return vec4<f32>(white, in.alpha * round * far);
    }
    let soft = (1.0 - in.st.x * in.st.x) * (1.0 - in.st.y * in.st.y * in.st.y * in.st.y);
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
    let snow = (u32(g.season.w) & 1u) == 1u;
    var fall = vec3<f32>(g.fog.z * 5.0, -g.fog.z * (24.0 + h.x * 6.0), 0.0);
    if snow {
        // Flakes sway on their way down, and the wind takes them along.
        let sway = vec2<f32>(sin(g.fog.z * (0.7 + h.y) + h.z * 40.0), cos(g.fog.z * (0.6 + h.z) + h.x * 40.0)) * 0.5;
        fall = vec3<f32>(g.fog.z * 0.8 + sway.x, -g.fog.z * (1.9 + h.x * 1.1), sway.y);
        fall.x += g.weather.x * g.fog.z * 6.0;
    }
    let p = (fract((h * RAIN_BOX - cam + fall) / RAIN_BOX) - 0.5) * RAIN_BOX;
    let c = QUAD[vi];
    let along = normalize(vec3<f32>(5.0, -26.0, 0.0));
    let across = normalize(cross(along, normalize(p + vec3<f32>(0.001))));
    var rel = p + along * (c.y - 0.5) * 0.9 + across * (c.x - 0.5) * 0.016;
    if snow {
        let size = 0.045 + 0.035 * h.y;
        rel = p + (g.cam_right.xyz * (c.x - 0.5) + g.cam_up.xyz * (c.y - 0.5)) * size;
    }
    var out: RainOut;
    out.clip = g.view_proj * vec4<f32>(rel, 1.0);
    out.alpha = 0.32 * (1.0 - smoothstep(8.0, 16.0, length(p))) * smoothstep(0.8, 3.5, length(p));
    if snow {
        out.alpha = 0.9 * (1.0 - smoothstep(10.0, 16.0, length(p))) * smoothstep(1.2, 3.5, length(p));
    }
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
    if (u32(g.season.w) & 1u) == 1u {
        return vec4<f32>(open_light() * 0.9 + vec3<f32>(0.002), in.alpha);
    }
    return vec4<f32>((g.ambient.rgb * 1.6 + vec3<f32>(0.002)), in.alpha);
}
