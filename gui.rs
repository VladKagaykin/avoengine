use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use sdl2::event::Event;
use sdl2::keyboard::Scancode;
use sdl2::render::Canvas;
use sdl2::video::Window;

#[derive(Clone, Copy)]
pub enum Anchor {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
    TopCenter,
    BottomCenter,
    LeftCenter,
    RightCenter,
}

#[derive(Clone)]
pub enum HoverEffect {
    Color([u8; 4]),
    Glow([u8; 4]),
    Submenu(Vec<(String, String)>),
}

pub enum GuiElement {
    Text {
        template: String,
        color: [u8; 4],
        font: String,
        size: f32,
        anchor: Anchor,
        offset: (f32, f32),
        max_width: Option<f32>,
    },
    Button {
        id: String,
        label: String,
        color: [u8; 4],
        size: (f32, f32),
        anchor: Anchor,
        offset: (f32, f32),
        hover_effects: Vec<HoverEffect>,
        rotation: f32,
    },
    Image {
        path: String,
        size: (f32, f32),
        anchor: Anchor,
        offset: (f32, f32),
        hover_offset: Option<(f32, f32)>,
        hover_effects: Vec<HoverEffect>,
    },
    Slider {
        id: String,
        label_template: String,
        value: f32,
        min: f32,
        max: f32,
        step: f32,
        decimals: u8,
        size: (f32, f32),
        anchor: Anchor,
        offset: (f32, f32),
        color: [u8; 4],
    },
    KeyBind {
        action: String,
        label_template: String,
        scancode: i32,
        size: (f32, f32),
        anchor: Anchor,
        offset: (f32, f32),
        color: [u8; 4],
        hover_color: [u8; 4],
    },
}

pub static GUI_OBJECTS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub static GUI_SCENE: Mutex<Vec<GuiElement>> = Mutex::new(Vec::new());

static TEXTURES: LazyLock<Mutex<HashMap<String, egui::TextureHandle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static DEFAULT_FONT_PATH: Mutex<Option<String>> = Mutex::new(None);
static FONT_APPLIED: Mutex<bool> = Mutex::new(false);

static IMAGE_SLIDE_STATE: LazyLock<Mutex<HashMap<String, (f32, f32)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const REFERENCE_HEIGHT: f32 = 768.0;

thread_local! {
    static EGUI: std::cell::RefCell<Option<egui_sdl2::EguiCanvas>> =
        std::cell::RefCell::new(None);
}

pub fn Set_default_font(path: &str) {
    *DEFAULT_FONT_PATH.lock().unwrap() = Some(path.to_string());
}

fn ensure_fonts(ctx: &egui::Context) {
    let mut applied = FONT_APPLIED.lock().unwrap();
    if *applied {
        return;
    }
    if let Some(path) = DEFAULT_FONT_PATH.lock().unwrap().clone() {
        let data = std::fs::read(&path).expect("Failed to load default gui font");
        let mut fonts = egui::FontDefinitions::default();
        fonts
            .font_data
            .insert("default".to_owned(), egui::FontData::from_owned(data).into());
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "default".to_owned());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "default".to_owned());
        ctx.set_fonts(fonts);
    }
    *applied = true;
}

pub fn Init_gui(canvas: &Canvas<Window>) {
    let egui = egui_sdl2::EguiCanvas::new(canvas);
    EGUI.with(|e| {
        *e.borrow_mut() = Some(egui);
    });
    println!("[Gui]Initialithated gui");
}

fn scancode_to_name(sc: i32) -> String {
    match Scancode::from_i32(sc) {
        Some(s) => s.name().to_string(),
        None => format!("Key({})", sc),
    }
}

