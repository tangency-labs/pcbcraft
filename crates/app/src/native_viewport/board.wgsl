// Plain face lighting from SolidCraft's viewport.wgsl. Board triangles do
// not carry material finishes, section caps, deformation or analysis data.
struct Camera {
    vp: mat4x4<f32>,
    back: vec4<f32>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var palette: texture_2d<u32>;

struct Vertex {
    @builtin(position) pos: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec4<f32>,
}

@vertex
fn vs(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) index: u32) -> Vertex {
    let word = textureLoad(palette, vec2<i32>(i32(index & 2047u), i32(index >> 11u)), 0).x;
    let c = vec4<f32>(f32(word & 255u), f32((word >> 8u) & 255u), f32((word >> 16u) & 255u), f32(word >> 24u)) / 255.0;
    return Vertex(camera.vp * vec4<f32>(p, 1.0), n, c);
}

@fragment
fn fs(i: Vertex) -> @location(0) vec4<f32> {
    var c = i.color.rgb;
    if length(i.normal) >= 0.5 {
        let v = normalize(camera.back.xyz);
        var n = normalize(i.normal);
        if dot(n, v) < 0.0 { n = -n; }
        let key = normalize(v * 0.8 + vec3<f32>(-0.3, 0.2, 0.6));
        let diff = max(dot(n, key), 0.0);
        let fill = max(dot(n, v), 0.0);
        let spec = pow(max(dot(n, normalize(key + v)), 0.0), 40.0) * 0.25;
        c = min(c * (0.42 + 0.38 * diff + 0.25 * fill) + vec3<f32>(spec), vec3<f32>(1.0));
    }
    if camera.back.w > 0.5 {
        c = select(c / 12.92, pow((c + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4)), c > vec3<f32>(0.04045));
    }
    return vec4<f32>(c, i.color.a);
}
