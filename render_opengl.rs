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
layout(location = 3) in vec3 a_light;
layout(location = 4) in float a_alpha_test;

uniform mat4 u_view_proj;

out vec2 v_uv;
out vec4 v_color;
out vec3 v_light;
out float v_alpha_test;

void main() {
    v_uv = a_uv;
    v_color = a_color;
    v_light = a_light;
    v_alpha_test = a_alpha_test;
    gl_Position = u_view_proj * vec4(a_pos, 1.0);
}
"#;

const DEFAULT_FRAGMENT_SHADER: &str = r#"#version 330 core
in vec2 v_uv;
in vec4 v_color;
in vec3 v_light;
in float v_alpha_test;

uniform sampler2D u_texture;
uniform int u_use_texture;

out vec4 frag_color;

void main() {
    vec4 tex = (u_use_texture != 0) ? texture(u_texture, v_uv) : vec4(1.0);
    vec3 rgb = tex.rgb * v_color.rgb * v_light;
    float a = tex.a * v_color.a;
    if (v_alpha_test > 0.0) {
        if (a < v_alpha_test) discard;
        a = 1.0;
    }
    frag_color = vec4(rgb, a);
}
"#;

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

static GL_STATE: LazyLock<Mutex<GlState>> = LazyLock::new(|| Mutex::new(GlState {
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
}));

#[repr(C)]
#[derive(Clone, Copy)]
struct GlVertex {
    pos: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
    light: [f32; 3],
    alpha_test: f32,
}

const VERTEX_STRIDE: i32 = 52;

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

fn mat4_mul(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut r = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            let mut s = 0.0;
            for k in 0..4 {
                s += a[i][k] * b[k][j];
            }
            r[i][j] = s;
        }
    }
    r
}

