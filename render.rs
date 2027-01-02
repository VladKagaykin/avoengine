use super::*;
use super::{Draw_components, Static_scene};
use super::{tick_system, Engine_settings, gltf_parser};

use gl::types::*;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

pub static RENDER_THREADS: AtomicUsize = AtomicUsize::new(1);
pub static BSP_ROOT: Mutex<Option<Box<BspNode>>> = Mutex::new(None);
pub static USE_OPENGL: AtomicBool = AtomicBool::new(true);
pub static FRAME_RENDERED: AtomicBool = AtomicBool::new(false);

pub static SKELETON_REGISTRY: LazyLock<Mutex<HashMap<u64, Arc<gltf_parser::Skeleton_data>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
pub static NEXT_SKELETON_ID: AtomicU64 = AtomicU64::new(1);
pub static TEXTURE_CACHE: LazyLock<Mutex<HashMap<String, Arc<Texture>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
pub static DYNAMIC_TRIS: Mutex<Vec<render_triangle>> = Mutex::new(Vec::new());
pub static Draw_queue: Mutex<Vec<Dynamic_components>> = Mutex::new(Vec::new());
pub static SPRAYS: Mutex<Vec<spray>> = Mutex::new(Vec::new());

pub const MAX_GPU_LIGHTS: usize = 64;
pub const LIGHT_VOXEL_SIZE: f32 = 0.29;
const VERTEX_STRIDE: i32 = 72;

const DEFAULT_VERTEX_SHADER: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_color;
layout(location = 3) in vec3 a_world_pos;
layout(location = 4) in vec3 a_normal;
layout(location = 5) in float a_alpha_test;
layout(location = 6) in ivec2 a_voxel_range;
uniform mat4 u_proj;
out vec2 v_uv;
out vec4 v_color;
out vec3 v_world_pos;
out vec3 v_normal;
out float v_alpha_test;
flat out ivec2 v_voxel_range;
void main() {
v_uv = a_uv;
v_color = a_color;
v_world_pos = a_world_pos;
v_normal = a_normal;
v_alpha_test = a_alpha_test;
v_voxel_range = a_voxel_range;
gl_Position = u_proj * vec4(a_pos, 1.0);
}
"#;

const DEFAULT_FRAGMENT_SHADER: &str = r#"#version 330 core
in vec2 v_uv;
in vec4 v_color;
in vec3 v_world_pos;
in vec3 v_normal;
in float v_alpha_test;
flat in ivec2 v_voxel_range;
uniform sampler2D u_texture;
uniform int u_use_texture;
uniform vec3 u_ambient;
uniform samplerBuffer u_light_pos_power;
uniform samplerBuffer u_light_color_cone;
uniform samplerBuffer u_light_dir_flags;
uniform isamplerBuffer u_light_indices;
out vec4 frag_color;
void main() {
vec4 tex = (u_use_texture != 0) ? texture(u_texture, v_uv) : vec4(1.0);
float a = tex.a * v_color.a;
if (v_alpha_test > 0.0) {
if (a < v_alpha_test) discard;
a = 1.0;
}
vec3 n = normalize(v_normal);
vec3 p = v_world_pos + n * 0.001;
vec3 accum = vec3(0.0);
for (int i = 0; i < v_voxel_range.y; ++i) {
int idx = texelFetch(u_light_indices, v_voxel_range.x + i).x;
vec4 pp = texelFetch(u_light_pos_power, idx);
vec3 d = pp.xyz - p;
float dist_sq = dot(d, d);
if (dist_sq < 1e-4) continue;
float dist = sqrt(dist_sq);
vec3 dir = d / dist;
float ndotl = max(dot(dir, n), 0.0);
if (ndotl < 1e-4) continue;
vec4 cf = texelFetch(u_light_color_cone, idx);
vec4 df = texelFetch(u_light_dir_flags, idx);
if (df.w > 0.5) {
float cos_a = dot(-dir, df.xyz);
if (cos_a < cf.w) continue;
}
float attenuation = pp.w / (1.0 + dist_sq * 0.01);
accum += cf.rgb * (ndotl * attenuation);
}
vec3 light = min(u_ambient + accum, vec3(1.0));
frag_color = vec4(tex.rgb * v_color.rgb * light, a);
}
"#;

pub static Active_vertex_shader: LazyLock<Mutex<String>> =
    LazyLock::new(|| Mutex::new(DEFAULT_VERTEX_SHADER.to_string()));
pub static Active_fragment_shader: LazyLock<Mutex<String>> =
    LazyLock::new(|| Mutex::new(DEFAULT_FRAGMENT_SHADER.to_string()));

pub fn Compile_shader(vertex_src: &str, fragment_src: &str) -> Result<(), String> {
    {
        let mut vs = Active_vertex_shader.lock().unwrap();
        let mut fs = Active_fragment_shader.lock().unwrap();
        *vs = vertex_src.to_string();
        *fs = fragment_src.to_string();
    }
    Set_shader(vertex_src, fragment_src)
}

struct GlState {
    initialized: bool,
    vao: GLuint,
    vbo: GLuint,
    program: GLuint,
    cache_fbo: GLuint,
    cache_tex: GLuint,
    cache_w: usize,
    cache_h: usize,
    cache_valid: bool,
    needs_shader_compile: bool,
    vertex_src: String,
    fragment_src: String,
}

static GL_STATE: LazyLock<Mutex<GlState>> = LazyLock::new(|| {
    Mutex::new(GlState {
        initialized: false,
        vao: 0,
        vbo: 0,
        program: 0,
        cache_fbo: 0,
        cache_tex: 0,
        cache_w: 0,
        cache_h: 0,
        cache_valid: false,
        needs_shader_compile: true,
        vertex_src: DEFAULT_VERTEX_SHADER.to_string(),
        fragment_src: DEFAULT_FRAGMENT_SHADER.to_string(),
    })
});

#[repr(C)]
#[derive(Clone, Copy)]
struct GlVertex {
    pos: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
    world_pos: [f32; 3],
    normal: [f32; 3],
    alpha_test: f32,
    voxel_range: [i32; 2],
}

struct GlTriangle {
    pos: [[f32; 3]; 3],
    uv: [[f32; 2]; 3],
    color: [f32; 4],
    world_pos: [[f32; 3]; 3],
    normal: [f32; 3],
    alpha_test: f32,
    voxel_range: [i32; 2],
    texture: Option<Arc<Texture>>,
    depth_key: f32,
}

#[derive(Clone, Copy)]
pub struct Gpu_light {
    pub pos_power: [f32; 4],
    pub color_cone: [f32; 4],
    pub dir_flags: [f32; 4],
}

pub struct Texture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[u8; 4]>,
    pub is_fully_opaque: bool,
    pub gl_id: AtomicU32,
}

#[derive(Clone)]
pub struct render_triangle {
    pub vertices: [f32; 9],
    pub uvs: [f32; 6],
    pub texture: Option<Arc<Texture>>,
    pub RGBA_color: [u8; 4],
    pub alpha_test: u8,
    pub properties: Arc<HashMap<String, String>>,
    pub light_rgb: [u8; 3],
}

#[derive(Clone, Copy)]
pub struct Plane {
    pub point: [f32; 3],
    pub normal: [f32; 3],
}

#[derive(Clone, Copy)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

#[derive(Clone, Copy)]
pub struct SplitStats {
    pub splits: usize,
    pub front: usize,
    pub back: usize,
    pub coplanar: usize,
    pub score: f32,
}

pub enum BspNode {
    Leaf {
        bounds: Aabb,
        triangles: Vec<render_triangle>,
    },
    Internal {
        bounds: Aabb,
        plane: Plane,
        coplanar: Vec<render_triangle>,
        front: Box<BspNode>,
        back: Box<BspNode>,
    },
}

#[derive(Clone)]
pub struct spray {
    pub surface: [render_triangle; 2],
}

#[derive(Clone)]
pub struct Baked_dynamic {
    pub uvs: Vec<f32>,
    pub joint_indices: Vec<[u8; 4]>,
    pub joint_weights: Vec<[f32; 4]>,
    pub base_vertices: Vec<f32>,
    pub texture: Option<Arc<Texture>>,
    pub props: Arc<HashMap<String, String>>,
    pub alpha_test: u8,
    pub has_skin: bool,
    pub sphere_center_local: [f32; 3],
    pub sphere_radius: f32,
    pub tri_count: usize,
    pub buffer_offset: usize,
    pub last_rgba: [u8; 4],
}

#[derive(Clone)]
pub struct Dynamic_components {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
    pub vertices: Vec<f32>,
    pub RGBA_color: [u8; 4],
    pub animations_in_play: Vec<String>,
    pub properties: HashMap<String, String>,
    pub special_name: String,
    pub(crate) baked: Option<Baked_dynamic>,
    pub(crate) last_signature: u64,
}

pub struct CameraBasis {
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub forward: [f32; 3],
    pub position: [f32; 3],
}

pub fn Set_opengl_enabled(enabled: bool) {
    USE_OPENGL.store(enabled, Ordering::Relaxed);
}

pub fn Set_shader(vertex_src: &str, fragment_src: &str) -> Result<(), String> {
    let mut state = GL_STATE.lock().unwrap();
    state.vertex_src = vertex_src.to_string();
    state.fragment_src = fragment_src.to_string();
    state.needs_shader_compile = true;

    if state.initialized {
        let prog = link_program(&state.vertex_src, &state.fragment_src)?;
        unsafe {
            if state.program != 0 {
                gl::DeleteProgram(state.program);
            }
        }
        state.program = prog;
        state.needs_shader_compile = false;
    }
    Ok(())
}

pub fn Set_shader_from_files(vertex_path: &str, fragment_path: &str) -> Result<(), String> {
    let v = std::fs::read_to_string(vertex_path).map_err(|e| format!("vertex shader read failed: {}", e))?;
    let f = std::fs::read_to_string(fragment_path).map_err(|e| format!("fragment shader read failed: {}", e))?;
    Set_shader(&v, &f)
}

pub fn Reset_shader() {
    let mut state = GL_STATE.lock().unwrap();
    state.vertex_src = DEFAULT_VERTEX_SHADER.to_string();
    state.fragment_src = DEFAULT_FRAGMENT_SHADER.to_string();
    state.needs_shader_compile = true;
}

pub fn Set_opengl_shader(vertex_src: &str, fragment_src: &str) -> Result<(), String> {
    Set_shader(vertex_src, fragment_src)
}

pub fn Set_opengl_shader_from_files(vertex_path: &str, fragment_path: &str) -> Result<(), String> {
    Set_shader_from_files(vertex_path, fragment_path)
}

pub fn Reset_opengl_shader() {
    Reset_shader();
}

