// How water looks, for the sea and for rivers, lakes and spills alike.
// Included by sea.wgsl and world.wgsl, which bind `block_tex`,
// `block_sampler` and `scene_depth`.

fn wave(p: vec2<f32>, dir: vec2<f32>, len: f32, speed: f32) -> vec2<f32> {
    let k = 6.2832 / len;
    return dir * cos(dot(p, dir) * k + g.fog.z * speed * k);
}

// Upward normal of the rippled surface at a world position. Every length
// divides 1024, where the position wraps.
fn ripple(p: vec2<f32>, dist: f32) -> vec3<f32> {
    let storm = g.sea.y;
    var s = wave(p, vec2<f32>(1.0, 0.0), 8.0, 1.6) * 0.45;
    s += wave(p, vec2<f32>(0.0, 1.0), 6.4, 1.3) * 0.4;
    s += wave(p + p.yx * vec2<f32>(1.0, -1.0), vec2<f32>(0.0, 1.0), 4.0, 1.9) * 0.3;
    s += wave(p + p.yx, vec2<f32>(1.0, 0.0), 16.0, 2.6) * (0.4 + storm);
    s += wave(p, vec2<f32>(1.0, 0.0), 32.0, 5.0) * storm * 1.3;
    let amp = (0.05 + 0.16 * storm) / (1.0 + dist * mix(0.02, 0.008, storm));
    return normalize(vec3<f32>(-s.x * amp, 1.0, -s.y * amp));
}

