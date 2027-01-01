use std::collections::HashMap;
use std::fmt::Write;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex};

use super::{gltf_parser, render, tick_system, Engine_settings};

const PHYSICS_TICK_MULTIPLIER: f32 = 5.0;
const MAX_PHYSICS_STEPS_PER_CALL: u128 = 8;

static LAST_PHYSICS_TICK: Mutex<Option<u128>> = Mutex::new(None);

#[derive(Clone)]
pub struct Dynamic_physics_components {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
    pub vertices: Vec<f32>,
    pub RGBA_color: [u8; 4],
    pub animations_in_play: Vec<String>,
    pub force_vectors: Vec<[f32; 3]>,
    pub impact_with: Vec<u128>,
    pub properties: HashMap<String, String>,
    pub special_name: String,
}

pub static Physics_queue: Mutex<Vec<Dynamic_physics_components>> = Mutex::new(Vec::new());
pub static PHYSICS_BSP_ROOT: Mutex<Option<Box<render::BspNode>>> = Mutex::new(None);

#[derive(Clone)]
struct StaticMeshTri {
    oid: u128,
    v0: [f32; 3],
    v1: [f32; 3],
    v2: [f32; 3],
    normal: [f32; 3],
    min: [f32; 3],
    max: [f32; 3],
}

static STATIC_MESH_TRIS: LazyLock<Mutex<Vec<StaticMeshTri>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

pub static PHYSICS_OBJECT_RESISTANCES: LazyLock<Mutex<HashMap<u128, f32>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub static PHYSICS_OBJECT_BOUNCES: LazyLock<Mutex<HashMap<u128, f32>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[inline]
fn parse_floats(s: &str) -> Vec<f32> {
    s.split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|x| x.parse().ok())
        .collect()
}

fn parse_joint_indices_str(s: &str) -> Vec<[u8; 4]> {
    let mut out = Vec::new();
    for entry in s.split(';') {
        let mut it = entry.split(',');
        if let (Some(a), Some(b), Some(c), Some(d), None) =
            (it.next(), it.next(), it.next(), it.next(), it.next())
        {
            if let (Ok(v0), Ok(v1), Ok(v2), Ok(v3)) =
                (a.parse(), b.parse(), c.parse(), d.parse())
            {
                out.push([v0, v1, v2, v3]);
            }
        }
    }
    out
}

fn parse_joint_weights_str(s: &str) -> Vec<[f32; 4]> {
    let mut out = Vec::new();
    for entry in s.split(';') {
        let mut it = entry.split(',');
        if let (Some(a), Some(b), Some(c), Some(d), None) =
            (it.next(), it.next(), it.next(), it.next(), it.next())
        {
            if let (Ok(v0), Ok(v1), Ok(v2), Ok(v3)) =
                (a.parse(), b.parse(), c.parse(), d.parse())
            {
                out.push([v0, v1, v2, v3]);
            }
        }
    }
    out
}

fn parse_translation_offsets_str(s: &str) -> HashMap<usize, [f32; 3]> {
    let mut out = HashMap::new();
    for entry in s.split(';') {
        let Some((idx_str, vals_str)) = entry.split_once(':') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        let mut it = vals_str.split(',');
        if let (Some(a), Some(b), Some(c), None) = (it.next(), it.next(), it.next(), it.next()) {
            if let (Ok(v0), Ok(v1), Ok(v2)) = (a.parse(), b.parse(), c.parse()) {
                out.insert(idx, [v0, v1, v2]);
            }
        }
    }
    out
}

fn parse_rotation_offsets_str(s: &str) -> HashMap<usize, [f32; 4]> {
    let mut out = HashMap::new();
    for entry in s.split(';') {
        let Some((idx_str, vals_str)) = entry.split_once(':') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        let mut it = vals_str.split(',');
        if let (Some(a), Some(b), Some(c), Some(d), None) =
            (it.next(), it.next(), it.next(), it.next(), it.next())
        {
            if let (Ok(v0), Ok(v1), Ok(v2), Ok(v3)) =
                (a.parse(), b.parse(), c.parse(), d.parse())
            {
                out.insert(idx, [v0, v1, v2, v3]);
            }
        }
    }
    out
}

fn serialize_translation_offsets_str(m: &HashMap<usize, [f32; 3]>) -> String {
    let mut out = String::with_capacity(m.len() * 24);
    for (i, (k, v)) in m.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        let _ = write!(out, "{}:{},{},{}", k, v[0], v[1], v[2]);
    }
    out
}

fn serialize_rotation_offsets_str(m: &HashMap<usize, [f32; 4]>) -> String {
    let mut out = String::with_capacity(m.len() * 32);
    for (i, (k, v)) in m.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        let _ = write!(out, "{}:{},{},{},{}", k, v[0], v[1], v[2], v[3]);
    }
    out
}

fn compute_bone_world(
    i: usize,
    bones: &[gltf_parser::Bone_data],
    local: &[[[f32; 4]; 4]],
    world: &mut [[[f32; 4]; 4]],
    computed: &mut [bool],
) {
    if computed[i] {
        return;
    }
    match bones[i].parent {
        Some(p) => {
            compute_bone_world(p, bones, local, world, computed);
            world[i] = gltf_parser::mat4_mul(world[p], local[i]);
        }
        None => {
            world[i] = local[i];
        }
    }
    computed[i] = true;
}

impl Dynamic_physics_components {
    pub fn new(special_name: String) -> Self {
        let mut properties = HashMap::with_capacity(8);
        properties.insert("animation_speed".to_string(), "1.0".to_string());
        properties.insert("animation_start_tick".to_string(), "0".to_string());
        properties.insert("resistance".to_string(), "1.0".to_string());
        properties.insert("bounce".to_string(), "0.0".to_string());
        properties.insert("mass".to_string(), "1.0".to_string());
        Self {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            roll: 0.0,
            vertices: Vec::new(),
            RGBA_color: [255, 255, 255, 255],
            animations_in_play: Vec::new(),
            force_vectors: Vec::new(),
            impact_with: Vec::new(),
            properties,
            special_name,
        }
    }

    pub fn Attach_skeleton(&mut self, skel: Arc<gltf_parser::Skeleton_data>) -> u64 {
        let id = render::NEXT_SKELETON_ID.fetch_add(1, Ordering::Relaxed);
        render::SKELETON_REGISTRY.lock().unwrap().insert(id, skel);
        self.properties.insert("skeleton_id".to_string(), id.to_string());
        id
    }

    pub fn Load_from_import(&mut self, result: &gltf_parser::Import_result) -> u64 {
        self.vertices = result.vertices.clone();
        self.properties.insert("uv".to_string(), result.uv.clone());
        self.properties.insert("texture".to_string(), result.texture_path.clone());

        let mut ji = String::with_capacity(result.joint_indices.len() * 12);
        for (i, j) in result.joint_indices.iter().enumerate() {
            if i > 0 {
                ji.push(';');
            }
            let _ = write!(ji, "{},{},{},{}", j[0], j[1], j[2], j[3]);
        }
        self.properties.insert("joint_indices".to_string(), ji);

        let mut jw = String::with_capacity(result.joint_weights.len() * 24);
        for (i, w) in result.joint_weights.iter().enumerate() {
            if i > 0 {
                jw.push(';');
            }
            let _ = write!(jw, "{},{},{},{}", w[0], w[1], w[2], w[3]);
        }
        self.properties.insert("joint_weights".to_string(), jw);

        let id = render::NEXT_SKELETON_ID.fetch_add(1, Ordering::Relaxed);
        render::SKELETON_REGISTRY
            .lock()
            .unwrap()
            .insert(id, Arc::clone(&result.skeleton));
        self.properties.insert("skeleton_id".to_string(), id.to_string());
        id
    }

