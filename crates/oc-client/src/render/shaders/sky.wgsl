struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    // Fullscreen triangle.
    let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u)) * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4<f32>(p, 0.0, 1.0);
    out.ndc = p;
    return out;
}

fn hash3(p: vec3<f32>) -> f32 {
    let q = fract(p * vec3<f32>(0.1031, 0.1030, 0.0973));
    let r = q + dot(q, q.yxz + 33.33);
    return fract((r.x + r.y) * r.z);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Reverse-Z: the near plane is at depth 1.
    let world = g.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let dir = normalize(world.xyz / world.w);
    let horizon = fog_color(dir);
    let up = max(dir.y, 0.0);
    var c = mix(horizon, g.sky_zenith.rgb, pow(up, 0.55));
    if dir.y < 0.0 {
        c = horizon * (1.0 - min(-dir.y * 2.0, 0.35));
    }
    // Sun and moon.
    let s = dot(dir, g.sun.xyz);
    c += vec3<f32>(1.0, 0.95, 0.8) * smoothstep(0.9993, 0.9996, s);
    c += vec3<f32>(1.0, 0.8, 0.5) * pow(max(s, 0.0), 300.0) * 0.4;
    let m = dot(dir, -g.sun.xyz);
    c += vec3<f32>(0.75, 0.8, 0.9) * smoothstep(0.9995, 0.9997, m) * (1.0 - g.sun.w);
    // Stars at night.
    let cell = floor(dir * 180.0);
    let star = step(0.9985, hash3(cell)) * (1.0 - g.sun.w) * smoothstep(0.0, 0.2, dir.y);
    c += vec3<f32>(star);
    if g.fog.w > 0.5 {
        c = fog_color(dir);
    }
    return vec4<f32>(c, 1.0);
}
