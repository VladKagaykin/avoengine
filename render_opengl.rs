use super::*;
use crate::*;
use crate::render::*;
use gl::types::*;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::sync::atomic::Ordering;

const DEFAULT_VERTEX_SHADER: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_color;
layout(location = 3) in vec3 a_world_pos;
layout(location = 4) in vec3 a_normal;
layout(location = 5) in float a_alpha_test;
uniform mat4 u_proj;
out vec2 v_uv;
out vec4 v_color;
out vec3 v_world_pos;
out vec3 v_normal;
out float v_alpha_test;
void main() {
    v_uv = a_uv;
    v_color = a_color;
    v_world_pos = a_world_pos;
    v_normal = a_normal;
    v_alpha_test = a_alpha_test;
    gl_Position = u_proj * vec4(a_pos, 1.0);
}
"#;

const DEFAULT_FRAGMENT_SHADER: &str = r#"#version 330 core
in vec2 v_uv;
in vec4 v_color;
in vec3 v_world_pos;
in vec3 v_normal;
in float v_alpha_test;
uniform sampler2D u_texture;
uniform int u_use_texture;
uniform int u_light_count;
uniform float u_voxel_size;
uniform vec3 u_ambient;
const int MAX_LIGHTS = 64;
uniform vec4 u_light_pos_power[MAX_LIGHTS];
uniform vec4 u_light_color_cone[MAX_LIGHTS];
uniform vec4 u_light_dir_flags[MAX_LIGHTS];
out vec4 frag_color;
vec3 voxel_light(vec3 p, vec3 n) {
    vec3 accum = vec3(0.0);
    int count = min(u_light_count, MAX_LIGHTS);
    for (int i = 0; i < count; ++i) {
        vec3 d = u_light_pos_power[i].xyz - p;
        float dist_sq = dot(d, d);
        if (dist_sq < 1e-4) continue;
        float dist = sqrt(dist_sq);
        vec3 dir = d / dist;
        float ndotl = max(dot(dir, n), 0.0);
        if (ndotl < 1e-4) continue;
        if (u_light_dir_flags[i].w > 0.5) {
            float cos_a = dot(-dir, u_light_dir_flags[i].xyz);
            if (cos_a < u_light_color_cone[i].w) continue;
        }
        float attenuation = u_light_pos_power[i].w / (1.0 + dist_sq * 0.01);
        accum += u_light_color_cone[i].rgb * (ndotl * attenuation);
    }
    return min(u_ambient + accum, vec3(1.0));
}
void main() {
    vec4 tex = (u_use_texture != 0) ? texture(u_texture, v_uv) : vec4(1.0);
    float a = tex.a * v_color.a;
    if (v_alpha_test > 0.0) {
        if (a < v_alpha_test) discard;
        a = 1.0;
    }
    vec3 n = normalize(v_normal);
    vec3 p = v_world_pos + n * 0.001;
    vec3 center = (floor(p / u_voxel_size) + 0.5) * u_voxel_size;
    vec3 light = voxel_light(center, n);
    frag_color = vec4(tex.rgb * v_color.rgb * light, a);
}
"#;

