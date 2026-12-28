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
