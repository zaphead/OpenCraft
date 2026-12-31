// How water looks, whether it stands, runs or falls.
// Included by distance.wgsl and sheets.wgsl, which bind `block_tex`,
// `block_sampler` and `scene_depth`.

fn wave(p: vec2<f32>, dir: vec2<f32>, len: f32, speed: f32) -> vec2<f32> {
    let k = 6.2832 / len;
    return dir * cos(dot(p, dir) * k + g.fog.z * speed * k);
}

// Upward normal of the rippled surface at a world position. Every length
// divides 1024, where the position wraps.
fn ripple(p: vec2<f32>, dist: f32) -> vec3<f32> {
    let storm = g.weather.x * 0.6;
    var s = wave(p, vec2<f32>(1.0, 0.0), 8.0, 1.6) * 0.45;
    s += wave(p, vec2<f32>(0.0, 1.0), 6.4, 1.3) * 0.4;
    s += wave(p + p.yx * vec2<f32>(1.0, -1.0), vec2<f32>(0.0, 1.0), 4.0, 1.9) * 0.3;
    s += wave(p + p.yx, vec2<f32>(1.0, 0.0), 16.0, 2.6) * (0.4 + storm);
    s += wave(p, vec2<f32>(1.0, 0.0), 32.0, 5.0) * storm * 1.3;
    let amp = (0.05 + 0.16 * storm) / (1.0 + dist * mix(0.02, 0.008, storm));
    return normalize(vec3<f32>(-s.x * amp, 1.0, -s.y * amp));
}

// Water behind a surface point, along the view ray. Depth is one over the
// distance ahead, so the two tell how many times further the ground is.
fn water_behind(frag: vec3<f32>, dist: f32) -> f32 {
    let d = textureLoad(scene_depth, vec2<i32>(frag.xy), 0);
    if d <= 0.0 {
        return 1000.0;
    }
    return max((frag.z / d - 1.0) * dist, 0.0);
}

struct Lit {
    // Light falling on the water: open sky and what the sun adds.
    body: vec3<f32>,
    // How much of the sky it mirrors.
    sky: f32,
};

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

// `flow`: which way and how fast it runs; `churn`: 0 calm to 1 white water;
// `deep`: how deep it is.
fn shade_water(frag: vec3<f32>, rel: vec3<f32>, n: vec3<f32>, l: Lit, upright: bool, flow: vec2<f32>, churn: f32, deep_here: f32) -> vec4<f32> {
    let dist = max(length(rel), 1e-3);
    let v = rel / dist;
    let below = !upright && dot(v, vec3<f32>(0.0, 1.0, 0.0)) > 0.0;
    let wp = plane_pos(rel);
    let near = 1.0 - smoothstep(20.0, 70.0, dist);
    // Most water stands still, and most of it is calm: only what shows is
    // worked out.
    let runs = dot(flow, flow) >= 1e-4;
    var run = Slide(vec2<f32>(0.0), vec2<f32>(0.0), 0.0);
    if runs {
        run = slide(flow);
    }
    var speck = 1.0;
    if near > 0.0 {
        let drift_uv = wp + vec2<f32>(g.fog.z * 0.05);
        var grain = textureSampleLevel(block_tex, block_sampler, drift_uv - run.a, u32(g.weather.z), 0.0).rgb;
        if runs {
            grain = mix(grain, textureSampleLevel(block_tex, block_sampler, drift_uv - run.b, u32(g.weather.z), 0.0).rgb, run.k);
        }
        speck = mix(1.0, 0.75 + dot(grain, vec3<f32>(0.33)) * 0.55, near);
    }
    if below {
        // The underside: bright ripples of the sky above.
        let c = vec3<f32>(0.16, 0.42, 0.52) * l.body * (0.7 + 6.0 * max(n.x + n.z, 0.0)) * speck;
        return vec4<f32>(apply_fog(c, rel), mix(0.45, 1.0, haze_share(rel)));
    }
    let thick = water_behind(frag, dist);
    let murk = 1.0 - exp(-thick * 0.13);
    let shallow = vec3<f32>(0.10, 0.40, 0.40);
    let deep = vec3<f32>(0.012, 0.085, 0.15);
    var c = mix(shallow, deep, murk) * l.body * speck;
    // A film of it barely tints the ground.
    var a = max(murk, mix(0.10, 0.30, smoothstep(0.1, 0.7, deep_here)));
    if !upright {
        let f = (0.02 + 0.98 * pow(1.0 - abs(dot(v, n)), 5.0)) * l.sky;
        var r = reflect(v, n);
        r.y = abs(r.y);
        r = normalize(r);
        // The sun or moon glitters on the ripples.
        let glint = pow(max(dot(r, g.light_dir.xyz), 0.0), 220.0) * (1.0 - g.loaded.z) * l.sky;
        c = mix(c, sky_base(r), f) + g.light_color.rgb * glint * 1.5;
        a = max(a, f);
        // Foam along the shore.
        let px = floor(wp * 16.0) / 16.0;
        let depth_down = thick * abs(v.y);
        // Along the banks of real water, not all over a trickle.
        var shore = 0.0;
        if depth_down < 0.38 && deep_here > 0.35 && thick < 900.0 {
            let drift = cell_noise(px * 1.5 + vec2<f32>(g.fog.z * 0.4, g.fog.z * 0.25));
            shore = step(depth_down, 0.10 + drift * 0.28) * smoothstep(0.35, 0.9, deep_here);
        }
        // Streaks of white where it runs fast.
        var white = 0.0;
        if churn > 0.01 {
            var fast = cell_noise((px - run.a) * 2.6);
            if runs {
                fast = mix(fast, cell_noise((px - run.b) * 2.6), run.k);
            }
            white = smoothstep(1.0 - churn * 0.8, 1.05 - churn * 0.45, fast);
        }
        let foam = max(white * 0.8, shore * 0.55) * (1.0 - smoothstep(60.0, 200.0, dist));
        c = mix(c, vec3<f32>(0.85, 0.92, 0.95) * l.body * 0.8, foam);
        a = max(a, foam);
        // A film of it is only a gloss on the ground.
        a *= smoothstep(0.0, 0.10, depth_down + 0.004);
    }
    if g.fog.w > 0.5 {
        return vec4<f32>(apply_fog(c, rel), max(a, haze_share(rel)));
    }
    let far = haze_share(rel);
    return vec4<f32>(mix(c, haze(rel), far), mix(a, 1.0, far));
}