pub fn Update_gui(canvas: &mut Canvas<Window>, events: &[Event]) -> Vec<String> {
    let mut actions = Vec::new();

    EGUI.with(|e| {
        let mut egui_opt = e.borrow_mut();
        let egui = egui_opt.as_mut().expect("GUI not initialized");

        // Сканируем события для слайдера (колёсико) и биндинга (клавиши)
        let mut wheel_delta: f32 = 0.0;
        let mut key_pressed: Option<i32> = None;

        for event in events {
            egui.on_event(&*canvas, event);
            match event {
                Event::MouseWheel { y, .. } => {
                    wheel_delta += *y as f32;
                }
                Event::KeyDown {
                    scancode: Some(sc),
                    repeat: false,
                    ..
                } => {
                    if key_pressed.is_none() {
                        key_pressed = Some(*sc as i32);
                    }
                }
                _ => {}
            }
        }

        let (w, h) = canvas.window().size();
        let scale = h as f32 / REFERENCE_HEIGHT;

        let mut scene_guard = GUI_SCENE.lock().unwrap();
        let objects = GUI_OBJECTS.lock().unwrap();

        let mut pending_slider_changes: Vec<(usize, f32)> = Vec::new();
        let mut pending_keybind_changes: Vec<(usize, i32)> = Vec::new();

        egui.run(|ctx| {
            ensure_fonts(ctx);

            ctx.input_mut(|input| {
                input.raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w as f32, h as f32),
                ));
            });

            let screen_rect = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w as f32, h as f32),
            );

            for (i, element) in scene_guard.iter().enumerate() {
                match element {
                    GuiElement::Text {
                        template,
                        color,
                        font,
                        size,
                        anchor,
                        offset,
                        max_width,
                    } => {
                        let text = format_text(template, &objects);
                        let text_color = egui::Color32::from_rgba_unmultiplied(
                            color[0], color[1], color[2], color[3],
                        );
                        let px_size = size * h as f32;
                        let font_id = egui::FontId::new(px_size, font_family(font));
                        let scaled_offset = (offset.0 * scale, offset.1 * scale);
                        let (align, offset_vec) = resolve_anchor(*anchor, scaled_offset);
                        let max_width = max_width.map(|mw| mw * scale).unwrap_or((w as f32 * 0.8).max(100.0));

                        egui::Area::new(egui::Id::new(format!("text_{}", i)))
                            .anchor(align, offset_vec)
                            .show(ctx, |ui| {
                                ui.set_max_width(max_width);
                                ui.with_layout(
                                    egui::Layout::top_down(match anchor {
                                        Anchor::TopLeft | Anchor::BottomLeft | Anchor::LeftCenter => egui::Align::Min,
                                        Anchor::TopRight | Anchor::BottomRight | Anchor::RightCenter => egui::Align::Max,
                                        _ => egui::Align::Center,
                                    }),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(text)
                                                    .color(text_color)
                                                    .font(font_id),
                                            )
                                            .wrap_mode(egui::TextWrapMode::Wrap),
                                        );
                                    },
                                );
                            });
                    }
                    GuiElement::Button {
                        id,
                        label,
                        color,
                        size,
                        anchor,
                        offset,
                        hover_effects,
                        rotation,
                    } => {
                        let scaled_size = (size.0 * scale, size.1 * scale);
                        let scaled_offset = (offset.0 * scale, offset.1 * scale);
                        let base_rect =
                            anchor_rect(screen_rect, scaled_size, *anchor, scaled_offset);
                        let has_submenu = hover_effects
                            .iter()
                            .any(|e| matches!(e, HoverEffect::Submenu(_)));
                        let extended_rect = if has_submenu {
                            egui::Rect::from_min_max(
                                base_rect.left_top(),
                                egui::pos2(
                                    base_rect.right() + 300.0 * scale,
                                    base_rect.bottom(),
                                ),
                            )
                        } else {
                            base_rect
                        };
                        let pointer_in_extended = ctx
                            .pointer_hover_pos()
                            .map_or(false, |p| extended_rect.contains(p));

                        let (align, offset_vec) = resolve_anchor(*anchor, scaled_offset);
                        let font_size = 26.0 * scale;
                        let mut clicked = false;
                        let mut button_rect = egui::Rect::NOTHING;

                        egui::Area::new(egui::Id::new(format!("btn_{}", id)))
                            .anchor(align, offset_vec)
                            .show(ctx, |ui| {
                                let desired_size =
                                    egui::vec2(scaled_size.0, scaled_size.1);
                                let (rect, response) = ui
                                    .allocate_exact_size(desired_size, egui::Sense::click());

                                let is_hovered = response.hovered()
                                    || (has_submenu && pointer_in_extended);

                                let mut final_color = *color;
                                let mut glow_color: Option<[u8; 4]> = None;

                                if is_hovered {
                                    for effect in hover_effects {
                                        match effect {
                                            HoverEffect::Color(c) => final_color = *c,
                                            HoverEffect::Glow(c) => glow_color = Some(*c),
                                            HoverEffect::Submenu(_) => {}
                                        }
                                    }
                                }

                                let text_color = egui::Color32::from_rgba_unmultiplied(
                                    final_color[0],
                                    final_color[1],
                                    final_color[2],
                                    final_color[3],
                                );
                                let main_font = egui::FontId::new(
                                    font_size,
                                    egui::FontFamily::Proportional,
                                );

                                let galley = ui.painter().layout_no_wrap(
                                    label.clone(),
                                    main_font.clone(),
                                    text_color,
                                );

                                let angle_rad = rotation.to_radians();
                                let is_rotated = rotation.abs() > 0.01;

                                let (text_pos, text_center) = if is_rotated {
                                    let w_gal = galley.size().x;
                                    let h_gal = galley.size().y;
                                    let cos_a = angle_rad.cos();
                                    let sin_a = angle_rad.sin();
                                    let pos = egui::pos2(
                                        rect.center().x
                                            - (w_gal * cos_a - h_gal * sin_a) * 0.5,
                                        rect.center().y
                                            - (w_gal * sin_a + h_gal * cos_a) * 0.5,
                                    );
                                    (pos, rect.center())
                                } else {
                                    let pos = egui::pos2(
                                        rect.left() + 10.0 * scale,
                                        rect.center().y - galley.size().y * 0.5,
                                    );
                                    let center = pos
                                        + egui::vec2(
                                            galley.size().x * 0.5,
                                            galley.size().y * 0.5,
                                        );
                                    (pos, center)
                                };

                                if let Some(gc) = glow_color {
                                    let (r, g, b, _a) = (gc[0], gc[1], gc[2], gc[3]);
                                    for (s_factor, alpha) in
                                        [(1.35_f32, 25_u8), (1.2, 50), (1.1, 90)]
                                    {
                                        let glow_font = egui::FontId::new(
                                            font_size * s_factor,
                                            egui::FontFamily::Proportional,
                                        );
                                        let glow_color32 =
                                            egui::Color32::from_rgba_unmultiplied(
                                                r, g, b, alpha,
                                            );
                                        let glow_galley = ui.painter().layout_no_wrap(
                                            label.clone(),
                                            glow_font,
                                            glow_color32,
                                        );
                                        if is_rotated {
                                            let w_g = glow_galley.size().x;
                                            let h_g = glow_galley.size().y;
                                            let cos_a = angle_rad.cos();
                                            let sin_a = angle_rad.sin();
                                            let gpos = egui::pos2(
                                                rect.center().x
                                                    - (w_g * cos_a - h_g * sin_a) * 0.5,
                                                rect.center().y
                                                    - (w_g * sin_a + h_g * cos_a) * 0.5,
                                            );
                                            let mut shape =
                                                egui::epaint::TextShape::new(
                                                    gpos,
                                                    glow_galley,
                                                    glow_color32,
                                                );
                                            shape.angle = angle_rad;
                                            ui.painter().add(egui::Shape::Text(shape));
                                        } else {
                                            let gpos = egui::pos2(
                                                text_center.x
                                                    - glow_galley.size().x * 0.5,
                                                text_center.y
                                                    - glow_galley.size().y * 0.5,
                                            );
                                            ui.painter().galley(
                                                gpos,
                                                glow_galley,
                                                glow_color32,
                                            );
                                        }
                                    }
                                }

                                if is_rotated {
                                    let mut shape = egui::epaint::TextShape::new(
                                        text_pos, galley, text_color,
                                    );
                                    shape.angle = angle_rad;
                                    ui.painter().add(egui::Shape::Text(shape));
                                } else {
                                    ui.painter().galley(text_pos, galley, text_color);
                                }

                                if response.clicked() {
                                    clicked = true;
                                }
                                button_rect = rect;
                            });

                        if has_submenu && pointer_in_extended {
                            if let Some(items) = hover_effects.iter().find_map(|e| {
                                if let HoverEffect::Submenu(items) = e {
                                    Some(items)
                                } else {
                                    None
                                }
                            }) {
                                let base_x = button_rect.right() + 10.0 * scale;
                                let mut y = button_rect.top();
                                for (sub_label, action_id) in items {
                                    let sub_pos = egui::pos2(base_x, y);
                                    let mut sub_clicked = false;
                                    let mut sub_bottom = y;
                                    egui::Area::new(egui::Id::new(format!(
                                        "sub_{}_{}",
                                        id, action_id
                                    )))
                                    .fixed_pos(sub_pos)
                                    .show(ctx, |ui| {
                                        let sub_size =
                                            egui::vec2(200.0 * scale, 36.0 * scale);
                                        let (rect, response) = ui
                                            .allocate_exact_size(
                                                sub_size,
                                                egui::Sense::click(),
                                            );
                                        let sub_color = if response.hovered() {
                                            egui::Color32::from_rgb(255, 255, 0)
                                        } else {
                                            egui::Color32::WHITE
                                        };
                                        let font_id = egui::FontId::new(
                                            22.0 * scale,
                                            egui::FontFamily::Proportional,
                                        );
                                        ui.painter().text(
                                            egui::pos2(
                                                rect.left() + 10.0 * scale,
                                                rect.center().y,
                                            ),
                                            egui::Align2::LEFT_CENTER,
                                            sub_label,
                                            font_id,
                                            sub_color,
                                        );
                                        if response.clicked() {
                                            sub_clicked = true;
                                        }
                                        sub_bottom = rect.bottom();
                                    });
                                    if sub_clicked {
                                        actions.push(action_id.clone());
                                    }
                                    y = sub_bottom + 4.0 * scale;
                                }
                            }
                        }

                        if clicked {
                            actions.push(id.clone());
                        }
                    }
                    GuiElement::Image {
                        path,
                        size,
                        anchor,
                        offset,
                        hover_offset,
                        hover_effects,
                    } => {
                        let scaled_size = (size.0 * scale, size.1 * scale);
                        let scaled_offset = (offset.0 * scale, offset.1 * scale);
                        let base_rect =
                            anchor_rect(screen_rect, scaled_size, *anchor, scaled_offset);
                        let is_hovered = ctx
                            .pointer_hover_pos()
                            .map_or(false, |p| base_rect.contains(p));
                        let raw_hover = hover_offset.unwrap_or((0.0, 0.0));
                        let target_delta = if is_hovered {
                            (raw_hover.0 * scale, raw_hover.1 * scale)
                        } else {
                            (0.0, 0.0)
                        };
                        let slide = {
                            let mut state = IMAGE_SLIDE_STATE.lock().unwrap();
                            let cur = state.entry(path.clone()).or_insert((0.0, 0.0));
                            cur.0 += (target_delta.0 - cur.0) * 0.25;
                            cur.1 += (target_delta.1 - cur.1) * 0.25;
                            if (cur.0 - target_delta.0).abs() < 0.1 {
                                cur.0 = target_delta.0;
                            }
                            if (cur.1 - target_delta.1).abs() < 0.1 {
                                cur.1 = target_delta.1;
                            }
                            *cur
                        };
                        let final_offset = (
                            offset.0 * scale + slide.0,
                            offset.1 * scale + slide.1,
                        );
                        let (align, offset_vec) = resolve_anchor(*anchor, final_offset);
                        let texture = load_texture(ctx, path);
                        let size_vec = egui::Vec2::new(size.0 * scale, size.1 * scale);
                        egui::Area::new(egui::Id::new(format!("img_{}", i)))
                            .order(egui::Order::Foreground)
                            .anchor(align, offset_vec)
                            .show(ctx, |ui| {
                                let (rect, _response) =
                                    ui.allocate_exact_size(size_vec, egui::Sense::click());
                                ui.painter().image(
                                    texture.id(),
                                    rect,
                                    egui::Rect::from_min_max(
                                        egui::pos2(0.0, 0.0),
                                        egui::pos2(1.0, 1.0),
                                    ),
                                    egui::Color32::WHITE,
                                );
                            });

                        let has_submenu = hover_effects.iter().any(|e| matches!(e, HoverEffect::Submenu(_)));
                        let extended_rect = if has_submenu {
                            egui::Rect::from_min_max(
                                egui::pos2(base_rect.left() - 320.0 * scale, base_rect.top()),
                                base_rect.right_bottom(),
                            )
                        } else {
                            base_rect
                        };
                        let pointer_in_extended = ctx
                            .pointer_hover_pos()
                            .map_or(false, |p| extended_rect.contains(p));

                        if (is_hovered || pointer_in_extended) && has_submenu {
                            if let Some(items) = hover_effects.iter().find_map(|e| {
                                if let HoverEffect::Submenu(items) = e {
                                    Some(items)
                                } else {
                                    None
                                }
                            }) {
                                let base_x = base_rect.left() - 310.0 * scale;
                                let mut y = base_rect.top();
                                for (sub_label, action_id) in items {
                                    let sub_pos = egui::pos2(base_x, y);
                                    let mut sub_clicked = false;
                                    let mut sub_bottom = y;
                                    egui::Area::new(egui::Id::new(format!(
                                        "sub_img_{}_{}",
                                        i, action_id
                                    )))
                                    .fixed_pos(sub_pos)
                                    .show(ctx, |ui| {
                                        let font_id = egui::FontId::new(22.0 * scale, egui::FontFamily::Proportional);
                                        // Используем layout для корректной поддержки переносов строк (\n)
                                        let galley = ui.painter().layout(
                                            sub_label.clone(),
                                            font_id.clone(),
                                            egui::Color32::WHITE,
                                            280.0 * scale,
                                        );
                                        let sub_size = egui::vec2(300.0 * scale, galley.size().y + 10.0 * scale);
                                        let (rect, response) = ui.allocate_exact_size(sub_size, egui::Sense::click());
                                        let sub_color = if response.hovered() {
                                            egui::Color32::from_rgb(255, 255, 0)
                                        } else {
                                            egui::Color32::WHITE
                                        };
                                        
                                        let final_galley = if response.hovered() {
                                            ui.painter().layout(
                                                sub_label.clone(),
                                                font_id,
                                                sub_color,
                                                280.0 * scale,
                                            )
                                        } else {
                                            galley
                                        };

                                        ui.painter().galley(
                                            egui::pos2(rect.left() + 10.0 * scale, rect.top() + 5.0 * scale),
                                            final_galley,
                                            sub_color,
                                        );
                                        if response.clicked() {
                                            sub_clicked = true;
                                        }
                                        sub_bottom = rect.bottom();
                                    });
                                    if sub_clicked {
                                        actions.push(action_id.clone());
                                    }
                                    y = sub_bottom + 4.0 * scale;
                                }
                            }
                        }
                    }
                    GuiElement::Slider {
                        id,
                        label_template,
                        value,
                        min,
                        max,
                        step,
                        decimals,
                        size,
                        anchor,
                        offset,
                        color,
                    } => {
                        let scaled_size = (size.0 * scale, size.1 * scale);
                        let scaled_offset = (offset.0 * scale, offset.1 * scale);
                        let (align, offset_vec) = resolve_anchor(*anchor, scaled_offset);
                        let font_size = 26.0 * scale;

                        egui::Area::new(egui::Id::new(format!("slider_{}", id)))
                            .anchor(align, offset_vec)
                            .show(ctx, |ui| {
                                let desired_size =
                                    egui::vec2(scaled_size.0, scaled_size.1);
                                let (rect, response) = ui
                                    .allocate_exact_size(desired_size, egui::Sense::click());
                                let is_hovered = response.hovered();

                                let displayed_value = if is_hovered && wheel_delta != 0.0 {
                                    let nv = (*value + wheel_delta * step)
                                        .clamp(*min, *max);
                                    pending_slider_changes.push((i, nv));
                                    actions.push(format!(
                                        "{}:{:.*}",
                                        id, *decimals as usize, nv
                                    ));
                                    nv
                                } else {
                                    *value
                                };

                                let text = label_template.replace(
                                    "{value}",
                                    &format!("{:.*}", *decimals as usize, displayed_value),
                                );
                                let text = format_text(&text, &objects);

                                let text_color = egui::Color32::from_rgba_unmultiplied(
                                    color[0], color[1], color[2], color[3],
                                );
                                let font_id = egui::FontId::new(
                                    font_size,
                                    egui::FontFamily::Proportional,
                                );
                                ui.painter().text(
                                    egui::pos2(rect.left() + 10.0 * scale, rect.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    text,
                                    font_id,
                                    text_color,
                                );
                            });
                    }
                    GuiElement::KeyBind {
                        action,
                        label_template,
                        scancode,
                        size,
                        anchor,
                        offset,
                        color,
                        hover_color,
                    } => {
                        let scaled_size = (size.0 * scale, size.1 * scale);
                        let scaled_offset = (offset.0 * scale, offset.1 * scale);
                        let (align, offset_vec) = resolve_anchor(*anchor, scaled_offset);
                        let font_size = 26.0 * scale;

                        egui::Area::new(egui::Id::new(format!("keybind_{}", action)))
                            .anchor(align, offset_vec)
                            .show(ctx, |ui| {
                                let desired_size =
                                    egui::vec2(scaled_size.0, scaled_size.1);
                                let (rect, response) = ui
                                    .allocate_exact_size(desired_size, egui::Sense::click());
                                let is_hovered = response.hovered();

                                let displayed_scancode =
                                    if is_hovered && key_pressed.is_some() {
                                        let new_sc = key_pressed.unwrap();
                                        pending_keybind_changes.push((i, new_sc));
                                        actions.push(format!(
                                            "keybind:{}:{}",
                                            action, new_sc
                                        ));
                                        new_sc
                                    } else {
                                        *scancode
                                    };

                                let key_name = scancode_to_name(displayed_scancode);
                                let text = label_template.replace("{key}", &key_name);
                                let text = format_text(&text, &objects);

                                let final_color =
                                    if is_hovered { *hover_color } else { *color };
                                let text_color = egui::Color32::from_rgba_unmultiplied(
                                    final_color[0],
                                    final_color[1],
                                    final_color[2],
                                    final_color[3],
                                );
                                let font_id = egui::FontId::new(
                                    font_size,
                                    egui::FontFamily::Proportional,
                                );
                                ui.painter().text(
                                    egui::pos2(rect.left() + 10.0 * scale, rect.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    text,
                                    font_id,
                                    text_color,
                                );
                            });
                    }
                }
            }
        });

        // Применяем накопленные изменения к сцене
        for (i, new_val) in pending_slider_changes {
            if let Some(GuiElement::Slider { value, .. }) = scene_guard.get_mut(i) {
                *value = new_val;
            }
        }
        for (i, new_sc) in pending_keybind_changes {
            if let Some(GuiElement::KeyBind { scancode, .. }) = scene_guard.get_mut(i) {
                *scancode = new_sc;
            }
        }

        drop(scene_guard);
        drop(objects);

        egui.paint(canvas);
    });

    actions
}

