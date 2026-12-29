// The sea, water in enclosed spaces, distant falls, the island from afar
// and rain. Drawn after everything solid, with the scene's depth at hand:
// water is as murky as there is water behind its surface.

@group(0) @binding(1) var block_tex: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(1) @binding(0) var scene_depth: texture_depth_2d;

const QUAD = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
);

// --- the open sea -------------------------------------------------------------

struct SeaOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
};

@vertex
fn vs_sea(@builtin(vertex_index) vi: u32) -> SeaOut {
    let r = g.sea_fog.w * 1.5 + 200.0;
    let c = QUAD[vi] * 2.0 - 1.0;
    var out: SeaOut;
    out.rel = vec3<f32>(c.x * r, g.sea.x, c.y * r);
    out.clip = g.view_proj * vec4<f32>(out.rel, 1.0);
    return out;
}

@fragment
fn fs_sea(in: SeaOut) -> @location(0) vec4<f32> {
    if sea_kept_out(in.rel) {
        discard;
    }
    let dist = length(in.rel);
    let wp = in.rel.xz + g.cam_frac.xz + vec2<f32>(g.cam_floor.xz & vec2<i32>(1023));
    let n = ripple(floor(wp * 16.0) / 16.0, dist);
    var l = Lit(open_light(), 1.0);
    // Under a deck or in a cave there is little light and no sky to mirror.
    if g.shadow.x > 0.5 && dist < 60.0 {
        let up = trace_grid(in.rel + g.cam_frac.xyz + vec3<f32>(0.0, 0.02, 0.0), vec3<f32>(0.0, 1.0, 0.0), 40.0);
        let open = mix(0.12, 1.0, max(up.vis, smoothstep(45.0, 60.0, dist)));
        l.body *= open;
        l.sky = open;
    }
    l.body += hand_light(in.rel, vec3<f32>(0.0, 1.0, 0.0));
    return shade_water(in.clip.xy, in.rel, n, l, g.sea_fog.zw, false, vec2<f32>(0.0), 0.0);
}

// --- water in enclosed spaces ----------------------------------------------------

struct SheetIn {
    @location(0) corner: vec3<f32>,
    @location(1) info: u32,
    @location(2) size: vec2<f32>,
};

struct SheetOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
    @location(1) @interpolate(flat) dir: u32,
    @location(2) @interpolate(flat) light: vec4<f32>,
};

@vertex
fn vs_sheet(@builtin(vertex_index) vi: u32, s: SheetIn) -> SheetOut {
    let dir = s.info & 255u;
    let c = QUAD[vi] * s.size;
    var o = vec3<f32>(c.x, 0.0, c.y);
    if dir < 2u {
        o = vec3<f32>(0.0, c.y, c.x);
    } else if dir > 3u {
        o = vec3<f32>(c.x, c.y, 0.0);
    }
    var out: SheetOut;
    out.rel = s.corner + o;
    out.clip = g.view_proj * vec4<f32>(out.rel, 1.0);
    out.dir = dir;
    let l = s.info >> 8u;
    out.light = vec4<f32>(f32((l >> 12u) & 15u), f32((l >> 8u) & 15u), f32((l >> 4u) & 15u), f32(l & 15u)) / 15.0;
    return out;
}

@fragment
fn fs_sheet(in: SheetOut) -> @location(0) vec4<f32> {
    let dist = length(in.rel);
    let sky = light_curve(in.light.x);
    let upright = in.dir != 2u;
    let glow = light_curve3(in.light.yzw) * g.ambient.w + hand_light(in.rel, vec3<f32>(0.0, 1.0, 0.0));
    var l = Lit(open_light() * sky + glow, sky);
    if upright {
        // What reaches down here from above.
        l.body = open_light() * sea_light(in.rel) + glow * 0.5;
        return shade_water(in.clip.xy, in.rel, vec3<f32>(0.0, 1.0, 0.0), l, g.fog.xy, true, vec2<f32>(0.0), 0.0);
    }
    let wp = in.rel.xz + g.cam_frac.xz + vec2<f32>(g.cam_floor.xz & vec2<i32>(1023));
    return shade_water(in.clip.xy, in.rel, ripple(floor(wp * 16.0) / 16.0, dist + 60.0), l, g.fog.xy, false, vec2<f32>(0.0), 0.0);
}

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
    let l = g.ambient.rgb * ambient_shade(n) + g.light_color.rgb * max(dot(n, g.light_dir.xyz), 0.0);
    let f = smoothstep(g.sea_fog.x, g.sea_fog.y, length(in.rel));
    if g.fog.w > 0.5 {
        return vec4<f32>(finish(fog_color(in.rel)), 1.0);
    }
    return vec4<f32>(finish(mix(in.color * l, fog_color(in.rel), f)), 1.0);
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
    out.rel = vec3<f32>(head.x, mix(g.sea.x, head.y, c.y), head.z);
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
    let c = mix(vec3<f32>(0.42, 0.62, 0.82), vec3<f32>(0.95, 0.98, 1.0), streak) * open_light();
    let f = smoothstep(g.sea_fog.x, g.sea_fog.y, length(in.rel));
    return vec4<f32>(finish(mix(c, fog_color(in.rel), f)), 0.45 + streak * 0.4);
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
    // Not under water or a roof.
    var open = p.y > g.sea.x;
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
    return vec4<f32>(finish((g.ambient.rgb * 1.6 + vec3<f32>(0.002))), in.alpha);
}