fn build_view_matrix(basis: &CameraBasis) -> [[f32; 4]; 4] {
    let p = basis.position;
    let r = basis.right;
    let u = basis.up;
    let f = basis.forward;
    [
        [r[0], r[1], r[2], -dot(r, p)],
        [u[0], u[1], u[2], -dot(u, p)],
        [f[0], f[1], f[2], -dot(f, p)],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn build_proj_matrix(
    focal: f32,
    width: usize,
    height: usize,
    near: f32,
    far: f32,
) -> [[f32; 4]; 4] {
    let fx = focal / (width as f32 * 0.5);
    let fy = focal / (height as f32 * 0.5);
    let f_n = far - near;
    [
        [fx, 0.0, 0.0, 0.0],
        [0.0, -fy, 0.0, 0.0],
        [0.0, 0.0, (far + near) / f_n, -2.0 * far * near / f_n],
        [0.0, 0.0, 1.0, 0.0],
    ]
}

fn build_view_proj(
    basis: &CameraBasis,
    focal: f32,
    width: usize,
    height: usize,
    near: f32,
    far: f32,
) -> [[f32; 4]; 4] {
    let v = build_view_matrix(basis);
    let p = build_proj_matrix(focal, width, height, near, far);
    mat4_mul(p, v)
}

fn mat4_to_col_major(m: [[f32; 4]; 4]) -> [f32; 16] {
    [
        m[0][0], m[1][0], m[2][0], m[3][0],
        m[0][1], m[1][1], m[2][1], m[3][1],
        m[0][2], m[1][2], m[2][2], m[3][2],
        m[0][3], m[1][3], m[2][3], m[3][3],
    ]
}

fn triangle_culled(
    tri: &render_triangle,
    basis: &CameraBasis,
    near: f32,
    tan_h: f32,
    tan_v: f32,
) -> bool {
    let v0 = to_view_space([tri.vertices[0], tri.vertices[1], tri.vertices[2]], basis);
    let v1 = to_view_space([tri.vertices[3], tri.vertices[4], tri.vertices[5]], basis);
    let v2 = to_view_space([tri.vertices[6], tri.vertices[7], tri.vertices[8]], basis);
    tri_outside_frustum(v0, v1, v2, near, tan_h, tan_v)
}

struct GlTriangle {
    pos: [[f32; 3]; 3],
    uv: [[f32; 2]; 3],
    color: [f32; 4],
    light: [f32; 3],
    alpha_test: f32,
    texture: Option<Arc<Texture>>,
}

fn prepare_gl_triangle(tri: &render_triangle, bsp_root: Option<&BspNode>) -> GlTriangle {
    let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
    let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
    let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];

    let cx = (p0[0] + p1[0] + p2[0]) / 3.0;
    let cy = (p0[1] + p1[1] + p2[1]) / 3.0;
    let cz = (p0[2] + p1[2] + p2[2]) / 3.0;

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

    let dyn_light = calculate_dynamic_light_at([cx, cy, cz], normal, bsp_root);
    let light_rgb = combine_light(tri.light_rgb, dyn_light);

    GlTriangle {
        pos: [p0, p1, p2],
        uv: [
            [tri.uvs[0], tri.uvs[1]],
            [tri.uvs[2], tri.uvs[3]],
            [tri.uvs[4], tri.uvs[5]],
        ],
        color: [
            tri.RGBA_color[0] as f32 / 255.0,
            tri.RGBA_color[1] as f32 / 255.0,
            tri.RGBA_color[2] as f32 / 255.0,
            tri.RGBA_color[3] as f32 / 255.0,
        ],
        light: [
            light_rgb[0] as f32 / 255.0,
            light_rgb[1] as f32 / 255.0,
            light_rgb[2] as f32 / 255.0,
        ],
        alpha_test: tri.alpha_test as f32 / 255.0,
        texture: tri.texture.clone(),
    }
}

fn collect_bsp_visible(
    node: &BspNode,
    shadow_root: &BspNode,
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
                if !triangle_culled(t, basis, near, tan_h, tan_v) {
                    out.push(prepare_gl_triangle(t, Some(shadow_root)));
                }
            }
        }
        BspNode::Internal {
            coplanar,
            front,
            back,
            ..
        } => {
            for t in coplanar {
                if !triangle_culled(t, basis, near, tan_h, tan_v) {
                    out.push(prepare_gl_triangle(t, Some(shadow_root)));
                }
            }
            collect_bsp_visible(front, shadow_root, basis, near, tan_h, tan_v, out);
            collect_bsp_visible(back, shadow_root, basis, near, tan_h, tan_v, out);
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

    for gt in tris {
        if tri_is_opaque(gt) != opaque {
            continue;
        }
        let color = gt.color;
        let light = gt.light;
        let alpha_test = gt.alpha_test;
        let verts = [
            GlVertex { pos: gt.pos[0], uv: gt.uv[0], color, light, alpha_test },
            GlVertex { pos: gt.pos[1], uv: gt.uv[1], color, light, alpha_test },
            GlVertex { pos: gt.pos[2], uv: gt.uv[2], color, light, alpha_test },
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

    let (near_cfg, _) = {
        let s = Engine_settings.lock().unwrap();
        (s.near_plane, s.cull_backfaces)
    };
    let near_plane = near_cfg.max(0.05);
    let far_plane = {
        let md = Camera.lock().unwrap().max_dist as f32;
        if md > near_plane * 10.0 {
            md
        } else {
            10000.0
        }
    };

    let dyn_ranges = update_dynamic_visible(&basis, near_cfg, tan_h, tan_v);

    let mut all_gl_tris: Vec<GlTriangle> = Vec::new();

    {
        let dyn_buf = DYNAMIC_TRIS.lock().unwrap();
        let bsp_guard = BSP_ROOT.lock().unwrap();
        let bsp_root = bsp_guard.as_ref().map(|b| b.as_ref());
        for &(start, end) in &dyn_ranges {
            for t in &dyn_buf[start..end] {
                if !triangle_culled(t, &basis, near_cfg, tan_h, tan_v) {
                    all_gl_tris.push(prepare_gl_triangle(t, bsp_root));
                }
            }
        }
    }

    {
        let bsp_guard = BSP_ROOT.lock().unwrap();
        if let Some(root) = bsp_guard.as_ref() {
            collect_bsp_visible(
                root,
                root,
                &basis,
                near_cfg,
                tan_h,
                tan_v,
                &mut all_gl_tris,
            );
        }
    }

    {
        let bsp_guard = BSP_ROOT.lock().unwrap();
        let bsp_root = bsp_guard.as_ref().map(|b| b.as_ref());
        let sprays = SPRAYS.lock().unwrap();
        for sp in sprays.iter() {
            for t in &sp.surface {
                if !triangle_culled(t, &basis, near_cfg, tan_h, tan_v) {
                    all_gl_tris.push(prepare_gl_triangle(t, bsp_root));
                }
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
                gl::VertexAttribPointer(4, 1, gl::FLOAT, gl::FALSE, stride, 48 as *const _);
                gl::EnableVertexAttribArray(4);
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
                    gl::DEPTH_COMPONENT24,
                    width as i32,
                    height as i32,
                );
                gl::FramebufferRenderbuffer(
                    gl::FRAMEBUFFER,
                    gl::DEPTH_ATTACHMENT,
                    gl::RENDERBUFFER,
                    state.fbo_depth,
                );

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

    let vp = build_view_proj(&basis, focal, width, height, near_plane, far_plane);
    let vp_col = mat4_to_col_major(vp);

    let (loc_view_proj, loc_tex, loc_use_tex) = unsafe {
        gl::UseProgram(program);
        let loc_vp =
            gl::GetUniformLocation(program, b"u_view_proj\0".as_ptr() as *const GLchar);
        let loc_tex =
            gl::GetUniformLocation(program, b"u_texture\0".as_ptr() as *const GLchar);
        let loc_use_tex =
            gl::GetUniformLocation(program, b"u_use_texture\0".as_ptr() as *const GLchar);
        gl::UniformMatrix4fv(loc_vp, 1, gl::FALSE, vp_col.as_ptr());
        (loc_vp, loc_tex, loc_use_tex)
    };
    let _ = loc_view_proj;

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
        gl::Disable(gl::CULL_FACE);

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
        let (textured, untextured) = batches_from_triangles(&all_gl_tris, false);
        if !textured.is_empty() || !untextured.is_empty() {
            unsafe {
                gl::Enable(gl::BLEND);
                gl::BlendFunc(gl::SRC_ALPHA, gl::ONE_MINUS_SRC_ALPHA);
                gl::DepthMask(gl::FALSE);
                gl::UseProgram(program);
            }

            for (_key, (tex, verts)) in textured.iter() {
                let gl_tex = ensure_gl_texture(tex);
                draw_batch(verts, vao, vbo, Some(gl_tex), loc_tex, loc_use_tex);
            }
            draw_batch(&untextured, vao, vbo, None, loc_tex, loc_use_tex);
        }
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