pub fn load_texture(path: &str) -> Option<Arc<Texture>> {
    let mut cache = TEXTURE_CACHE.lock().unwrap();
    if let Some(t) = cache.get(path) {
        return Some(Arc::clone(t));
    }

    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut pixels = Vec::with_capacity((w * h) as usize);
    let mut is_fully_opaque = true;
    for p in img.pixels() {
        let rgba = p.0;
        if rgba[3] != 255 {
            is_fully_opaque = false;
        }
        pixels.push(rgba);
    }

    let tex = Arc::new(Texture {
        width: w as usize,
        height: h as usize,
        pixels,
        is_fully_opaque,
        gl_id: AtomicU32::new(0),
    });
    cache.insert(path.to_string(), Arc::clone(&tex));
    Some(tex)
}

pub fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = dot(v, v).sqrt();
    if len < 1e-12 { [0.0, 0.0, 0.0] } else { [v[0] / len, v[1] / len, v[2] / len] }
}

fn direction_from_yaw_pitch(yaw_deg: f32, pitch_deg: f32) -> [f32; 3] {
    let yaw = yaw_deg.to_radians();
    let pitch = pitch_deg.to_radians();
    [-pitch.cos() * yaw.sin(), pitch.sin(), -pitch.cos() * yaw.cos()]
}

fn parse_floats(s: &str) -> Vec<f32> {
    s.split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|x| x.parse().ok())
        .collect()
}

fn rotation_matrix(pitch_deg: f32, yaw_deg: f32, roll_deg: f32) -> [[f32; 3]; 3] {
    let (p, y, r) = (pitch_deg.to_radians(), yaw_deg.to_radians(), roll_deg.to_radians());
    let ((cp, sp), (cy, sy), (cr, sr)) = ((p.cos(), p.sin()), (y.cos(), y.sin()), (r.cos(), r.sin()));
    [
        [cy * cr + sy * sp * sr, -cy * sr + sy * sp * cr, sy * cp],
        [cp * sr, cp * cr, -sp],
        [-sy * cr + cy * sp * sr, sy * sr + cy * sp * cr, cy * cp],
    ]
}

