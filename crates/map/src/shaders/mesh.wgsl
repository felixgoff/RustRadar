//!include lib/project.wgsl
//!include lib/mesh_light.wgsl
// mesh.wgsl: lit meshes with the scene's light rig (plan 1.4.6, `pipelines/mesh.rs`; doc 01 §4,
// doc 03 §5.2). Two vertex entries share one vertex layout (position, normal, RGB colour):
// - `vs` + `fs`: deck.gl's SimpleMeshLayer, instanced. A vertex is in model metres; each instance
//   carries the 3 × 3 matrix that takes model metres to common units (east, north and up at the
//   instance, already turned and scaled on the CPU) and the common offset of its origin. Phong per
//   fragment, as the SimpleMeshLayer fragment shader does it.
// - `vs_local` + `fs_local`: the lit extruded polygons of deck's SolidPolygonLayer, in the draw's
//   local Mercator frame (group 1); the normal is east, north, up. Phong per vertex (Gouraud), as
//   the SolidPolygonLayer vertex shader does it.
// The `shadow` variants are the same entries with the `SHADOW` draw state.
//
// Lighting is luma.gl's Phong (`phong-shaders-glsl.js`) with the lights of deck's LightingEffect:
//   colour = ambient · surface · ambientLight
//          + Σ (lambert · diffuse · surface + specular · specularColor / 255) · lightColor
// over the camera light (a point light at the camera, no attenuation) and the key light (a
// directional light), in that order; specular = pow(max(N·H, 0), shininess), only where
// lambert > 0. Light colours arrive as colour / 255 × intensity. The instanced path works in
// common space (deck lights there in both projections); the local path in the render frame,
// with the key light's direction turned into it on the CPU.

@group(2) @binding(0) var<uniform> lights: Lights;
@group(2) @binding(1) var<uniform> style: Style;

struct MeshVertex {
    // instanced: model metres; local: (u, v) in the frame's units and the height in metres
    @location(0) position: vec3<f32>,
    // instanced: model space; local: east, north, up
    @location(1) normal: vec3<f32>,
    // deck's mesh `colors`, RGB 0–1 (1 where a mesh has none)
    @location(2) color: vec3<f32>,
}

// `mesh::Instance`.
struct MeshInstance {
    // model metres → common units
    @location(3) col0: vec3<f32>,
    @location(4) col1: vec3<f32>,
    @location(5) col2: vec3<f32>,
    // the common offset of the model's origin (`ViewFrame::common_offset`)
    @location(6) offset: vec3<f32>,
    // deck's `getColor`, RGBA
    @location(7) color: vec4<f32>,
    // the hover highlight colour; alpha 0 for none
    @location(8) highlight: vec4<f32>,
    // light from round it besides the scene's (the apron floodlights), added times its colour
    @location(9) flood: vec4<f32>,
}

struct Varyings {
    @builtin(position) clip: vec4<f32>,
    // the fragment's common offset
    @location(0) position: vec3<f32>,
    // unit, common space (deck's `normals_commonspace`, not renormalised per fragment)
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) highlight: vec4<f32>,
    @location(4) flood: vec3<f32>,
}

struct LocalVaryings {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
}

// deck's `picking_filterHighlightColor`: the highlight mixed over the colour by its alpha
// (`mix(rgb, highlight.rgb, highlight.a)` with the alpha kept, for an opaque colour).
fn highlighted(color: vec4<f32>, highlight: vec4<f32>) -> vec4<f32> {
    if (highlight.a <= 0.0) {
        return color;
    }
    let alpha = highlight.a + color.a * (1.0 - highlight.a);
    return vec4<f32>(mix(color.rgb, highlight.rgb, highlight.a / alpha), alpha);
}

@vertex
fn vs(v: MeshVertex, i: MeshInstance) -> Varyings {
    let model = mat3x3<f32>(i.col0, i.col1, i.col2);
    let position = model * v.position + i.offset;
    var out: Varyings;
    out.clip = project_common(position);
    out.position = position;
    // deck's `project_normal(instanceModelMatrix * normals)`: by the instance's scale, not its
    // inverse transpose, then normalised
    out.normal = unit(model * v.normal);
    out.color = vec4<f32>(v.color * i.color.rgb, i.color.a);
    out.highlight = i.highlight;
    out.flood = i.flood.rgb;
    return out;
}

@fragment
fn fs(in: Varyings) -> @location(0) vec4<f32> {
    let color = highlighted(in.color, in.highlight);
    let rgb = shade(lights, style, color.rgb, globals.camera_common, in.position, in.normal, lights.key_common) + color.rgb * in.flood;
    return vec4<f32>(rgb, color.a * style.opacity);
}

@vertex
fn vs_local(v: MeshVertex) -> LocalVaryings {
    let p = project_local(v.position);
    let normal = unit(local_basis(v.position.xy) * v.normal);
    let surface = v.color * style.color.rgb;
    var out: LocalVaryings;
    out.clip = p.clip;
    out.color = vec4<f32>(shade(lights, style, surface, globals.camera_render, p.rel, normal, lights.key_render), style.color.a * style.opacity);
    return out;
}

@fragment
fn fs_local(in: LocalVaryings) -> @location(0) vec4<f32> {
    return in.color;
}