fn cell_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = p - i;
    let u = f * f * (3.0 - 2.0 * f);
    let h = vec3<f32>(0.0, 1.0, 7.0);
    let a = hash3(vec3<f32>(i, 7.0));
    let b = hash3(vec3<f32>(i + h.yx, 7.0));
    let c = hash3(vec3<f32>(i + h.xy, 7.0));
    let d = hash3(vec3<f32>(i + h.yy, 7.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

// Water behind a surface point, along the view ray.
fn water_behind(frag: vec2<f32>, dist: f32) -> f32 {
    let d = textureLoad(scene_depth, vec2<i32>(frag), 0);
    if d <= 0.0 {
        return 1000.0;
    }
    return max(length(reconstruct(frag, d)) - dist, 0.0);
}

struct Lit {
    // Light falling on the water: open sky and what the sun adds.
    body: vec3<f32>,
    // How much of the sky it mirrors.
    sky: f32,
};

// Blocks in the plane, wrapped where the noise and the waves repeat.
fn plane_pos(rel: vec3<f32>) -> vec2<f32> {
    return rel.xz + g.cam_frac.xz + vec2<f32>(g.cam_floor.xz & vec2<i32>(1023));
}

// Moving water: two copies of the pattern slide along the current and fade
// in and out in turn, so it never stretches. x, y: offsets; z: blend.
struct Slide {
    a: vec2<f32>,
    b: vec2<f32>,
    k: f32,
};

fn slide(flow: vec2<f32>) -> Slide {
    let t = g.fog.z * 0.45;
    let pa = fract(t);
    let pb = fract(t + 0.5);
    return Slide(flow * pa / 0.45, flow * pb / 0.45 + vec2<f32>(5.3, 9.1), abs(pa * 2.0 - 1.0));
}

fn flowing_ripple(p: vec2<f32>, dist: f32, flow: vec2<f32>) -> vec3<f32> {
    if dot(flow, flow) < 1e-4 {
        return ripple(p, dist);
    }
    let s = slide(flow);
    return normalize(mix(ripple(p - s.a, dist), ripple(p - s.b, dist), s.k));
}

// `flow`: which way and how fast it runs; `churn`: 0 calm to 1 white water.
fn shade_water(frag: vec2<f32>, rel: vec3<f32>, n: vec3<f32>, l: Lit, fog: vec2<f32>, upright: bool, flow: vec2<f32>, churn: f32) -> vec4<f32> {
    let dist = max(length(rel), 1e-3);
    let v = rel / dist;
    let below = !upright && dot(v, vec3<f32>(0.0, 1.0, 0.0)) > 0.0;
    let wp = plane_pos(rel);
    let near = 1.0 - smoothstep(20.0, 70.0, dist);
    let run = slide(flow);
    let drift_uv = wp + vec2<f32>(g.fog.z * 0.05);
    let grain = mix(
        textureSampleLevel(block_tex, block_sampler, drift_uv - run.a, u32(g.mask_min.w), 0.0).rgb,
        textureSampleLevel(block_tex, block_sampler, drift_uv - run.b, u32(g.mask_min.w), 0.0).rgb,
        run.k,
    );
    let speck = mix(1.0, 0.75 + dot(grain, vec3<f32>(0.33)) * 0.55, near);
    if below {
        // The underside: bright ripples of the sky above.
        let c = vec3<f32>(0.16, 0.42, 0.52) * l.body * (0.7 + 6.0 * max(n.x + n.z, 0.0)) * speck;
        return vec4<f32>(finish(apply_fog(c, rel)), mix(0.45, 1.0, smoothstep(fog.x, fog.y, dist)));
    }
    let thick = water_behind(frag, dist);
    let murk = 1.0 - exp(-thick * mix(0.13, 0.3, g.sea.y));
    let shallow = vec3<f32>(0.10, 0.40, 0.40);
    let deep = mix(vec3<f32>(0.012, 0.085, 0.15), vec3<f32>(0.03, 0.06, 0.075), g.sea.y);
    var c = mix(shallow, deep, murk) * l.body * speck;
    var a = max(murk, 0.22);
    if !upright {
        let f = (0.02 + 0.98 * pow(1.0 - abs(dot(v, n)), 5.0)) * l.sky;
        var r = reflect(v, n);
        r.y = abs(r.y);
        r = normalize(r);
        // The sun or moon glitters on the ripples.
        let glint = pow(max(dot(r, g.light_dir.xyz), 0.0), 220.0) * (1.0 - g.loaded.z) * l.sky;
        c = mix(c, sky_base(r), f) + g.light_color.rgb * glint * 1.5;
        a = max(a, f);
        // Foam along the shore, and white caps in a storm.
        let px = floor(wp * 16.0) / 16.0;
        let drift = cell_noise(px * 1.5 + vec2<f32>(g.fog.z * 0.4, g.fog.z * 0.25));
        let depth_down = thick * abs(v.y);
        let shore = step(depth_down, 0.10 + drift * 0.28) * step(thick, 900.0);
        let caps = step(1.02 - g.sea.y * 0.25, cell_noise(px * vec2<f32>(0.35, 0.8) + vec2<f32>(g.fog.z * 1.4, 0.0)) * 0.7 + drift * 0.3 + 0.12);
        // Streaks of white where it runs fast.
        let fast = mix(cell_noise((px - run.a) * 2.6), cell_noise((px - run.b) * 2.6), run.k);
        let white = smoothstep(1.0 - churn * 0.8, 1.05 - churn * 0.45, fast) * step(0.01, churn);
        let foam = max(white * 0.8, max(shore * 0.55, caps * 0.6 * smoothstep(0.1, 0.4, g.sea.y))) * (1.0 - smoothstep(60.0, 200.0, dist));
        c = mix(c, vec3<f32>(0.85, 0.92, 0.95) * l.body * 0.8, foam);
        a = max(a, foam);
    }
    if g.fog.w > 0.5 {
        return vec4<f32>(finish(apply_fog(c, rel)), max(a, smoothstep(fog.x, fog.y, dist)));
    }
    let far = smoothstep(fog.x, fog.y, dist);
    return vec4<f32>(finish(mix(c, fog_color(rel), far)), mix(a, 1.0, far));
}

fn open_light() -> vec3<f32> {
    return g.ambient.rgb * 1.3 + g.light_color.rgb * max(g.light_dir.y, 0.0) * 0.9;
}