fn apply_rotation(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

pub fn triangulation(objects: Vec<Draw_components>) -> Vec<render_triangle> {
    let mut triangles = Vec::new();

    for obj in &objects {
        let props = Arc::new(obj.properties.clone());
        let uvs = props.get("uv").map(|s| parse_floats(s)).unwrap_or_default();
        let tex = props.get("texture").and_then(|p| load_texture(p));
        let alpha_test = props.get("alpha_test").and_then(|s| s.parse().ok()).unwrap_or(0u8);
        let rot_mat = rotation_matrix(obj.pitch, obj.yaw, obj.roll);
        let has_rot = obj.pitch != 0.0 || obj.yaw != 0.0 || obj.roll != 0.0;

        for (tri_i, vertex) in (0..obj.vertices.len()).step_by(9).enumerate() {
            let uv_off = tri_i * 6;
            let tri_uvs = if uvs.len() >= uv_off + 6 {
                [uvs[uv_off], uvs[uv_off + 1], uvs[uv_off + 2], uvs[uv_off + 3], uvs[uv_off + 4], uvs[uv_off + 5]]
            } else {
                [0.0; 6]
            };

            let mut verts = [0.0f32; 9];
            for v in 0..3 {
                let p = [obj.vertices[vertex + v * 3], obj.vertices[vertex + v * 3 + 1], obj.vertices[vertex + v * 3 + 2]];
                let r = if has_rot { apply_rotation(&rot_mat, p) } else { p };
                verts[v * 3] = r[0] + obj.x;
                verts[v * 3 + 1] = r[1] + obj.y;
                verts[v * 3 + 2] = r[2] + obj.z;
            }

            triangles.push(render_triangle {
                vertices: verts,
                uvs: tri_uvs,
                texture: tex.clone(),
                RGBA_color: obj.RGBA_color,
                alpha_test,
                properties: Arc::clone(&props),
                light_rgb: [255, 255, 255],
            });
        }
    }

    triangles
}

fn plane_from_triangle(tri: &render_triangle) -> Option<Plane> {
    let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
    let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
    let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
    let n_raw = cross(sub(p1, p0), sub(p2, p0));
    let len_sq = dot(n_raw, n_raw);
    if len_sq < 1e-12 {
        return None;
    }
    let inv = 1.0 / len_sq.sqrt();
    Some(Plane { point: p0, normal: [n_raw[0] * inv, n_raw[1] * inv, n_raw[2] * inv] })
}

fn signed_distance(point: [f32; 3], plane: &Plane) -> f32 {
    dot(sub(point, plane.point), plane.normal)
}

#[derive(Clone)]
enum TriClass {
    Front,
    Back,
    Coplanar,
    Spanning,
}

fn classify(tri: &render_triangle, plane: &Plane, eps: f32) -> TriClass {
    let mut front = 0;
    let mut back = 0;
    for i in [0, 3, 6] {
        let d = signed_distance([tri.vertices[i], tri.vertices[i + 1], tri.vertices[i + 2]], plane);
        if d > eps { front += 1; } else if d < -eps { back += 1; }
    }
    if front == 0 && back == 0 { TriClass::Coplanar }
    else if front == 0 { TriClass::Back }
    else if back == 0 { TriClass::Front }
    else { TriClass::Spanning }
}

fn evaluate(plane: &Plane, tris: &[render_triangle], eps: f32, split_weight: f32) -> SplitStats {
    let (mut splits, mut front, mut back, mut coplanar) = (0usize, 0usize, 0usize, 0usize);
    for t in tris {
        match classify(t, plane, eps) {
            TriClass::Front => front += 1,
            TriClass::Back => back += 1,
            TriClass::Coplanar => coplanar += 1,
            TriClass::Spanning => splits += 1,
        }
    }
    let balance = (front as i64 - back as i64).unsigned_abs() as f32;
    SplitStats { splits, front, back, coplanar, score: splits as f32 * split_weight + balance }
}

pub fn choose_split_plane(tris: &[render_triangle]) -> Option<Plane> {
    let (eps, split_weight, min_leaf, full_scan_limit) = {
        let s = Engine_settings.lock().unwrap();
        (s.bsp_epsilon, s.bsp_split_weight, s.bsp_min_leaf, s.bsp_full_scan_limit)
    };
    if tris.len() < min_leaf {
        return None;
    }

    let step = if tris.len() < full_scan_limit { 1 } else { tris.len() / full_scan_limit };
    let mut best_plane = None;
    let mut best_score = f32::INFINITY;

    for (i, tri) in tris.iter().enumerate() {
        if i % step != 0 { continue; }
        let Some(plane) = plane_from_triangle(tri) else { continue; };
        let stats = evaluate(&plane, tris, eps, split_weight);
        if stats.splits * 2 > tris.len() { continue; }
        if stats.score < best_score {
            best_score = stats.score;
            best_plane = Some(plane);
        }
    }

    if let Some(plane) = best_plane {
        let stats = evaluate(&plane, tris, eps, split_weight);
        if stats.front == 0 || stats.back == 0 {
            return None;
        }
    }
    best_plane
}

fn aabb_of(tris: &[render_triangle]) -> Aabb {
    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for t in tris {
        for i in [0, 3, 6] {
            for k in 0..3 {
                let v = t.vertices[i + k];
                if v < min[k] { min[k] = v; }
                if v > max[k] { max[k] = v; }
            }
        }
    }
    Aabb { min, max }
}

pub fn build_bsp(tris: Vec<render_triangle>, depth: u32) -> BspNode {
    let (max_depth, eps) = {
        let s = Engine_settings.lock().unwrap();
        (s.bsp_max_depth, s.bsp_epsilon)
    };
    let bounds = aabb_of(&tris);

    if depth >= max_depth {
        return BspNode::Leaf { bounds, triangles: tris };
    }
    let Some(plane) = choose_split_plane(&tris) else {
        return BspNode::Leaf { bounds, triangles: tris };
    };

    let (mut coplanar, mut front, mut back) = (Vec::new(), Vec::new(), Vec::new());
    for tri in tris {
        match classify(&tri, &plane, eps) {
            TriClass::Coplanar => coplanar.push(tri),
            TriClass::Front => front.push(tri),
            TriClass::Back => back.push(tri),
            TriClass::Spanning => {
                front.push(tri.clone());
                back.push(tri);
            }
        }
    }

    BspNode::Internal {
        bounds,
        plane,
        coplanar,
        front: Box::new(build_bsp(front, depth + 1)),
        back: Box::new(build_bsp(back, depth + 1)),
    }
}

pub fn Bake_static_scene() {
    let scene = Static_scene.lock().unwrap().clone();
    let tree = build_bsp(triangulation(scene), 0);
    *BSP_ROOT.lock().unwrap() = Some(Box::new(tree));
}

pub fn Bake_light() {}

fn point_in_triangle(p: [f32; 3], tri: &render_triangle, eps: f32) -> bool {
    let a = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
    let b = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
    let c = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
    let (v0, v1, v2) = (sub(c, a), sub(b, a), sub(p, a));
    let (d00, d01, d02) = (dot(v0, v0), dot(v0, v1), dot(v0, v2));
    let (d11, d12) = (dot(v1, v1), dot(v1, v2));
    let denom = d00 * d11 - d01 * d01;
    if denom.abs() < 1e-12 { return false; }
    let inv = 1.0 / denom;
    let u = (d11 * d02 - d01 * d12) * inv;
    let v = (d00 * d12 - d01 * d02) * inv;
    u >= -eps && v >= -eps && u + v <= 1.0 + eps
}

fn point_aabb_dist_sq(p: [f32; 3], b: &Aabb) -> f32 {
    let dx = (b.min[0] - p[0]).max(0.0).max(p[0] - b.max[0]);
    let dy = (b.min[1] - p[1]).max(0.0).max(p[1] - b.max[1]);
    let dz = (b.min[2] - p[2]).max(0.0).max(p[2] - b.max[2]);
    dx * dx + dy * dy + dz * dz
}

fn find_nearest_recursive<'a>(node: &'a BspNode, pos: [f32; 3], best: &mut Option<(&'a render_triangle, f32)>) {
    let bounds = match node {
        BspNode::Leaf { bounds, .. } | BspNode::Internal { bounds, .. } => bounds,
    };
    if point_aabb_dist_sq(pos, bounds) >= best.map_or(f32::INFINITY, |(_, d)| d) {
        return;
    }

    match node {
        BspNode::Leaf { triangles, .. } => {
            for t in triangles {
                if point_in_triangle(pos, t, 1e-3) {
                    if let Some(plane) = plane_from_triangle(t) {
                        let d = signed_distance(pos, &plane);
                        let d_sq = d * d;
                        if best.map_or(true, |(_, bd)| d_sq < bd) {
                            *best = Some((t, d_sq));
                        }
                    }
                }
            }
        }
        BspNode::Internal { plane, coplanar, front, back, .. } => {
            for t in coplanar {
                if point_in_triangle(pos, t, 1e-3) {
                    if let Some(p) = plane_from_triangle(t) {
                        let d = signed_distance(pos, &p);
                        let d_sq = d * d;
                        if best.map_or(true, |(_, bd)| d_sq < bd) {
                            *best = Some((t, d_sq));
                        }
                    }
                }
            }
            let d_to_plane = signed_distance(pos, plane);
            let (first, second) = if d_to_plane > 0.0 { (back.as_ref(), front.as_ref()) } else { (front.as_ref(), back.as_ref()) };
            find_nearest_recursive(first, pos, best);
            if d_to_plane * d_to_plane < best.map_or(f32::INFINITY, |(_, d)| d) {
                find_nearest_recursive(second, pos, best);
            }
        }
    }
}

pub fn Add_spray_at(path: String, center_position: [f32; 3], mut n: [f32; 3], RGBA_color: [u8; 4]) {
    let Some(tex) = load_texture(&path) else { return; };
    let (spray_pixels_per_unit, spray_offset) = {
        let s = Engine_settings.lock().unwrap();
        (s.spray_pixels_per_unit, s.spray_offset)
    };

    let (cam_pos, view_up) = {
        let cam = super::Camera.lock().unwrap();
        let pos = [cam.camera_x, cam.camera_y, cam.camera_z];
        let forward = direction_from_yaw_pitch(cam.camera_yaw, cam.camera_pitch);
        let yaw = cam.camera_yaw.to_radians();
        let roll = cam.camera_roll.to_radians();
        let right_base = [yaw.cos(), 0.0, -yaw.sin()];
        let up_base = cross(right_base, forward);
        let vu = if roll.abs() > 1e-6 {
            let (cr, sr) = (roll.cos(), roll.sin());
            [up_base[0] * cr - right_base[0] * sr, up_base[1] * cr - right_base[1] * sr, up_base[2] * cr - right_base[2] * sr]
        } else {
            up_base
        };
        (pos, vu)
    };

    if dot(n, sub(cam_pos, center_position)) < 0.0 {
        n = [-n[0], -n[1], -n[2]];
    }

    let mut up_ref = sub(view_up, [n[0] * dot(view_up, n), n[1] * dot(view_up, n), n[2] * dot(view_up, n)]);
    if dot(up_ref, up_ref) < 1e-6 {
        for wu in [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
            up_ref = sub(wu, [n[0] * dot(wu, n), n[1] * dot(wu, n), n[2] * dot(wu, n)]);
            if dot(up_ref, up_ref) >= 1e-6 { break; }
        }
    }

    let right = normalize(cross(up_ref, n));
    let up = normalize(cross(n, right));
    let c = [
        center_position[0] + n[0] * spray_offset,
        center_position[1] + n[1] * spray_offset,
        center_position[2] + n[2] * spray_offset,
    ];
    let hw = (tex.width as f32 / spray_pixels_per_unit) * 0.5;
    let hh = (tex.height as f32 / spray_pixels_per_unit) * 0.5;

    let tl = [c[0] - right[0] * hw + up[0] * hh, c[1] - right[1] * hw + up[1] * hh, c[2] - right[2] * hw + up[2] * hh];
    let tr = [c[0] + right[0] * hw + up[0] * hh, c[1] + right[1] * hw + up[1] * hh, c[2] + right[2] * hw + up[2] * hh];
    let br = [c[0] + right[0] * hw - up[0] * hh, c[1] + right[1] * hw - up[1] * hh, c[2] + right[2] * hw - up[2] * hh];
    let bl = [c[0] - right[0] * hw - up[0] * hh, c[1] - right[1] * hw - up[1] * hh, c[2] - right[2] * hw - up[2] * hh];

    let empty_props = Arc::new(HashMap::new());
    let tri1 = render_triangle {
        vertices: [tl[0], tl[1], tl[2], tr[0], tr[1], tr[2], br[0], br[1], br[2]],
        uvs: [0.0, 0.0, 1.0, 0.0, 1.0, 1.0],
        texture: Some(Arc::clone(&tex)),
        RGBA_color,
        alpha_test: 0,
        properties: Arc::clone(&empty_props),
        light_rgb: [255, 255, 255],
    };
    let tri2 = render_triangle {
        vertices: [tl[0], tl[1], tl[2], br[0], br[1], br[2], bl[0], bl[1], bl[2]],
        uvs: [0.0, 0.0, 1.0, 1.0, 0.0, 1.0],
        texture: Some(Arc::clone(&tex)),
        RGBA_color,
        alpha_test: 0,
        properties: Arc::clone(&empty_props),
        light_rgb: [255, 255, 255],
    };
    SPRAYS.lock().unwrap().push(spray { surface: [tri1, tri2] });
}

pub fn Add_spray(path: String, center_position: [f32; 3], RGBA_color: [u8; 4]) {
    if load_texture(&path).is_none() { return; }
    let n_opt = {
        let bsp_guard = BSP_ROOT.lock().unwrap();
        bsp_guard.as_ref().and_then(|root| {
            let mut best = None;
            find_nearest_recursive(root, center_position, &mut best);
            best.and_then(|(tri, _)| plane_from_triangle(tri)).map(|p| p.normal)
        })
    };
    if let Some(n) = n_opt {
        Add_spray_at(path, center_position, n, RGBA_color);
    }
}

fn parse_joint_indices_str(s: &str) -> Vec<[u8; 4]> {
    s.split(';').filter_map(|e| {
        let p: Vec<u8> = e.split(',').filter_map(|x| x.parse().ok()).collect();
        if p.len() == 4 { Some([p[0], p[1], p[2], p[3]]) } else { None }
    }).collect()
}

fn parse_joint_weights_str(s: &str) -> Vec<[f32; 4]> {
    s.split(';').filter_map(|e| {
        let p: Vec<f32> = e.split(',').filter_map(|x| x.parse().ok()).collect();
        if p.len() == 4 { Some([p[0], p[1], p[2], p[3]]) } else { None }
    }).collect()
}

fn parse_translation_offsets_str(s: &str) -> HashMap<usize, [f32; 3]> {
    s.split(';').filter_map(|e| {
        let (i, v) = e.split_once(':')?;
        let idx = i.parse().ok()?;
        let vals: Vec<f32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
        if vals.len() == 3 { Some((idx, [vals[0], vals[1], vals[2]])) } else { None }
    }).collect()
}

fn parse_rotation_offsets_str(s: &str) -> HashMap<usize, [f32; 4]> {
    s.split(';').filter_map(|e| {
        let (i, v) = e.split_once(':')?;
        let idx = i.parse().ok()?;
        let vals: Vec<f32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
        if vals.len() == 4 { Some((idx, [vals[0], vals[1], vals[2], vals[3]])) } else { None }
    }).collect()
}

fn serialize_translation_offsets_str(m: &HashMap<usize, [f32; 3]>) -> String {
    m.iter().map(|(k, v)| format!("{}:{},{},{}", k, v[0], v[1], v[2])).collect::<Vec<_>>().join(";")
}

fn serialize_rotation_offsets_str(m: &HashMap<usize, [f32; 4]>) -> String {
    m.iter().map(|(k, v)| format!("{}:{},{},{},{}", k, v[0], v[1], v[2], v[3])).collect::<Vec<_>>().join(";")
}

fn compute_bone_world(i: usize, parents: &[Option<usize>], local: &[[[f32; 4]; 4]], world: &mut [[[f32; 4]; 4]], computed: &mut [bool]) {
    if computed[i] { return; }
    world[i] = match parents[i] {
        Some(p) => {
            compute_bone_world(p, parents, local, world, computed);
            gltf_parser::mat4_mul(world[p], local[i])
        }
        None => local[i],
    };
    computed[i] = true;
}

impl Dynamic_components {
    pub fn new(special_name: String) -> Self {
        let mut properties = HashMap::new();
        properties.insert("animation_speed".to_string(), "1.0".to_string());
        properties.insert("animation_start_tick".to_string(), "0".to_string());
        Self {
            x: 0.0, y: 0.0, z: 0.0, pitch: 0.0, yaw: 0.0, roll: 0.0,
            vertices: Vec::new(), RGBA_color: [255, 255, 255, 255],
            animations_in_play: Vec::new(), properties, special_name,
            baked: None, last_signature: 0,
        }
    }

    pub fn Attach_skeleton(&mut self, skel: Arc<gltf_parser::Skeleton_data>) -> u64 {
        let id = NEXT_SKELETON_ID.fetch_add(1, Ordering::Relaxed);
        SKELETON_REGISTRY.lock().unwrap().insert(id, skel);
        self.properties.insert("skeleton_id".to_string(), id.to_string());
        id
    }

    pub fn Load_from_import(&mut self, result: &gltf_parser::Import_result) -> u64 {
        self.vertices = result.vertices.clone();
        self.properties.insert("uv".to_string(), result.uv.clone());
        self.properties.insert("texture".to_string(), result.texture_path.clone());
        let ji = result.joint_indices.iter().map(|j| format!("{},{},{},{}", j[0], j[1], j[2], j[3])).collect::<Vec<_>>().join(";");
        let jw = result.joint_weights.iter().map(|w| format!("{},{},{},{}", w[0], w[1], w[2], w[3])).collect::<Vec<_>>().join(";");
        self.properties.insert("joint_indices".to_string(), ji);
        self.properties.insert("joint_weights".to_string(), jw);
        let id = NEXT_SKELETON_ID.fetch_add(1, Ordering::Relaxed);
        SKELETON_REGISTRY.lock().unwrap().insert(id, Arc::clone(&result.skeleton));
        self.properties.insert("skeleton_id".to_string(), id.to_string());
        id
    }

    pub fn Get_skeleton(&self) -> Option<Arc<gltf_parser::Skeleton_data>> {
        let id: u64 = self.properties.get("skeleton_id")?.parse().ok()?;
        SKELETON_REGISTRY.lock().unwrap().get(&id).cloned()
    }

    fn get_animation_start_tick(&self) -> u128 {
        self.properties.get("animation_start_tick").and_then(|s| s.parse().ok()).unwrap_or(0)
    }

    fn get_animation_speed(&self) -> f32 {
        self.properties.get("animation_speed").and_then(|s| s.parse().ok()).unwrap_or(1.0)
    }

    fn get_uvs(&self) -> Vec<f32> {
        self.properties.get("uv").map(|s| parse_floats(s)).unwrap_or_default()
    }

    fn get_joint_indices(&self) -> Vec<[u8; 4]> {
        self.properties.get("joint_indices").map(|s| parse_joint_indices_str(s)).unwrap_or_default()
    }

    fn get_joint_weights(&self) -> Vec<[f32; 4]> {
        self.properties.get("joint_weights").map(|s| parse_joint_weights_str(s)).unwrap_or_default()
    }

    fn get_translation_offsets(&self) -> HashMap<usize, [f32; 3]> {
        self.properties.get("bone_translation_offsets").map(|s| parse_translation_offsets_str(s)).unwrap_or_default()
    }

    fn get_rotation_offsets(&self) -> HashMap<usize, [f32; 4]> {
        self.properties.get("bone_rotation_offsets").map(|s| parse_rotation_offsets_str(s)).unwrap_or_default()
    }

    pub fn Play_animation(&mut self, name: String) {
        let Some(skel) = self.Get_skeleton() else { return; };
        if !skel.animations.contains_key(&name) || self.animations_in_play.contains(&name) { return; }
        if self.animations_in_play.is_empty() {
            self.properties.insert("animation_start_tick".to_string(), tick_system::Get_current_tick().to_string());
        }
        self.animations_in_play.push(name);
    }

    pub fn Set_default_animation(&mut self, name: String) {
        let Some(skel) = self.Get_skeleton() else { return; };
        if skel.animations.contains_key(&name) {
            self.properties.insert("default_animation".to_string(), name);
            if self.animations_in_play.is_empty() {
                self.properties.insert("animation_start_tick".to_string(), tick_system::Get_current_tick().to_string());
            }
        }
    }

    pub fn Stop_all_animations(&mut self) {
        self.animations_in_play.clear();
        self.properties.insert("animation_start_tick".to_string(), tick_system::Get_current_tick().to_string());
    }

    pub fn update_animations(&mut self, current_tick: u128, tick_ms: f32) {
        if self.animations_in_play.is_empty() { return; }
        let Some(skel) = self.Get_skeleton() else { return; };
        let elapsed = current_tick.saturating_sub(self.get_animation_start_tick()) as f32 * tick_ms * self.get_animation_speed();
        self.animations_in_play.retain(|name| skel.animations.get(name).is_some_and(|a| a.duration <= 0.0 || elapsed < a.duration));
        if self.animations_in_play.is_empty() {
            self.properties.insert("animation_start_tick".to_string(), current_tick.to_string());
        }
    }

    pub fn Set_x(&mut self, delta: f32) { self.x += delta; }
    pub fn Set_y(&mut self, delta: f32) { self.y += delta; }
    pub fn Set_z(&mut self, delta: f32) { self.z += delta; }
    pub fn Set_pitch(&mut self, delta: f32) { self.pitch += delta; }
    pub fn Set_yaw(&mut self, delta: f32) { self.yaw += delta; }
    pub fn Set_roll(&mut self, delta: f32) { self.roll += delta; }
    pub fn Set_R(&mut self, delta: i16) { self.RGBA_color[0] = (self.RGBA_color[0] as i16 + delta).clamp(0, 255) as u8; }
    pub fn Set_G(&mut self, delta: i16) { self.RGBA_color[1] = (self.RGBA_color[1] as i16 + delta).clamp(0, 255) as u8; }
    pub fn Set_B(&mut self, delta: i16) { self.RGBA_color[2] = (self.RGBA_color[2] as i16 + delta).clamp(0, 255) as u8; }
    pub fn Set_A(&mut self, delta: i16) { self.RGBA_color[3] = (self.RGBA_color[3] as i16 + delta).clamp(0, 255) as u8; }

    pub fn Set_animation_speed(&mut self, delta: f32) {
        let cur = self.get_animation_speed();
        self.properties.insert("animation_speed".to_string(), (cur + delta).max(0.0).to_string());
    }

    pub fn Set_bone_translation(&mut self, bone_idx: usize, dx: f32, dy: f32, dz: f32) {
        let mut m = self.get_translation_offsets();
        let e = m.entry(bone_idx).or_insert([0.0; 3]);
        e[0] += dx; e[1] += dy; e[2] += dz;
        self.properties.insert("bone_translation_offsets".to_string(), serialize_translation_offsets_str(&m));
    }

    pub fn Set_bone_rotation(&mut self, bone_idx: usize, dx: f32, dy: f32, dz: f32) {
        let (hx, cx) = ((dx * 0.5).sin(), (dx * 0.5).cos());
        let (hy, cy) = ((dy * 0.5).sin(), (dy * 0.5).cos());
        let (hz, cz) = ((dz * 0.5).sin(), (dz * 0.5).cos());
        let q = [
            hx * cy * cz - cx * hy * hz,
            cx * hy * cz + hx * cy * hz,
            cx * cy * hz - hx * hy * cz,
            cx * cy * cz + hx * hy * hz,
        ];
        let mut m = self.get_rotation_offsets();
        let e = m.entry(bone_idx).or_insert([0.0, 0.0, 0.0, 1.0]);
        *e = gltf_parser::quat_mul(*e, q);
        self.properties.insert("bone_rotation_offsets".to_string(), serialize_rotation_offsets_str(&m));
    }

    pub fn Get_x(&self) -> f32 { self.x }
    pub fn Get_y(&self) -> f32 { self.y }
    pub fn Get_z(&self) -> f32 { self.z }
    pub fn Get_pitch(&self) -> f32 { self.pitch }
    pub fn Get_yaw(&self) -> f32 { self.yaw }
    pub fn Get_roll(&self) -> f32 { self.roll }
    pub fn Get_R(&self) -> u8 { self.RGBA_color[0] }
    pub fn Get_G(&self) -> u8 { self.RGBA_color[1] }
    pub fn Get_B(&self) -> u8 { self.RGBA_color[2] }
    pub fn Get_A(&self) -> u8 { self.RGBA_color[3] }
    pub fn Get_animation_speed(&self) -> f32 { self.get_animation_speed() }

    pub fn Get_current_animation_time(&self) -> f32 {
        let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32 / 1000.0;
        self.Get_current_animation_time_at(tick_system::Get_current_tick(), tick_ms)
    }

    pub fn Get_current_animation_time_at(&self, current_tick: u128, tick_ms: f32) -> f32 {
        let (anim_name, is_once) = match (self.animations_in_play.first(), self.properties.get("default_animation")) {
            (Some(n), _) => (n.clone(), true),
            (None, Some(d)) => (d.clone(), false),
            (None, None) => return 0.0,
        };
        let Some(skel) = self.Get_skeleton() else { return 0.0; };
        let Some(anim) = skel.animations.get(&anim_name) else { return 0.0; };
        let elapsed = current_tick.saturating_sub(self.get_animation_start_tick()) as f32 * tick_ms * self.get_animation_speed();
        if anim.duration <= 0.0 { 0.0 } else if is_once { elapsed.min(anim.duration) } else { elapsed % anim.duration }
    }

    pub fn Get_bone_names(&self) -> Vec<String> {
        self.Get_skeleton().map(|s| s.bones.iter().map(|b| b.name.clone()).collect()).unwrap_or_default()
    }

    pub fn Get_animation_names(&self) -> Vec<String> {
        self.Get_skeleton().map(|s| s.animations.keys().cloned().collect()).unwrap_or_default()
    }

    pub fn Get_bone_index(&self, bone_name: &str) -> Option<usize> {
        self.Get_skeleton().and_then(|s| s.bones.iter().position(|b| b.name == bone_name))
    }

    pub fn Get_bone_local_translation(&self, bone_name: &str) -> Option<[f32; 3]> {
        let skel = self.Get_skeleton()?;
        let idx = skel.bones.iter().position(|b| b.name == bone_name)?;
        let bone = &skel.bones[idx];
        let time = self.Get_current_animation_time();
        let anim_name = self.animations_in_play.first().or(self.properties.get("default_animation")).cloned();
        let base = anim_name
            .and_then(|name| skel.animations.get(&name))
            .and_then(|anim| anim.tracks.get(&idx))
            .map(|tr| gltf_parser::eval_translation(&tr.translation, time, bone.translation))
            .unwrap_or(bone.translation);
        let off = self.get_translation_offsets().get(&idx).copied().unwrap_or([0.0; 3]);
        Some([base[0] + off[0], base[1] + off[1], base[2] + off[2]])
    }

    pub fn Get_bone_local_rotation(&self, bone_name: &str) -> Option<[f32; 4]> {
        let skel = self.Get_skeleton()?;
        let idx = skel.bones.iter().position(|b| b.name == bone_name)?;
        let bone = &skel.bones[idx];
        let time = self.Get_current_animation_time();
        let anim_name = self.animations_in_play.first().or(self.properties.get("default_animation")).cloned();
        let base = anim_name
            .and_then(|name| skel.animations.get(&name))
            .and_then(|anim| anim.tracks.get(&idx))
            .map(|tr| gltf_parser::eval_rotation(&tr.rotation, time, bone.rotation))
            .unwrap_or(bone.rotation);
        Some(self.get_rotation_offsets().get(&idx).map_or(base, |off| gltf_parser::quat_mul(base, *off)))
    }

    pub fn compute_pose(&self) -> (Vec<[[f32; 4]; 4]>, Vec<[[f32; 4]; 4]>) {
        let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32 / 1000.0;
        self.compute_pose_at(tick_system::Get_current_tick(), tick_ms)
    }

    pub fn compute_pose_at(&self, current_tick: u128, tick_ms: f32) -> (Vec<[[f32; 4]; 4]>, Vec<[[f32; 4]; 4]>) {
        let Some(skel) = self.Get_skeleton() else { return (Vec::new(), Vec::new()); };
        let n = skel.bones.len();
        if n == 0 { return (Vec::new(), Vec::new()); }

        let trans_offsets = self.get_translation_offsets();
        let rot_offsets = self.get_rotation_offsets();
        let start_tick = self.get_animation_start_tick();
        let speed = self.get_animation_speed();

        let mut active: Vec<(String, bool)> = self.animations_in_play.iter().map(|n| (n.clone(), true)).collect();
        if active.is_empty() {
            if let Some(d) = self.properties.get("default_animation") {
                active.push((d.clone(), false));
            }
        }

        let times: Vec<f32> = active.iter().map(|(name, is_once)| {
            skel.animations.get(name).map_or(0.0, |anim| {
                let elapsed = current_tick.saturating_sub(start_tick) as f32 * tick_ms * speed;
                if anim.duration <= 0.0 { 0.0 } else if *is_once { elapsed.min(anim.duration) } else { elapsed % anim.duration }
            })
        }).collect();

        let mut local = vec![gltf_parser::mat4_identity(); n];
        for i in 0..n {
            let bone = &skel.bones[i];
            let (mut sum_t, mut sum_s, mut wc) = ([0.0f32; 3], [0.0f32; 3], 0usize);
            let mut base_r = bone.rotation;

            for (k, (name, _)) in active.iter().enumerate() {
                if let Some(tr) = skel.animations.get(name).and_then(|a| a.tracks.get(&i)) {
                    let t = gltf_parser::eval_translation(&tr.translation, times[k], bone.translation);
                    let s = gltf_parser::eval_scale(&tr.scale, times[k], bone.scale);
                    let r = gltf_parser::eval_rotation(&tr.rotation, times[k], bone.rotation);
                    sum_t = [sum_t[0] + t[0], sum_t[1] + t[1], sum_t[2] + t[2]];
                    sum_s = [sum_s[0] + s[0], sum_s[1] + s[1], sum_s[2] + s[2]];
                    base_r = if wc == 0 { r } else { gltf_parser::quat_slerp(base_r, r, 1.0 / (wc as f32 + 1.0)) };
                    wc += 1;
                }
            }

            let (mut t, mut r, s) = if wc > 0 {
                let f = wc as f32;
                ([sum_t[0] / f, sum_t[1] / f, sum_t[2] / f], base_r, [sum_s[0] / f, sum_s[1] / f, sum_s[2] / f])
            } else {
                (bone.translation, bone.rotation, bone.scale)
            };
            if let Some(off) = trans_offsets.get(&i) { t = [t[0] + off[0], t[1] + off[1], t[2] + off[2]]; }
            if let Some(off) = rot_offsets.get(&i) { r = gltf_parser::quat_mul(r, *off); }
            local[i] = gltf_parser::trs_to_matrix(t, r, s);
        }

        let parents: Vec<Option<usize>> = skel.bones.iter().map(|b| b.parent).collect();
        let mut world = vec![gltf_parser::mat4_identity(); n];
        let mut computed = vec![false; n];
        for i in 0..n { compute_bone_world(i, &parents, &local, &mut world, &mut computed); }
        (local, world)
    }

    pub fn Get_bone_world_transform(&self, bone_name: &str) -> Option<[[f32; 4]; 4]> {
        let idx = self.Get_skeleton()?.bones.iter().position(|b| b.name == bone_name)?;
        self.compute_pose().1.get(idx).copied()
    }

    pub fn Get_bone_world_position(&self, bone_name: &str) -> Option<[f32; 3]> {
        let m = self.Get_bone_world_transform(bone_name)?;
        Some([m[0][3] + self.x, m[1][3] + self.y, m[2][3] + self.z])
    }

    pub fn Get_bone_world_rotation(&self, bone_name: &str) -> Option<[f32; 4]> {
        let m = self.Get_bone_world_transform(bone_name)?;
        let trace = m[0][0] + m[1][1] + m[2][2];
        if trace > 0.0 {
            let s = (trace + 1.0).sqrt() * 2.0;
            Some([(m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s, 0.25 * s])
        } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
            let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
            Some([0.25 * s, (m[0][1] + m[1][0]) / s, (m[0][2] + m[2][0]) / s, (m[2][1] - m[1][2]) / s])
        } else if m[1][1] > m[2][2] {
            let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
            Some([(m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s, (m[2][1] - m[1][2]) / s])
        } else {
            let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
            Some([(m[0][2] + m[2][0]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s, (m[1][0] - m[0][1]) / s])
        }
    }
}

fn object_is_animated(obj: &Dynamic_components) -> bool {
    !obj.animations_in_play.is_empty()
        || obj.properties.contains_key("default_animation")
        || obj.properties.contains_key("bone_translation_offsets")
        || obj.properties.contains_key("bone_rotation_offsets")
}

pub fn Bake_dynamic_scene() {
    let mut queue = Draw_queue.lock().unwrap();
    let mut buf = Vec::new();

    for obj in queue.iter_mut() {
        let n_tris = obj.vertices.len() / 9;
        if n_tris == 0 { obj.baked = None; continue; }

        let tex = obj.properties.get("texture").and_then(|p| load_texture(p));
        let props = Arc::new(obj.properties.clone());
        let uvs = obj.get_uvs();
        let ji = obj.get_joint_indices();
        let jw = obj.get_joint_weights();
        let alpha_test = props.get("alpha_test").and_then(|s| s.parse().ok()).unwrap_or(0u8);
        let has_skin = obj.Get_skeleton().is_some_and(|s| !s.bones.is_empty());

        let (mut mn, mut mx) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for v in obj.vertices.chunks_exact(3) {
            for k in 0..3 {
                if v[k] < mn[k] { mn[k] = v[k]; }
                if v[k] > mx[k] { mx[k] = v[k]; }
            }
        }
        let c = [(mn[0] + mx[0]) * 0.5, (mn[1] + mx[1]) * 0.5, (mn[2] + mx[2]) * 0.5];
        let r = 0.5 * ((mx[0] - mn[0]).powi(2) + (mx[1] - mn[1]).powi(2) + (mx[2] - mn[2]).powi(2)).sqrt();

        let offset = buf.len();
        for t in 0..n_tris {
            let ub = t * 6;
            let tri_uvs = if uvs.len() >= ub + 6 { [uvs[ub], uvs[ub + 1], uvs[ub + 2], uvs[ub + 3], uvs[ub + 4], uvs[ub + 5]] } else { [0.0; 6] };
            buf.push(render_triangle {
                vertices: [0.0; 9], uvs: tri_uvs, texture: tex.clone(),
                RGBA_color: obj.RGBA_color, alpha_test, properties: Arc::clone(&props), light_rgb: [255, 255, 255],
            });
        }

        obj.baked = Some(Baked_dynamic {
            uvs, joint_indices: ji, joint_weights: jw, base_vertices: obj.vertices.clone(),
            texture: tex, props, alpha_test, has_skin, sphere_center_local: c, sphere_radius: r,
            tri_count: n_tris, buffer_offset: offset, last_rgba: [0, 0, 0, 0],
        });
        obj.last_signature = 0;
    }

    *DYNAMIC_TRIS.lock().unwrap() = buf;
}

pub fn compute_camera_basis() -> CameraBasis {
    let cam = super::Camera.lock().unwrap();
    let position = [cam.camera_x, cam.camera_y, cam.camera_z];
    let yaw = cam.camera_yaw.to_radians();
    let roll = cam.camera_roll.to_radians();
    let forward = direction_from_yaw_pitch(cam.camera_yaw, cam.camera_pitch);
    drop(cam);

    let right_base = [yaw.cos(), 0.0, -yaw.sin()];
    let up_base = cross(right_base, forward);
    let (right, up) = if roll.abs() > 1e-6 {
        let (cr, sr) = (roll.cos(), roll.sin());
        (
            [right_base[0] * cr + up_base[0] * sr, right_base[1] * cr + up_base[1] * sr, right_base[2] * cr + up_base[2] * sr],
            [up_base[0] * cr - right_base[0] * sr, up_base[1] * cr - right_base[1] * sr, up_base[2] * cr - right_base[2] * sr],
        )
    } else {
        (right_base, up_base)
    };
    CameraBasis { right, up, forward, position }
}

pub fn to_view_space(p: [f32; 3], basis: &CameraBasis) -> [f32; 3] {
    let v = sub(p, basis.position);
    [dot(v, basis.right), dot(v, basis.up), -dot(v, basis.forward)]
}

pub fn sphere_in_frustum(c: [f32; 3], r: f32, near: f32, tan_h: f32, tan_v: f32) -> bool {
    let depth = -c[2];
    if depth + r < near { return false; }
    let z = depth + r;
    !(c[0] - r > z * tan_h || c[0] + r < -z * tan_h || c[1] - r > z * tan_v || c[1] + r < -z * tan_v)
}

pub fn tri_outside_frustum(v0: [f32; 3], v1: [f32; 3], v2: [f32; 3], near: f32, tan_h: f32, tan_v: f32) -> bool {
    let (d0, d1, d2) = (-v0[2], -v1[2], -v2[2]);
    (d0 < near && d1 < near && d2 < near)
        || (v0[0] > d0 * tan_h && v1[0] > d1 * tan_h && v2[0] > d2 * tan_h)
        || (v0[0] < -d0 * tan_h && v1[0] < -d1 * tan_h && v2[0] < -d2 * tan_h)
        || (v0[1] > d0 * tan_v && v1[1] > d1 * tan_v && v2[1] > d2 * tan_v)
        || (v0[1] < -d0 * tan_v && v1[1] < -d1 * tan_v && v2[1] < -d2 * tan_v)
}

pub fn Collect_gpu_lights() -> (Vec<Gpu_light>, [f32; 3]) {
    let mut src = super::Static_light.lock().unwrap().clone();
    src.extend(super::Light_queue.lock().unwrap().iter().cloned());
    let ambient = super::Camera.lock().unwrap().ambient_light;

    let lights = src.iter().map(|l| {
        let dir = direction_from_yaw_pitch(l.light_yaw, l.light_pitch);
        let is_spot = l.light_cone_angle > 0.0 && l.light_cone_angle < 360.0;
        let cos_cone = if is_spot { l.light_cone_angle.to_radians().cos() } else { -1.0 };
        Gpu_light {
            pos_power: [l.light_x, l.light_y, l.light_z, l.light_power],
            color_cone: [l.light_RGB_color[0] as f32 / 255.0, l.light_RGB_color[1] as f32 / 255.0, l.light_RGB_color[2] as f32 / 255.0, cos_cone],
            dir_flags: [dir[0], dir[1], dir[2], if is_spot { 1.0 } else { 0.0 }],
        }
    }).collect();

    (lights, [ambient[0] as f32 / 255.0, ambient[1] as f32 / 255.0, ambient[2] as f32 / 255.0])
}

fn compute_signature(obj: &Dynamic_components) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for v in [obj.x, obj.y, obj.z, obj.pitch, obj.yaw, obj.roll] {
        h ^= v.to_bits() as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= u32::from_le_bytes(obj.RGBA_color) as u64;
    h.wrapping_mul(0x100000001b3)
}

fn transform_object_into_buffer(obj: &Dynamic_components, buf: &mut [render_triangle], tick: u128, tick_ms: f32) {
    let Some(baked) = &obj.baked else { return; };

    let skin_mats = if baked.has_skin {
        obj.Get_skeleton().filter(|s| !s.bones.is_empty()).map(|s| {
            let (_, world) = obj.compute_pose_at(tick, tick_ms);
            (0..s.bones.len()).map(|i| gltf_parser::mat4_mul(world[i], s.bones[i].inverse_bind)).collect::<Vec<_>>()
        })
    } else {
        None
    };

    let has_rot = obj.pitch != 0.0 || obj.yaw != 0.0 || obj.roll != 0.0;
    let rot_mat = has_rot.then(|| rotation_matrix(obj.pitch, obj.yaw, obj.roll));
    let range = baked.buffer_offset..baked.buffer_offset + baked.tri_count;

    for (local_t, tri) in buf[range].iter_mut().enumerate() {
        let base = local_t * 9;
        for v in 0..3 {
            let vi = local_t * 3 + v;
            let p = [baked.base_vertices[base + v * 3], baked.base_vertices[base + v * 3 + 1], baked.base_vertices[base + v * 3 + 2]];
            let s = if let (Some(mats), true) = (&skin_mats, vi < baked.joint_indices.len() && vi < baked.joint_weights.len()) {
                let (idx, w) = (&baked.joint_indices[vi], &baked.joint_weights[vi]);
                let mut acc = [0.0f32; 3];
                for k in 0..4 {
                    if w[k] > 0.0 && (idx[k] as usize) < mats.len() {
                        let tp = gltf_parser::mat4_apply(mats[idx[k] as usize], p);
                        acc = [acc[0] + tp[0] * w[k], acc[1] + tp[1] * w[k], acc[2] + tp[2] * w[k]];
                    }
                }
                acc
            } else {
                p
            };
            let r = rot_mat.as_ref().map_or(s, |rm| apply_rotation(rm, s));
            tri.vertices[v * 3] = r[0] + obj.x;
            tri.vertices[v * 3 + 1] = r[1] + obj.y;
            tri.vertices[v * 3 + 2] = r[2] + obj.z;
        }
        tri.RGBA_color = obj.RGBA_color;
    }
}

pub fn update_dynamic_visible(basis: &CameraBasis, near: f32, tan_h: f32, tan_v: f32) -> Vec<(usize, usize)> {
    let mut queue = Draw_queue.lock().unwrap();
    let mut buf = DYNAMIC_TRIS.lock().unwrap();
    let tick = tick_system::Get_current_tick();
    let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32 / 1000.0;
    let mut ranges = Vec::with_capacity(queue.len());

    for obj in queue.iter_mut() {
        obj.update_animations(tick, tick_ms);
        let Some(baked) = &obj.baked else { continue; };
        let wc = [baked.sphere_center_local[0] + obj.x, baked.sphere_center_local[1] + obj.y, baked.sphere_center_local[2] + obj.z];
        if !sphere_in_frustum(to_view_space(wc, basis), baked.sphere_radius, near, tan_h, tan_v) { continue; }

        let (start, end) = (baked.buffer_offset, baked.buffer_offset + baked.tri_count);
        let sig = compute_signature(obj);
        if object_is_animated(obj) || sig != obj.last_signature {
            transform_object_into_buffer(obj, &mut buf, tick, tick_ms);
            obj.last_signature = sig;
            if let Some(b) = &mut obj.baked { b.last_rgba = obj.RGBA_color; }
        }
        ranges.push((start, end));
    }

    ranges
}

fn ray_sphere_t(o: [f32; 3], d: [f32; 3], c: [f32; 3], r: f32) -> Option<f32> {
    let m = sub(o, c);
    let a = dot(d, d);
    if a < 1e-12 { return None; }
    let b = dot(m, d);
    let disc = b * b - a * (dot(m, m) - r * r);
    if disc < 0.0 { return None; }
    let s = disc.sqrt();
    let t0 = (-b - s) / a;
    if t0 > 1e-4 { return Some(t0); }
    let t1 = (-b + s) / a;
    (t1 > 1e-4).then_some(t1)
}

pub fn Raycast_dynamic(origin: [f32; 3], dir: [f32; 3]) -> Option<(f32, [f32; 3], [f32; 3])> {
    let mut queue = Draw_queue.lock().unwrap();
    let mut buf = DYNAMIC_TRIS.lock().unwrap();
    let tick = tick_system::Get_current_tick();
    let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32 / 1000.0;
    let mut best_t = f32::INFINITY;
    let mut best_hit = None;

    for obj in queue.iter_mut() {
        obj.update_animations(tick, tick_ms);
        let (wc, radius, offset, count) = {
            let Some(b) = obj.baked.as_ref() else { continue; };
            (
                [b.sphere_center_local[0] + obj.x, b.sphere_center_local[1] + obj.y, b.sphere_center_local[2] + obj.z],
                b.sphere_radius,
                b.buffer_offset,
                b.tri_count,
            )
        };
        let Some(hit_t) = ray_sphere_t(origin, dir, wc, radius) else { continue; };
        if hit_t >= best_t { continue; }

        let sig = compute_signature(obj);
        if object_is_animated(obj) || sig != obj.last_signature {
            transform_object_into_buffer(obj, &mut buf, tick, tick_ms);
            obj.last_signature = sig;
            if let Some(bm) = obj.baked.as_mut() { bm.last_rgba = obj.RGBA_color; }
        }

        for tri in &buf[offset..offset + count] {
            let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
            let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
            let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
            let (e1, e2) = (sub(p1, p0), sub(p2, p0));
            let h = cross(dir, e2);
            let a = dot(e1, h);
            if a.abs() < 1e-8 { continue; }
            let f = 1.0 / a;
            let s = sub(origin, p0);
            let u = f * dot(s, h);
            if !(0.0..=1.0).contains(&u) { continue; }
            let v = f * dot(dir, cross(s, e1));
            if v < 0.0 || u + v > 1.0 { continue; }
            let t = f * dot(e2, cross(s, e1));
            if t > 1e-4 && t < best_t {
                best_t = t;
                let normal = normalize(cross(e1, e2));
                best_hit = Some(([origin[0] + dir[0] * t, origin[1] + dir[1] * t, origin[2] + dir[2] * t], normal));
            }
        }
    }

    best_hit.map(|(p, n)| (best_t, p, n))
}

pub fn init_render(_width: usize, _height: usize, num_threads: usize) {
    RENDER_THREADS.store(num_threads.max(1), Ordering::Relaxed);
}

struct VoxelLightCache<'a> {
    lights: &'a [Gpu_light],
    radii_sq: Vec<f32>,
    entries: HashMap<[i32; 3], [i32; 2]>,
    indices: Vec<i32>,
}

impl<'a> VoxelLightCache<'a> {
    fn new(lights: &'a [Gpu_light]) -> Self {
        let threshold = 1.0f32 / 255.0;
        let radii_sq = lights.iter().map(|l| {
            let p = l.pos_power[3];
            if p <= threshold { 0.0 } else {
                let r2 = ((p / threshold - 1.0) / 0.01).max(0.0);
                if r2.is_finite() { r2 } else { f32::INFINITY }
            }
        }).collect();
        Self { lights, radii_sq, entries: HashMap::new(), indices: Vec::new() }
    }

    fn get_range(&mut self, p: [f32; 3]) -> [i32; 2] {
        if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() { return [0, 0]; }
        let key = [
            (p[0] / LIGHT_VOXEL_SIZE).floor() as i32,
            (p[1] / LIGHT_VOXEL_SIZE).floor() as i32,
            (p[2] / LIGHT_VOXEL_SIZE).floor() as i32,
        ];
        if let Some(&r) = self.entries.get(&key) { return r; }

        let min = [key[0] as f32 * LIGHT_VOXEL_SIZE, key[1] as f32 * LIGHT_VOXEL_SIZE, key[2] as f32 * LIGHT_VOXEL_SIZE];
        let max = [min[0] + LIGHT_VOXEL_SIZE, min[1] + LIGHT_VOXEL_SIZE, min[2] + LIGHT_VOXEL_SIZE];
        let start = self.indices.len() as i32;
        let mut count = 0i32;

        for (i, l) in self.lights.iter().enumerate() {
            let r2 = self.radii_sq[i];
            if r2 <= 0.0 { continue; }
            if r2.is_infinite() { self.indices.push(i as i32); count += 1; continue; }
            let lp = l.pos_power;
            let dx = if lp[0] < min[0] { min[0] - lp[0] } else if lp[0] > max[0] { lp[0] - max[0] } else { 0.0 };
            let dy = if lp[1] < min[1] { min[1] - lp[1] } else if lp[1] > max[1] { lp[1] - max[1] } else { 0.0 };
            let dz = if lp[2] < min[2] { min[2] - lp[2] } else if lp[2] > max[2] { lp[2] - max[2] } else { 0.0 };
            if dx * dx + dy * dy + dz * dz <= r2 { self.indices.push(i as i32); count += 1; }
        }

        let range = [start, count];
        self.entries.insert(key, range);
        range
    }
}

fn compile_shader(src: &str, shader_type: GLenum) -> Result<GLuint, String> {
    unsafe {
        let shader = gl::CreateShader(shader_type);
        if shader == 0 { return Err("glCreateShader failed".into()); }
        let c_str = std::ffi::CString::new(src.as_bytes()).map_err(|_| "NUL in shader".to_string())?;
        gl::ShaderSource(shader, 1, &c_str.as_ptr(), std::ptr::null());
        gl::CompileShader(shader);

        let mut status = 0;
        gl::GetShaderiv(shader, gl::COMPILE_STATUS, &mut status);
        if status == 0 {
            let mut len = 0;
            gl::GetShaderiv(shader, gl::INFO_LOG_LENGTH, &mut len);
            let mut buf = vec![0u8; len.max(1) as usize];
            gl::GetShaderInfoLog(shader, len, std::ptr::null_mut(), buf.as_mut_ptr() as *mut GLchar);
            gl::DeleteShader(shader);
            return Err(String::from_utf8_lossy(&buf).into_owned());
        }
        Ok(shader)
    }
}

fn link_program(vertex_src: &str, fragment_src: &str) -> Result<GLuint, String> {
    unsafe {
        let vs = compile_shader(vertex_src, gl::VERTEX_SHADER)?;
        let fs = compile_shader(fragment_src, gl::FRAGMENT_SHADER)?;
        let program = gl::CreateProgram();
        gl::AttachShader(program, vs);
        gl::AttachShader(program, fs);
        gl::LinkProgram(program);

        let mut status = 0;
        gl::GetProgramiv(program, gl::LINK_STATUS, &mut status);
        gl::DeleteShader(vs);
        gl::DeleteShader(fs);
        if status == 0 {
            let mut len = 0;
            gl::GetProgramiv(program, gl::INFO_LOG_LENGTH, &mut len);
            let mut buf = vec![0u8; len.max(1) as usize];
            gl::GetProgramInfoLog(program, len, std::ptr::null_mut(), buf.as_mut_ptr() as *mut GLchar);
            gl::DeleteProgram(program);
            return Err(String::from_utf8_lossy(&buf).into_owned());
        }
        Ok(program)
    }
}

fn ensure_gl_texture(tex: &Texture) -> GLuint {
    let id = tex.gl_id.load(Ordering::Relaxed);
    if id != 0 { return id; }
    unsafe {
        let mut gl_id = 0;
        gl::GenTextures(1, &mut gl_id);
        gl::BindTexture(gl::TEXTURE_2D, gl_id);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as i32);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as i32);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::REPEAT as i32);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::REPEAT as i32);
        gl::TexImage2D(gl::TEXTURE_2D, 0, gl::RGBA as i32, tex.width as i32, tex.height as i32, 0, gl::RGBA, gl::UNSIGNED_BYTE, tex.pixels.as_ptr() as *const _);
        tex.gl_id.store(gl_id, Ordering::Relaxed);
        gl_id
    }
}

