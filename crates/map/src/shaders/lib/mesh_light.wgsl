// lib/mesh_light.wgsl: deck's light rig on a lit mesh (luma's `lighting` and `material` modules as
// deck's SimpleMeshLayer and TerrainLayer use them): the uniforms' shapes and the shading
// (`mesh.wgsl`, `terrain.wgsl`, `terrain_surface.wgsl`). A shader binds its own `Lights` and
// `Style` and hands them to `shade`.

// `mesh::LightsUniform`: the light rig, once per frame.
struct Lights {
    // the ambient light's colour × intensity, 0–1
    ambient: vec3<f32>,
    // the camera light's colour × intensity
    camera: vec3<f32>,
    // the key light's colour × intensity
    key: vec3<f32>,
    // the direction the key light shines along (unit), in common space
    key_common: vec3<f32>,
    // the same in the render frame (equal to `key_common` on the flat map)
    key_render: vec3<f32>,
}

// `mesh::StyleUniform`: one draw's material and opacity.
struct Style {
    // the fill colour, RGBA 0–1 (`mesh.wgsl`'s instanced draws use their instances' colours)
    color: vec4<f32>,
    // deck's `specularColor`, 0–255
    specular: vec3<f32>,
    ambient: f32,
    diffuse: f32,
    shininess: f32,
    // deck's layer opacity: multiplies the alpha
    opacity: f32,
    // 1: unlit, the surface colour as it is (luma's `material.unlit`)
    unlit: u32,
}

// `v` scaled to unit length; the zero vector stays zero (GLSL's `normalize` would give NaN, which
// a flattened shadow matrix can produce for a normal along the sun's rays).
fn unit(v: vec3<f32>) -> vec3<f32> {
    let len = length(v);
    if (len > 0.0) {
        return v / len;
    }
    return vec3<f32>(0.0);
}

// luma's `lighting_getLightColor(surfaceColor, light_direction, view_direction, normal, color)`.
fn light_one(style: Style, surface: vec3<f32>, l: vec3<f32>, v: vec3<f32>, n: vec3<f32>, color: vec3<f32>) -> vec3<f32> {
    let halfway = unit(l + v);
    var lambertian = dot(l, n);
    var specular = 0.0;
    if (lambertian > 0.0) {
        let angle = max(dot(n, halfway), 0.0);
        if (angle > 0.0) {
            specular = pow(angle, style.shininess);
        }
    }
    lambertian = max(lambertian, 0.0);
    return (lambertian * style.diffuse * surface + specular * (style.specular / 255.0)) * color;
}

// luma's `lighting_getLightColor(surfaceColor, cameraPosition, position, normal)` with deck's rig:
// ambient, then the camera light (its direction is the view direction), then the key light.
fn shade(lights: Lights, style: Style, surface: vec3<f32>, camera: vec3<f32>, position: vec3<f32>, normal: vec3<f32>, key_direction: vec3<f32>) -> vec3<f32> {
    if (style.unlit != 0u) {
        return surface;
    }
    let view_direction = unit(camera - position);
    // (interpolated past a sliver's edge it grows long, and the glint is a high power of it)
    let n = normal / max(length(normal), 1.0);
    var color = style.ambient * surface * lights.ambient;
    color += light_one(style, surface, view_direction, view_direction, n, lights.camera);
    color += light_one(style, surface, -key_direction, view_direction, n, lights.key);
    return color;
}