fn resolve_anchor(anchor: Anchor, offset: (f32, f32)) -> (egui::Align2, egui::Vec2) {
    let align = match anchor {
        Anchor::TopLeft => egui::Align2::LEFT_TOP,
        Anchor::TopRight => egui::Align2::RIGHT_TOP,
        Anchor::BottomLeft => egui::Align2::LEFT_BOTTOM,
        Anchor::BottomRight => egui::Align2::RIGHT_BOTTOM,
        Anchor::Center => egui::Align2::CENTER_CENTER,
        Anchor::TopCenter => egui::Align2::CENTER_TOP,
        Anchor::BottomCenter => egui::Align2::CENTER_BOTTOM,
        Anchor::LeftCenter => egui::Align2::LEFT_CENTER,
        Anchor::RightCenter => egui::Align2::RIGHT_CENTER,
    };
    (align, egui::Vec2::new(offset.0, offset.1))
}

fn anchor_rect(
    screen: egui::Rect,
    size: (f32, f32),
    anchor: Anchor,
    offset: (f32, f32),
) -> egui::Rect {
    let sz = egui::vec2(size.0, size.1);
    let ref_pt = match anchor {
        Anchor::TopLeft => egui::pos2(screen.left(), screen.top()),
        Anchor::TopCenter => egui::pos2(screen.center().x, screen.top()),
        Anchor::TopRight => egui::pos2(screen.right(), screen.top()),
        Anchor::LeftCenter => egui::pos2(screen.left(), screen.center().y),
        Anchor::Center => egui::pos2(screen.center().x, screen.center().y),
        Anchor::RightCenter => egui::pos2(screen.right(), screen.center().y),
        Anchor::BottomLeft => egui::pos2(screen.left(), screen.bottom()),
        Anchor::BottomCenter => egui::pos2(screen.center().x, screen.bottom()),
        Anchor::BottomRight => egui::pos2(screen.right(), screen.bottom()),
    };
    let p = ref_pt + egui::vec2(offset.0, offset.1);
    let min = match anchor {
        Anchor::TopLeft => p,
        Anchor::TopCenter => egui::pos2(p.x - sz.x * 0.5, p.y),
        Anchor::TopRight => egui::pos2(p.x - sz.x, p.y),
        Anchor::LeftCenter => egui::pos2(p.x, p.y - sz.y * 0.5),
        Anchor::Center => egui::pos2(p.x - sz.x * 0.5, p.y - sz.y * 0.5),
        Anchor::RightCenter => egui::pos2(p.x - sz.x, p.y - sz.y * 0.5),
        Anchor::BottomLeft => egui::pos2(p.x, p.y - sz.y),
        Anchor::BottomCenter => egui::pos2(p.x - sz.x * 0.5, p.y - sz.y),
        Anchor::BottomRight => egui::pos2(p.x - sz.x, p.y - sz.y),
    };
    egui::Rect::from_min_size(min, sz)
}

fn font_family(name: &str) -> egui::FontFamily {
    match name {
        "proportional" | "Proportional" => egui::FontFamily::Proportional,
        "monospace" | "Monospace" => egui::FontFamily::Monospace,
        other => egui::FontFamily::Name(other.into()),
    }
}

fn format_text(template: &str, objects: &HashMap<String, String>) -> String {
    let mut result = template.to_string();
    for (key, value) in objects {
        result = result.replace(&format!("{{{}}}", key), value);
    }
    result
}

fn load_texture(ctx: &egui::Context, path: &str) -> egui::TextureHandle {
    let mut textures = TEXTURES.lock().unwrap();
    if let Some(tex) = textures.get(path) {
        return tex.clone();
    }

    let img = image::open(path)
        .expect("Failed to load image")
        .to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let pixels = img.into_raw();
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
    let texture = ctx.load_texture(path, color_image, egui::TextureOptions::default());

    textures.insert(path.to_string(), texture.clone());
    texture
}