    #[inline]
    pub fn Get_skeleton(&self) -> Option<Arc<gltf_parser::Skeleton_data>> {
        let id: u64 = self.properties.get("skeleton_id")?.parse().ok()?;
        render::SKELETON_REGISTRY.lock().unwrap().get(&id).cloned()
    }

    #[inline]
    fn get_animation_start_tick(&self) -> u128 {
        self.properties
            .get("animation_start_tick")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    #[inline]
    fn get_animation_speed(&self) -> f32 {
        self.properties
            .get("animation_speed")
            .and_then(|s| s.parse().ok())
            .unwrap_or(1.0)
    }

    fn get_uvs(&self) -> Vec<f32> {
        self.properties
            .get("uv")
            .map(|s| parse_floats(s))
            .unwrap_or_default()
    }

    fn get_joint_indices(&self) -> Vec<[u8; 4]> {
        self.properties
            .get("joint_indices")
            .map(|s| parse_joint_indices_str(s))
            .unwrap_or_default()
    }

    fn get_joint_weights(&self) -> Vec<[f32; 4]> {
        self.properties
            .get("joint_weights")
            .map(|s| parse_joint_weights_str(s))
            .unwrap_or_default()
    }

    fn get_translation_offsets(&self) -> HashMap<usize, [f32; 3]> {
        self.properties
            .get("bone_translation_offsets")
            .map(|s| parse_translation_offsets_str(s))
            .unwrap_or_default()
    }

    fn get_rotation_offsets(&self) -> HashMap<usize, [f32; 4]> {
        self.properties
            .get("bone_rotation_offsets")
            .map(|s| parse_rotation_offsets_str(s))
            .unwrap_or_default()
    }

    pub fn Play_animation(&mut self, name: String) {
        let Some(skel) = self.Get_skeleton() else {
            return;
        };
        if !skel.animations.contains_key(&name) || self.animations_in_play.contains(&name) {
            return;
        }
        if self.animations_in_play.is_empty() {
            let tick = tick_system::Get_current_tick();
            self.properties
                .insert("animation_start_tick".to_string(), tick.to_string());
        }
        self.animations_in_play.push(name);
    }

    pub fn Set_default_animation(&mut self, name: String) {
        let Some(skel) = self.Get_skeleton() else {
            return;
        };
        if skel.animations.contains_key(&name) {
            self.properties.insert("default_animation".to_string(), name);
            if self.animations_in_play.is_empty() {
                let tick = tick_system::Get_current_tick();
                self.properties
                    .insert("animation_start_tick".to_string(), tick.to_string());
            }
        }
    }

    pub fn Stop_all_animations(&mut self) {
        self.animations_in_play.clear();
        let tick = tick_system::Get_current_tick();
        self.properties
            .insert("animation_start_tick".to_string(), tick.to_string());
    }

    pub fn update_animations(&mut self, current_tick: u128, tick_ms: f32) {
        if self.animations_in_play.is_empty() {
            return;
        }
        let Some(skel) = self.Get_skeleton() else {
            return;
        };

        let start_tick = self.get_animation_start_tick();
        let speed = self.get_animation_speed();
        let elapsed = current_tick.saturating_sub(start_tick) as f32 * tick_ms * speed;

        self.animations_in_play.retain(|name| {
            skel.animations
                .get(name)
                .map_or(false, |anim| anim.duration <= 0.0 || elapsed < anim.duration)
        });

        if self.animations_in_play.is_empty() {
            self.properties
                .insert("animation_start_tick".to_string(), current_tick.to_string());
        }
    }

    #[inline]
    pub fn Set_x(&mut self, delta: f32) {
        self.x += delta;
    }
    #[inline]
    pub fn Set_y(&mut self, delta: f32) {
        self.y += delta;
    }
    #[inline]
    pub fn Set_z(&mut self, delta: f32) {
        self.z += delta;
    }
    #[inline]
    pub fn Set_pitch(&mut self, delta: f32) {
        self.pitch += delta;
    }
    #[inline]
    pub fn Set_yaw(&mut self, delta: f32) {
        self.yaw += delta;
    }
    #[inline]
    pub fn Set_roll(&mut self, delta: f32) {
        self.roll += delta;
    }
    #[inline]
    pub fn Set_R(&mut self, delta: i16) {
        self.RGBA_color[0] = (self.RGBA_color[0] as i16 + delta).clamp(0, 255) as u8;
    }
    #[inline]
    pub fn Set_G(&mut self, delta: i16) {
        self.RGBA_color[1] = (self.RGBA_color[1] as i16 + delta).clamp(0, 255) as u8;
    }
    #[inline]
    pub fn Set_B(&mut self, delta: i16) {
        self.RGBA_color[2] = (self.RGBA_color[2] as i16 + delta).clamp(0, 255) as u8;
    }
    #[inline]
    pub fn Set_A(&mut self, delta: i16) {
        self.RGBA_color[3] = (self.RGBA_color[3] as i16 + delta).clamp(0, 255) as u8;
    }

    pub fn Set_animation_speed(&mut self, delta: f32) {
        let cur = self.get_animation_speed();
        self.properties
            .insert("animation_speed".to_string(), (cur + delta).max(0.0).to_string());
    }

    pub fn Set_resistance(&mut self, r: f32) {
        self.properties
            .insert("resistance".to_string(), r.max(0.0).to_string());
    }

    #[inline]
    pub fn Get_resistance(&self) -> f32 {
        self.properties
            .get("resistance")
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1.0)
            .max(0.0)
    }

    pub fn Set_bounce(&mut self, b: f32) {
        self.properties
            .insert("bounce".to_string(), b.max(0.0).to_string());
    }

    #[inline]
    pub fn Get_bounce(&self) -> f32 {
        self.properties
            .get("bounce")
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(0.0)
            .max(0.0)
    }

    pub fn Set_mass(&mut self, m: f32) {
        self.properties
            .insert("mass".to_string(), m.max(0.0).to_string());
    }