fn create_buffer_texture<T>(data: &[T], fmt: GLenum) -> (GLuint, GLuint) {
    unsafe {
        let (mut buf, mut tex) = (0, 0);
        gl::GenBuffers(1, &mut buf);
        gl::BindBuffer(gl::ARRAY_BUFFER, buf);
        gl::BufferData(gl::ARRAY_BUFFER, (data.len() * std::mem::size_of::<T>()) as isize, data.as_ptr() as *const _, gl::STREAM_DRAW);
        gl::GenTextures(1, &mut tex);
        gl::BindTexture(gl::TEXTURE_BUFFER, tex);
        gl::TexBuffer(gl::TEXTURE_BUFFER, fmt, buf);
        (buf, tex)
    }
}

fn push_visible_triangle(tri: &render_triangle, basis: &CameraBasis, near: f32, tan_h: f32, tan_v: f32, cache: &mut VoxelLightCache, out: &mut Vec<GlTriangle>) {
    let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
    let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
    let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
    let (v0, v1, v2) = (to_view_space(p0, basis), to_view_space(p1, basis), to_view_space(p2, basis));
    if tri_outside_frustum(v0, v1, v2, near, tan_h, tan_v) { return; }

    let center = [(p0[0] + p1[0] + p2[0]) / 3.0, (p0[1] + p1[1] + p2[1]) / 3.0, (p0[2] + p1[2] + p2[2]) / 3.0];
    let normal = normalize(cross(sub(p1, p0), sub(p2, p0)));
    let normal = if dot(normal, normal) > 0.0 { normal } else { [0.0, 1.0, 0.0] };

    out.push(GlTriangle {
        pos: [v0, v1, v2],
        uv: [[tri.uvs[0], tri.uvs[1]], [tri.uvs[2], tri.uvs[3]], [tri.uvs[4], tri.uvs[5]]],
        color: [tri.RGBA_color[0] as f32 / 255.0, tri.RGBA_color[1] as f32 / 255.0, tri.RGBA_color[2] as f32 / 255.0, tri.RGBA_color[3] as f32 / 255.0],
        world_pos: [p0, p1, p2],
        normal,
        alpha_test: tri.alpha_test as f32 / 255.0,
        voxel_range: cache.get_range(center),
        texture: tri.texture.clone(),
        depth_key: (-v0[2] - v1[2] - v2[2]) / 3.0,
    });
}

