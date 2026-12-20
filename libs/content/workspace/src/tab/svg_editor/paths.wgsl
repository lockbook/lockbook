// Rows of the document-to-screen affine transform plus points-to-NDC scale.
struct View {
    x: vec4<f32>,
    y: vec4<f32>,
}
@group(0) @binding(0) var<uniform> view: View;

struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn project(@location(0) pos: vec2<f32>, @location(1) color: vec4<f32>) -> Vertex {
    let p = vec3<f32>(pos, 1.0);
    let x = dot(view.x.xyz, p) * view.x.w - 1.0;
    let y = 1.0 - dot(view.y.xyz, p) * view.y.w;
    return Vertex(vec4<f32>(x, y, 0.0, 1.0), color);
}

@fragment
fn gamma(v: Vertex) -> @location(0) vec4<f32> {
    return v.color;
}

// Match egui's conversion when the render target encodes sRGB on write.
@fragment
fn linear(v: Vertex) -> @location(0) vec4<f32> {
    let c = v.color.rgb;
    let high = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return vec4<f32>(select(high, c / 12.92, c < vec3<f32>(0.04045)), 1.0);
}