    #[inline]
    pub fn Get_mass(&self) -> f32 {
        let m = self
            .properties
            .get("mass")
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1.0);
        if m > 1e-6 {
            m
        } else {
            1.0
        }
    }

    pub fn Set_bone_translation(&mut self, bone_idx: usize, dx: f32, dy: f32, dz: f32) {
        let mut m = self.get_translation_offsets();
        let e = m.entry(bone_idx).or_insert([0.0; 3]);
        e[0] += dx;
        e[1] += dy;
        e[2] += dz;
        self.properties.insert(
            "bone_translation_offsets".to_string(),
            serialize_translation_offsets_str(&m),
        );
    }

    pub fn Set_bone_rotation(&mut self, bone_idx: usize, dx: f32, dy: f32, dz: f32) {
        let (hx, cx) = (dx * 0.5).sin_cos();
        let (hy, cy) = (dy * 0.5).sin_cos();
        let (hz, cz) = (dz * 0.5).sin_cos();
        let q = [
            hx * cy * cz - cx * hy * hz,
            cx * hy * cz + hx * cy * hz,
            cx * cy * hz - hx * hy * cz,
            cx * cy * cz + hx * hy * hz,
        ];
        let mut m = self.get_rotation_offsets();
        let e = m.entry(bone_idx).or_insert([0.0, 0.0, 0.0, 1.0]);
        *e = gltf_parser::quat_mul(*e, q);
        self.properties.insert(
            "bone_rotation_offsets".to_string(),
            serialize_rotation_offsets_str(&m),
        );
    }

    #[inline]
    pub fn Get_x(&self) -> f32 {
        self.x
    }
    #[inline]
    pub fn Get_y(&self) -> f32 {
        self.y
    }
    #[inline]
    pub fn Get_z(&self) -> f32 {
        self.z
    }
    #[inline]
    pub fn Get_pitch(&self) -> f32 {
        self.pitch
    }
    #[inline]
    pub fn Get_yaw(&self) -> f32 {
        self.yaw
    }
    #[inline]
    pub fn Get_roll(&self) -> f32 {
        self.roll
    }
    #[inline]
    pub fn Get_R(&self) -> u8 {
        self.RGBA_color[0]
    }
    #[inline]
    pub fn Get_G(&self) -> u8 {
        self.RGBA_color[1]
    }
    #[inline]
    pub fn Get_B(&self) -> u8 {
        self.RGBA_color[2]
    }
    #[inline]
    pub fn Get_A(&self) -> u8 {
        self.RGBA_color[3]
    }
    #[inline]
    pub fn Get_animation_speed(&self) -> f32 {
        self.get_animation_speed()
    }

    pub fn Get_current_animation_time(&self) -> f32 {
        let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32 * 0.001;
        self.Get_current_animation_time_at(tick_system::Get_current_tick(), tick_ms)
    }

    pub fn Get_current_animation_time_at(&self, current_tick: u128, tick_ms: f32) -> f32 {
        let (anim_name, is_once) = match (
            self.animations_in_play.first(),
            self.properties.get("default_animation"),
        ) {
            (Some(n), _) => (n.as_str(), true),
            (None, Some(d)) => (d.as_str(), false),
            (None, None) => return 0.0,
        };
        let Some(skel) = self.Get_skeleton() else {
            return 0.0;
        };
        let Some(anim) = skel.animations.get(anim_name) else {
            return 0.0;
        };
        if anim.duration <= 0.0 {
            return 0.0;
        }
        let elapsed = current_tick.saturating_sub(self.get_animation_start_tick()) as f32
            * tick_ms
            * self.get_animation_speed();
        if is_once {
            elapsed.min(anim.duration)
        } else {
            elapsed % anim.duration
        }
    }

    pub fn Get_bone_names(&self) -> Vec<String> {
        self.Get_skeleton()
            .map(|s| s.bones.iter().map(|b| b.name.clone()).collect())
            .unwrap_or_default()
    }

    pub fn Get_animation_names(&self) -> Vec<String> {
        self.Get_skeleton()
            .map(|s| s.animations.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn Get_bone_index(&self, bone_name: &str) -> Option<usize> {
        self.Get_skeleton()
            .and_then(|s| s.bones.iter().position(|b| b.name == bone_name))
    }

    pub fn Get_bone_local_translation(&self, bone_name: &str) -> Option<[f32; 3]> {
        let skel = self.Get_skeleton()?;
        let idx = skel.bones.iter().position(|b| b.name == bone_name)?;
        let bone = &skel.bones[idx];
        let time = self.Get_current_animation_time();
        let anim_name = self
            .animations_in_play
            .first()
            .or_else(|| self.properties.get("default_animation"));
        let base = if let Some(name) = anim_name {
            if let Some(anim) = skel.animations.get(name.as_str()) {
                if let Some(tr) = anim.tracks.get(&idx) {
                    gltf_parser::eval_translation(&tr.translation, time, bone.translation)
                } else {
                    bone.translation
                }
            } else {
                bone.translation
            }
        } else {
            bone.translation
        };
        let off = self
            .get_translation_offsets()
            .get(&idx)
            .copied()
            .unwrap_or([0.0; 3]);
        Some([base[0] + off[0], base[1] + off[1], base[2] + off[2]])
    }

    pub fn Get_bone_local_rotation(&self, bone_name: &str) -> Option<[f32; 4]> {
        let skel = self.Get_skeleton()?;
        let idx = skel.bones.iter().position(|b| b.name == bone_name)?;
        let bone = &skel.bones[idx];
        let time = self.Get_current_animation_time();
        let anim_name = self
            .animations_in_play
            .first()
            .or_else(|| self.properties.get("default_animation"));
        let base = if let Some(name) = anim_name {
            if let Some(anim) = skel.animations.get(name.as_str()) {
                if let Some(tr) = anim.tracks.get(&idx) {
                    gltf_parser::eval_rotation(&tr.rotation, time, bone.rotation)
                } else {
                    bone.rotation
                }
            } else {
                bone.rotation
            }
        } else {
            bone.rotation
        };
        if let Some(off) = self.get_rotation_offsets().get(&idx) {
            Some(gltf_parser::quat_mul(base, *off))
        } else {
            Some(base)
        }
    }

    pub fn compute_pose(&self) -> (Vec<[[f32; 4]; 4]>, Vec<[[f32; 4]; 4]>) {
        let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32 * 0.001;
        self.compute_pose_at(tick_system::Get_current_tick(), tick_ms)
    }

    pub fn compute_pose_at(
        &self,
        current_tick: u128,
        tick_ms: f32,
    ) -> (Vec<[[f32; 4]; 4]>, Vec<[[f32; 4]; 4]>) {
        let Some(skel) = self.Get_skeleton() else {
            return (Vec::new(), Vec::new());
        };
        let n = skel.bones.len();
        if n == 0 {
            return (Vec::new(), Vec::new());
        }

        let trans_offsets = self.get_translation_offsets();
        let rot_offsets = self.get_rotation_offsets();
        let elapsed = current_tick.saturating_sub(self.get_animation_start_tick()) as f32
            * tick_ms
            * self.get_animation_speed();

        let mut active: Vec<(&gltf_parser::Animation_data, f32)> =
            Vec::with_capacity(self.animations_in_play.len().max(1));

        for name in &self.animations_in_play {
            if let Some(anim) = skel.animations.get(name.as_str()) {
                let t = if anim.duration <= 0.0 {
                    0.0
                } else {
                    elapsed.min(anim.duration)
                };
                active.push((anim, t));
            }
        }
        if active.is_empty() {
            if let Some(d) = self.properties.get("default_animation") {
                if let Some(anim) = skel.animations.get(d.as_str()) {
                    let t = if anim.duration <= 0.0 {
                        0.0
                    } else {
                        elapsed % anim.duration
                    };
                    active.push((anim, t));
                }
            }
        }

        let mut local = Vec::with_capacity(n);
        for (i, bone) in skel.bones.iter().enumerate() {
            let mut sum_t = [0.0f32; 3];
            let mut sum_s = [0.0f32; 3];
            let mut weight_count = 0usize;
            let mut base_r = bone.rotation;

            for &(anim, at) in &active {
                if let Some(tr) = anim.tracks.get(&i) {
                    let t = gltf_parser::eval_translation(&tr.translation, at, bone.translation);
                    let s = gltf_parser::eval_scale(&tr.scale, at, bone.scale);
                    let r = gltf_parser::eval_rotation(&tr.rotation, at, bone.rotation);
                    sum_t[0] += t[0];
                    sum_t[1] += t[1];
                    sum_t[2] += t[2];
                    sum_s[0] += s[0];
                    sum_s[1] += s[1];
                    sum_s[2] += s[2];
                    if weight_count == 0 {
                        base_r = r;
                    } else {
                        base_r =
                            gltf_parser::quat_slerp(base_r, r, 1.0 / (weight_count as f32 + 1.0));
                    }
                    weight_count += 1;
                }
            }

            let (mut t, mut r, s) = if weight_count > 0 {
                let inv_wc = 1.0 / weight_count as f32;
                (
                    [sum_t[0] * inv_wc, sum_t[1] * inv_wc, sum_t[2] * inv_wc],
                    base_r,
                    [sum_s[0] * inv_wc, sum_s[1] * inv_wc, sum_s[2] * inv_wc],
                )
            } else {
                (bone.translation, bone.rotation, bone.scale)
            };

            if let Some(off) = trans_offsets.get(&i) {
                t[0] += off[0];
                t[1] += off[1];
                t[2] += off[2];
            }
            if let Some(off) = rot_offsets.get(&i) {
                r = gltf_parser::quat_mul(r, *off);
            }

            local.push(gltf_parser::trs_to_matrix(t, r, s));
        }

        let mut world = vec![gltf_parser::mat4_identity(); n];
        let mut computed = vec![false; n];
        for i in 0..n {
            compute_bone_world(i, &skel.bones, &local, &mut world, &mut computed);
        }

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
            let inv_s = 1.0 / s;
            Some([
                (m[2][1] - m[1][2]) * inv_s,
                (m[0][2] - m[2][0]) * inv_s,
                (m[1][0] - m[0][1]) * inv_s,
                0.25 * s,
            ])
        } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
            let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
            let inv_s = 1.0 / s;
            Some([
                0.25 * s,
                (m[0][1] + m[1][0]) * inv_s,
                (m[0][2] + m[2][0]) * inv_s,
                (m[2][1] - m[1][2]) * inv_s,
            ])
        } else if m[1][1] > m[2][2] {
            let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
            let inv_s = 1.0 / s;
            Some([
                (m[0][1] + m[1][0]) * inv_s,
                0.25 * s,
                (m[1][2] + m[2][1]) * inv_s,
                (m[0][2] - m[2][0]) * inv_s,
            ])
        } else {
            let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
            let inv_s = 1.0 / s;
            Some([
                (m[0][2] + m[2][0]) * inv_s,
                (m[1][2] + m[2][1]) * inv_s,
                0.25 * s,
                (m[1][0] - m[0][1]) * inv_s,
            ])
        }
    }

    pub fn Add_force(&mut self, force: [f32; 3]) {
        let inv_m = 1.0 / self.Get_mass();
        self.force_vectors
            .push([force[0] * inv_m, force[1] * inv_m, force[2] * inv_m]);
    }

    #[inline]
    pub fn Clear_forces(&mut self) {
        self.force_vectors.clear();
    }

    #[inline]
    pub fn Get_forces(&self) -> Vec<[f32; 3]> {
        self.force_vectors.clone()
    }

    #[inline]
    pub fn Add_impact(&mut self, id: u128) {
        if !self.impact_with.contains(&id) {
            self.impact_with.push(id);
        }
    }

    #[inline]
    pub fn Clear_impacts(&mut self) {
        self.impact_with.clear();
    }

    #[inline]
    pub fn Get_impacts(&self) -> Vec<u128> {
        self.impact_with.clone()
    }
}

