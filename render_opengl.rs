use super::*;
use crate::*;
use crate::render::*;
use gl::types::*;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::sync::atomic::Ordering;

const LIGHT_VOXEL_SIZE: f32 = 0.29;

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

fn get_particle_texture(path: &str) -> Option<Arc<Texture>> {
    if path.is_empty() {
        return None;
    }
    crate::render::load_texture(path)
}

fn direction_from_yaw_pitch(yaw_deg: f32, pitch_deg: f32) -> [f32; 3] {
    let yaw_rad = yaw_deg.to_radians();
    let pitch_rad = pitch_deg.to_radians();
    [
        -pitch_rad.cos() * yaw_rad.sin(),
        pitch_rad.sin(),
        -pitch_rad.cos() * yaw_rad.cos(),
    ]
}

fn update_particles() {
    let mut particles = super::Particles.lock().unwrap();
    particles.retain_mut(|(particle, world_pos, vectors, elapsed_ticks)| {
        if particle.ticks > 0 && *elapsed_ticks >= particle.ticks {
            return false;
        }
        for v in vectors.iter_mut() {
            let dir = direction_from_yaw_pitch(v[0], v[1]);
            let speed = v[2];
            let damping = v[3];
            world_pos[0] += dir[0] * speed;
            world_pos[1] += dir[1] * speed;
            world_pos[2] += dir[2] * speed;
            v[2] *= damping;
        }
        *elapsed_ticks += 1;
        if particle.ticks > 0 && *elapsed_ticks >= particle.ticks {
            return false;
        }
        true
    });
}

struct GlState {
    initialized: bool,
    vao: GLuint,
    vbo: GLuint,
    program: GLuint,
    fbo: GLuint,
    fbo_color: GLuint,
    fbo_depth: GLuint,
    fbo_w: usize,
    fbo_h: usize,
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
        fbo: 0,
        fbo_color: 0,
        fbo_depth: 0,
        fbo_w: 0,
        fbo_h: 0,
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

const VERTEX_STRIDE: i32 = 72;

pub fn Set_shader(vertex_src: &str, fragment_src: &str) -> Result<(), String> {
    let mut state = GL_STATE.lock().unwrap();
    state.vertex_src = vertex_src.to_string();
    state.fragment_src = fragment_src.to_string();
    state.needs_shader_compile = true;
    if state.initialized {
        match link_program(&state.vertex_src, &state.fragment_src) {
            Ok(prog) => {
                unsafe {
                    if state.program != 0 {
                        gl::DeleteProgram(state.program);
                    }
                }
                state.program = prog;
                state.needs_shader_compile = false;
                Ok(())
            }
            Err(e) => Err(e),
        }
    } else {
        Ok(())
    }
}

pub fn Set_shader_from_files(vertex_path: &str, fragment_path: &str) -> Result<(), String> {
    let v = std::fs::read_to_string(vertex_path)
        .map_err(|e| format!("vertex shader read failed: {}", e))?;
    let f = std::fs::read_to_string(fragment_path)
        .map_err(|e| format!("fragment shader read failed: {}", e))?;
    Set_shader(&v, &f)
}

pub fn Reset_shader() {
    let mut state = GL_STATE.lock().unwrap();
    state.vertex_src = DEFAULT_VERTEX_SHADER.to_string();
    state.fragment_src = DEFAULT_FRAGMENT_SHADER.to_string();
    state.needs_shader_compile = true;
}

fn compile_shader(src: &str, shader_type: GLenum) -> Result<GLuint, String> {
    unsafe {
        let shader = gl::CreateShader(shader_type);
        if shader == 0 {
            return Err("glCreateShader failed".into());
        }
        let c_str = std::ffi::CString::new(src.as_bytes())
            .map_err(|_| "shader source contains NUL".to_string())?;
        gl::ShaderSource(shader, 1, &c_str.as_ptr(), std::ptr::null());
        gl::CompileShader(shader);
        let mut status = 0;
        gl::GetShaderiv(shader, gl::COMPILE_STATUS, &mut status);
        if status == 0 {
            let mut len = 0;
            gl::GetShaderiv(shader, gl::INFO_LOG_LENGTH, &mut len);
            let mut buf = vec![0u8; len.max(1) as usize];
            gl::GetShaderInfoLog(shader, len, std::ptr::null_mut(), buf.as_mut_ptr() as *mut GLchar);
            let log = String::from_utf8_lossy(&buf).into_owned();
            gl::DeleteShader(shader);
            return Err(log);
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
            let log = String::from_utf8_lossy(&buf).into_owned();
            gl::DeleteProgram(program);
            return Err(log);
        }
        Ok(program)
    }
}

fn ensure_gl_texture(tex: &Texture) -> GLuint {
    let id = tex.gl_id.load(Ordering::Relaxed);
    if id != 0 {
        return id;
    }
    unsafe {
        let mut gl_id: GLuint = 0;
        gl::GenTextures(1, &mut gl_id);
        gl::BindTexture(gl::TEXTURE_2D, gl_id);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as i32);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as i32);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::REPEAT as i32);
        gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::REPEAT as i32);
        gl::TexImage2D(
            gl::TEXTURE_2D,
            0,
            gl::RGBA as i32,
            tex.width as i32,
            tex.height as i32,
            0,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            tex.pixels.as_ptr() as *const std::ffi::c_void,
        );
        tex.gl_id.store(gl_id, Ordering::Relaxed);
        gl_id
    }
}