fn debug_report(tris: &[GlTriangle], focal: f32, width: usize, height: usize, fbo: GLuint) {
    use std::sync::atomic::{AtomicU64, Ordering as AO};
    static FRAME: AtomicU64 = AtomicU64::new(0);
    if FRAME.fetch_add(1, AO::Relaxed) % 60 != 0 { return; }

    let (w, h) = (width as f32, height as f32);
    let (mut degen, mut subpix) = (0usize, 0usize);
    for gt in tris {
        let s: [[f32; 2]; 3] = std::array::from_fn(|i| {
            let p = gt.pos[i];
            [w * 0.5 + p[0] / p[2] * focal, h * 0.5 - p[1] / p[2] * focal]
        });
        let a2 = (s[1][0]-s[0][0])*(s[2][1]-s[0][1]) - (s[2][0]-s[0][0])*(s[1][1]-s[0][1]);
        if a2.abs() < 1e-6 { degen += 1; } else if a2.abs() < 2.0 { subpix += 1; }
    }
    eprintln!("[GL] tris={} degen={} subpixel={}", tris.len(), degen, subpix);

    unsafe {
        let mut d = vec![0f32; width * height];
        gl::BindFramebuffer(gl::FRAMEBUFFER, fbo);
        gl::ReadPixels(0, 0, width as i32, height as i32, gl::DEPTH_COMPONENT, gl::FLOAT,
                       d.as_mut_ptr() as *mut std::ffi::c_void);
        let nz = d.iter().filter(|&&v| v > 0.0).count();
        eprintln!("[GL] depth nonzero={}/{}", nz, width * height);
        loop {
            let e = gl::GetError();
            if e == gl::NO_ERROR { break; }
            eprintln!("[GL] error 0x{:X}", e);
        }
    }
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
}

const VERTEX_STRIDE: i32 = 64;

struct GlTriangle {
    pos: [[f32; 3]; 3],
    uv: [[f32; 2]; 3],
    color: [f32; 4],
    world_pos: [[f32; 3]; 3],
    normal: [f32; 3],
    alpha_test: f32,
    texture: Option<Arc<Texture>>,
    depth_key: f32,
}

fn intersect_near(
    a: [f32; 3],
    b: [f32; 3],
    uva: [f32; 2],
    uvb: [f32; 2],
    wa: [f32; 3],
    wb: [f32; 3],
    near: f32,
) -> ([f32; 3], [f32; 2], [f32; 3]) {
    let t = (near - a[2]) / (b[2] - a[2]);
    (
        [
            a[0] + t * (b[0] - a[0]),
            a[1] + t * (b[1] - a[1]),
            near,
        ],
        [
            uva[0] + t * (uvb[0] - uva[0]),
            uva[1] + t * (uvb[1] - uva[1]),
        ],
        [
            wa[0] + t * (wb[0] - wa[0]),
            wa[1] + t * (wb[1] - wa[1]),
            wa[2] + t * (wb[2] - wa[2]),
        ],
    )
}

fn push_visible_triangle(
    tri: &render_triangle,
    basis: &CameraBasis,
    near: f32,
    tan_h: f32,
    tan_v: f32,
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
    if v0[2] > near && v1[2] > near && v2[2] > near {
        out.push(GlTriangle {
            pos: [v0, v1, v2],
            uv: [uv0, uv1, uv2],
            color,
            world_pos: [p0, p1, p2],
            normal,
            alpha_test,
            texture: tri.texture.clone(),
            depth_key: (v0[2] + v1[2] + v2[2]) / 3.0,
        });
        return;
    }
    let src = [(v0, uv0, p0), (v1, uv1, p1), (v2, uv2, p2)];
    let mut poly: Vec<([f32; 3], [f32; 2], [f32; 3])> = Vec::with_capacity(4);
    for i in 0..3 {
        let (a, uva, wa) = src[i];
        let (b, uvb, wb) = src[(i + 1) % 3];
        let a_in = a[2] > near;
        let b_in = b[2] > near;
        if b_in {
            if !a_in {
                poly.push(intersect_near(a, b, uva, uvb, wa, wb, near));
            }
            poly.push((b, uvb, wb));
        } else if a_in {
            poly.push(intersect_near(a, b, uva, uvb, wa, wb, near));
        }
    }
    if poly.len() < 3 {
        return;
    }
    for i in 1..poly.len() - 1 {
        let a = poly[0];
        let b = poly[i];
        let c = poly[i + 1];
        out.push(GlTriangle {
            pos: [a.0, b.0, c.0],
            uv: [a.1, b.1, c.1],
            color,
            world_pos: [a.2, b.2, c.2],
            normal,
            alpha_test,
            texture: tri.texture.clone(),
            depth_key: (a.0[2] + b.0[2] + c.0[2]) / 3.0,
        });
    }
}