fn push_particle_planes(basis: &CameraBasis, near: f32, tan_h: f32, tan_v: f32, cache: &mut VoxelLightCache, out: &mut Vec<GlTriangle>) {
    let particles = super::Particles.lock().unwrap();
    for (particle, world_pos, _, elapsed_ticks) in particles.iter() {
        let vc = to_view_space(*world_pos, basis);
        if !vc[0].is_finite() || !vc[1].is_finite() || !vc[2].is_finite() || -vc[2] <= near { continue; }

        let fade = if particle.ticks > 0 { (1.0 - (*elapsed_ticks as f32 / particle.ticks as f32)).clamp(0.0, 1.0) } else { 1.0 };
        let alpha = (particle.RGBA_color[3] as f32 / 255.0) * fade;
        if alpha <= 0.0 { continue; }

        let v = particle.vertices;
        let q = [[vc[0] + v[0], vc[1] + v[1], vc[2]], [vc[0] + v[2], vc[1] + v[3], vc[2]], [vc[0] + v[4], vc[1] + v[5], vc[2]], [vc[0] + v[6], vc[1] + v[7], vc[2]]];
        let tex = (!particle.texture_path.is_empty()).then(|| load_texture(&particle.texture_path)).flatten();
        let color = [particle.RGBA_color[0] as f32 / 255.0, particle.RGBA_color[1] as f32 / 255.0, particle.RGBA_color[2] as f32 / 255.0, alpha];
        let range = cache.get_range(*world_pos);

        for (pos, uv) in [([q[0], q[1], q[2]], [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]), ([q[0], q[2], q[3]], [[0.0, 1.0], [1.0, 0.0], [0.0, 0.0]])] {
            if !tri_outside_frustum(pos[0], pos[1], pos[2], near, tan_h, tan_v) {
                out.push(GlTriangle { pos, uv, color, world_pos: [*world_pos; 3], normal: [0.0, 0.0, 1.0], alpha_test: 0.0, voxel_range: range, texture: tex.clone(), depth_key: -vc[2] });
            }
        }
    }
}