#[inline]
fn has_collision(props: &HashMap<String, String>) -> bool {
    props.get("collision").map_or(false, |v| v == "1")
}

fn to_draw_components(p: &super::Physics_components, id: usize) -> super::Draw_components {
    let mut props = p.properties.clone();
    props.insert("_physics_object_id".to_string(), id.to_string());
    super::Draw_components {
        x: p.x,
        y: p.y,
        z: p.z,
        pitch: p.pitch,
        yaw: p.yaw,
        roll: p.roll,
        vertices: p.vertices.clone(),
        RGBA_color: [255, 255, 255, 255],
        properties: props,
        special_name: p.special_name.clone(),
    }
}

fn build_static_mesh_tris_from_triangles(triangles: &[render::render_triangle]) -> Vec<StaticMeshTri> {
    let mut out = Vec::with_capacity(triangles.len());
    for t in triangles {
        let oid = tri_object_id(t);
        let v0 = [t.vertices[0], t.vertices[1], t.vertices[2]];
        let v1 = [t.vertices[3], t.vertices[4], t.vertices[5]];
        let v2 = [t.vertices[6], t.vertices[7], t.vertices[8]];
        let e1 = sub(v1, v0);
        let e2 = sub(v2, v0);
        let n = cross(e1, e2);
        let len_sq = dot(n, n);
        let normal = if len_sq > 1e-16 {
            let inv_len = 1.0 / len_sq.sqrt();
            [n[0] * inv_len, n[1] * inv_len, n[2] * inv_len]
        } else {
            [0.0, 1.0, 0.0]
        };
        let min = [
            v0[0].min(v1[0]).min(v2[0]),
            v0[1].min(v1[1]).min(v2[1]),
            v0[2].min(v1[2]).min(v2[2]),
        ];
        let max = [
            v0[0].max(v1[0]).max(v2[0]),
            v0[1].max(v1[1]).max(v2[1]),
            v0[2].max(v1[2]).max(v2[2]),
        ];
        out.push(StaticMeshTri {
            oid,
            v0,
            v1,
            v2,
            normal,
            min,
            max,
        });
    }
    out
}

pub fn Bake_physics_scene() {
    let (draw_components, resistances, bounces) = {
        let scene = super::Physics_scene.lock().unwrap();
        let mut draws = Vec::with_capacity(scene.len());
        let mut res = HashMap::with_capacity(scene.len());
        let mut bnc = HashMap::with_capacity(scene.len());
        for (idx, p) in scene.iter().enumerate() {
            if !has_collision(&p.properties) {
                continue;
            }
            draws.push(to_draw_components(p, idx));
            let oid = idx as u128;
            let r = p
                .properties
                .get("resistance")
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(1.0)
                .max(0.0);
            let b = p
                .properties
                .get("bounce")
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(1.0)
                .max(0.0);
            res.insert(oid, r);
            bnc.insert(oid, b);
        }
        (draws, res, bnc)
    };

    let triangles = render::triangulation(draw_components);
    let static_tris = build_static_mesh_tris_from_triangles(&triangles);
    let tree = render::build_bsp(triangles, 0);

    *PHYSICS_BSP_ROOT.lock().unwrap() = Some(Box::new(tree));
    *STATIC_MESH_TRIS.lock().unwrap() = static_tris;
    *PHYSICS_OBJECT_RESISTANCES.lock().unwrap() = resistances;
    *PHYSICS_OBJECT_BOUNCES.lock().unwrap() = bounces;

    println!("[Physics] Created physics BSP tree");
}