// Falling water: the very same water, seen upright. `st`: along its edge and
// how far it has come; `over`: how far it still has to go.
fn shade_fall(frag: vec3<f32>, rel: vec3<f32>, n: vec3<f32>, l: Lit, st: vec2<f32>, over: f32, lands: bool) -> vec4<f32> {
    let dist = max(length(rel), 1e-3);
    let v = rel / dist;
    let ice = g.season.w > 1.5;
    let t = select(g.fog.z, 0.0, ice);
    // It speeds up as it falls, and stretches with it.
    let fast = sqrt(st.y + 0.3);
    let way = fast * 2.2 - t * 6.0;
    let a1 = cell_noise(vec2<f32>(st.x * 2.0, way * 0.55));
    let b1 = cell_noise(vec2<f32>(st.x * 5.0 + 31.0, way * 1.3 + 11.0));
    let streak = a1 * 0.6 + b1 * 0.4;
    // It thins out on the way.
    let thick = min(water_behind(frag, dist), mix(1.6, 0.9, smoothstep(0.0, 12.0, st.y)));
    let murk = 1.0 - exp(-thick * 0.32);
    let shallow = vec3<f32>(0.10, 0.40, 0.40);
    let deep = vec3<f32>(0.012, 0.085, 0.15);
    // Folded over itself as it is, it looks as deep as a lake.
    var c = mix(shallow, deep, 0.35 + murk * 0.65) * l.body * (0.72 + streak * 0.55);
    var a = clamp(max(murk, 0.30) + (streak - 0.5) * 0.35, 0.12, 0.95);
    let m = normalize(n + vec3<f32>((a1 - 0.5) * 0.5, 0.0, (b1 - 0.5) * 0.5));
    let f = (0.16 + 0.84 * pow(1.0 - abs(dot(v, m)), 5.0)) * l.sky * 0.7;
    var r = reflect(v, m);
    r.y = abs(r.y);
    c = mix(c, sky_base(normalize(r)), f);
    a = max(a, f);
    // Where it breaks: at the foot, and in flecks once it's fallen far.
    // The further it has come, the harder it breaks.
    let reach = min((st.y + max(over, 0.0)) * 0.22, 1.6);
    let foot = select(0.0, 1.0 - smoothstep(0.0, reach, over - streak * reach * 0.55), lands);
    let flecks = smoothstep(0.74, 0.9, streak) * smoothstep(3.0, 30.0, st.y) * 0.5;
    let foam = max(foot * 0.85, flecks);
    c = mix(c, vec3<f32>(0.85, 0.92, 0.95) * l.body * 0.8, foam);
    a = max(a, foam);
    if ice {
        c = mix(c, vec3<f32>(0.62, 0.78, 0.90) * l.body * (0.6 + 0.5 * streak), 0.75);
        a = max(a, 0.8);
    }
    let far = haze_share(rel);
    if g.fog.w > 0.5 {
        return vec4<f32>(apply_fog(c, rel), max(a, far));
    }
    return vec4<f32>(mix(c, haze(rel), far), a);
}

fn open_light() -> vec3<f32> {
    return g.ambient.rgb * 1.3 + g.light_color.rgb * max(g.light_dir.y, 0.0) * 0.9;
}