fn build_proj_matrix(focal: f32, width: usize, height: usize, near: f32) -> [[f32; 4]; 4] {
    let fx = focal / (width as f32 * 0.5);
    let fy = focal / (height as f32 * 0.5);
    let far = 1000.0f32;
    let nf = 1.0 / (near - far);
    [
        [fx, 0.0, 0.0, 0.0],
        [0.0, fy, 0.0, 0.0],
        [0.0, 0.0, (far + near) * nf, 2.0 * far * near * nf],
        [0.0, 0.0, -1.0, 0.0],
    ]
}

fn mat4_to_col_major(m: [[f32; 4]; 4]) -> [f32; 16] {
    [
        m[0][0], m[1][0], m[2][0], m[3][0],
        m[0][1], m[1][1], m[2][1], m[3][1],
        m[0][2], m[1][2], m[2][2], m[3][2],
        m[0][3], m[1][3], m[2][3], m[3][3],
    ]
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
struct GpuLight {
    pos_power: [f32; 4],
    color_cone: [f32; 4],
    dir_flags: [f32; 4],
}

fn collect_gpu_lights() -> (Vec<GpuLight>, [f32; 3]) {
    let mut src = super::Static_light.lock().unwrap().clone();
    src.extend(super::Light_queue.lock().unwrap().iter().cloned());
    let ambient = {
        let cam = super::Camera.lock().unwrap();
        cam.ambient_light
    };
    let mut lights = Vec::with_capacity(src.len());
    for l in &src {
        let dir = direction_from_yaw_pitch(l.light_yaw, l.light_pitch);
        let is_spot = l.light_cone_angle > 0.0 && l.light_cone_angle < 360.0;
        let cos_cone = if is_spot {
            l.light_cone_angle.to_radians().cos()
        } else {
            -1.0
        };
        lights.push(GpuLight {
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

struct VoxelLightCache<'a> {
    lights: &'a [GpuLight],
    radii_sq: Vec<f32>,
    entries: HashMap<[i32; 3], [i32; 2]>,
    indices: Vec<i32>,
}

impl<'a> VoxelLightCache<'a> {
    fn new(lights: &'a [GpuLight]) -> Self {
        let threshold = 1.0f32 / 255.0;
        let radii_sq: Vec<f32> = lights
            .iter()
            .map(|l| {
                let p = l.pos_power[3];
                if p <= threshold {
                    0.0
                } else {
                    let r2 = ((p / threshold - 1.0) / 0.01).max(0.0);
                    if r2.is_finite() { r2 } else { f32::INFINITY }
                }
            })
            .collect();
        Self {
            lights,
            radii_sq,
            entries: HashMap::new(),
            indices: Vec::new(),
        }
    }

    fn take_indices(&mut self) -> Vec<i32> {
        std::mem::take(&mut self.indices)
    }

    fn get_range(&mut self, p: [f32; 3]) -> [i32; 2] {
        if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
            return [0, 0];
        }
        let vx = (p[0] / LIGHT_VOXEL_SIZE).floor() as i32;
        let vy = (p[1] / LIGHT_VOXEL_SIZE).floor() as i32;
        let vz = (p[2] / LIGHT_VOXEL_SIZE).floor() as i32;
        let key = [vx, vy, vz];
        if let Some(r) = self.entries.get(&key) {
            return *r;
        }
        let min = [
            vx as f32 * LIGHT_VOXEL_SIZE,
            vy as f32 * LIGHT_VOXEL_SIZE,
            vz as f32 * LIGHT_VOXEL_SIZE,
        ];
        let max = [
            min[0] + LIGHT_VOXEL_SIZE,
            min[1] + LIGHT_VOXEL_SIZE,
            min[2] + LIGHT_VOXEL_SIZE,
        ];
        let start = self.indices.len() as i32;
        let mut count = 0i32;
        for i in 0..self.lights.len() {
            let r2 = self.radii_sq[i];
            if r2 <= 0.0 {
                continue;
            }
            if r2.is_infinite() {
                self.indices.push(i as i32);
                count += 1;
                continue;
            }
            let lp = self.lights[i].pos_power;
            let dx = if lp[0] < min[0] {
                min[0] - lp[0]
            } else if lp[0] > max[0] {
                lp[0] - max[0]
            } else {
                0.0
            };
            let dy = if lp[1] < min[1] {
                min[1] - lp[1]
            } else if lp[1] > max[1] {
                lp[1] - max[1]
            } else {
                0.0
            };
            let dz = if lp[2] < min[2] {
                min[2] - lp[2]
            } else if lp[2] > max[2] {
                lp[2] - max[2]
            } else {
                0.0
            };
            if dx * dx + dy * dy + dz * dz <= r2 {
                self.indices.push(i as i32);
                count += 1;
            }
        }
        let range = [start, count];
        self.entries.insert(key, range);
        range
    }
}

fn create_float4_buffer_texture(data: &[[f32; 4]]) -> (GLuint, GLuint) {
    unsafe {
        let mut buf = 0;
        gl::GenBuffers(1, &mut buf);
        gl::BindBuffer(gl::ARRAY_BUFFER, buf);
        gl::BufferData(
            gl::ARRAY_BUFFER,
            (data.len() * std::mem::size_of::<[f32; 4]>()) as isize,
            data.as_ptr() as *const std::ffi::c_void,
            gl::STREAM_DRAW,
        );
        let mut tex = 0;
        gl::GenTextures(1, &mut tex);
        gl::BindTexture(gl::TEXTURE_BUFFER, tex);
        gl::TexBuffer(gl::TEXTURE_BUFFER, gl::RGBA32F, buf);
        (buf, tex)
    }
}

fn create_int_buffer_texture(data: &[i32]) -> (GLuint, GLuint) {
    unsafe {
        let mut buf = 0;
        gl::GenBuffers(1, &mut buf);
        gl::BindBuffer(gl::ARRAY_BUFFER, buf);
        gl::BufferData(
            gl::ARRAY_BUFFER,
            (data.len() * std::mem::size_of::<i32>()) as isize,
            data.as_ptr() as *const std::ffi::c_void,
            gl::STREAM_DRAW,
        );
        let mut tex = 0;
        gl::GenTextures(1, &mut tex);
        gl::BindTexture(gl::TEXTURE_BUFFER, tex);
        gl::TexBuffer(gl::TEXTURE_BUFFER, gl::R32I, buf);
        (buf, tex)
    }
}

fn intersect_near(
    a: [f32; 3],
    b: [f32; 3],
    uva: [f32; 2],
    uvb: [f32; 2],
    near: f32,
) -> ([f32; 3], [f32; 2]) {
    let da = -a[2];
    let db = -b[2];
    let t = (near - da) / (db - da);
    (
        [
            a[0] + t * (b[0] - a[0]),
            a[1] + t * (b[1] - a[1]),
            -near,
        ],
        [
            uva[0] + t * (uvb[0] - uva[0]),
            uva[1] + t * (uvb[1] - uva[1]),
        ],
    )
}

fn push_visible_triangle(
    tri: &render_triangle,
    basis: &CameraBasis,
    near: f32,
    tan_h: f32,
    tan_v: f32,
    cache: &mut VoxelLightCache,
    out: &mut Vec<GlTriangle>,
) {
    let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
    let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
    let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];
    let v0 = to_view_space(p0, basis);
    let v1 = to_view_space(p1, basis);
    let v2 = to_view_space(p2, basis);
    if tri_outside_frustum(v0, v1, v2, near, tan_h, tan_v) {
        return;
    }
    let center = [
        (p0[0] + p1[0] + p2[0]) / 3.0,
        (p0[1] + p1[1] + p2[1]) / 3.0,
        (p0[2] + p1[2] + p2[2]) / 3.0,
    ];
    let e1 = sub(p1, p0);
    let e2 = sub(p2, p0);
    let n_raw = cross(e1, e2);
    let len_sq = dot(n_raw, n_raw);
    let normal = if len_sq > 1e-12 {
        let len = len_sq.sqrt();
        [n_raw[0] / len, n_raw[1] / len, n_raw[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    };
    let voxel_range = cache.get_range(center);
    let color = [
        tri.RGBA_color[0] as f32 / 255.0,
        tri.RGBA_color[1] as f32 / 255.0,
        tri.RGBA_color[2] as f32 / 255.0,
        tri.RGBA_color[3] as f32 / 255.0,
    ];
    let alpha_test = tri.alpha_test as f32 / 255.0;
    let uv0 = [tri.uvs[0], tri.uvs[1]];
    let uv1 = [tri.uvs[2], tri.uvs[3]];
    let uv2 = [tri.uvs[4], tri.uvs[5]];
    if -v0[2] > near && -v1[2] > near && -v2[2] > near {
        out.push(GlTriangle {
            pos: [v0, v1, v2],
            uv: [uv0, uv1, uv2],
            color,
            world_pos: [p0, p1, p2],
            normal,
            alpha_test,
            voxel_range,
            texture: tri.texture.clone(),
            depth_key: (-v0[2] - v1[2] - v2[2]) / 3.0,
        });
        return;
    }
    let src = [(v0, uv0, p0), (v1, uv1, p1), (v2, uv2, p2)];
    let mut poly: Vec<([f32; 3], [f32; 2], [f32; 3])> = Vec::with_capacity(4);
    for i in 0..3 {
        let (a, uva, wa) = src[i];
        let (b, uvb, wb) = src[(i + 1) % 3];
        let a_in = -a[2] > near;
        let b_in = -b[2] > near;
        if b_in {
            if !a_in {
                let (cp, cuv) = intersect_near(a, b, uva, uvb, near);
                let t = (-near - a[2]) / (b[2] - a[2]);
                let cw = [
                    wa[0] + t * (wb[0] - wa[0]),
                    wa[1] + t * (wb[1] - wa[1]),
                    wa[2] + t * (wb[2] - wa[2]),
                ];
                poly.push((cp, cuv, cw));
            }
            poly.push((b, uvb, wb));
        } else if a_in {
            let (cp, cuv) = intersect_near(a, b, uva, uvb, near);
            let t = (-near - a[2]) / (b[2] - a[2]);
            let cw = [
                wa[0] + t * (wb[0] - wa[0]),
                wa[1] + t * (wb[1] - wa[1]),
                wa[2] + t * (wb[2] - wa[2]),
            ];
            poly.push((cp, cuv, cw));
        }
    }
    if poly.len() < 3 {
        return;
    }
    for i in 1..poly.len() - 1 {
        let a = &poly[0];
        let b = &poly[i];
        let c = &poly[i + 1];
        out.push(GlTriangle {
            pos: [a.0, b.0, c.0],
            uv: [a.1, b.1, c.1],
            color,
            world_pos: [a.2, b.2, c.2],
            normal,
            alpha_test,
            voxel_range,
            texture: tri.texture.clone(),
            depth_key: (-a.0[2] - b.0[2] - c.0[2]) / 3.0,
        });
    }
}

fn push_particle_planes(
    basis: &CameraBasis,
    near: f32,
    tan_h: f32,
    tan_v: f32,
    cache: &mut VoxelLightCache,
    out: &mut Vec<GlTriangle>,
) {
    let particles = super::Particles.lock().unwrap();
    for (particle, world_pos, _vectors, elapsed_ticks) in particles.iter() {
        let v_center = to_view_space(*world_pos, basis);
        if !v_center[0].is_finite() || !v_center[1].is_finite() || !v_center[2].is_finite() {
            continue;
        }
        if -v_center[2] <= near {
            continue;
        }
        let v = particle.vertices;
        let q0 = [v_center[0] + v[0], v_center[1] + v[1], v_center[2]];
        let q1 = [v_center[0] + v[2], v_center[1] + v[3], v_center[2]];
        let q2 = [v_center[0] + v[4], v_center[1] + v[5], v_center[2]];
        let q3 = [v_center[0] + v[6], v_center[1] + v[7], v_center[2]];
        let life_fade = if particle.ticks > 0 {
            (1.0 - (*elapsed_ticks as f32 / particle.ticks as f32)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let alpha = (particle.RGBA_color[3] as f32 / 255.0) * life_fade;
        if alpha <= 0.0 {
            continue;
        }
        let color = [
            particle.RGBA_color[0] as f32 / 255.0,
            particle.RGBA_color[1] as f32 / 255.0,
            particle.RGBA_color[2] as f32 / 255.0,
            alpha,
        ];
        let voxel_range = cache.get_range(*world_pos);
        let tex = get_particle_texture(&particle.texture_path);
        let normal = [0.0, 0.0, 1.0];
        let tris = [
            ([q0, q1, q2], [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]),
            ([q0, q2, q3], [[0.0, 1.0], [1.0, 0.0], [0.0, 0.0]]),
        ];
        for (pos, uv) in tris {
            if tri_outside_frustum(pos[0], pos[1], pos[2], near, tan_h, tan_v) {
                continue;
            }
            out.push(GlTriangle {
                pos,
                uv,
                color,
                world_pos: [*world_pos, *world_pos, *world_pos],
                normal,
                alpha_test: 0.0,
                voxel_range,
                texture: tex.clone(),
                depth_key: -v_center[2],
            });
        }
    }
}

fn collect_bsp_visible(
    node: &BspNode,
    basis: &CameraBasis,
    near: f32,
    tan_h: f32,
    tan_v: f32,
    cache: &mut VoxelLightCache,
    out: &mut Vec<GlTriangle>,
) {
    let b = match node {
        BspNode::Leaf { bounds, .. } => bounds,
        BspNode::Internal { bounds, .. } => bounds,
    };
    let world_c = [
        (b.min[0] + b.max[0]) * 0.5,
        (b.min[1] + b.max[1]) * 0.5,
        (b.min[2] + b.max[2]) * 0.5,
    ];
    let radius = 0.5
        * ((b.max[0] - b.min[0]).powi(2)
            + (b.max[1] - b.min[1]).powi(2)
            + (b.max[2] - b.min[2]).powi(2))
        .sqrt();
    if !sphere_in_frustum(to_view_space(world_c, basis), radius, near, tan_h, tan_v) {
        return;
    }
    match node {
        BspNode::Leaf { triangles, .. } => {
            for t in triangles {
                push_visible_triangle(t, basis, near, tan_h, tan_v, cache, out);
            }
        }
        BspNode::Internal {
            coplanar,
            front,
            back,
            ..
        } => {
            for t in coplanar {
                push_visible_triangle(t, basis, near, tan_h, tan_v, cache, out);
            }
            collect_bsp_visible(front, basis, near, tan_h, tan_v, cache, out);
            collect_bsp_visible(back, basis, near, tan_h, tan_v, cache, out);
        }
    }
}

fn tri_is_opaque(gt: &GlTriangle) -> bool {
    if gt.alpha_test > 0.0 {
        return true;
    }
    if gt.color[3] < 1.0 {
        return false;
    }
    match &gt.texture {
        Some(tex) => tex.is_fully_opaque,
        None => true,
    }
}

fn draw_batch(
    vertices: &[GlVertex],
    vao: GLuint,
    vbo: GLuint,
    texture: Option<GLuint>,
    loc_tex: GLint,
    loc_use_tex: GLint,
) {
    if vertices.is_empty() {
        return;
    }
    unsafe {
        gl::BindVertexArray(vao);
        gl::BindBuffer(gl::ARRAY_BUFFER, vbo);
        gl::BufferData(
            gl::ARRAY_BUFFER,
            (vertices.len() * std::mem::size_of::<GlVertex>()) as isize,
            vertices.as_ptr() as *const std::ffi::c_void,
            gl::STREAM_DRAW,
        );
        if let Some(tex_id) = texture {
            gl::ActiveTexture(gl::TEXTURE0);
            gl::BindTexture(gl::TEXTURE_2D, tex_id);
            gl::Uniform1i(loc_tex, 0);
            gl::Uniform1i(loc_use_tex, 1);
        } else {
            gl::Uniform1i(loc_use_tex, 0);
        }
        gl::DrawArrays(gl::TRIANGLES, 0, vertices.len() as i32);
    }
}

fn batches_from_triangles(
    tris: &[GlTriangle],
    opaque: bool,
) -> (HashMap<usize, (Arc<Texture>, Vec<GlVertex>)>, Vec<GlVertex>) {
    let mut textured: HashMap<usize, (Arc<Texture>, Vec<GlVertex>)> = HashMap::new();
    let mut untextured: Vec<GlVertex> = Vec::new();
    let mut order: Vec<&GlTriangle> = tris
        .iter()
        .filter(|gt| tri_is_opaque(gt) == opaque)
        .collect();
    if !opaque {
        order.sort_by(|a, b| {
            b.depth_key
                .partial_cmp(&a.depth_key)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    for gt in order {
        let verts = [
            GlVertex {
                pos: gt.pos[0],
                uv: gt.uv[0],
                color: gt.color,
                world_pos: gt.world_pos[0],
                normal: gt.normal,
                alpha_test: gt.alpha_test,
                voxel_range: gt.voxel_range,
            },
            GlVertex {
                pos: gt.pos[1],
                uv: gt.uv[1],
                color: gt.color,
                world_pos: gt.world_pos[1],
                normal: gt.normal,
                alpha_test: gt.alpha_test,
                voxel_range: gt.voxel_range,
            },
            GlVertex {
                pos: gt.pos[2],
                uv: gt.uv[2],
                color: gt.color,
                world_pos: gt.world_pos[2],
                normal: gt.normal,
                alpha_test: gt.alpha_test,
                voxel_range: gt.voxel_range,
            },
        ];
        if let Some(tex) = &gt.texture {
            let key = Arc::as_ptr(tex) as usize;
            let entry = textured
                .entry(key)
                .or_insert_with(|| (Arc::clone(tex), Vec::new()));
            entry.1.extend(verts);
        } else {
            untextured.extend(verts);
        }
    }
    (textured, untextured)
}

fn draw_transparent_sorted(
    tris: &[GlTriangle],
    program: GLuint,
    vao: GLuint,
    vbo: GLuint,
    loc_tex: GLint,
    loc_use_tex: GLint,
    cull_backfaces: bool,
) {
    let mut order: Vec<&GlTriangle> = tris.iter().filter(|gt| !tri_is_opaque(gt)).collect();
    if order.is_empty() {
        return;
    }
    order.sort_by(|a, b| {
        b.depth_key
            .partial_cmp(&a.depth_key)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    unsafe {
        gl::UseProgram(program);
        gl::Disable(gl::CULL_FACE);
        gl::Enable(gl::BLEND);
        gl::BlendFunc(gl::SRC_ALPHA, gl::ONE_MINUS_SRC_ALPHA);
        gl::DepthMask(gl::TRUE);
    }
    let mut batch: Vec<GlVertex> = Vec::new();
    let mut cur_key: Option<usize> = None;
    let mut cur_tex: Option<GLuint> = None;
    let mut started = false;
    for gt in order {
        let key = gt.texture.as_ref().map(|t| Arc::as_ptr(t) as usize);
        if !started || key != cur_key {
            if !batch.is_empty() {
                draw_batch(&batch, vao, vbo, cur_tex, loc_tex, loc_use_tex);
                batch.clear();
            }
            cur_key = key;
            cur_tex = gt.texture.as_ref().map(|t| ensure_gl_texture(t));
            started = true;
        }
        for i in 0..3 {
            batch.push(GlVertex {
                pos: gt.pos[i],
                uv: gt.uv[i],
                color: gt.color,
                world_pos: gt.world_pos[i],
                normal: gt.normal,
                alpha_test: gt.alpha_test,
                voxel_range: gt.voxel_range,
            });
        }
    }
    if !batch.is_empty() {
        draw_batch(&batch, vao, vbo, cur_tex, loc_tex, loc_use_tex);
    }
    if cull_backfaces {
        unsafe {
            gl::Enable(gl::CULL_FACE);
        }
    }
}

pub fn Render_frame() {
    super::window::Make_gl_current();
    update_particles();
    let basis = compute_camera_basis();
    let (width, height) = {
        let s = Screen.lock().unwrap();
        if s.is_empty() {
            return;
        }
        (s[0].len(), s.len())
    };
    if width == 0 || height == 0 {
        return;
    }
    let fov_v_rad = {
        let cam = Camera.lock().unwrap();
        (cam.camera_fov as f32).to_radians()
    };
    let focal = (height as f32 * 0.5) / (fov_v_rad * 0.5).tan();
    if !focal.is_finite() || focal <= 0.0 {
        return;
    }
    let tan_h = (width as f32 * 0.5) / focal;
    let tan_v = (height as f32 * 0.5) / focal;
    let (near_plane, cull_backfaces) = {
        let s = Engine_settings.lock().unwrap();
        (s.near_plane, s.cull_backfaces)
    };
    if !near_plane.is_finite() || near_plane <= 0.0 {
        return;
    }
    let (lights, ambient) = collect_gpu_lights();
    let mut cache = VoxelLightCache::new(&lights);
    let dyn_ranges = update_dynamic_visible(&basis, near_plane, tan_h, tan_v);
    let mut all_gl_tris: Vec<GlTriangle> = Vec::new();
    {
        let dyn_buf = DYNAMIC_TRIS.lock().unwrap();
        let bsp_guard = BSP_ROOT.lock().unwrap();
        let root = match bsp_guard.as_ref() {
            Some(b) => b.as_ref(),
            None => return,
        };
        let sprays_guard = SPRAYS.lock().unwrap();
        for &(start, end) in &dyn_ranges {
            for t in &dyn_buf[start..end] {
                push_visible_triangle(
                    t,
                    &basis,
                    near_plane,
                    tan_h,
                    tan_v,
                    &mut cache,
                    &mut all_gl_tris,
                );
            }
        }
        collect_bsp_visible(
            root,
            &basis,
            near_plane,
            tan_h,
            tan_v,
            &mut cache,
            &mut all_gl_tris,
        );
        for sp in sprays_guard.iter() {
            for t in &sp.surface {
                push_visible_triangle(
                    t,
                    &basis,
                    near_plane,
                    tan_h,
                    tan_v,
                    &mut cache,
                    &mut all_gl_tris,
                );
            }
        }
    }
    push_particle_planes(
        &basis,
        near_plane,
        tan_h,
        tan_v,
        &mut cache,
        &mut all_gl_tris,
    );
    let mut light_index_data = cache.take_indices();
    if light_index_data.is_empty() {
        light_index_data.push(0);
    }
    let mut light_pos_data: Vec<[f32; 4]> = lights.iter().map(|l| l.pos_power).collect();
    if light_pos_data.is_empty() {
        light_pos_data.push([0.0; 4]);
    }
    let mut light_color_data: Vec<[f32; 4]> = lights.iter().map(|l| l.color_cone).collect();
    if light_color_data.is_empty() {
        light_color_data.push([0.0; 4]);
    }
    let mut light_dir_data: Vec<[f32; 4]> = lights.iter().map(|l| l.dir_flags).collect();
    if light_dir_data.is_empty() {
        light_dir_data.push([0.0; 4]);
    }
    let (vao, vbo, program, fbo) = {
        let mut state = GL_STATE.lock().unwrap();
        if !state.initialized {
            unsafe {
                gl::GenVertexArrays(1, &mut state.vao);
                gl::GenBuffers(1, &mut state.vbo);
                gl::BindVertexArray(state.vao);
                gl::BindBuffer(gl::ARRAY_BUFFER, state.vbo);
                let stride = VERTEX_STRIDE;
                let null = std::ptr::null();
                gl::VertexAttribPointer(0, 3, gl::FLOAT, gl::FALSE, stride, null);
                gl::EnableVertexAttribArray(0);
                gl::VertexAttribPointer(1, 2, gl::FLOAT, gl::FALSE, stride, 12 as *const _);
                gl::EnableVertexAttribArray(1);
                gl::VertexAttribPointer(2, 4, gl::FLOAT, gl::FALSE, stride, 20 as *const _);
                gl::EnableVertexAttribArray(2);
                gl::VertexAttribPointer(3, 3, gl::FLOAT, gl::FALSE, stride, 36 as *const _);
                gl::EnableVertexAttribArray(3);
                gl::VertexAttribPointer(4, 3, gl::FLOAT, gl::FALSE, stride, 48 as *const _);
                gl::EnableVertexAttribArray(4);
                gl::VertexAttribPointer(5, 1, gl::FLOAT, gl::FALSE, stride, 60 as *const _);
                gl::EnableVertexAttribArray(5);
                gl::VertexAttribIPointer(6, 2, gl::INT, stride, 64 as *const _);
                gl::EnableVertexAttribArray(6);
            }
            state.initialized = true;
        }
        if state.fbo == 0 || state.fbo_w != width || state.fbo_h != height {
            unsafe {
                if state.fbo != 0 {
                    gl::DeleteFramebuffers(1, &state.fbo);
                    gl::DeleteTextures(1, &state.fbo_color);
                    gl::DeleteRenderbuffers(1, &state.fbo_depth);
                }
                gl::GenFramebuffers(1, &mut state.fbo);
                gl::BindFramebuffer(gl::FRAMEBUFFER, state.fbo);
                gl::GenTextures(1, &mut state.fbo_color);
                gl::BindTexture(gl::TEXTURE_2D, state.fbo_color);
                gl::TexImage2D(
                    gl::TEXTURE_2D,
                    0,
                    gl::RGBA8 as i32,
                    width as i32,
                    height as i32,
                    0,
                    gl::RGBA,
                    gl::UNSIGNED_BYTE,
                    std::ptr::null(),
                );
                gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as i32);
                gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as i32);
                gl::FramebufferTexture2D(
                    gl::FRAMEBUFFER,
                    gl::COLOR_ATTACHMENT0,
                    gl::TEXTURE_2D,
                    state.fbo_color,
                    0,
                );
                gl::GenRenderbuffers(1, &mut state.fbo_depth);
                gl::BindRenderbuffer(gl::RENDERBUFFER, state.fbo_depth);
                gl::RenderbufferStorage(
                    gl::RENDERBUFFER,
                    gl::DEPTH_COMPONENT32F,
                    width as i32,
                    height as i32,
                );
                gl::FramebufferRenderbuffer(
                    gl::FRAMEBUFFER,
                    gl::DEPTH_ATTACHMENT,
                    gl::RENDERBUFFER,
                    state.fbo_depth,
                );
                let status = gl::CheckFramebufferStatus(gl::FRAMEBUFFER);
                if status != gl::FRAMEBUFFER_COMPLETE {
                    eprintln!("[render_opengl] framebuffer incomplete: 0x{:X}", status);
                }
                gl::BindFramebuffer(gl::FRAMEBUFFER, 0);
                state.fbo_w = width;
                state.fbo_h = height;
            }
        }
        if state.needs_shader_compile {
            match link_program(&state.vertex_src, &state.fragment_src) {
                Ok(prog) => {
                    unsafe {
                        if state.program != 0 {
                            gl::DeleteProgram(state.program);
                        }
                    }
                    state.program = prog;
                    state.needs_shader_compile = false;
                }
                Err(e) => {
                    eprintln!("[render_opengl] shader compile/link failed: {}", e);
                }
            }
        }
        (state.vao, state.vbo, state.program, state.fbo)
    };
    if program == 0 {
        return;
    }
    let proj = build_proj_matrix(focal, width, height, near_plane);
    let proj_col = mat4_to_col_major(proj);
    let (
        loc_tex,
        loc_use_tex,
        loc_ambient,
        loc_pos_power,
        loc_color_cone,
        loc_dir_flags,
        loc_indices,
    ) = unsafe {
        gl::UseProgram(program);
        let loc_proj = gl::GetUniformLocation(program, b"u_proj\0".as_ptr() as *const GLchar);
        let loc_tex = gl::GetUniformLocation(program, b"u_texture\0".as_ptr() as *const GLchar);
        let loc_use_tex =
            gl::GetUniformLocation(program, b"u_use_texture\0".as_ptr() as *const GLchar);
        let loc_ambient =
            gl::GetUniformLocation(program, b"u_ambient\0".as_ptr() as *const GLchar);
        let loc_pos_power =
            gl::GetUniformLocation(program, b"u_light_pos_power\0".as_ptr() as *const GLchar);
        let loc_color_cone =
            gl::GetUniformLocation(program, b"u_light_color_cone\0".as_ptr() as *const GLchar);
        let loc_dir_flags =
            gl::GetUniformLocation(program, b"u_light_dir_flags\0".as_ptr() as *const GLchar);
        let loc_indices =
            gl::GetUniformLocation(program, b"u_light_indices\0".as_ptr() as *const GLchar);
        gl::UniformMatrix4fv(loc_proj, 1, gl::FALSE, proj_col.as_ptr());
        (
            loc_tex,
            loc_use_tex,
            loc_ambient,
            loc_pos_power,
            loc_color_cone,
            loc_dir_flags,
            loc_indices,
        )
    };
    let (pos_buf, pos_tex) = create_float4_buffer_texture(&light_pos_data);
    let (color_buf, color_tex) = create_float4_buffer_texture(&light_color_data);
    let (dir_buf, dir_tex) = create_float4_buffer_texture(&light_dir_data);
    let (idx_buf, idx_tex) = create_int_buffer_texture(&light_index_data);
    unsafe {
        gl::ActiveTexture(gl::TEXTURE1);
        gl::BindTexture(gl::TEXTURE_BUFFER, pos_tex);
        gl::ActiveTexture(gl::TEXTURE2);
        gl::BindTexture(gl::TEXTURE_BUFFER, color_tex);
        gl::ActiveTexture(gl::TEXTURE3);
        gl::BindTexture(gl::TEXTURE_BUFFER, dir_tex);
        gl::ActiveTexture(gl::TEXTURE4);
        gl::BindTexture(gl::TEXTURE_BUFFER, idx_tex);
        if loc_pos_power >= 0 {
            gl::Uniform1i(loc_pos_power, 1);
        }
        if loc_color_cone >= 0 {
            gl::Uniform1i(loc_color_cone, 2);
        }
        if loc_dir_flags >= 0 {
            gl::Uniform1i(loc_dir_flags, 3);
        }
        if loc_indices >= 0 {
            gl::Uniform1i(loc_indices, 4);
        }
        if loc_ambient >= 0 {
            gl::Uniform3fv(loc_ambient, 1, ambient.as_ptr());
        }
    }
    let empty_color = Empty_pixel.lock().unwrap().color;
    unsafe {
        gl::BindFramebuffer(gl::FRAMEBUFFER, fbo);
        gl::Viewport(0, 0, width as i32, height as i32);
        gl::Disable(gl::SCISSOR_TEST);
        gl::Disable(gl::STENCIL_TEST);
        gl::ColorMask(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE);
        gl::Enable(gl::DEPTH_TEST);
        gl::DepthFunc(gl::LESS);
        gl::DepthMask(gl::TRUE);
        gl::Disable(gl::BLEND);
        if cull_backfaces {
            gl::Enable(gl::CULL_FACE);
            gl::CullFace(gl::BACK);
            gl::FrontFace(gl::CCW);
        } else {
            gl::Disable(gl::CULL_FACE);
        }
        gl::ClearColor(
            empty_color[0] as f32 / 255.0,
            empty_color[1] as f32 / 255.0,
            empty_color[2] as f32 / 255.0,
            1.0,
        );
        gl::ClearDepth(1.0);
        gl::Clear(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT);
    }
    {
        let (textured, untextured) = batches_from_triangles(&all_gl_tris, true);
        unsafe {
            gl::Disable(gl::BLEND);
            gl::DepthMask(gl::TRUE);
            gl::UseProgram(program);
        }
        for (_key, (tex, verts)) in textured.iter() {
            let gl_tex = ensure_gl_texture(tex);
            draw_batch(verts, vao, vbo, Some(gl_tex), loc_tex, loc_use_tex);
        }
        draw_batch(&untextured, vao, vbo, None, loc_tex, loc_use_tex);
    }
    {
        draw_transparent_sorted(
            &all_gl_tris,
            program,
            vao,
            vbo,
            loc_tex,
            loc_use_tex,
            cull_backfaces,
        );
    }
    unsafe {
        let mut pixels = vec![0u8; width * height * 4];
        gl::PixelStorei(gl::PACK_ALIGNMENT, 1);
        gl::ReadPixels(
            0,
            0,
            width as i32,
            height as i32,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            pixels.as_mut_ptr() as *mut std::ffi::c_void,
        );
        {
            let mut screen = Screen.lock().unwrap();
            for y in 0..height {
                let src_row = (height - 1 - y) * width * 4;
                for x in 0..width {
                    let s = src_row + x * 4;
                    screen[y][x].color = [pixels[s], pixels[s + 1], pixels[s + 2]];
                }
            }
        }
        gl::ActiveTexture(gl::TEXTURE1);
        gl::BindTexture(gl::TEXTURE_BUFFER, 0);
        gl::ActiveTexture(gl::TEXTURE2);
        gl::BindTexture(gl::TEXTURE_BUFFER, 0);
        gl::ActiveTexture(gl::TEXTURE3);
        gl::BindTexture(gl::TEXTURE_BUFFER, 0);
        gl::ActiveTexture(gl::TEXTURE4);
        gl::BindTexture(gl::TEXTURE_BUFFER, 0);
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
        gl::DeleteTextures(1, &pos_tex);
        gl::DeleteTextures(1, &color_tex);
        gl::DeleteTextures(1, &dir_tex);
        gl::DeleteTextures(1, &idx_tex);
        gl::DeleteBuffers(1, &pos_buf);
        gl::DeleteBuffers(1, &color_buf);
        gl::DeleteBuffers(1, &dir_buf);
        gl::DeleteBuffers(1, &idx_buf);
    }
}