fn collect_bsp_visible(
    node: &BspNode,
    basis: &CameraBasis,
    near: f32,
    tan_h: f32,
    tan_v: f32,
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
                push_visible_triangle(t, basis, near, tan_h, tan_v, out);
            }
        }
        BspNode::Internal { coplanar, front, back, .. } => {
            for t in coplanar {
                push_visible_triangle(t, basis, near, tan_h, tan_v, out);
            }
            collect_bsp_visible(front, basis, near, tan_h, tan_v, out);
            collect_bsp_visible(back, basis, near, tan_h, tan_v, out);
        }
    }
}

fn batches_from_triangles(
    tris: &[GlTriangle],
    opaque: bool,
) -> (HashMap<usize, (Arc<Texture>, Vec<GlVertex>)>, Vec<GlVertex>) {
    let mut textured: HashMap<usize, (Arc<Texture>, Vec<GlVertex>)> = HashMap::new();
    let mut untextured: Vec<GlVertex> = Vec::new();
    let mut order: Vec<&GlTriangle> = tris.iter().filter(|gt| tri_is_opaque(gt) == opaque).collect();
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
            },
            GlVertex {
                pos: gt.pos[1],
                uv: gt.uv[1],
                color: gt.color,
                world_pos: gt.world_pos[1],
                normal: gt.normal,
                alpha_test: gt.alpha_test,
            },
            GlVertex {
                pos: gt.pos[2],
                uv: gt.uv[2],
                color: gt.color,
                world_pos: gt.world_pos[2],
                normal: gt.normal,
                alpha_test: gt.alpha_test,
            },
        ];
        if let Some(tex) = &gt.texture {
            let key = Arc::as_ptr(tex) as usize;
            let entry = textured.entry(key).or_insert_with(|| (Arc::clone(tex), Vec::new()));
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
            });
        }
    }
    if !batch.is_empty() {
        draw_batch(&batch, vao, vbo, cur_tex, loc_tex, loc_use_tex);
    }
}