fn collect_bsp_visible(node: &BspNode, basis: &CameraBasis, near: f32, tan_h: f32, tan_v: f32, cache: &mut VoxelLightCache, out: &mut Vec<GlTriangle>) {
    let b = match node { BspNode::Leaf { bounds, .. } | BspNode::Internal { bounds, .. } => bounds };
    let wc = [(b.min[0] + b.max[0]) * 0.5, (b.min[1] + b.max[1]) * 0.5, (b.min[2] + b.max[2]) * 0.5];
    let r = 0.5 * ((b.max[0] - b.min[0]).powi(2) + (b.max[1] - b.min[1]).powi(2) + (b.max[2] - b.min[2]).powi(2)).sqrt();
    if !sphere_in_frustum(to_view_space(wc, basis), r, near, tan_h, tan_v) { return; }

    match node {
        BspNode::Leaf { triangles, .. } => triangles.iter().for_each(|t| push_visible_triangle(t, basis, near, tan_h, tan_v, cache, out)),
        BspNode::Internal { coplanar, front, back, .. } => {
            coplanar.iter().for_each(|t| push_visible_triangle(t, basis, near, tan_h, tan_v, cache, out));
            collect_bsp_visible(front, basis, near, tan_h, tan_v, cache, out);
            collect_bsp_visible(back, basis, near, tan_h, tan_v, cache, out);
        }
    }
}

