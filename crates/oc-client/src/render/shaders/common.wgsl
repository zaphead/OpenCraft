// Shared by every pass. Rendering is camera-relative: the camera sits at the
// origin and per-chunk offsets are computed on the CPU in f64, so precision
// holds anywhere in an unbounded world.
struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // xyz: direction towards the sun, w: daylight factor 0..1
    sun: vec4<f32>,
    sky_zenith: vec4<f32>,
    sky_horizon: vec4<f32>,
    // x: fog start, y: fog end, z: seconds, w: underwater (0/1)
    fog: vec4<f32>,
    // x: width, y: height, z: 1/width, w: 1/height
    screen: vec4<f32>,
    // x: brightness setting 0..1
    params: vec4<f32>,
    // Camera basis for billboards.
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

fn fog_color(dir: vec3<f32>) -> vec3<f32> {
    // Horizon colour warmed towards the sun at dawn/dusk.
    let sun_amount = max(dot(normalize(dir), g.sun.xyz), 0.0);
    let warm = vec3<f32>(1.0, 0.62, 0.35) * pow(sun_amount, 8.0) * (1.0 - g.sun.w) * 0.8;
    let base = g.sky_horizon.rgb + warm;
    if g.fog.w > 0.5 {
        return vec3<f32>(0.05, 0.16, 0.36) * (0.25 + 0.75 * g.sun.w);
    }
    return base;
}

fn light_curve(x: f32) -> f32 {
    // Perceptual falloff: each level is noticeably dimmer than the last.
    let moody = x / (4.0 - 3.0 * x);
    // The brightness setting lifts the dark end towards a flatter curve.
    let bright = 1.0 - pow(1.0 - x, 2.2);
    return mix(moody, bright, g.params.x);
}

// Lights and fogs a surface. `light` is (sky, block) in 0..1, `rel` the
// camera-relative position.
fn shade_surface(albedo: vec3<f32>, light_in: vec2<f32>, shade: f32, ao: f32, rel: vec3<f32>) -> vec3<f32> {
    let sky = light_curve(light_in.x) * g.sun.w;
    let blk = light_curve(light_in.y);
    let torch = vec3<f32>(1.0, 0.86, 0.66) * blk;
    let skyc = vec3<f32>(sky) * mix(vec3<f32>(0.55, 0.62, 0.9), vec3<f32>(1.0), g.sun.w);
    // Ambient floor: pitch black when moody, navigable caves when bright.
    let ambient = mix(0.02, 0.10, g.params.x);
    var light = max(max(skyc, torch), vec3<f32>(ambient));
    // Brightness also lifts the combined level (a gamma-like curve that
    // leaves full light alone), so night and caves become navigable.
    light = 1.0 - pow(1.0 - min(light, vec3<f32>(1.0)), vec3<f32>(1.0 + 2.0 * g.params.x));
    let c = albedo * light * shade * (0.5 + 0.5 * ao);
    let f = smoothstep(g.fog.x, g.fog.y, length(rel));
    return mix(c, fog_color(rel), f);
}
