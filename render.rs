use super::*;
use super::{Screen, Draw_components, Static_scene};
use super::{tick_system, Engine_settings, gltf_parser};
use std::sync::Arc;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
pub static RENDER_THREADS: AtomicUsize = AtomicUsize::new(1);
pub static BSP_ROOT: Mutex<Option<Box<BspNode>>> = Mutex::new(None);
pub static USE_OPENGL: AtomicBool = AtomicBool::new(true);
use std::sync::LazyLock;

pub fn Set_opengl_enabled(enabled: bool) {
    USE_OPENGL.store(enabled, Ordering::Relaxed);
}

pub fn Set_opengl_shader(vertex_src: &str, fragment_src: &str) -> Result<(), String> {
    render_opengl::Set_shader(vertex_src, fragment_src)
}

pub fn Set_opengl_shader_from_files(vertex_path: &str, fragment_path: &str) -> Result<(), String> {
    render_opengl::Set_shader_from_files(vertex_path, fragment_path)
}

pub fn Reset_opengl_shader() {
    render_opengl::Reset_shader();
}

pub struct Texture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[u8; 4]>,
    pub is_fully_opaque: bool,
    pub gl_id: AtomicU32,
}

pub static TEXTURE_CACHE: LazyLock<Mutex<HashMap<String, Arc<Texture>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn load_texture(path: &str) -> Option<Arc<Texture>> {
    let mut cache = TEXTURE_CACHE.lock().unwrap();
    if let Some(t) = cache.get(path) { return Some(Arc::clone(t)); }
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut pixels: Vec<[u8; 4]> = Vec::with_capacity((w * h) as usize);
    let mut is_fully_opaque = true;
    for p in img.pixels() {
        let rgba = p.0;
        if rgba[3] != 255 { is_fully_opaque = false; }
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

#[derive(Clone)]
pub struct render_triangle {
    pub vertices: [f32; 9],
    pub uvs:      [f32; 6],
    pub texture:  Option<Arc<Texture>>,
    pub RGBA_color: [u8; 4],
    pub alpha_test: u8,
    pub properties: Arc<HashMap<String, String>>,
    pub light_rgb: [u8; 3],
}

fn parse_floats(s: &str) -> Vec<f32> {
    s.split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|x| x.parse().ok())
        .collect()
}

fn rotation_matrix(pitch_deg: f32, yaw_deg: f32, roll_deg: f32) -> [[f32; 3]; 3] {
    let p = pitch_deg.to_radians();
    let y = yaw_deg.to_radians();
    let r = roll_deg.to_radians();
    let (cp, sp) = (p.cos(), p.sin());
    let (cy, sy) = (y.cos(), y.sin());
    let (cr, sr) = (r.cos(), r.sin());
    [
        [cy * cr + sy * sp * sr, -cy * sr + sy * sp * cr, sy * cp],
        [cp * sr,                 cp * cr,                -sp],
        [-sy * cr + cy * sp * sr,  sy * sr + cy * sp * cr, cy * cp],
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
                [uvs[uv_off],   uvs[uv_off+1],
                 uvs[uv_off+2], uvs[uv_off+3],
                 uvs[uv_off+4], uvs[uv_off+5]]
            } else {
                [0.0; 6]
            };
            let mut rotated = [0.0f32; 9];
            for v in 0..3 {
                let px = obj.vertices[vertex + v * 3];
                let py = obj.vertices[vertex + v * 3 + 1];
                let pz = obj.vertices[vertex + v * 3 + 2];
                let (rx, ry, rz) = if has_rot {
                    let r = apply_rotation(&rot_mat, [px, py, pz]);
                    (r[0], r[1], r[2])
                } else {
                    (px, py, pz)
                };
                rotated[v * 3]     = rx;
                rotated[v * 3 + 1] = ry;
                rotated[v * 3 + 2] = rz;
            }
            triangles.push(render_triangle {
                vertices: [
                    rotated[0] + obj.x, rotated[1] + obj.y, rotated[2] + obj.z,
                    rotated[3] + obj.x, rotated[4] + obj.y, rotated[5] + obj.z,
                    rotated[6] + obj.x, rotated[7] + obj.y, rotated[8] + obj.z,
                ],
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

#[derive(Clone, Copy)]
pub struct Plane {
    pub point: [f32; 3],
    pub normal: [f32; 3]
}

#[derive(Clone, Copy)]
pub struct Aabb { pub min: [f32; 3], pub max: [f32; 3] }

pub fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0]-b[0], a[1]-b[1], a[2]-b[2]]
}

pub fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0]*b[0] + a[1]*b[1] + a[2]*b[2]
}

pub fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1]*b[2] - a[2]*b[1],
        a[2]*b[0] - a[0]*b[2],
        a[0]*b[1] - a[1]*b[0],
    ]
}

fn plane_from_triangle(tri: &render_triangle) -> Option<Plane> {
    let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
    let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
    let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
    let e1 = sub(p1, p0);
    let e2 = sub(p2, p0);
    let n_raw = cross(e1, e2);
    let len_sq = dot(n_raw, n_raw);
    if len_sq < 1e-12 {
        return None;
    }
    let len = len_sq.sqrt();
    let normal = [n_raw[0] / len, n_raw[1] / len, n_raw[2] / len];
    Some(Plane { point: p0, normal })
}

fn signed_distance(point: [f32; 3], plane: &Plane) -> f32 {
    dot(sub(point, plane.point), plane.normal)
}

#[derive(Clone)]
enum TriClass {
    Front,
    Back,
    Coplanar,
    Spanning
}

fn classify(tri: &render_triangle, plane: &Plane, eps: f32) -> TriClass {
    let mut front = 0;
    let mut back  = 0;
    for i in [0, 3, 6] {
        let v = [tri.vertices[i], tri.vertices[i+1], tri.vertices[i+2]];
        let d = signed_distance(v, plane);
        if d > eps {
            front += 1;
        } else if d < -eps {
            back += 1;
        }
    }
    if front == 0 && back == 0 { TriClass::Coplanar }
    else if front == 0 { TriClass::Back }
    else if back == 0 { TriClass::Front }
    else { TriClass::Spanning }
}

#[derive(Clone, Copy)]
pub struct SplitStats {
    pub splits:   usize,
    pub front:    usize,
    pub back:     usize,
    pub coplanar: usize,
    pub score:    f32
}

fn evaluate(
    plane: &Plane,
    tris: &[render_triangle],
    eps: f32,
    split_weight: f32,
) -> SplitStats {
    let mut splits   = 0;
    let mut front    = 0;
    let mut back     = 0;
    let mut coplanar = 0;
    for t in tris {
        match classify(t, plane, eps) {
            TriClass::Front    => front    += 1,
            TriClass::Back     => back     += 1,
            TriClass::Coplanar => coplanar += 1,
            TriClass::Spanning => splits   += 1,
        }
    }
    let balance = (front as i64 - back as i64).unsigned_abs() as f32;
    let score = splits as f32 * split_weight + balance;
    SplitStats { splits, front, back, coplanar, score }
}