fn tri_is_opaque(gt: &GlTriangle) -> bool {
    gt.alpha_test > 0.0 || (gt.color[3] >= 1.0 && gt.texture.as_ref().is_none_or(|t| t.is_fully_opaque))
}

fn draw_batch(verts: &[GlVertex], vao: GLuint, vbo: GLuint, tex_id: Option<GLuint>, loc_tex: GLint, loc_use_tex: GLint) {
    if verts.is_empty() { return; }
    unsafe {
        gl::BindVertexArray(vao);
        gl::BindBuffer(gl::ARRAY_BUFFER, vbo);
        gl::BufferData(gl::ARRAY_BUFFER, (verts.len() * std::mem::size_of::<GlVertex>()) as isize, verts.as_ptr() as *const _, gl::STREAM_DRAW);
        if let Some(id) = tex_id {
            gl::ActiveTexture(gl::TEXTURE0);
            gl::BindTexture(gl::TEXTURE_2D, id);
            gl::Uniform1i(loc_tex, 0);
            gl::Uniform1i(loc_use_tex, 1);
        } else {
            gl::Uniform1i(loc_use_tex, 0);
        }
        gl::DrawArrays(gl::TRIANGLES, 0, verts.len() as i32);
    }
}

pub fn Clear_cached_frame() {
    let mut st = GL_STATE.lock().unwrap();
    st.cache_valid = false;
}

pub fn Restore_cached_frame(width: usize, height: usize) -> bool {
    let st = GL_STATE.lock().unwrap();
    if !st.cache_valid || st.cache_fbo == 0 || width == 0 || height == 0 {
        return false;
    }
    unsafe {
        gl::BindFramebuffer(gl::READ_FRAMEBUFFER, st.cache_fbo);
        gl::BindFramebuffer(gl::DRAW_FRAMEBUFFER, 0);
        gl::Disable(gl::SCISSOR_TEST);
        gl::ColorMask(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE);
        gl::BlitFramebuffer(
            0, 0, st.cache_w as i32, st.cache_h as i32,
            0, 0, width as i32, height as i32,
            gl::COLOR_BUFFER_BIT, gl::NEAREST,
        );
        gl::BindFramebuffer(gl::FRAMEBUFFER, 0);
    }
    true
}

fn Save_cached_frame(width: usize, height: usize) {
    let mut st = GL_STATE.lock().unwrap();
    unsafe {
        if st.cache_tex == 0 {
            gl::GenTextures(1, &mut st.cache_tex);
            gl::GenFramebuffers(1, &mut st.cache_fbo);
        }
        if st.cache_w != width || st.cache_h != height {
            gl::BindTexture(gl::TEXTURE_2D, st.cache_tex);
            gl::TexImage2D(gl::TEXTURE_2D, 0, gl::RGBA8 as i32, width as i32, height as i32, 0, gl::RGBA, gl::UNSIGNED_BYTE, std::ptr::null());
            gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as i32);
            gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as i32);
            gl::BindFramebuffer(gl::FRAMEBUFFER, st.cache_fbo);
            gl::FramebufferTexture2D(gl::FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, st.cache_tex, 0);
            st.cache_w = width;
            st.cache_h = height;
        }

        gl::BindFramebuffer(gl::READ_FRAMEBUFFER, 0);
        gl::BindFramebuffer(gl::DRAW_FRAMEBUFFER, st.cache_fbo);
        if gl::CheckFramebufferStatus(gl::DRAW_FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE {
            gl::BlitFramebuffer(
                0, 0, width as i32, height as i32,
                0, 0, width as i32, height as i32,
                gl::COLOR_BUFFER_BIT, gl::NEAREST,
            );
            st.cache_valid = true;
        } else {
            st.cache_valid = false;
        }
        gl::BindFramebuffer(gl::FRAMEBUFFER, 0);
        gl::BindTexture(gl::TEXTURE_2D, 0);
    }
}