#[inline]
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn length_sq(a: [f32; 3]) -> f32 {
    dot(a, a)
}

#[inline]
fn length(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

#[inline]
fn ray_triangle_intersect(
    orig: [f32; 3],
    dir: [f32; 3],
    tri: &render::render_triangle,
) -> Option<(f32, [f32; 3])> {
    let p0 = [tri.vertices[0], tri.vertices[1], tri.vertices[2]];
    let p1 = [tri.vertices[3], tri.vertices[4], tri.vertices[5]];
    let p2 = [tri.vertices[6], tri.vertices[7], tri.vertices[8]];

    let e1 = sub(p1, p0);
    let e2 = sub(p2, p0);
    let h = cross(dir, e2);
    let a = dot(e1, h);
    if a.abs() < 1e-8 {
        return None;
    }
    let f = 1.0 / a;
    let s = sub(orig, p0);
    let u = f * dot(s, h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = f * dot(dir, q);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = f * dot(e2, q);
    if t <= 1e-4 {
        return None;
    }

    let nrm = cross(e1, e2);
    let len_sq = length_sq(nrm);
    let normal = if len_sq > 1e-16 {
        let inv_len = 1.0 / len_sq.sqrt();
        [nrm[0] * inv_len, nrm[1] * inv_len, nrm[2] * inv_len]
    } else {
        [0.0, 1.0, 0.0]
    };
    Some((t, normal))
}

#[inline]
fn tri_object_id(tri: &render::render_triangle) -> u128 {
    tri.properties
        .get("_physics_object_id")
        .and_then(|s| s.parse::<u128>().ok())
        .unwrap_or(u128::MAX)
}

fn raycast_bsp_recursive(
    node: &render::BspNode,
    orig: [f32; 3],
    dir: [f32; 3],
    max_t: f32,
    best: &mut Option<(f32, [f32; 3], u128)>,
) {
    match node {
        render::BspNode::Leaf { triangles, .. } => {
            for tri in triangles {
                if let Some((t, n)) = ray_triangle_intersect(orig, dir, tri) {
                    if t <= max_t && best.map_or(true, |(bt, _, _)| t < bt) {
                        *best = Some((t, n, tri_object_id(tri)));
                    }
                }
            }
        }
        render::BspNode::Internal {
            plane,
            coplanar,
            front,
            back,
            ..
        } => {
            for tri in coplanar {
                if let Some((t, n)) = ray_triangle_intersect(orig, dir, tri) {
                    if t <= max_t && best.map_or(true, |(bt, _, _)| t < bt) {
                        *best = Some((t, n, tri_object_id(tri)));
                    }
                }
            }
            let d = dot(sub(orig, plane.point), plane.normal);
            let denom = dot(dir, plane.normal);
            let t_plane = if denom.abs() > 1e-8 { -d / denom } else { -1.0 };
            let limit = best.map_or(max_t, |(bt, _, _)| bt.min(max_t));
            if d > 0.0 {
                raycast_bsp_recursive(front, orig, dir, max_t, best);
                if t_plane > 0.0 && t_plane <= limit {
                    raycast_bsp_recursive(back, orig, dir, max_t, best);
                }
            } else {
                raycast_bsp_recursive(back, orig, dir, max_t, best);
                if t_plane > 0.0 && t_plane <= limit {
                    raycast_bsp_recursive(front, orig, dir, max_t, best);
                }
            }
        }
    }
}

#[inline]
fn raycast_bsp_dir(
    root: &render::BspNode,
    orig: [f32; 3],
    dir: [f32; 3],
    max_t: f32,
) -> Option<(f32, [f32; 3], u128)> {
    let mut best: Option<(f32, [f32; 3], u128)> = None;
    raycast_bsp_recursive(root, orig, dir, max_t, &mut best);
    best
}

fn handle_collision_reflect(
    obj: &mut Dynamic_physics_components,
    axis: usize,
    combined_bounce: f32,
) {
    let mut sum = 0.0f32;
    for f in obj.force_vectors.iter_mut() {
        sum += f[axis];
        f[axis] = 0.0;
    }
    if combined_bounce > 0.0 && sum.abs() > 1e-8 {
        let mut reflected = [0.0f32; 3];
        reflected[axis] = -sum * combined_bounce;
        obj.force_vectors.push(reflected);
    }
}

#[inline]
fn rotation_matrix(pitch_deg: f32, yaw_deg: f32, roll_deg: f32) -> [[f32; 3]; 3] {
    let (sp, cp) = pitch_deg.to_radians().sin_cos();
    let (sy, cy) = yaw_deg.to_radians().sin_cos();
    let (sr, cr) = roll_deg.to_radians().sin_cos();
    [
        [cy * cr + sy * sp * sr, -cy * sr + sy * sp * cr, sy * cp],
        [cp * sr, cp * cr, -sp],
        [-sy * cr + cy * sp * sr, sy * sr + cy * sp * cr, cy * cp],
    ]
}

#[inline]
fn apply_rotation(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn compute_rotated_vertices(obj: &Dynamic_physics_components) -> Vec<[f32; 3]> {
    if obj.vertices.len() < 3 {
        return vec![[0.0, 0.0, 0.0]];
    }
    let has_rot = obj.pitch != 0.0 || obj.yaw != 0.0 || obj.roll != 0.0;
    let rot = if has_rot {
        Some(rotation_matrix(obj.pitch, obj.yaw, obj.roll))
    } else {
        None
    };
    let mut locals: Vec<[f32; 3]> = obj
        .vertices
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    locals.sort_unstable_by(|a, b| {
        a[0].total_cmp(&b[0])
            .then(a[1].total_cmp(&b[1]))
            .then(a[2].total_cmp(&b[2]))
    });
    locals.dedup_by(|a, b| {
        a[0].to_bits() == b[0].to_bits()
            && a[1].to_bits() == b[1].to_bits()
            && a[2].to_bits() == b[2].to_bits()
    });
    if let Some(r) = rot {
        for v in &mut locals {
            *v = apply_rotation(&r, *v);
        }
    }
    locals
}

fn compute_world_aabb(obj: &Dynamic_physics_components) -> ([f32; 3], [f32; 3]) {
    if obj.vertices.len() < 3 {
        return ([obj.x, obj.y, obj.z], [obj.x, obj.y, obj.z]);
    }
    let has_rot = obj.pitch != 0.0 || obj.yaw != 0.0 || obj.roll != 0.0;
    let rot = if has_rot {
        Some(rotation_matrix(obj.pitch, obj.yaw, obj.roll))
    } else {
        None
    };
    let mut mn = [f32::INFINITY; 3];
    let mut mx = [f32::NEG_INFINITY; 3];
    for c in obj.vertices.chunks_exact(3) {
        let local = [c[0], c[1], c[2]];
        let r = if let Some(ref rm) = rot {
            apply_rotation(rm, local)
        } else {
            local
        };
        let wx = r[0] + obj.x;
        let wy = r[1] + obj.y;
        let wz = r[2] + obj.z;
        if wx < mn[0] { mn[0] = wx; }
        if wx > mx[0] { mx[0] = wx; }
        if wy < mn[1] { mn[1] = wy; }
        if wy > mx[1] { mx[1] = wy; }
        if wz < mn[2] { mn[2] = wz; }
        if wz > mx[2] { mx[2] = wz; }
    }
    (mn, mx)
}

#[inline]
fn closest_point_on_triangle(p: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let ap = sub(p, a);

    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return [a[0] + ab[0] * v, a[1] + ab[1] * v, a[2] + ab[2] * v];
    }

    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return [a[0] + ac[0] * w, a[1] + ac[1] * w, a[2] + ac[2] * w];
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return [
            b[0] + (c[0] - b[0]) * w,
            b[1] + (c[1] - b[1]) * w,
            b[2] + (c[2] - b[2]) * w,
        ];
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    [
        a[0] + ab[0] * v + ac[0] * w,
        a[1] + ab[1] * v + ac[1] * w,
        a[2] + ab[2] * v + ac[2] * w,
    ]
}

#[inline]
fn sat_overlap_on_unit_axis(
    n: [f32; 3],
    a0: [f32; 3],
    a1: [f32; 3],
    a2: [f32; 3],
    b0: [f32; 3],
    b1: [f32; 3],
    b2: [f32; 3],
) -> Option<f32> {
    let pa0 = dot(a0, n);
    let pa1 = dot(a1, n);
    let pa2 = dot(a2, n);
    let min_a = pa0.min(pa1).min(pa2);
    let max_a = pa0.max(pa1).max(pa2);

    let pb0 = dot(b0, n);
    let pb1 = dot(b1, n);
    let pb2 = dot(b2, n);
    let min_b = pb0.min(pb1).min(pb2);
    let max_b = pb0.max(pb1).max(pb2);

    let overlap = max_a.min(max_b) - min_a.max(min_b);
    if overlap <= 0.0 {
        None
    } else {
        Some(overlap)
    }
}

fn tri_tri_mtv(
    a0: [f32; 3],
    a1: [f32; 3],
    a2: [f32; 3],
    tri: &StaticMeshTri,
) -> Option<([f32; 3], f32)> {
    let ea0 = sub(a1, a0);
    let ea1 = sub(a2, a1);
    let ea2 = sub(a0, a2);

    let eb0 = sub(tri.v1, tri.v0);
    let eb1 = sub(tri.v2, tri.v1);
    let eb2 = sub(tri.v0, tri.v2);

    let na = cross(ea0, ea1);
    let nb = tri.normal;

    let axes: [[f32; 3]; 11] = [
        na,
        nb,
        cross(ea0, eb0),
        cross(ea0, eb1),
        cross(ea0, eb2),
        cross(ea1, eb0),
        cross(ea1, eb1),
        cross(ea1, eb2),
        cross(ea2, eb0),
        cross(ea2, eb1),
        cross(ea2, eb2),
    ];

    let center_a = [
        (a0[0] + a1[0] + a2[0]) * (1.0 / 3.0),
        (a0[1] + a1[1] + a2[1]) * (1.0 / 3.0),
        (a0[2] + a1[2] + a2[2]) * (1.0 / 3.0),
    ];
    let center_b = [
        (tri.v0[0] + tri.v1[0] + tri.v2[0]) * (1.0 / 3.0),
        (tri.v0[1] + tri.v1[1] + tri.v2[1]) * (1.0 / 3.0),
        (tri.v0[2] + tri.v1[2] + tri.v2[2]) * (1.0 / 3.0),
    ];
    let ab_dir = sub(center_a, center_b);

    let mut min_depth = f32::INFINITY;
    let mut best_axis = nb;

    for ax in axes {
        let len_sq = length_sq(ax);
        if len_sq < 1e-14 {
            continue;
        }
        let inv_len = 1.0 / len_sq.sqrt();
        let mut n = [ax[0] * inv_len, ax[1] * inv_len, ax[2] * inv_len];
        let ov = sat_overlap_on_unit_axis(n, a0, a1, a2, tri.v0, tri.v1, tri.v2)?;
        if dot(n, ab_dir) < 0.0 {
            n = [-n[0], -n[1], -n[2]];
        }
        if ov < min_depth {
            min_depth = ov;
            best_axis = n;
        }
    }

    if min_depth.is_finite() {
        Some((best_axis, min_depth))
    } else {
        None
    }
}

fn push_out_by_mesh(
    obj: &mut Dynamic_physics_components,
    static_tris: &[StaticMeshTri],
    bounces: &HashMap<u128, f32>,
) {
    const MAX_ITERATIONS: u32 = 2;
    const PUSH_GAIN: f32 = 0.05;
    const MAX_PUSH_STEP: f32 = 0.02;
    const MIN_DEPTH: f32 = 1e-4;
    if obj.vertices.len() < 9 || static_tris.is_empty() {
        return;
    }

    let has_rot = obj.pitch != 0.0 || obj.yaw != 0.0 || obj.roll != 0.0;
    let rot = if has_rot {
        Some(rotation_matrix(obj.pitch, obj.yaw, obj.roll))
    } else {
        None
    };

    for _ in 0..MAX_ITERATIONS {
        let mut obj_min = [f32::INFINITY; 3];
        let mut obj_max = [f32::NEG_INFINITY; 3];
        let mut push_vec = [0.0f32; 3];
        let mut max_depth = 0.0f32;
        let mut hit_oid: Option<u128> = None;
        let mut hit_normal = [0.0f32; 3];

        for chunk in obj.vertices.chunks_exact(9) {
            let mut a0 = [chunk[0], chunk[1], chunk[2]];
            let mut a1 = [chunk[3], chunk[4], chunk[5]];
            let mut a2 = [chunk[6], chunk[7], chunk[8]];
            if let Some(ref rm) = rot {
                a0 = apply_rotation(rm, a0);
                a1 = apply_rotation(rm, a1);
                a2 = apply_rotation(rm, a2);
            }
            a0 = [a0[0] + obj.x, a0[1] + obj.y, a0[2] + obj.z];
            a1 = [a1[0] + obj.x, a1[1] + obj.y, a1[2] + obj.z];
            a2 = [a2[0] + obj.x, a2[1] + obj.y, a2[2] + obj.z];

            let t_min = [
                a0[0].min(a1[0]).min(a2[0]),
                a0[1].min(a1[1]).min(a2[1]),
                a0[2].min(a1[2]).min(a2[2]),
            ];
            let t_max = [
                a0[0].max(a1[0]).max(a2[0]),
                a0[1].max(a1[1]).max(a2[1]),
                a0[2].max(a1[2]).max(a2[2]),
            ];

            for k in 0..3 {
                if t_min[k] < obj_min[k] { obj_min[k] = t_min[k]; }
                if t_max[k] > obj_max[k] { obj_max[k] = t_max[k]; }
            }

            for st in static_tris {
                if t_max[0] < st.min[0]
                    || t_min[0] > st.max[0]
                    || t_max[1] < st.min[1]
                    || t_min[1] > st.max[1]
                    || t_max[2] < st.min[2]
                    || t_min[2] > st.max[2]
                {
                    continue;
                }

                if let Some((axis, depth)) = tri_tri_mtv(a0, a1, a2, st) {
                    if depth > max_depth {
                        max_depth = depth;
                        push_vec = [axis[0] * depth, axis[1] * depth, axis[2] * depth];
                        hit_oid = Some(st.oid);
                        hit_normal = axis;
                    }
                }
            }
        }

        if hit_oid.is_none() {
            let center = [
                (obj_min[0] + obj_max[0]) * 0.5,
                (obj_min[1] + obj_max[1]) * 0.5,
                (obj_min[2] + obj_max[2]) * 0.5,
            ];
            let radius = length(sub(obj_max, obj_min)) * 0.5;
            let radius_sq = radius * radius;
            for st in static_tris {
                if obj_max[0] < st.min[0]
                    || obj_min[0] > st.max[0]
                    || obj_max[1] < st.min[1]
                    || obj_min[1] > st.max[1]
                    || obj_max[2] < st.min[2]
                    || obj_min[2] > st.max[2]
                {
                    continue;
                }
                let cp = closest_point_on_triangle(center, st.v0, st.v1, st.v2);
                let delta = sub(center, cp);
                let dist_sq = length_sq(delta);
                if dist_sq < radius_sq && dist_sq > 1e-12 {
                    let dist = dist_sq.sqrt();
                    let inv_d = 1.0 / dist;
                    let n = [delta[0] * inv_d, delta[1] * inv_d, delta[2] * inv_d];
                    let depth = radius - dist;
                    if depth > max_depth {
                        max_depth = depth;
                        push_vec = [n[0] * depth, n[1] * depth, n[2] * depth];
                        hit_oid = Some(st.oid);
                        hit_normal = n;
                    }
                }
            }
        }

        let Some(oid) = hit_oid else {
            break;
        };
        let p_len_sq = length_sq(push_vec);
        if p_len_sq > MIN_DEPTH * MIN_DEPTH {
            let p_len = p_len_sq.sqrt();
            let step = (p_len * PUSH_GAIN).min(MAX_PUSH_STEP) / p_len;
            obj.x += push_vec[0] * step;
            obj.y += push_vec[1] * step;
            obj.z += push_vec[2] * step;
        }
        obj.Add_impact(oid);

        let n_len_sq = length_sq(hit_normal);
        if n_len_sq > 1e-12 {
            let inv_n = 1.0 / n_len_sq.sqrt();
            let n = [hit_normal[0] * inv_n, hit_normal[1] * inv_n, hit_normal[2] * inv_n];
            let surf_bounce = bounces.get(&oid).copied().unwrap_or(1.0).max(0.0);
            let combined_bounce = obj.Get_bounce() * surf_bounce;

            let mut normal_vel = 0.0f32;
            for f in obj.force_vectors.iter_mut() {
                let vn = dot(*f, n);
                if vn < 0.0 {
                    normal_vel += vn;
                    f[0] -= vn * n[0];
                    f[1] -= vn * n[1];
                    f[2] -= vn * n[2];
                }
            }
            if combined_bounce > 0.0 && normal_vel < -1e-6 {
                let ref_mag = -normal_vel * combined_bounce;
                obj.force_vectors
                    .push([n[0] * ref_mag, n[1] * ref_mag, n[2] * ref_mag]);
            }
        }
    }
}

fn depenetrate_object(
    obj: &mut Dynamic_physics_components,
    root: &render::BspNode,
    rotated_verts: &[[f32; 3]],
) {
    const PROBE: f32 = 0.5;
    const MARGIN: f32 = 0.01;
    const ITERATIONS: u32 = 2;

    const DIRECTIONS: [[f32; 3]; 6] = [
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
    ];

    for _ in 0..ITERATIONS {
        let mut best: Option<(f32, [f32; 3])> = None;

        for rv in rotated_verts {
            let v_world = [rv[0] + obj.x, rv[1] + obj.y, rv[2] + obj.z];

            for &dir in &DIRECTIONS {
                if let Some((dist, normal, _)) = raycast_bsp_dir(root, v_world, dir, PROBE) {
                    if dot(dir, normal) > 0.0 && dist < PROBE {
                        let needed = dist + MARGIN;
                        if best.map_or(true, |(bd, _)| needed > bd) {
                            best = Some((needed, dir));
                        }
                    }
                }
            }
        }

        match best {
            Some((depth, dir)) => {
                obj.x += dir[0] * depth;
                obj.y += dir[1] * depth;
                obj.z += dir[2] * depth;
            }
            None => break,
        }
    }
}

fn try_collide_axis(
    obj: &mut Dynamic_physics_components,
    root: &render::BspNode,
    bounces: &HashMap<u128, f32>,
    axis: usize,
    delta: f32,
    rotated_verts: &[[f32; 3]],
) -> bool {
    let abs_delta = delta.abs();
    if abs_delta < 1e-8 {
        return false;
    }

    let sign = delta.signum();
    let mut dir = [0.0f32; 3];
    dir[axis] = sign;

    let mut min_t = f32::INFINITY;
    let mut hit_oid: Option<u128> = None;

    for rv in rotated_verts {
        let v_world = [rv[0] + obj.x, rv[1] + obj.y, rv[2] + obj.z];
        if let Some((t, _, oid)) = raycast_bsp_dir(root, v_world, dir, abs_delta) {
            if t < min_t {
                min_t = t;
                hit_oid = Some(oid);
            }
        }
    }

    let Some(oid) = hit_oid else {
        match axis {
            0 => obj.x += delta,
            1 => obj.y += delta,
            2 => obj.z += delta,
            _ => {}
        }
        return false;
    };

    let move_by = sign * (min_t - 0.01).max(0.0);
    match axis {
        0 => obj.x += move_by,
        1 => obj.y += move_by,
        2 => obj.z += move_by,
        _ => {}
    }

    if oid != u128::MAX {
        obj.Add_impact(oid);
    }
    let surf_bounce = if oid != u128::MAX {
        bounces.get(&oid).copied().unwrap_or(1.0).max(0.0)
    } else {
        1.0
    };
    let combined = obj.Get_bounce() * surf_bounce;
    handle_collision_reflect(obj, axis, combined);

    true
}

fn resolve_dynamic_collisions(queue: &mut [Dynamic_physics_components]) {
    let n = queue.len();
    if n < 2 {
        return;
    }

    let mut active_indices = Vec::with_capacity(n);
    let mut aabbs = Vec::with_capacity(n);
    for (idx, o) in queue.iter().enumerate() {
        if has_collision(&o.properties) {
            active_indices.push(idx);
            aabbs.push(compute_world_aabb(o));
        }
    }

    let m = active_indices.len();
    for ai in 0..m {
        let i = active_indices[ai];
        let (a_min, a_max) = aabbs[ai];
        for aj in (ai + 1)..m {
            let (b_min, b_max) = aabbs[aj];

            let ox = a_max[0].min(b_max[0]) - a_min[0].max(b_min[0]);
            if ox <= 0.0 {
                continue;
            }
            let oy = a_max[1].min(b_max[1]) - a_min[1].max(b_min[1]);
            if oy <= 0.0 {
                continue;
            }
            let oz = a_max[2].min(b_max[2]) - a_min[2].max(b_min[2]);
            if oz <= 0.0 {
                continue;
            }

            let j = active_indices[aj];
            let (axis, depth) = if ox <= oy && ox <= oz {
                (0usize, ox)
            } else if oy <= oz {
                (1usize, oy)
            } else {
                (2usize, oz)
            };

            let ca = (a_min[axis] + a_max[axis]) * 0.5;
            let cb = (b_min[axis] + b_max[axis]) * 0.5;
            let sign = if cb >= ca { 1.0f32 } else { -1.0f32 };

            let (left, right) = queue.split_at_mut(j);
            let oi = &mut left[i];
            let oj = &mut right[0];

            let mi = oi.Get_mass();
            let mj = oj.Get_mass();
            let total = mi + mj;
            if total <= 1e-8 {
                continue;
            }

            let inv_total = 1.0 / total;
            let share_i = mj * inv_total;
            let share_j = mi * inv_total;

            match axis {
                0 => {
                    oi.x -= sign * depth * share_i;
                    oj.x += sign * depth * share_j;
                }
                1 => {
                    oi.y -= sign * depth * share_i;
                    oj.y += sign * depth * share_j;
                }
                2 => {
                    oi.z -= sign * depth * share_i;
                    oj.z += sign * depth * share_j;
                }
                _ => {}
            }

            let vi: f32 = oi.force_vectors.iter().map(|f| f[axis]).sum();
            let vj: f32 = oj.force_vectors.iter().map(|f| f[axis]).sum();

            let approaching = (sign > 0.0 && vi > vj) || (sign < 0.0 && vi < vj);
            if !approaching {
                continue;
            }

            let combined_bounce = oi.Get_bounce() * oj.Get_bounce();
            let v_avg = (mi * vi + mj * vj) * inv_total;
            let vi_new = v_avg + combined_bounce * (vj - vi) * share_i;
            let vj_new = v_avg + combined_bounce * (vi - vj) * share_j;

            for f in oi.force_vectors.iter_mut() {
                f[axis] = 0.0;
            }
            for f in oj.force_vectors.iter_mut() {
                f[axis] = 0.0;
            }
            let mut fi = [0.0f32; 3];
            fi[axis] = vi_new;
            let mut fj = [0.0f32; 3];
            fj[axis] = vj_new;
            oi.force_vectors.push(fi);
            oj.force_vectors.push(fj);
        }
    }
}

pub fn Update_physics() {
    let current_phys_tick = tick_system::Get_current_physics_tick();

    {
        let mut last = LAST_PHYSICS_TICK.lock().unwrap();
        match *last {
            None => {
                *last = Some(current_phys_tick);
                return;
            }
            Some(prev) if current_phys_tick <= prev => return,
            Some(_) => *last = Some(current_phys_tick),
        }
    }

    let (g, resistance_air) = {
        let e = super::Earth.lock().unwrap();
        (e.g, e.resistance_in_air)
    };

    let tick_ms = Engine_settings.lock().unwrap().tick_speed.max(1) as f32;
    let dt = tick_ms * 0.001;

    let bsp_guard = PHYSICS_BSP_ROOT.lock().unwrap();
    let static_tris_guard = STATIC_MESH_TRIS.lock().unwrap();
    let resistances_guard = PHYSICS_OBJECT_RESISTANCES.lock().unwrap();
    let bounces_guard = PHYSICS_OBJECT_BOUNCES.lock().unwrap();
    let mut queue = Physics_queue.lock().unwrap();

    let current_tick = tick_system::Get_current_tick();
    let bsp_root = bsp_guard.as_deref();

    for obj in queue.iter_mut() {
        obj.update_animations(current_tick, dt);

        let mass = obj.Get_mass();
        let prev_avg_surface_resistance: Option<f32> = if !obj.impact_with.is_empty() {
            let mut total = 0.0f32;
            let mut count = 0usize;
            for oid in &obj.impact_with {
                if let Some(r) = resistances_guard.get(oid) {
                    total += *r;
                    count += 1;
                }
            }
            if count > 0 {
                Some(total / count as f32)
            } else {
                None
            }
        } else {
            None
        };
        obj.Clear_impacts();

        let obj_resistance = obj.Get_resistance();
        if let Some(avg_surface) = prev_avg_surface_resistance {
            if obj_resistance > 0.0 {
                let friction_decay = (-avg_surface * obj_resistance / mass).exp();
                for f in obj.force_vectors.iter_mut() {
                    f[0] *= friction_decay;
                    f[2] *= friction_decay;
                }
            }
        } else if obj_resistance > 0.0 && resistance_air > 0.0 {
            let drag_decay = (-resistance_air * obj_resistance / mass).exp();
            for f in obj.force_vectors.iter_mut() {
                f[0] *= drag_decay;
                f[2] *= drag_decay;
            }
        }

        if obj.properties.get("has_gravity").map_or(false, |v| v == "1") {
            obj.force_vectors.push([0.0, -g * dt, 0.0]);
        }

        let mut vel = [0.0f32; 3];
        for f in &obj.force_vectors {
            vel[0] += f[0];
            vel[1] += f[1];
            vel[2] += f[2];
        }

        let delta = [vel[0] * dt, vel[1] * dt, vel[2] * dt];
        let collision = has_collision(&obj.properties);

        if let Some(root) = bsp_root {
            if collision {
                let rotated = compute_rotated_vertices(obj);
                depenetrate_object(obj, root, &rotated);

                if delta[1].abs() > 1e-8 {
                    try_collide_axis(obj, root, &bounces_guard, 1, delta[1], &rotated);
                }
                if delta[0].abs() > 1e-8 {
                    try_collide_axis(obj, root, &bounces_guard, 0, delta[0], &rotated);
                }
                if delta[2].abs() > 1e-8 {
                    try_collide_axis(obj, root, &bounces_guard, 2, delta[2], &rotated);
                }

                push_out_by_mesh(obj, &static_tris_guard, &bounces_guard);
            } else {
                obj.x += delta[0];
                obj.y += delta[1];
                obj.z += delta[2];
            }
        } else {
            obj.x += delta[0];
            obj.y += delta[1];
            obj.z += delta[2];
        }

        obj.force_vectors
            .retain(|f| f[0].abs() + f[1].abs() + f[2].abs() > 1e-4);
    }

    resolve_dynamic_collisions(&mut queue);

    if bsp_root.is_some() {
        for obj in queue.iter_mut() {
            if has_collision(&obj.properties) {
                push_out_by_mesh(obj, &static_tris_guard, &bounces_guard);
            }
        }
    }
}