pub fn choose_split_plane(tris: &[render_triangle]) -> Option<Plane> {
    let (eps, split_weight, min_leaf, full_scan_limit) = {
        let s = Engine_settings.lock().unwrap();
        (s.bsp_epsilon, s.bsp_split_weight, s.bsp_min_leaf, s.bsp_full_scan_limit)
    };
    if tris.len() < min_leaf {
        return None;
    }
    let step = if tris.len() < full_scan_limit {
        1
    } else {
        tris.len() / full_scan_limit
    };
    let mut best_plane: Option<Plane> = None;
    let mut best_score = f32::INFINITY;
    for (i, tri) in tris.iter().enumerate() {
        if i % step != 0 { continue; }
        let plane = match plane_from_triangle(tri) {
            Some(p) => p,
            None => continue,
        };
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
    return best_plane;
}

pub enum BspNode {
    Leaf {
        bounds: Aabb,
        triangles: Vec<render_triangle>
    },
    Internal {
        bounds: Aabb,
        plane: Plane,
        coplanar: Vec<render_triangle>,
        front: Box<BspNode>,
        back:  Box<BspNode>
    }
}

fn aabb_of(tris: &[render_triangle]) -> Aabb {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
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
    let plane = match choose_split_plane(&tris) {
        Some(p) => p,
        None => return BspNode::Leaf { bounds, triangles: tris }
    };
    let mut coplanar = Vec::new();
    let mut front    = Vec::new();
    let mut back     = Vec::new();
    for tri in tris {
        match classify(&tri, &plane, eps) {
            TriClass::Coplanar => coplanar.push(tri),
            TriClass::Front    => front.push(tri),
            TriClass::Back     => back.push(tri),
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
        back:  Box::new(build_bsp(back,  depth + 1))
    }
}

pub fn Bake_static_scene() {
    let scene = Static_scene.lock().unwrap().clone();
    let triangles = triangulation(scene);
    let tree = build_bsp(triangles, 0);
    *BSP_ROOT.lock().unwrap() = Some(Box::new(tree));
}

pub static Z_BUFFER: Mutex<Vec<Vec<f32>>> = Mutex::new(Vec::new());

#[derive(Clone)]
pub struct spray {
    pub surface: [render_triangle; 2]
}

pub static SPRAYS: Mutex<Vec<spray>> = Mutex::new(Vec::new());

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len < 1e-12 { return [0.0, 0.0, 0.0]; }
    [v[0] / len, v[1] / len, v[2] / len]
}

fn point_in_triangle(p: [f32; 3], tri: &render_triangle, eps: f32) -> bool {
    let a = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
    let b = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
    let c = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
    let v0 = sub(c, a);
    let v1 = sub(b, a);
    let v2 = sub(p, a);
    let d00 = dot(v0, v0);
    let d01 = dot(v0, v1);
    let d02 = dot(v0, v2);
    let d11 = dot(v1, v1);
    let d12 = dot(v1, v2);
    let denom = d00 * d11 - d01 * d01;
    if denom.abs() < 1e-12 { return false; }
    let inv = 1.0 / denom;
    let u = (d11 * d02 - d01 * d12) * inv;
    let v = (d00 * d12 - d01 * d02) * inv;
    u >= -eps && v >= -eps && u + v <= 1.0 + eps
}

fn tri_plane_dist_sq(p: [f32; 3], tri: &render_triangle) -> Option<f32> {
    let plane = plane_from_triangle(tri)?;
    let d = signed_distance(p, &plane);
    Some(d * d)
}

fn point_aabb_dist_sq(p: [f32; 3], b: &Aabb) -> f32 {
    let dx = (b.min[0] - p[0]).max(0.0).max(p[0] - b.max[0]);
    let dy = (b.min[1] - p[1]).max(0.0).max(p[1] - b.max[1]);
    let dz = (b.min[2] - p[2]).max(0.0).max(p[2] - b.max[2]);
    dx*dx + dy*dy + dz*dz
}

fn find_nearest_recursive<'a>(
    node:    &'a BspNode,
    pos: [f32; 3],
    best:    &mut Option<(&'a render_triangle, f32)>,
) {
    let bounds = match node {
        BspNode::Leaf { bounds, .. } => bounds,
        BspNode::Internal { bounds, .. } => bounds,
    };
    let curr_best = best.map_or(f32::INFINITY, |(_, d)| d);
    if point_aabb_dist_sq(pos, bounds) >= curr_best {
        return;
    }
    match node {
        BspNode::Leaf { triangles, .. } => {
            for t in triangles {
                if point_in_triangle(pos, t, 1e-3) {
                    if let Some(d_sq) = tri_plane_dist_sq(pos, t) {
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
                    if let Some(d_sq) = tri_plane_dist_sq(pos, t) {
                        if best.map_or(true, |(_, bd)| d_sq < bd) {
                            *best = Some((t, d_sq));
                        }
                    }
                }
            }
            let d_to_plane = signed_distance(pos, plane);
            let (first, second) = if d_to_plane > 0.0 {
                (back.as_ref(), front.as_ref())
            } else {
                (front.as_ref(), back.as_ref())
            };
            find_nearest_recursive(first, pos, best);
            let curr_best = best.map_or(f32::INFINITY, |(_, d)| d);
            if d_to_plane * d_to_plane < curr_best {
                find_nearest_recursive(second, pos, best);
            }
        }
    }
}

fn get_static_light_at(pos: [f32; 3]) -> [u8; 3] {
    let bsp_guard = BSP_ROOT.lock().unwrap();
    if let Some(root) = bsp_guard.as_ref() {
        let mut best: Option<(&render_triangle, f32)> = None;
        find_nearest_recursive(root, pos, &mut best);
        if let Some((tri, dist_sq)) = best {
            if dist_sq < 4.0 {
                return tri.light_rgb;
            }
        }
    }
    let cam = super::Camera.lock().unwrap();
    cam.ambient_light
}

pub fn calculate_dynamic_light_at(pos: [f32; 3], normal: [f32; 3], bsp_root: Option<&BspNode>) -> [u8; 3] {
    let lights = super::Light_queue.lock().unwrap().clone();
    if lights.is_empty() { return [0, 0, 0]; }
    let mut r = 0.0f32;
    let mut g = 0.0f32;
    let mut b = 0.0f32;
    for light in &lights {
        let lx = light.light_x - pos[0];
        let ly = light.light_y - pos[1];
        let lz = light.light_z - pos[2];
        let dist_sq = lx*lx + ly*ly + lz*lz;
        if dist_sq < 1e-4 { continue; }
        let dist = dist_sq.sqrt();
        let dir = [lx/dist, ly/dist, lz/dist];
        let ndotl = dot(dir, normal).max(0.0);
        if ndotl < 1e-4 { continue; }
        if light.light_cone_angle > 0.0 && light.light_cone_angle < 360.0 {
            let pitch = light.light_pitch.to_radians();
            let yaw = light.light_yaw.to_radians();
            let light_dir = [
                -pitch.cos() * yaw.sin(),
                pitch.sin(),
                -pitch.cos() * yaw.cos(),
            ];
            let to_light = [-dir[0], -dir[1], -dir[2]];
            let cos_a = dot(to_light, light_dir);
            let cone_rad = light.light_cone_angle.to_radians();
            if cos_a < cone_rad.cos() { continue; }
        }
        let origin = [
            pos[0] + normal[0] * 0.01,
            pos[1] + normal[1] * 0.01,
            pos[2] + normal[2] * 0.01,
        ];
        let transmission = if let Some(root) = bsp_root {
            raycast_shadow_bsp(root, origin, dir, dist - 0.02)
        } else {
            let bsp_guard = BSP_ROOT.lock().unwrap();
            if let Some(root) = bsp_guard.as_ref() {
                raycast_shadow_bsp(root, origin, dir, dist - 0.02)
            } else {
                1.0
            }
        };
        if transmission < 0.01 { continue; }
        let attenuation = light.light_power / (1.0 + dist_sq * 0.01);
        let factor = ndotl * attenuation * transmission;
        r += light.light_RGB_color[0] as f32 * factor;
        g += light.light_RGB_color[1] as f32 * factor;
        b += light.light_RGB_color[2] as f32 * factor;
    }
    [r.min(255.0) as u8, g.min(255.0) as u8, b.min(255.0) as u8]
}

pub fn combine_light(a: [u8; 3], b: [u8; 3]) -> [u8; 3] {
    [
        (a[0] as u16 + b[0] as u16).min(255) as u8,
        (a[1] as u16 + b[1] as u16).min(255) as u8,
        (a[2] as u16 + b[2] as u16).min(255) as u8,
    ]
}

pub fn Add_spray_at(path: String, center_position: [f32; 3], mut n: [f32; 3], RGBA_color: [u8; 4]) {
    let tex = match load_texture(&path) {
        Some(t) => t,
        None => {
            return;
        }
    };
    let (spray_pixels_per_unit, spray_offset) = {
        let s = Engine_settings.lock().unwrap();
        (s.spray_pixels_per_unit, s.spray_offset)
    };
    let (cam_pos, view_up) = {
        let cam = super::Camera.lock().unwrap();
        let pos = [cam.camera_x, cam.camera_y, cam.camera_z];
        let yaw = cam.camera_yaw.to_radians();
        let pitch = cam.camera_pitch.to_radians();
        let roll = cam.camera_roll.to_radians();
        let forward = [
            -pitch.cos() * yaw.sin(),
            pitch.sin(),
            -pitch.cos() * yaw.cos(),
        ];
        let right_base = [yaw.cos(), 0.0, -yaw.sin()];
        let up_base = cross(right_base, forward);
        let vu = if roll.abs() > 1e-6 {
            let cr = roll.cos();
            let sr = roll.sin();
            [
                up_base[0] * cr - right_base[0] * sr,
                up_base[1] * cr - right_base[1] * sr,
                up_base[2] * cr - right_base[2] * sr,
            ]
        } else {
            up_base
        };
        (pos, vu)
    };
    if dot(n, sub(cam_pos, center_position)) < 0.0 {
        n = [-n[0], -n[1], -n[2]];
    }
    let mut up_ref = {
        let d = dot(view_up, n);
        sub(view_up, [n[0] * d, n[1] * d, n[2] * d])
    };
    if dot(up_ref, up_ref) < 1e-6 {
        let wu = [0.0, 1.0, 0.0];
        let d = dot(wu, n);
        up_ref = sub(wu, [n[0] * d, n[1] * d, n[2] * d]);
        if dot(up_ref, up_ref) < 1e-6 {
            let wz = [0.0, 0.0, 1.0];
            let d = dot(wz, n);
            up_ref = sub(wz, [n[0] * d, n[1] * d, n[2] * d]);
        }
    }
    let right = normalize(cross(up_ref, n));
    let up = normalize(cross(n, right));
    let cx = center_position[0] + n[0] * spray_offset;
    let cy = center_position[1] + n[1] * spray_offset;
    let cz = center_position[2] + n[2] * spray_offset;
    let half_w = (tex.width as f32 / spray_pixels_per_unit) * 0.5;
    let half_h = (tex.height as f32 / spray_pixels_per_unit) * 0.5;
    let tl = [cx - right[0]*half_w + up[0]*half_h, cy - right[1]*half_w + up[1]*half_h, cz - right[2]*half_w + up[2]*half_h];
    let tr = [cx + right[0]*half_w + up[0]*half_h, cy + right[1]*half_w + up[1]*half_h, cz + right[2]*half_w + up[2]*half_h];
    let br = [cx + right[0]*half_w - up[0]*half_h, cy + right[1]*half_w - up[1]*half_h, cz + right[2]*half_w - up[2]*half_h];
    let bl = [cx - right[0]*half_w - up[0]*half_h, cy - right[1]*half_w - up[1]*half_h, cz - right[2]*half_w - up[2]*half_h];
    let empty_props = Arc::new(HashMap::new());
    let tri1 = render_triangle {
        vertices: [
            tl[0], tl[1], tl[2],
            tr[0], tr[1], tr[2],
            br[0], br[1], br[2],
        ],
        uvs: [0.0, 0.0, 1.0, 0.0, 1.0, 1.0],
        texture: Some(Arc::clone(&tex)),
        RGBA_color,
        alpha_test: 0,
        properties: Arc::clone(&empty_props),
        light_rgb: [255, 255, 255],
    };
    let tri2 = render_triangle {
        vertices: [
            tl[0], tl[1], tl[2],
            br[0], br[1], br[2],
            bl[0], bl[1], bl[2],
        ],
        uvs: [0.0, 0.0, 1.0, 1.0, 0.0, 1.0],
        texture: Some(Arc::clone(&tex)),
        RGBA_color,
        alpha_test: 0,
        properties: Arc::clone(&empty_props),
        light_rgb: [255, 255, 255],
    };
    let mut sprays = SPRAYS.lock().unwrap();
    sprays.push(spray { surface: [tri1, tri2] });
}

pub fn Add_spray(path: String, center_position: [f32; 3], RGBA_color: [u8; 4]) {
    if load_texture(&path).is_none() {
        return;
    }
    let n_opt = {
        let bsp_guard = BSP_ROOT.lock().unwrap();
        if let Some(root) = bsp_guard.as_ref() {
            let mut best: Option<(&render_triangle, f32)> = None;
            find_nearest_recursive(root, center_position, &mut best);
            best.and_then(|(tri, _)| plane_from_triangle(tri)).map(|p| p.normal)
        } else {
            None
        }
    };
    let n = match n_opt {
        Some(n) => n,
        None => {
            return;
        }
    };
    Add_spray_at(path, center_position, n, RGBA_color);
}

pub static SKELETON_REGISTRY: LazyLock<Mutex<HashMap<u64, Arc<gltf_parser::Skeleton_data>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub static NEXT_SKELETON_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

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

pub static DYNAMIC_TRIS: Mutex<Vec<render_triangle>> = Mutex::new(Vec::new());
pub static Draw_queue: Mutex<Vec<Dynamic_components>> = Mutex::new(Vec::new());

fn parse_joint_indices_str(s: &str) -> Vec<[u8; 4]> {
    s.split(';').filter_map(|entry| {
        let parts: Vec<u8> = entry.split(',').filter_map(|p| p.parse().ok()).collect();
        if parts.len() == 4 { Some([parts[0], parts[1], parts[2], parts[3]]) } else { None }
    }).collect()
}

fn parse_joint_weights_str(s: &str) -> Vec<[f32; 4]> {
    s.split(';').filter_map(|entry| {
        let parts: Vec<f32> = entry.split(',').filter_map(|p| p.parse().ok()).collect();
        if parts.len() == 4 { Some([parts[0], parts[1], parts[2], parts[3]]) } else { None }
    }).collect()
}

fn parse_translation_offsets_str(s: &str) -> HashMap<usize, [f32; 3]> {
    s.split(';').filter_map(|entry| {
        let (idx_str, vals_str) = entry.split_once(':')?;
        let idx: usize = idx_str.parse().ok()?;
        let vals: Vec<f32> = vals_str.split(',').filter_map(|p| p.parse().ok()).collect();
        if vals.len() == 3 { Some((idx, [vals[0], vals[1], vals[2]])) } else { None }
    }).collect()
}

fn parse_rotation_offsets_str(s: &str) -> HashMap<usize, [f32; 4]> {
    s.split(';').filter_map(|entry| {
        let (idx_str, vals_str) = entry.split_once(':')?;
        let idx: usize = idx_str.parse().ok()?;
        let vals: Vec<f32> = vals_str.split(',').filter_map(|p| p.parse().ok()).collect();
        if vals.len() == 4 { Some((idx, [vals[0], vals[1], vals[2], vals[3]])) } else { None }
    }).collect()
}

fn serialize_translation_offsets_str(m: &HashMap<usize, [f32; 3]>) -> String {
    m.iter().map(|(k, v)| format!("{}:{},{},{}", k, v[0], v[1], v[2])).collect::<Vec<_>>().join(";")
}

fn serialize_rotation_offsets_str(m: &HashMap<usize, [f32; 4]>) -> String {
    m.iter().map(|(k, v)| format!("{}:{},{},{},{}", k, v[0], v[1], v[2], v[3])).collect::<Vec<_>>().join(";")
}

fn compute_bone_world(
    i: usize,
    parents: &[Option<usize>],
    local: &[[[f32; 4]; 4]],
    world: &mut [[[f32; 4]; 4]],
    computed: &mut [bool],
) {
    if computed[i] { return; }
    match parents[i] {
        Some(p) => {
            compute_bone_world(p, parents, local, world, computed);
            world[i] = gltf_parser::mat4_mul(world[p], local[i]);
        }
        None => {
            world[i] = local[i];
        }
    }
    computed[i] = true;
}

impl Dynamic_components {
    pub fn new(special_name: String) -> Self {
        let mut properties = HashMap::new();
        properties.insert("animation_speed".to_string(), "1.0".to_string());
        properties.insert("animation_start_tick".to_string(), "0".to_string());
        Self {
            x: 0.0, y: 0.0, z: 0.0,
            pitch: 0.0, yaw: 0.0, roll: 0.0,
            vertices: Vec::new(),
            RGBA_color: [255, 255, 255, 255],
            animations_in_play: Vec::new(),
            properties,
            special_name,
            baked: None,
            last_signature: 0,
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
        let ji: String = result.joint_indices.iter()
            .map(|j| format!("{},{},{},{}", j[0], j[1], j[2], j[3]))
            .collect::<Vec<_>>().join(";");
        self.properties.insert("joint_indices".to_string(), ji);
        let jw: String = result.joint_weights.iter()
            .map(|w| format!("{},{},{},{}", w[0], w[1], w[2], w[3]))
            .collect::<Vec<_>>().join(";");
        self.properties.insert("joint_weights".to_string(), jw);
        let id = NEXT_SKELETON_ID.fetch_add(1, Ordering::Relaxed);
        SKELETON_REGISTRY.lock().unwrap().insert(id, Arc::clone(&result.skeleton));
        self.properties.insert("skeleton_id".to_string(), id.to_string());
        id
    }

    pub fn Get_skeleton(&self) -> Option<Arc<gltf_parser::Skeleton_data>> {
        let id_str = self.properties.get("skeleton_id")?;
        let id: u64 = id_str.parse().ok()?;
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
        self.properties.get("bone_translation_offsets")
            .map(|s| parse_translation_offsets_str(s))
            .unwrap_or_default()
    }

    fn get_rotation_offsets(&self) -> HashMap<usize, [f32; 4]> {
        self.properties.get("bone_rotation_offsets")
            .map(|s| parse_rotation_offsets_str(s))
            .unwrap_or_default()
    }

    pub fn Play_animation(&mut self, name: String) {
        let skel = match self.Get_skeleton() { Some(s) => s, None => return };
        if !skel.animations.contains_key(&name) { return; }
        if self.animations_in_play.contains(&name) { return; }
        if self.animations_in_play.is_empty() {
            let tick = tick_system::Get_current_tick();
            self.properties.insert("animation_start_tick".to_string(), tick.to_string());
        }
        self.animations_in_play.push(name);
    }

    pub fn Set_default_animation(&mut self, name: String) {
        let skel = match self.Get_skeleton() { Some(s) => s, None => return };
        if skel.animations.contains_key(&name) {
            self.properties.insert("default_animation".to_string(), name);
            if self.animations_in_play.is_empty() {
                let tick = tick_system::Get_current_tick();
                self.properties.insert("animation_start_tick".to_string(), tick.to_string());
            }
        }
    }

    pub fn Stop_all_animations(&mut self) {
        self.animations_in_play.clear();
        let tick = tick_system::Get_current_tick();
        self.properties.insert("animation_start_tick".to_string(), tick.to_string());
    }

    pub fn update_animations(&mut self, current_tick: u128, tick_ms: f32) {
        if self.animations_in_play.is_empty() { return; }
        let skel = match self.Get_skeleton() { Some(s) => s, None => return };
        let start_tick = self.get_animation_start_tick();
        let speed      = self.get_animation_speed();
        let elapsed    = current_tick.saturating_sub(start_tick) as f32 * tick_ms * speed;
        self.animations_in_play.retain(|name| {
            match skel.animations.get(name) {
                Some(anim) => anim.duration <= 0.0 || elapsed < anim.duration,
                None => false,
            }
        });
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
        let hx = (dx * 0.5).sin(); let cx = (dx * 0.5).cos();
        let hy = (dy * 0.5).sin(); let cy = (dy * 0.5).cos();
        let hz = (dz * 0.5).sin(); let cz = (dz * 0.5).cos();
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
        let (anim_name, is_once) = match (
            self.animations_in_play.first(),
            self.properties.get("default_animation"),
        ) {
            (Some(n), _)    => (n.clone(), true),
            (None, Some(d)) => (d.clone(), false),
            (None, None)    => return 0.0,
        };
        let skel = match self.Get_skeleton() { Some(s) => s, None => return 0.0 };
        let anim = match skel.animations.get(&anim_name) { Some(a) => a, None => return 0.0 };
        let elapsed = current_tick.saturating_sub(self.get_animation_start_tick()) as f32 * tick_ms * self.get_animation_speed();
        if anim.duration <= 0.0 { return 0.0; }
        if is_once { elapsed.min(anim.duration) } else { elapsed % anim.duration }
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
        let anim_name: Option<String> = self.animations_in_play.first()
            .or(self.properties.get("default_animation")).cloned();
        let base = if let Some(name) = anim_name {
            if let Some(anim) = skel.animations.get(&name) {
                if let Some(tr) = anim.tracks.get(&idx) {
                    gltf_parser::eval_translation(&tr.translation, time, bone.translation)
                } else { bone.translation }
            } else { bone.translation }
        } else { bone.translation };
        let off = self.get_translation_offsets().get(&idx).copied().unwrap_or([0.0; 3]);
        Some([base[0] + off[0], base[1] + off[1], base[2] + off[2]])
    }

    pub fn Get_bone_local_rotation(&self, bone_name: &str) -> Option<[f32; 4]> {
        let skel = self.Get_skeleton()?;
        let idx = skel.bones.iter().position(|b| b.name == bone_name)?;
        let bone = &skel.bones[idx];
        let time = self.Get_current_animation_time();
        let anim_name: Option<String> = self.animations_in_play.first()
            .or(self.properties.get("default_animation")).cloned();
        let base = if let Some(name) = anim_name {
            if let Some(anim) = skel.animations.get(&name) {
                if let Some(tr) = anim.tracks.get(&idx) {
                    gltf_parser::eval_rotation(&tr.rotation, time, bone.rotation)
                } else { bone.rotation }
            } else { bone.rotation }
        } else { bone.rotation };
        if let Some(off) = self.get_rotation_offsets().get(&idx) {
            Some(gltf_parser::quat_mul(base, *off))
        } else {
            Some(base)
        }
    }

    pub fn compute_pose(&self) -> (Vec<[[f32; 4]; 4]>, Vec<[[f32; 4]; 4]>) {
        let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32 / 1000.0;
        self.compute_pose_at(tick_system::Get_current_tick(), tick_ms)
    }

    pub fn compute_pose_at(&self, current_tick: u128, tick_ms: f32) -> (Vec<[[f32; 4]; 4]>, Vec<[[f32; 4]; 4]>) {
        let skel = match self.Get_skeleton() { Some(s) => s, None => return (Vec::new(), Vec::new()) };
        let n = skel.bones.len();
        if n == 0 { return (Vec::new(), Vec::new()); }
        let trans_offsets = self.get_translation_offsets();
        let rot_offsets = self.get_rotation_offsets();
        let start_tick = self.get_animation_start_tick();
        let speed = self.get_animation_speed();
        let mut active: Vec<(String, bool)> = self.animations_in_play.iter()
            .map(|n| (n.clone(), true))
            .collect();
        if active.is_empty() {
            if let Some(d) = self.properties.get("default_animation") {
                active.push((d.clone(), false));
            }
        }
        let times: Vec<f32> = active.iter().map(|(name, is_once)| {
            if let Some(anim) = skel.animations.get(name) {
                let elapsed = current_tick.saturating_sub(start_tick) as f32 * tick_ms * speed;
                if anim.duration <= 0.0 { 0.0 }
                else if *is_once { elapsed.min(anim.duration) }
                else { elapsed % anim.duration }
            } else { 0.0 }
        }).collect();
        let mut local = vec![gltf_parser::mat4_identity(); n];
        for i in 0..n {
            let bone = &skel.bones[i];
            let mut sum_t = [0.0f32; 3];
            let mut sum_s = [0.0f32; 3];
            let mut weight_count = 0usize;
            let mut base_r = bone.rotation;
            for (k, (name, is_once)) in active.iter().enumerate() {
                let anim = match skel.animations.get(name) { Some(a) => a, None => continue };
                let at = times[k];
                if let Some(tr) = anim.tracks.get(&i) {
                    let t = gltf_parser::eval_translation(&tr.translation, at, bone.translation);
                    let s = gltf_parser::eval_scale(&tr.scale, at, bone.scale);
                    let r = gltf_parser::eval_rotation(&tr.rotation, at, bone.rotation);
                    sum_t[0] += t[0]; sum_t[1] += t[1]; sum_t[2] += t[2];
                    sum_s[0] += s[0]; sum_s[1] += s[1]; sum_s[2] += s[2];
                    if weight_count == 0 { base_r = r; }
                    else { base_r = gltf_parser::quat_slerp(base_r, r, 1.0 / (weight_count as f32 + 1.0)); }
                    weight_count += 1;
                }
            }
            let (mut t, mut r, s) = if weight_count > 0 {
                let wc = weight_count as f32;
                ([sum_t[0] / wc, sum_t[1] / wc, sum_t[2] / wc], base_r, [sum_s[0] / wc, sum_s[1] / wc, sum_s[2] / wc])
            } else {
                (bone.translation, bone.rotation, bone.scale)
            };
            if let Some(off) = trans_offsets.get(&i) { t[0] += off[0]; t[1] += off[1]; t[2] += off[2]; }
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
        let skel = self.Get_skeleton()?;
        let idx = skel.bones.iter().position(|b| b.name == bone_name)?;
        let (_, world) = self.compute_pose();
        world.get(idx).copied()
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
            Some([(m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s, (m[0][2] - m[2][0]) / s])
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
    let mut buf: Vec<render_triangle> = Vec::new();
    for obj in queue.iter_mut() {
        let n_tris = obj.vertices.len() / 9;
        if n_tris == 0 { obj.baked = None; continue; }
        let tex   = obj.properties.get("texture").and_then(|p| load_texture(p));
        let props = Arc::new(obj.properties.clone());
        let uvs   = obj.get_uvs();
        let ji    = obj.get_joint_indices();
        let jw    = obj.get_joint_weights();
        let alpha_test = obj.properties.get("alpha_test").and_then(|s| s.parse().ok()).unwrap_or(0u8);
        let has_skin = obj.Get_skeleton().map(|s| !s.bones.is_empty()).unwrap_or(false);
        let mut mn = [f32::INFINITY; 3];
        let mut mx = [f32::NEG_INFINITY; 3];
        for v in obj.vertices.chunks_exact(3) {
            for k in 0..3 {
                if v[k] < mn[k] { mn[k] = v[k]; }
                if v[k] > mx[k] { mx[k] = v[k]; }
            }
        }
        let c = [(mn[0]+mx[0])*0.5, (mn[1]+mx[1])*0.5, (mn[2]+mx[2])*0.5];
        let r = 0.5 * ((mx[0]-mn[0]).powi(2) + (mx[1]-mn[1]).powi(2) + (mx[2]-mn[2]).powi(2)).sqrt();
        let offset = buf.len();
        for t in 0..n_tris {
            let uv_base = t * 6;
            let tri_uvs = if uvs.len() >= uv_base + 6 {
                [uvs[uv_base], uvs[uv_base+1], uvs[uv_base+2], uvs[uv_base+3], uvs[uv_base+4], uvs[uv_base+5]]
            } else { [0.0; 6] };
            buf.push(render_triangle {
                vertices: [0.0; 9],  uvs: tri_uvs, texture: tex.clone(),
                RGBA_color: obj.RGBA_color, alpha_test,
                properties: Arc::clone(&props), light_rgb: [255, 255, 255],
            });
        }
        obj.baked = Some(Baked_dynamic {
            uvs, joint_indices: ji, joint_weights: jw,
            base_vertices: obj.vertices.clone(), texture: tex, props,
            alpha_test, has_skin,
            sphere_center_local: c, sphere_radius: r,
            tri_count: n_tris, buffer_offset: offset, last_rgba: [0, 0, 0, 0],
        });
        obj.last_signature = 0;
    }
    *DYNAMIC_TRIS.lock().unwrap() = buf;
}

pub struct CameraBasis {
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub forward: [f32; 3],
    pub position: [f32; 3],
}

pub fn compute_camera_basis() -> CameraBasis {
    let cam = super::Camera.lock().unwrap();
    let position = [cam.camera_x, cam.camera_y, cam.camera_z];
    let yaw = cam.camera_yaw.to_radians();
    let pitch = cam.camera_pitch.to_radians();
    let roll = cam.camera_roll.to_radians();
    drop(cam);
    let forward = [
        -pitch.cos() * yaw.sin(),
        pitch.sin(),
        -pitch.cos() * yaw.cos(),
    ];
    let right_base = [yaw.cos(), 0.0, -yaw.sin()];
    let up_base = cross(right_base, forward);
    let (right, up) = if roll.abs() > 1e-6 {
        let cr = roll.cos();
        let sr = roll.sin();
        (
            [
                right_base[0] * cr + up_base[0] * sr,
                right_base[1] * cr + up_base[1] * sr,
                right_base[2] * cr + up_base[2] * sr,
            ],
            [
                up_base[0] * cr - right_base[0] * sr,
                up_base[1] * cr - right_base[1] * sr,
                up_base[2] * cr - right_base[2] * sr,
            ],
        )
    } else {
        (right_base, up_base)
    };
    CameraBasis {
        right,
        up,
        forward,
        position,
    }
}

pub fn to_view_space(p: [f32; 3], basis: &CameraBasis) -> [f32; 3] {
    let v = sub(p, basis.position);
    [dot(v, basis.right), dot(v, basis.up), -dot(v, basis.forward)]
}

pub fn sphere_in_frustum(c: [f32; 3], r: f32, near: f32, tan_h: f32, tan_v: f32) -> bool {
    let depth = -c[2];
    if depth + r < near { return false; }
    let z = depth + r;
    if c[0] - r > z * tan_h { return false; }
    if c[0] + r < -z * tan_h { return false; }
    if c[1] - r > z * tan_v { return false; }
    if c[1] + r < -z * tan_v { return false; }
    true
}

pub fn tri_outside_frustum(v0: [f32; 3], v1: [f32; 3], v2: [f32; 3], near: f32, tan_h: f32, tan_v: f32) -> bool {
    let d0 = -v0[2];
    let d1 = -v1[2];
    let d2 = -v2[2];
    if d0 < near && d1 < near && d2 < near { return true; }
    if v0[0] > d0*tan_h && v1[0] > d1*tan_h && v2[0] > d2*tan_h { return true; }
    if v0[0] < -d0*tan_h && v1[0] < -d1*tan_h && v2[0] < -d2*tan_h { return true; }
    if v0[1] > d0*tan_v && v1[1] > d1*tan_v && v2[1] > d2*tan_v { return true; }
    if v0[1] < -d0*tan_v && v1[1] < -d1*tan_v && v2[1] < -d2*tan_v { return true; }
    false
}

fn intersect_near(a: [f32; 3], b: [f32; 3], uva: [f32; 2], uvb: [f32; 2], near: f32) -> ([f32; 3], [f32; 2]) {
    let da = -a[2];
    let db = -b[2];
    let t = (near - da) / (db - da);
    ([a[0] + t*(b[0]-a[0]), a[1] + t*(b[1]-a[1]), -near],
     [uva[0] + t*(uvb[0]-uva[0]), uva[1] + t*(uvb[1]-uva[1])])
}

fn clip_near_arr(tri: &[([f32; 3], [f32; 2]); 3], near: f32, out: &mut [([f32; 3], [f32; 2]); 4]) -> usize {
    let mut n = 0usize;
    for i in 0..3 {
        let (a, uva) = tri[i];
        let (b, uvb) = tri[(i + 1) % 3];
        let a_in = -a[2] > near;
        let b_in = -b[2] > near;
        if b_in {
            if !a_in { out[n] = intersect_near(a, b, uva, uvb, near); n += 1; }
            out[n] = (b, uvb); n += 1;
        } else if a_in {
            out[n] = intersect_near(a, b, uva, uvb, near); n += 1;
        }
    }
    n
}

fn project(v: [f32; 3], focal: f32, width: f32, height: f32) -> ([f32; 2], f32) {
    let inv_z = 1.0 / (-v[2]);
    ([width*0.5 + v[0]*inv_z*focal, height*0.5 - v[1]*inv_z*focal], inv_z)
}

#[allow(clippy::too_many_arguments)]
fn rasterize_triangle(
    v0: [f32; 3], v1: [f32; 3], v2: [f32; 3],
    uv0: [f32; 2], uv1: [f32; 2], uv2: [f32; 2],
    texture: Option<&Texture>,
    focal: f32, width: usize, height: usize,
    row_offset: usize,
    screen_chunk: &mut [Vec<super::Pixel_structure>],
    zbuf_chunk: &mut [Vec<f32>],
    rgba: [u8; 4],
    light_rgb: [u8; 3],
    alpha_test: u8,
    cull_backfaces: bool,
) {
    let (s0, iz0) = project(v0, focal, width as f32, height as f32);
    let (s1, iz1) = project(v1, focal, width as f32, height as f32);
    let (s2, iz2) = project(v2, focal, width as f32, height as f32);
    let area2 = (s1[0]-s0[0])*(s2[1]-s0[1]) - (s2[0]-s0[0])*(s1[1]-s0[1]);
    if area2.abs() < 1e-6 { return; }
    if cull_backfaces && area2 < 0.0 { return; }
    let chunk_h = screen_chunk.len() as i32;
    let ro = row_offset as i32;
    let min_x = s0[0].min(s1[0]).min(s2[0]).max(0.0).floor() as i32;
    let max_x = s0[0].max(s1[0]).max(s2[0]).min((width-1) as f32).ceil() as i32;
    let min_y = s0[1].min(s1[1]).min(s2[1]).max(0.0).floor() as i32;
    let max_y = s0[1].max(s1[1]).max(s2[1]).min((height-1) as f32).ceil() as i32;
    let min_yr = min_y.max(ro);
    let max_yr = max_y.min(ro + chunk_h - 1);
    if min_x > max_x || min_yr > max_yr { return; }
    let a12 = s2[0]-s1[0]; let b12 = s2[1]-s1[1];
    let a20 = s0[0]-s2[0]; let b20 = s0[1]-s2[1];
    let a01 = s1[0]-s0[0]; let b01 = s1[1]-s0[1];
    let de12_dx = -b12; let de20_dx = -b20; let de01_dx = -b01;
    let inv_area2 = 1.0 / area2;
    let d_inv_z_dx = (de12_dx*iz0 + de20_dx*iz1 + de01_dx*iz2) * inv_area2;
    let u0z = uv0[0]*iz0; let v0z = uv0[1]*iz0;
    let u1z = uv1[0]*iz1; let v1z = uv1[1]*iz1;
    let u2z = uv2[0]*iz2; let v2z = uv2[1]*iz2;
    let d_uz_dx = (de12_dx*u0z + de20_dx*u1z + de01_dx*u2z) * inv_area2;
    let d_vz_dx = (de12_dx*v0z + de20_dx*v1z + de01_dx*v2z) * inv_area2;
    let px_start = min_x as f32 + 0.5;
    let want_positive = area2 > 0.0;
    let (tw_i, th_i, tex_w, pixels): (i32, i32, usize, Option<&[[u8; 4]]>) = match texture {
        Some(t) => (t.width as i32, t.height as i32, t.width, Some(t.pixels.as_slice())),
        None    => (0, 0, 0, None),
    };
    for py in min_yr..=max_yr {
        let py_local = (py - ro) as usize;
        let fy = py as f32 + 0.5;
        let mut e12 = a12*(fy - s1[1]) - b12*(px_start - s1[0]);
        let mut e20 = a20*(fy - s2[1]) - b20*(px_start - s2[0]);
        let mut e01 = a01*(fy - s0[1]) - b01*(px_start - s0[0]);
        let mut inv_z = (e12*iz0 + e20*iz1 + e01*iz2) * inv_area2;
        let mut uz = (e12*u0z + e20*u1z + e01*u2z) * inv_area2;
        let mut vz = (e12*v0z + e20*v1z + e01*v2z) * inv_area2;
        let row_screen = &mut screen_chunk[py_local];
        let row_zbuf = &mut zbuf_chunk[py_local];
        let mut u = if inv_z > 0.0 { uz * (1.0 / inv_z) } else { 0.0 };
        let mut v = if inv_z > 0.0 { vz * (1.0 / inv_z) } else { 0.0 };
        let mut step = 16;
        let mut d_u_affine = 0.0;
        let mut d_v_affine = 0.0;
        let inv_z_target = inv_z + d_inv_z_dx * 16.0;
        let uz_target = uz + d_uz_dx * 16.0;
        let vz_target = vz + d_vz_dx * 16.0;
        if inv_z_target > 0.0 {
            let u_target = uz_target * (1.0 / inv_z_target);
            let v_target = vz_target * (1.0 / inv_z_target);
            d_u_affine = (u_target - u) / 16.0;
            d_v_affine = (v_target - v) / 16.0;
        }
        for px in min_x..=max_x {
            let inside = if want_positive { e12 >= 0.0 && e20 >= 0.0 && e01 >= 0.0 }
            else { e12 <= 0.0 && e20 <= 0.0 && e01 <= 0.0 };
            if inside {
                let ux = px as usize;
                if inv_z > row_zbuf[ux] {
                    let (src_rgb, src_a) = if let Some(pxs) = pixels {
                        let mut tx = (u * tw_i as f32) as i32;
                        let mut ty = (v * th_i as f32) as i32;
                        tx %= tw_i; if tx < 0 { tx += tw_i; }
                        ty %= th_i; if ty < 0 { ty += th_i; }
                        let t = pxs[ty as usize * tex_w + tx as usize];
                        let a = (t[3] as u16 * rgba[3] as u16 / 255) as u8;
                        let r8 = (t[0] as u32 * rgba[0] as u32 / 255) as u8;
                        let g8 = (t[1] as u32 * rgba[1] as u32 / 255) as u8;
                        let b8 = (t[2] as u32 * rgba[2] as u32 / 255) as u8;
                        let r_final = (r8 as u32 * light_rgb[0] as u32 / 255) as u8;
                        let g_final = (g8 as u32 * light_rgb[1] as u32 / 255) as u8;
                        let b_final = (b8 as u32 * light_rgb[2] as u32 / 255) as u8;
                        ([r_final, g_final, b_final], a)
                    } else {
                        let r_final = (rgba[0] as u32 * light_rgb[0] as u32 / 255) as u8;
                        let g_final = (rgba[1] as u32 * light_rgb[1] as u32 / 255) as u8;
                        let b_final = (rgba[2] as u32 * light_rgb[2] as u32 / 255) as u8;
                        ([r_final, g_final, b_final], rgba[3])
                    };
                    if src_a == 255 {
                        row_zbuf[ux] = inv_z;
                        row_screen[ux].color = src_rgb;
                    } else if src_a > 0 {
                        if alpha_test > 0 {
                            if src_a >= alpha_test { row_screen[ux].color = src_rgb; }
                        } else {
                            let a = src_a as u32;
                            let ia = 255 - a;
                            let dst = row_screen[ux].color;
                            row_screen[ux].color = [
                                ((src_rgb[0] as u32 * a + dst[0] as u32 * ia) / 255) as u8,
                                ((src_rgb[1] as u32 * a + dst[1] as u32 * ia) / 255) as u8,
                                ((src_rgb[2] as u32 * a + dst[2] as u32 * ia) / 255) as u8,
                            ];
                        }
                    }
                }
            }
            e12 += de12_dx; e20 += de20_dx; e01 += de01_dx;
            inv_z += d_inv_z_dx; uz += d_uz_dx; vz += d_vz_dx;
            step -= 1;
            if step == 0 {
                if inv_z > 0.0 {
                    u = uz * (1.0 / inv_z);
                    v = vz * (1.0 / inv_z);
                    let inv_z_target = inv_z + d_inv_z_dx * 16.0;
                    let uz_target = uz + d_uz_dx * 16.0;
                    let vz_target = vz + d_vz_dx * 16.0;
                    if inv_z_target > 0.0 {
                        let u_target = uz_target * (1.0 / inv_z_target);
                        let v_target = vz_target * (1.0 / inv_z_target);
                        d_u_affine = (u_target - u) / 16.0;
                        d_v_affine = (v_target - v) / 16.0;
                    }
                }
                step = 16;
            } else { u += d_u_affine; v += d_v_affine; }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_render_triangle(
    tri: &render_triangle,
    basis: &CameraBasis,
    focal: f32, width: usize, height: usize,
    row_offset: usize,
    screen_chunk: &mut [Vec<super::Pixel_structure>],
    zbuf_chunk: &mut [Vec<f32>],
    near_plane: f32, tan_h: f32, tan_v: f32,
    cull_backfaces: bool,
    bsp_root: Option<&BspNode>,
) {
    let verts = [
        [tri.vertices[0], tri.vertices[1], tri.vertices[2]],
        [tri.vertices[3], tri.vertices[4], tri.vertices[5]],
        [tri.vertices[6], tri.vertices[7], tri.vertices[8]],
    ];
    let uvs = [
        [tri.uvs[0], tri.uvs[1]],
        [tri.uvs[2], tri.uvs[3]],
        [tri.uvs[4], tri.uvs[5]],
    ];
    let rgba = tri.RGBA_color;
    let v0 = to_view_space(verts[0], basis);
    let v1 = to_view_space(verts[1], basis);
    let v2 = to_view_space(verts[2], basis);
    if tri_outside_frustum(v0, v1, v2, near_plane, tan_h, tan_v) { return; }
    let cx = (verts[0][0] + verts[1][0] + verts[2][0]) / 3.0;
    let cy = (verts[0][1] + verts[1][1] + verts[2][1]) / 3.0;
    let cz = (verts[0][2] + verts[1][2] + verts[2][2]) / 3.0;
    let e1 = sub(verts[1], verts[0]);
    let e2 = sub(verts[2], verts[0]);
    let n_raw = cross(e1, e2);
    let len_sq = dot(n_raw, n_raw);
    let normal = if len_sq > 1e-12 {
        let len = len_sq.sqrt();
        [n_raw[0]/len, n_raw[1]/len, n_raw[2]/len]
    } else { [0.0, 1.0, 0.0] };
    let dyn_light = calculate_dynamic_light_at([cx, cy, cz], normal, bsp_root);
    let light_rgb = combine_light(tri.light_rgb, dyn_light);
    let mut clipped = [([0.0f32; 3], [0.0f32; 2]); 4];
    let n = clip_near_arr(&[(v0, uvs[0]), (v1, uvs[1]), (v2, uvs[2])], near_plane, &mut clipped);
    if n < 3 { return; }
    let tex = tri.texture.as_deref();
    for i in 1..n - 1 {
        rasterize_triangle(
            clipped[0].0, clipped[i].0, clipped[i + 1].0,
            clipped[0].1, clipped[i].1, clipped[i + 1].1,
            tex, focal, width, height, row_offset,
            screen_chunk, zbuf_chunk, rgba, light_rgb, tri.alpha_test, cull_backfaces,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_node(
    node: &BspNode,
    basis: &CameraBasis,
    focal: f32, width: usize, height: usize,
    row_offset: usize,
    screen_chunk: &mut [Vec<super::Pixel_structure>],
    zbuf_chunk: &mut [Vec<f32>],
    near_plane: f32, tan_h: f32, tan_v: f32,
    cull_backfaces: bool,
    bsp_root: Option<&BspNode>,
) {
    let b = match node {
        BspNode::Leaf { bounds, .. } => bounds,
        BspNode::Internal { bounds, .. } => bounds,
    };
    let world_c = [(b.min[0]+b.max[0])*0.5, (b.min[1]+b.max[1])*0.5, (b.min[2]+b.max[2])*0.5];
    let radius = 0.5 * ((b.max[0]-b.min[0]).powi(2) + (b.max[1]-b.min[1]).powi(2) + (b.max[2]-b.min[2]).powi(2)).sqrt();
    if !sphere_in_frustum(to_view_space(world_c, basis), radius, near_plane, tan_h, tan_v) { return; }
    match node {
        BspNode::Leaf { triangles, .. } => {
            for t in triangles {
                draw_render_triangle(t, basis, focal, width, height, row_offset, screen_chunk, zbuf_chunk, near_plane, tan_h, tan_v, cull_backfaces, bsp_root);
            }
        }
        BspNode::Internal { plane, coplanar, front, back, .. } => {
            let d = signed_distance(basis.position, plane);
            if d > 0.0 {
                render_node(back, basis, focal, width, height, row_offset, screen_chunk, zbuf_chunk, near_plane, tan_h, tan_v, cull_backfaces, bsp_root);
                for t in coplanar { draw_render_triangle(t, basis, focal, width, height, row_offset, screen_chunk, zbuf_chunk, near_plane, tan_h, tan_v, cull_backfaces, bsp_root); }
                render_node(front, basis, focal, width, height, row_offset, screen_chunk, zbuf_chunk, near_plane, tan_h, tan_v, cull_backfaces, bsp_root);
            } else {
                render_node(front, basis, focal, width, height, row_offset, screen_chunk, zbuf_chunk, near_plane, tan_h, tan_v, cull_backfaces, bsp_root);
                for t in coplanar { draw_render_triangle(t, basis, focal, width, height, row_offset, screen_chunk, zbuf_chunk, near_plane, tan_h, tan_v, cull_backfaces, bsp_root); }
                render_node(back, basis, focal, width, height, row_offset, screen_chunk, zbuf_chunk, near_plane, tan_h, tan_v, cull_backfaces, bsp_root);
            }
        }
    }
}

pub const MAX_GPU_LIGHTS: usize = 64;
pub const LIGHT_VOXEL_SIZE: f32 = 0.29;

#[derive(Clone, Copy)]
pub struct Gpu_light {
    pub pos_power: [f32; 4],
    pub color_cone: [f32; 4],
    pub dir_flags: [f32; 4],
}

pub fn Collect_gpu_lights() -> (Vec<Gpu_light>, [f32; 3]) {
    let mut src = super::Static_light.lock().unwrap().clone();
    src.extend(super::Light_queue.lock().unwrap().iter().cloned());

    let ambient = {
        let cam = super::Camera.lock().unwrap();
        cam.ambient_light
    };

    let mut lights = Vec::with_capacity(src.len());

    for l in &src {
        let pitch = l.light_pitch.to_radians();
        let yaw = l.light_yaw.to_radians();
        let dir = [
            -pitch.cos() * yaw.sin(),
            pitch.sin(),
            -pitch.cos() * yaw.cos(),
        ];
        let is_spot = l.light_cone_angle > 0.0 && l.light_cone_angle < 360.0;
        let cos_cone = if is_spot {
            l.light_cone_angle.to_radians().cos()
        } else {
            -1.0
        };

        lights.push(Gpu_light {
            pos_power: [l.light_x, l.light_y, l.light_z, l.light_power],
            color_cone: [
                l.light_RGB_color[0] as f32 / 255.0,
                l.light_RGB_color[1] as f32 / 255.0,
                l.light_RGB_color[2] as f32 / 255.0,
                cos_cone,
            ],
            dir_flags: [
                dir[0],
                dir[1],
                dir[2],
                if is_spot { 1.0 } else { 0.0 },
            ],
        });
    }

    (
        lights,
        [
            ambient[0] as f32 / 255.0,
            ambient[1] as f32 / 255.0,
            ambient[2] as f32 / 255.0,
        ],
    )
}

fn compute_signature(obj: &Dynamic_components) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;

    for v in [obj.x, obj.y, obj.z, obj.pitch, obj.yaw, obj.roll] {
        h ^= v.to_bits() as u64;
        h = h.wrapping_mul(0x100000001b3);
    }

    h ^= u32::from_le_bytes(obj.RGBA_color) as u64;
    h = h.wrapping_mul(0x100000001b3);

    h ^= USE_OPENGL.load(Ordering::Relaxed) as u64;
    h = h.wrapping_mul(0x100000001b3);

    h
}

fn transform_object_into_buffer(
    obj: &Dynamic_components,
    buf: &mut [render_triangle],
    tick: u128,
    tick_ms: f32,
) {
    let baked = match &obj.baked {
        Some(b) => b,
        None => return,
    };

    let gpu_lighting = USE_OPENGL.load(Ordering::Relaxed);

    let (skin_mats, has_skin) = if baked.has_skin {
        match obj.Get_skeleton() {
            Some(s) if !s.bones.is_empty() => {
                let (_, world) = obj.compute_pose_at(tick, tick_ms);
                let m: Vec<[[f32; 4]; 4]> = (0..s.bones.len())
                    .map(|i| gltf_parser::mat4_mul(world[i], s.bones[i].inverse_bind))
                    .collect();
                (m, true)
            }
            _ => (Vec::new(), false),
        }
    } else {
        (Vec::new(), false)
    };

    let has_rot = obj.pitch != 0.0 || obj.yaw != 0.0 || obj.roll != 0.0;
    let rot_mat = if has_rot {
        Some(rotation_matrix(obj.pitch, obj.yaw, obj.roll))
    } else {
        None
    };

    let verts_src = &baked.base_vertices;
    let ji = &baked.joint_indices;
    let jw = &baked.joint_weights;
    let range_start = baked.buffer_offset;
    let range_end = range_start + baked.tri_count;
    let rgba = obj.RGBA_color;

    let light_rgb = if gpu_lighting {
        [255, 255, 255]
    } else {
        let static_light = get_static_light_at([obj.x, obj.y, obj.z]);
        let dyn_light =
            calculate_dynamic_light_at([obj.x, obj.y, obj.z], [0.0, 1.0, 0.0], None);
        combine_light(static_light, dyn_light)
    };

    for (local_t, tri) in buf[range_start..range_end].iter_mut().enumerate() {
        let base = local_t * 9;

        for v in 0..3 {
            let vi = local_t * 3 + v;
            let px = verts_src[base + v * 3];
            let py = verts_src[base + v * 3 + 1];
            let pz = verts_src[base + v * 3 + 2];

            let (sx, sy, sz) = if has_skin && vi < ji.len() && vi < jw.len() {
                let idx = &ji[vi];
                let w = &jw[vi];
                let mut acc = [0.0f32; 3];

                for k in 0..4 {
                    let wk = w[k];
                    if wk <= 0.0 {
                        continue;
                    }

                    let joint = idx[k] as usize;
                    if joint >= skin_mats.len() {
                        continue;
                    }

                    let p = gltf_parser::mat4_apply(skin_mats[joint], [px, py, pz]);
                    acc[0] += p[0] * wk;
                    acc[1] += p[1] * wk;
                    acc[2] += p[2] * wk;
                }

                (acc[0], acc[1], acc[2])
            } else {
                (px, py, pz)
            };

            let (rx, ry, rz) = if let Some(rm) = &rot_mat {
                let r = apply_rotation(rm, [sx, sy, sz]);
                (r[0], r[1], r[2])
            } else {
                (sx, sy, sz)
            };

            tri.vertices[v * 3] = rx + obj.x;
            tri.vertices[v * 3 + 1] = ry + obj.y;
            tri.vertices[v * 3 + 2] = rz + obj.z;
        }

        tri.RGBA_color = [
            (rgba[0] as u32 * light_rgb[0] as u32 / 255) as u8,
            (rgba[1] as u32 * light_rgb[1] as u32 / 255) as u8,
            (rgba[2] as u32 * light_rgb[2] as u32 / 255) as u8,
            rgba[3],
        ];
    }
}

pub fn update_dynamic_visible(basis: &CameraBasis, near: f32, tan_h: f32, tan_v: f32) -> Vec<(usize, usize)> {
    let mut queue = Draw_queue.lock().unwrap();
    let mut buf   = DYNAMIC_TRIS.lock().unwrap();
    let tick = tick_system::Get_current_tick();
    let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32 / 1000.0;
    let mut ranges = Vec::with_capacity(queue.len());
    for obj in queue.iter_mut() {
        obj.update_animations(tick, tick_ms);
        let baked = match &obj.baked { Some(b) => b, None => continue };
        let wc = [baked.sphere_center_local[0] + obj.x, baked.sphere_center_local[1] + obj.y, baked.sphere_center_local[2] + obj.z];
        let vc = to_view_space(wc, basis);
        if !sphere_in_frustum(vc, baked.sphere_radius, near, tan_h, tan_v) { continue; }
        let start = baked.buffer_offset;
        let end = start + baked.tri_count;
        let sig = compute_signature(obj);
        let needs = object_is_animated(obj) || sig != obj.last_signature;
        if !needs { ranges.push((start, end)); continue; }
        transform_object_into_buffer(obj, &mut buf, tick, tick_ms);
        obj.last_signature = sig;
        if let Some(b) = &mut obj.baked { b.last_rgba = obj.RGBA_color; }
        ranges.push((start, end));
    }
    ranges
}

fn ray_sphere_t(o: [f32; 3], d: [f32; 3], c: [f32; 3], r: f32) -> Option<f32> {
    let m = sub(o, c);
    let a = dot(d, d);
    if a < 1e-12 { return None; }
    let b = dot(m, d);
    let cc = dot(m, m) - r * r;
    let disc = b * b - a * cc;
    if disc < 0.0 { return None; }
    let s = disc.sqrt();
    let t0 = (-b - s) / a;
    if t0 > 1e-4 { return Some(t0); }
    let t1 = (-b + s) / a;
    if t1 > 1e-4 { Some(t1) } else { None }
}

pub fn Raycast_dynamic(origin: [f32; 3], dir: [f32; 3]) -> Option<(f32, [f32; 3], [f32; 3])> {
    let mut queue = Draw_queue.lock().unwrap();
    let mut buf   = DYNAMIC_TRIS.lock().unwrap();
    let tick = tick_system::Get_current_tick();
    let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32 / 1000.0;
    let mut best_t: f32 = f32::INFINITY;
    let mut best_hit: Option<([f32; 3], [f32; 3])> = None;
    for obj in queue.iter_mut() {
        obj.update_animations(tick, tick_ms);
        let (wc, radius, offset, count) = match obj.baked.as_ref() {
            Some(b) => (
                [b.sphere_center_local[0] + obj.x, b.sphere_center_local[1] + obj.y, b.sphere_center_local[2] + obj.z],
                b.sphere_radius, b.buffer_offset, b.tri_count,
            ),
            None => continue,
        };
        let hit_t = match ray_sphere_t(origin, dir, wc, radius) { Some(t) => t, None => continue };
        if hit_t >= best_t { continue; }
        let sig = compute_signature(obj);
        let needs = object_is_animated(obj) || sig != obj.last_signature;
        if needs {
            transform_object_into_buffer(obj, &mut buf, tick, tick_ms);
            obj.last_signature = sig;
            if let Some(b) = &mut obj.baked { b.last_rgba = obj.RGBA_color; }
        }
        for tri in &buf[offset..offset + count] {
            let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
            let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
            let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
            let e1 = sub(p1, p0);
            let e2 = sub(p2, p0);
            let h = cross(dir, e2);
            let a = dot(e1, h);
            if a.abs() < 1e-8 { continue; }
            let f = 1.0 / a;
            let s = sub(origin, p0);
            let u = f * dot(s, h);
            if !(0.0..=1.0).contains(&u) { continue; }
            let q = cross(s, e1);
            let v = f * dot(dir, q);
            if v < 0.0 || u + v > 1.0 { continue; }
            let t = f * dot(e2, q);
            if t > 1e-4 && t < best_t {
                best_t = t;
                let nrm = cross(e1, e2);
                let len = (nrm[0]*nrm[0] + nrm[1]*nrm[1] + nrm[2]*nrm[2]).sqrt();
                let normal = if len > 1e-8 { [nrm[0]/len, nrm[1]/len, nrm[2]/len] } else { [0.0, 1.0, 0.0] };
                let hp = [origin[0] + dir[0]*t, origin[1] + dir[1]*t, origin[2] + dir[2]*t];
                best_hit = Some((hp, normal));
            }
        }
    }
    best_hit.map(|(p, n)| (best_t, p, n))
}

pub fn init_render(width: usize, height: usize, num_threads: usize) {
    {
        let mut zbuf = Z_BUFFER.lock().unwrap();
        *zbuf = vec![vec![0.0f32; width]; height];
    }
    RENDER_THREADS.store(num_threads.max(1), Ordering::Relaxed);
}

pub fn Render_frame() {
    if USE_OPENGL.load(Ordering::Relaxed) {
        render_opengl::Render_frame();
        return;
    }
    let empty_color = super::Empty_pixel.lock().unwrap().color;
    let basis = compute_camera_basis();
    let fov_v_rad = {
        let cam = super::Camera.lock().unwrap();
        (cam.camera_fov as f32).to_radians()
    };
    let (near_plane, cull_backfaces) = {
        let s = Engine_settings.lock().unwrap();
        (s.near_plane, s.cull_backfaces)
    };
    let mut screen = super::Screen.lock().unwrap();
    let mut zbuf = Z_BUFFER.lock().unwrap();
    let height = screen.len();
    let width = if height > 0 { screen[0].len() } else { 0 };
    if width == 0 || height == 0 { return; }
    if zbuf.len() != height || zbuf[0].len() != width {
        *zbuf = vec![vec![0.0f32; width]; height];
    }
    let focal = (height as f32 * 0.5) / (fov_v_rad * 0.5).tan();
    if !focal.is_finite() || focal <= 0.0 { return; }
    let tan_h = (width as f32 * 0.5) / focal;
    let tan_v = (height as f32 * 0.5) / focal;
    let ranges = update_dynamic_visible(&basis, near_plane, tan_h, tan_v);
    let dyn_buf = DYNAMIC_TRIS.lock().unwrap();
    let bsp_guard = BSP_ROOT.lock().unwrap();
    let root = match bsp_guard.as_ref() { Some(b) => b.as_ref(), None => return };
    let sprays_guard = SPRAYS.lock().unwrap();
    let num_threads = RENDER_THREADS.load(Ordering::Relaxed).min(height).max(1);
    let chunk_size = (height + num_threads - 1) / num_threads;
    let screen_slice: &mut [Vec<super::Pixel_structure>] = &mut screen[..];
    let zbuf_slice: &mut [Vec<f32>] = &mut zbuf[..];
    std::thread::scope(|s| {
        let mut row_start = 0usize;
        for (scr, zb) in screen_slice.chunks_mut(chunk_size).zip(zbuf_slice.chunks_mut(chunk_size)) {
            let cur_start = row_start;
            row_start += scr.len();
            let root_ref = root;
            let basis_ref = &basis;
            let sprays_ref: &[spray] = &sprays_guard[..];
            let dyn_ref: &[render_triangle] = &dyn_buf[..];
            let ranges_ref = &ranges;
            s.spawn(move || {
                for row in scr.iter_mut() { for px in row.iter_mut() { px.color = empty_color; } }
                for row in zb.iter_mut() { for v in row.iter_mut() { *v = 0.0; } }
                for &(start, end) in ranges_ref {
                    for t in &dyn_ref[start..end] {
                        draw_render_triangle(t, basis_ref, focal, width, height, cur_start, scr, zb, near_plane, tan_h, tan_v, cull_backfaces, Some(root_ref));
                    }
                }
                render_node(root_ref, basis_ref, focal, width, height, cur_start, scr, zb, near_plane, tan_h, tan_v, cull_backfaces, Some(root_ref));
                for sp in sprays_ref {
                    for t in &sp.surface {
                        draw_render_triangle(t, basis_ref, focal, width, height, cur_start, scr, zb, near_plane, tan_h, tan_v, cull_backfaces, Some(root_ref));
                    }
                }
            });
        }
    });
}

fn collect_all_triangles(node: &BspNode, out: &mut Vec<render_triangle>) {
    match node {
        BspNode::Leaf { triangles, .. } => { out.extend(triangles.iter().cloned()); }
        BspNode::Internal { coplanar, front, back, .. } => {
            out.extend(coplanar.iter().cloned());
            collect_all_triangles(front, out);
            collect_all_triangles(back, out);
        }
    }
}

fn ray_aabb_t(origin: [f32; 3], dir: [f32; 3], b: &Aabb) -> Option<f32> {
    let mut tmin = f32::NEG_INFINITY;
    let mut tmax = f32::INFINITY;
    for i in 0..3 {
        if dir[i].abs() < 1e-12 {
            if origin[i] < b.min[i] || origin[i] > b.max[i] { return None; }
        } else {
            let inv_d = 1.0 / dir[i];
            let mut t0 = (b.min[i] - origin[i]) * inv_d;
            let mut t1 = (b.max[i] - origin[i]) * inv_d;
            if inv_d < 0.0 { std::mem::swap(&mut t0, &mut t1); }
            tmin = tmin.max(t0);
            tmax = tmax.min(t1);
            if tmin > tmax { return None; }
        }
    }
    if tmax < 0.0 { None } else { Some(tmin.max(0.0)) }
}

fn raycast_shadow_bsp(node: &BspNode, origin: [f32; 3], dir: [f32; 3], max_t: f32) -> f32 {
    match node {
        BspNode::Leaf { triangles, bounds, .. } => {
            match ray_aabb_t(origin, dir, bounds) {
                Some(t_enter) if t_enter < max_t => {},
                _ => return 1.0,
            }
            let mut transmission = 1.0f32;
            for tri in triangles {
                let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
                let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
                let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
                let e1 = sub(p1, p0);
                let e2 = sub(p2, p0);
                let h = cross(dir, e2);
                let a = dot(e1, h);
                if a.abs() < 1e-8 { continue; }
                let f = 1.0 / a;
                let s = sub(origin, p0);
                let u = f * dot(s, h);
                if !(0.0..=1.0).contains(&u) { continue; }
                let q = cross(s, e1);
                let v = f * dot(dir, q);
                if v < 0.0 || u + v > 1.0 { continue; }
                let t = f * dot(e2, q);
                if t > 1e-4 && t < max_t {
                    let alpha = tri.RGBA_color[3] as f32 / 255.0;
                    transmission *= 1.0 - alpha;
                    if transmission < 0.01 { return 0.0; }
                }
            }
            transmission
        }
        BspNode::Internal { plane, coplanar, front, back, bounds, .. } => {
            match ray_aabb_t(origin, dir, bounds) {
                Some(t_enter) if t_enter < max_t => {},
                _ => return 1.0,
            }
            let mut transmission = 1.0f32;
            for tri in coplanar {
                let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
                let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
                let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
                let e1 = sub(p1, p0);
                let e2 = sub(p2, p0);
                let h = cross(dir, e2);
                let a = dot(e1, h);
                if a.abs() < 1e-8 { continue; }
                let f = 1.0 / a;
                let s = sub(origin, p0);
                let u = f * dot(s, h);
                if !(0.0..=1.0).contains(&u) { continue; }
                let q = cross(s, e1);
                let v = f * dot(dir, q);
                if v < 0.0 || u + v > 1.0 { continue; }
                let t = f * dot(e2, q);
                if t > 1e-4 && t < max_t {
                    let alpha = tri.RGBA_color[3] as f32 / 255.0;
                    transmission *= 1.0 - alpha;
                    if transmission < 0.01 { return 0.0; }
                }
            }
            let d = signed_distance(origin, plane);
            let (first, second) = if d > 0.0 { (front.as_ref(), back.as_ref()) }
            else { (back.as_ref(), front.as_ref()) };
            transmission *= raycast_shadow_bsp(first, origin, dir, max_t);
            if transmission < 0.01 { return 0.0; }
            let denom = dot(dir, plane.normal);
            if denom.abs() > 1e-8 {
                let t_plane = -d / denom;
                if t_plane > 1e-4 && t_plane < max_t {
                    transmission *= raycast_shadow_bsp(second, origin, dir, max_t);
                }
            }
            transmission
        }
    }
}

fn raycast_shadow_list(origin: [f32; 3], dir: [f32; 3], max_t: f32, tris: &[render_triangle]) -> f32 {
    let mut transmission = 1.0f32;
    for tri in tris {
        let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
        let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
        let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
        let e1 = sub(p1, p0);
        let e2 = sub(p2, p0);
        let h = cross(dir, e2);
        let a = dot(e1, h);
        if a.abs() < 1e-8 { continue; }
        let f = 1.0 / a;
        let s = sub(origin, p0);
        let u = f * dot(s, h);
        if !(0.0..=1.0).contains(&u) { continue; }
        let q = cross(s, e1);
        let v = f * dot(dir, q);
        if v < 0.0 || u + v > 1.0 { continue; }
        let t = f * dot(e2, q);
        if t > 1e-4 && t < max_t {
            let alpha = tri.RGBA_color[3] as f32 / 255.0;
            transmission *= 1.0 - alpha;
            if transmission < 0.01 { return 0.0; }
        }
    }
    transmission
}

pub fn Bake_light() {
    let lights = super::Static_light.lock().unwrap().clone();
    let all_tris: Vec<render_triangle> = {
        let bsp_guard = BSP_ROOT.lock().unwrap();
        if let Some(root) = bsp_guard.as_ref() {
            let mut v = Vec::new();
            collect_all_triangles(root, &mut v);
            v
        } else { return; }
    };
    let mut bsp_guard = BSP_ROOT.lock().unwrap();
    if let Some(root) = bsp_guard.as_mut() {
        bake_light_node(root, &lights, &all_tris);
    }
}

fn bake_light_node(node: &mut BspNode, lights: &[super::Light_components], all_tris: &[render_triangle]) {
    match node {
        BspNode::Leaf { triangles, .. } => {
            for tri in triangles.iter_mut() {
                tri.light_rgb = calculate_light_for_triangle(tri, lights, all_tris);
            }
        }
        BspNode::Internal { coplanar, front, back, .. } => {
            for tri in coplanar.iter_mut() {
                tri.light_rgb = calculate_light_for_triangle(tri, lights, all_tris);
            }
            bake_light_node(front, lights, all_tris);
            bake_light_node(back, lights, all_tris);
        }
    }
}

fn calculate_light_for_triangle(tri: &render_triangle, lights: &[super::Light_components], all_tris: &[render_triangle]) -> [u8; 3] {
    let cx = (tri.vertices[0] + tri.vertices[3] + tri.vertices[6]) / 3.0;
    let cy = (tri.vertices[1] + tri.vertices[4] + tri.vertices[7]) / 3.0;
    let cz = (tri.vertices[2] + tri.vertices[5] + tri.vertices[8]) / 3.0;
    let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
    let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
    let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
    let e1 = sub(p1, p0);
    let e2 = sub(p2, p0);
    let n_raw = cross(e1, e2);
    let len_sq = dot(n_raw, n_raw);
    let normal = if len_sq > 1e-12 {
        let len = len_sq.sqrt();
        [n_raw[0]/len, n_raw[1]/len, n_raw[2]/len]
    } else { [0.0, 1.0, 0.0] };
    let mut r = 0.0f32;
    let mut g = 0.0f32;
    let mut b = 0.0f32;
    for light in lights {
        let lx = light.light_x - cx;
        let ly = light.light_y - cy;
        let lz = light.light_z - cz;
        let dist_sq = lx*lx + ly*ly + lz*lz;
        if dist_sq < 1e-4 { continue; }
        let dist = dist_sq.sqrt();
        let dir = [lx/dist, ly/dist, lz/dist];
        let ndotl = dot(dir, normal).max(0.0);
        if ndotl < 1e-4 { continue; }
        let origin = [cx + normal[0]*0.01, cy + normal[1]*0.01, cz + normal[2]*0.01];
        let transmission = raycast_shadow_list(origin, dir, dist - 0.02, all_tris);
        if transmission < 0.01 { continue; }
        if light.light_cone_angle > 0.0 && light.light_cone_angle < 360.0 {
            let pitch = light.light_pitch.to_radians();
            let yaw = light.light_yaw.to_radians();
            let light_dir = [
                -pitch.cos() * yaw.sin(),
                pitch.sin(),
                -pitch.cos() * yaw.cos(),
            ];
            let to_light = [-dir[0], -dir[1], -dir[2]];
            let cos_a = dot(to_light, light_dir);
            let cone_rad = light.light_cone_angle.to_radians();
            if cos_a < cone_rad.cos() { continue; }
        }
        let attenuation = light.light_power / (1.0 + dist_sq * 0.01);
        let factor = ndotl * attenuation * transmission;
        r += light.light_RGB_color[0] as f32 * factor;
        g += light.light_RGB_color[1] as f32 * factor;
        b += light.light_RGB_color[2] as f32 * factor;
    }
    let ambient = {
        let cam = super::Camera.lock().unwrap();
        cam.ambient_light
    };
    r += ambient[0] as f32;
    g += ambient[1] as f32;
    b += ambient[2] as f32;
    [r.min(255.0) as u8, g.min(255.0) as u8, b.min(255.0) as u8]
}