pub fn Render_frame() {
    super::window::Make_gl_current();

    {
        let mut particles = super::Particles.lock().unwrap();
        particles.retain_mut(|(particle, world_pos, vectors, elapsed_ticks)| {
            if particle.ticks > 0 && *elapsed_ticks >= particle.ticks { return false; }
            for v in vectors.iter_mut() {
                let dir = direction_from_yaw_pitch(v[0], v[1]);
                world_pos[0] += dir[0] * v[2];
                world_pos[1] += dir[1] * v[2];
                world_pos[2] += dir[2] * v[2];
                v[2] *= v[3];
            }
            *elapsed_ticks += 1;
            particle.ticks == 0 || *elapsed_ticks < particle.ticks
        });
    }

    let basis = compute_camera_basis();
    let (width, height) = super::window::Drawable_size();
    if width == 0 || height == 0 { return; }

    let fov_v_rad = (Camera.lock().unwrap().camera_fov as f32).to_radians();
    let focal = (height as f32 * 0.5) / (fov_v_rad * 0.5).tan();
    if !focal.is_finite() || focal <= 0.0 { return; }
    let (tan_h, tan_v) = ((width as f32 * 0.5) / focal, (height as f32 * 0.5) / focal);

    let (near_plane, cull_backfaces) = {
        let s = Engine_settings.lock().unwrap();
        (s.near_plane, s.cull_backfaces)
    };
    if !near_plane.is_finite() || near_plane <= 0.0 { return; }

    let (lights, ambient) = Collect_gpu_lights();
    let mut cache = VoxelLightCache::new(&lights);
    let dyn_ranges = update_dynamic_visible(&basis, near_plane, tan_h, tan_v);

    let mut all_tris = Vec::new();
    {
        let dyn_buf = DYNAMIC_TRIS.lock().unwrap();
        let bsp_guard = BSP_ROOT.lock().unwrap();
        let sprays_guard = SPRAYS.lock().unwrap();
        for &(start, end) in &dyn_ranges {
            for t in &dyn_buf[start..end] { push_visible_triangle(t, &basis, near_plane, tan_h, tan_v, &mut cache, &mut all_tris); }
        }
        if let Some(root) = bsp_guard.as_ref() {
            collect_bsp_visible(root, &basis, near_plane, tan_h, tan_v, &mut cache, &mut all_tris);
        }
        for sp in sprays_guard.iter() {
            for t in &sp.surface { push_visible_triangle(t, &basis, near_plane, tan_h, tan_v, &mut cache, &mut all_tris); }
        }
    }
    push_particle_planes(&basis, near_plane, tan_h, tan_v, &mut cache, &mut all_tris);

    let mut idx_data = cache.indices;
    if idx_data.is_empty() { idx_data.push(0); }
    let pos_data: Vec<[f32; 4]> = lights.iter().map(|l| l.pos_power).collect();
    let color_data: Vec<[f32; 4]> = lights.iter().map(|l| l.color_cone).collect();
    let dir_data: Vec<[f32; 4]> = lights.iter().map(|l| l.dir_flags).collect();
    let pos_data = if pos_data.is_empty() { vec![[0.0; 4]] } else { pos_data };
    let color_data = if color_data.is_empty() { vec![[0.0; 4]] } else { color_data };
    let dir_data = if dir_data.is_empty() { vec![[0.0; 4]] } else { dir_data };

    let (vao, vbo, program) = {
        let mut st = GL_STATE.lock().unwrap();
        if !st.initialized {
            unsafe {
                gl::GenVertexArrays(1, &mut st.vao);
                gl::GenBuffers(1, &mut st.vbo);
                gl::BindVertexArray(st.vao);
                gl::BindBuffer(gl::ARRAY_BUFFER, st.vbo);
                let (s, n) = (VERTEX_STRIDE, std::ptr::null());
                gl::VertexAttribPointer(0, 3, gl::FLOAT, gl::FALSE, s, n); gl::EnableVertexAttribArray(0);
                gl::VertexAttribPointer(1, 2, gl::FLOAT, gl::FALSE, s, 12 as *const _); gl::EnableVertexAttribArray(1);
                gl::VertexAttribPointer(2, 4, gl::FLOAT, gl::FALSE, s, 20 as *const _); gl::EnableVertexAttribArray(2);
                gl::VertexAttribPointer(3, 3, gl::FLOAT, gl::FALSE, s, 36 as *const _); gl::EnableVertexAttribArray(3);
                gl::VertexAttribPointer(4, 3, gl::FLOAT, gl::FALSE, s, 48 as *const _); gl::EnableVertexAttribArray(4);
                gl::VertexAttribPointer(5, 1, gl::FLOAT, gl::FALSE, s, 60 as *const _); gl::EnableVertexAttribArray(5);
                gl::VertexAttribIPointer(6, 2, gl::INT, s, 64 as *const _); gl::EnableVertexAttribArray(6);
            }
            st.initialized = true;
        }
        if st.needs_shader_compile {
            if let Ok(prog) = link_program(&st.vertex_src, &st.fragment_src) {
                unsafe { if st.program != 0 { gl::DeleteProgram(st.program); } }
                st.program = prog;
                st.needs_shader_compile = false;
            }
        }
        (st.vao, st.vbo, st.program)
    };
    if program == 0 { return; }

    let far = 1000.0f32;
    let nf = 1.0 / (near_plane - far);
    let (fx, fy) = (focal / (width as f32 * 0.5), focal / (height as f32 * 0.5));
    let proj_col: [f32; 16] = [fx, 0.0, 0.0, 0.0, 0.0, fy, 0.0, 0.0, 0.0, 0.0, (far + near_plane) * nf, -1.0, 0.0, 0.0, 2.0 * far * near_plane * nf, 0.0];

    let (loc_tex, loc_use_tex, loc_ambient, loc_pos, loc_color, loc_dir, loc_idx) = unsafe {
        gl::UseProgram(program);
        let loc_proj = gl::GetUniformLocation(program, b"u_proj\0".as_ptr() as *const GLchar);
        gl::UniformMatrix4fv(loc_proj, 1, gl::FALSE, proj_col.as_ptr());
        (
            gl::GetUniformLocation(program, b"u_texture\0".as_ptr() as *const GLchar),
            gl::GetUniformLocation(program, b"u_use_texture\0".as_ptr() as *const GLchar),
            gl::GetUniformLocation(program, b"u_ambient\0".as_ptr() as *const GLchar),
            gl::GetUniformLocation(program, b"u_light_pos_power\0".as_ptr() as *const GLchar),
            gl::GetUniformLocation(program, b"u_light_color_cone\0".as_ptr() as *const GLchar),
            gl::GetUniformLocation(program, b"u_light_dir_flags\0".as_ptr() as *const GLchar),
            gl::GetUniformLocation(program, b"u_light_indices\0".as_ptr() as *const GLchar),
        )
    };

    let (pos_buf, pos_tex) = create_buffer_texture(&pos_data, gl::RGBA32F);
    let (color_buf, color_tex) = create_buffer_texture(&color_data, gl::RGBA32F);
    let (dir_buf, dir_tex) = create_buffer_texture(&dir_data, gl::RGBA32F);
    let (idx_buf, idx_tex) = create_buffer_texture(&idx_data, gl::R32I);

    unsafe {
        for (unit, target, tex, loc) in [(1, gl::TEXTURE_BUFFER, pos_tex, loc_pos), (2, gl::TEXTURE_BUFFER, color_tex, loc_color), (3, gl::TEXTURE_BUFFER, dir_tex, loc_dir), (4, gl::TEXTURE_BUFFER, idx_tex, loc_idx)] {
            gl::ActiveTexture(gl::TEXTURE0 + unit);
            gl::BindTexture(target, tex);
            if loc >= 0 { gl::Uniform1i(loc, unit as i32); }
        }
        if loc_ambient >= 0 { gl::Uniform3fv(loc_ambient, 1, ambient.as_ptr()); }
    }

    let empty_color = Empty_pixel.lock().unwrap().color;
    unsafe {
        gl::BindFramebuffer(gl::FRAMEBUFFER, 0);
        gl::Viewport(0, 0, width as i32, height as i32);
        gl::Disable(gl::SCISSOR_TEST);
        gl::Disable(gl::STENCIL_TEST);
        gl::ColorMask(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE);
        gl::Enable(gl::DEPTH_TEST);
        gl::DepthFunc(gl::LESS);
        gl::DepthMask(gl::TRUE);
        gl::Disable(gl::BLEND);
        if cull_backfaces { gl::Enable(gl::CULL_FACE); gl::CullFace(gl::BACK); gl::FrontFace(gl::CCW); } else { gl::Disable(gl::CULL_FACE); }
        gl::ClearColor(empty_color[0] as f32 / 255.0, empty_color[1] as f32 / 255.0, empty_color[2] as f32 / 255.0, 1.0);
        gl::ClearDepth(1.0);
        gl::Clear(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT);
    }

    let mut textured: HashMap<usize, (Arc<Texture>, Vec<GlVertex>)> = HashMap::new();
    let mut untextured = Vec::new();
    let mut transparent: Vec<&GlTriangle> = Vec::new();
    for gt in &all_tris {
        if !tri_is_opaque(gt) { transparent.push(gt); continue; }
        let verts = [0, 1, 2].map(|i| GlVertex { pos: gt.pos[i], uv: gt.uv[i], color: gt.color, world_pos: gt.world_pos[i], normal: gt.normal, alpha_test: gt.alpha_test, voxel_range: gt.voxel_range });
        if let Some(tex) = &gt.texture {
            textured.entry(Arc::as_ptr(tex) as usize).or_insert_with(|| (Arc::clone(tex), Vec::new())).1.extend(verts);
        } else {
            untextured.extend(verts);
        }
    }
    for (tex, verts) in textured.values() {
        let gl_tex = ensure_gl_texture(tex);
        draw_batch(verts, vao, vbo, Some(gl_tex), loc_tex, loc_use_tex);
    }
    draw_batch(&untextured, vao, vbo, None, loc_tex, loc_use_tex);

    if !transparent.is_empty() {
        transparent.sort_by(|a, b| b.depth_key.partial_cmp(&a.depth_key).unwrap_or(std::cmp::Ordering::Equal));
        unsafe { gl::Disable(gl::CULL_FACE); gl::Enable(gl::BLEND); gl::BlendFunc(gl::SRC_ALPHA, gl::ONE_MINUS_SRC_ALPHA); gl::DepthMask(gl::TRUE); }
        let (mut batch, mut cur_key, mut cur_tex) = (Vec::new(), None, None);
        for gt in transparent {
            let key = gt.texture.as_ref().map(|t| Arc::as_ptr(t) as usize);
            if key != cur_key && !batch.is_empty() {
                draw_batch(&batch, vao, vbo, cur_tex, loc_tex, loc_use_tex);
                batch.clear();
            }
            cur_key = key;
            cur_tex = gt.texture.as_ref().map(|t| ensure_gl_texture(t));
            for i in 0..3 { batch.push(GlVertex { pos: gt.pos[i], uv: gt.uv[i], color: gt.color, world_pos: gt.world_pos[i], normal: gt.normal, alpha_test: gt.alpha_test, voxel_range: gt.voxel_range }); }
        }
        if !batch.is_empty() { draw_batch(&batch, vao, vbo, cur_tex, loc_tex, loc_use_tex); }
    }

    unsafe {
        for unit in [1, 2, 3, 4] { gl::ActiveTexture(gl::TEXTURE0 + unit); gl::BindTexture(gl::TEXTURE_BUFFER, 0); }
        gl::ActiveTexture(gl::TEXTURE0);
        gl::BindFramebuffer(gl::FRAMEBUFFER, 0);
        gl::BindVertexArray(0);
        gl::BindBuffer(gl::ARRAY_BUFFER, 0);
        gl::UseProgram(0);
        gl::BindTexture(gl::TEXTURE_2D, 0);
        gl::Disable(gl::DEPTH_TEST);
        gl::Disable(gl::BLEND);
        gl::Disable(gl::CULL_FACE);
        gl::Disable(gl::SCISSOR_TEST);
        gl::Disable(gl::STENCIL_TEST);
        gl::DepthMask(gl::TRUE);
        gl::ColorMask(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE);
        gl::Viewport(0, 0, width as i32, height as i32);
        gl::DeleteTextures(4, [pos_tex, color_tex, dir_tex, idx_tex].as_ptr());
        gl::DeleteBuffers(4, [pos_buf, color_buf, dir_buf, idx_buf].as_ptr());
    }

    Save_cached_frame(width, height);
    FRAME_RENDERED.store(true, Ordering::Relaxed);
}