fn upload_lights(program: GLuint, lights: &[Gpu_light], ambient: [f32; 3], voxel_size: f32) {
    let count = lights.len().min(MAX_GPU_LIGHTS);
    let mut pos_power = vec![0.0f32; MAX_GPU_LIGHTS * 4];
    let mut color_cone = vec![0.0f32; MAX_GPU_LIGHTS * 4];
    let mut dir_flags = vec![0.0f32; MAX_GPU_LIGHTS * 4];
    for i in 0..count {
        pos_power[i * 4..i * 4 + 4].copy_from_slice(&lights[i].pos_power);
        color_cone[i * 4..i * 4 + 4].copy_from_slice(&lights[i].color_cone);
        dir_flags[i * 4..i * 4 + 4].copy_from_slice(&lights[i].dir_flags);
    }
    unsafe {
        gl::UseProgram(program);
        let loc_count = gl::GetUniformLocation(program, b"u_light_count\0".as_ptr() as *const GLchar);
        let loc_voxel = gl::GetUniformLocation(program, b"u_voxel_size\0".as_ptr() as *const GLchar);
        let loc_ambient = gl::GetUniformLocation(program, b"u_ambient\0".as_ptr() as *const GLchar);
        let loc_pos = gl::GetUniformLocation(program, b"u_light_pos_power[0]\0".as_ptr() as *const GLchar);
        let loc_col = gl::GetUniformLocation(program, b"u_light_color_cone[0]\0".as_ptr() as *const GLchar);
        let loc_dir = gl::GetUniformLocation(program, b"u_light_dir_flags[0]\0".as_ptr() as *const GLchar);
        if loc_count >= 0 {
            gl::Uniform1i(loc_count, count as i32);
        }
        if loc_voxel >= 0 {
            gl::Uniform1f(loc_voxel, voxel_size);
        }
        if loc_ambient >= 0 {
            gl::Uniform3fv(loc_ambient, 1, ambient.as_ptr());
        }
        if loc_pos >= 0 {
            gl::Uniform4fv(loc_pos, MAX_GPU_LIGHTS as i32, pos_power.as_ptr());
        }
        if loc_col >= 0 {
            gl::Uniform4fv(loc_col, MAX_GPU_LIGHTS as i32, color_cone.as_ptr());
        }
        if loc_dir >= 0 {
            gl::Uniform4fv(loc_dir, MAX_GPU_LIGHTS as i32, dir_flags.as_ptr());
        }
    }
}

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
    [
        [fx, 0.0, 0.0, 0.0],
        [0.0, -fy, 0.0, 0.0],
        [0.0, 0.0, -1.0, 2.0 * near],
        [0.0, 0.0, 1.0, 0.0],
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

pub fn Render_frame() {
    super::window::Make_gl_current();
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
    let (lights, ambient) = Collect_gpu_lights();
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
                push_visible_triangle(t, &basis, near_plane, tan_h, tan_v, &mut all_gl_tris);
            }
        }
        collect_bsp_visible(root, &basis, near_plane, tan_h, tan_v, &mut all_gl_tris);
        for sp in sprays_guard.iter() {
            for t in &sp.surface {
                push_visible_triangle(t, &basis, near_plane, tan_h, tan_v, &mut all_gl_tris);
            }
        }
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
    let (loc_tex, loc_use_tex) = unsafe {
        gl::UseProgram(program);
        let loc_proj = gl::GetUniformLocation(program, b"u_proj\0".as_ptr() as *const GLchar);
        let loc_tex = gl::GetUniformLocation(program, b"u_texture\0".as_ptr() as *const GLchar);
        let loc_use_tex = gl::GetUniformLocation(program, b"u_use_texture\0".as_ptr() as *const GLchar);
        gl::UniformMatrix4fv(loc_proj, 1, gl::FALSE, proj_col.as_ptr());
        (loc_tex, loc_use_tex)
    };
    upload_lights(program, &lights, ambient, LIGHT_VOXEL_SIZE);
    let empty_color = Empty_pixel.lock().unwrap().color;
    unsafe {
        gl::BindFramebuffer(gl::FRAMEBUFFER, fbo);
        gl::Viewport(0, 0, width as i32, height as i32);
        gl::Disable(gl::SCISSOR_TEST);
        gl::Disable(gl::STENCIL_TEST);
        gl::ColorMask(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE);
        gl::Enable(gl::DEPTH_TEST);
        gl::DepthFunc(gl::GREATER);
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
        gl::ClearDepth(0.0);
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
        draw_transparent_sorted(&all_gl_tris, program, vao, vbo, loc_tex, loc_use_tex);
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
                let src_row = y * width * 4;
                for x in 0..width {
                    let s = src_row + x * 4;
                    screen[y][x].color = [pixels[s], pixels[s + 1], pixels[s + 2]];
                }
            }
        }
        gl::BindFramebuffer(gl::FRAMEBUFFER, 0);
        gl::BindVertexArray(0);
        gl::BindBuffer(gl::ARRAY_BUFFER, 0);
        gl::UseProgram(0);
        gl::ActiveTexture(gl::TEXTURE0);
        gl::BindTexture(gl::TEXTURE_2D, 0);
        gl::Disable(gl::DEPTH_TEST);
        gl::Disable(gl::BLEND);
        gl::Disable(gl::CULL_FACE);
        gl::Disable(gl::SCISSOR_TEST);
        gl::Disable(gl::STENCIL_TEST);
        gl::DepthMask(gl::TRUE);
        gl::ColorMask(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE);
        gl::Viewport(0, 0, width as i32, height as i32);
    }
}