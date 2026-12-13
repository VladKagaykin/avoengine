use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use sdl2::event::Event;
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
    },
    Button {
        id: String,
        label: String,
        color: [u8; 4],
        size: (f32, f32),
        anchor: Anchor,
        offset: (f32, f32),
        hover_effects: Vec<HoverEffect>,
    },
    Image {
        path: String,
        size: (f32, f32),
        anchor: Anchor,
        offset: (f32, f32),
    },
}

pub static GUI_OBJECTS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub static GUI_SCENE: Mutex<Vec<GuiElement>> = Mutex::new(Vec::new());

static TEXTURES: LazyLock<Mutex<HashMap<String, egui::TextureHandle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static DEFAULT_FONT_PATH: Mutex<Option<String>> = Mutex::new(None);
static FONT_APPLIED: Mutex<bool> = Mutex::new(false);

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

pub fn Update_gui(canvas: &mut Canvas<Window>, events: &[Event]) -> Vec<String> {
    let mut actions = Vec::new();

    EGUI.with(|e| {
        let mut egui_opt = e.borrow_mut();
        let egui = egui_opt.as_mut().expect("GUI not initialized");

        for event in events {
            egui.on_event(&*canvas, event);
        }

        let (w, h) = canvas.window().size();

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

            let scene = GUI_SCENE.lock().unwrap();
            let objects = GUI_OBJECTS.lock().unwrap();

            for (i, element) in scene.iter().enumerate() {
                match element {
                    GuiElement::Text {
                        template,
                        color,
                        font,
                        size,
                        anchor,
                        offset,
                    } => {
                        let text = format_text(template, &objects);
                        let text_color = egui::Color32::from_rgba_unmultiplied(
                            color[0], color[1], color[2], color[3],
                        );
                        let px_size = size * h as f32;
                        let font_id = egui::FontId::new(px_size, font_family(font));
                        let (align, offset_vec) = resolve_anchor(*anchor, *offset);

                        egui::Area::new(egui::Id::new(format!("text_{}", i)))
                            .anchor(align, offset_vec)
                            .show(ctx, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(text)
                                            .color(text_color)
                                            .font(font_id),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend),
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
                    } => {
                        let mut final_color = *color;
                        let mut glow_color: Option<[u8; 4]> = None;
                        let mut submenu: Option<&Vec<(String, String)>> = None;

                        let base_rect =
                            anchor_rect(screen_rect, *size, *anchor, *offset);
                        let has_submenu = hover_effects
                            .iter()
                            .any(|e| matches!(e, HoverEffect::Submenu(_)));
                        let mut hover_rect = base_rect;
                        if has_submenu {
                            hover_rect.max.x += 300.0;
                        }
                        let is_hovered = ctx
                            .pointer_hover_pos()
                            .map_or(false, |p| hover_rect.contains(p));

                        if is_hovered {
                            for effect in hover_effects {
                                match effect {
                                    HoverEffect::Color(c) => final_color = *c,
                                    HoverEffect::Glow(c) => glow_color = Some(*c),
                                    HoverEffect::Submenu(items) => submenu = Some(items),
                                }
                            }
                        }

                        let (align, offset_vec) = resolve_anchor(*anchor, *offset);
                        let mut clicked = false;
                        let mut button_rect = egui::Rect::NOTHING;

                        egui::Area::new(egui::Id::new(format!("btn_{}", id)))
                            .anchor(align, offset_vec)
                            .show(ctx, |ui| {
                                let desired_size = egui::vec2(size.0, size.1);
                                let (rect, response) = ui
                                    .allocate_exact_size(desired_size, egui::Sense::click());

                                                                                                let text_color = egui::Color32::from_rgba_unmultiplied(
                                    final_color[0],
                                    final_color[1],
                                    final_color[2],
                                    final_color[3],
                                );
                                let main_font =
                                    egui::FontId::new(26.0, egui::FontFamily::Proportional);
                                let galley = ui.painter().layout_no_wrap(
                                    label.clone(),
                                    main_font.clone(),
                                    text_color,
                                );
                                let text_pos = egui::pos2(
                                    rect.left() + 10.0,
                                    rect.center().y - galley.size().y * 0.5,
                                );
                                let text_center = text_pos
                                    + egui::vec2(galley.size().x * 0.5, galley.size().y * 0.5);

                                if let Some(gc) = glow_color {
                                    let (r, g, b, _a) = (gc[0], gc[1], gc[2], gc[3]);
                                    for (scale, alpha) in
                                        [(1.35_f32, 25_u8), (1.2, 50), (1.1, 90)]
                                    {
                                        let glow_font = egui::FontId::new(
                                            26.0 * scale,
                                            egui::FontFamily::Proportional,
                                        );
                                        let glow_col = egui::Color32::from_rgba_unmultiplied(
                                            r, g, b, alpha,
                                        );
                                        ui.painter().text(
                                            text_center,
                                            egui::Align2::CENTER_CENTER,
                                            label,
                                            glow_font,
                                            glow_col,
                                        );
                                    }
                                }

                                ui.painter().galley(text_pos, galley, text_color);

                                if response.clicked() {
                                    clicked = true;
                                }
                                button_rect = rect;
                            });

                        if let Some(items) = submenu {
                            let base_x = button_rect.right() + 10.0;
                            let mut y = button_rect.top();
                            for (sub_label, action_id) in items {
                                let sub_pos = egui::pos2(base_x, y);
                                let mut sub_clicked = false;
                                let mut sub_bottom = y + 36.0;
                                egui::Area::new(egui::Id::new(format!(
                                    "sub_{}_{}",
                                    id, action_id
                                )))
                                .fixed_pos(sub_pos)
                                .show(ctx, |ui| {
                                    let sub_size = egui::vec2(200.0, 36.0);
                                    let (rect, response) = ui
                                        .allocate_exact_size(sub_size, egui::Sense::click());
                                    let sub_color = if response.hovered() {
                                        egui::Color32::from_rgb(255, 255, 0)
                                    } else {
                                        egui::Color32::WHITE
                                    };
                                    let font_id = egui::FontId::new(
                                        22.0,
                                        egui::FontFamily::Proportional,
                                    );
                                    ui.painter().text(
                                        egui::pos2(rect.left() + 10.0, rect.center().y),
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
                                y = sub_bottom + 4.0;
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
                    } => {
                        let (align, offset_vec) = resolve_anchor(*anchor, *offset);
                        let texture = load_texture(ctx, path);
                        let size_vec = egui::Vec2::new(size.0, size.1);

                        egui::Area::new(egui::Id::new(format!("img_{}", i)))
                            .anchor(align, offset_vec)
                            .show(ctx, |ui| {
                                ui.add(egui::Image::new((texture.id(), size_vec)));
                            });
                    }
                }
            }
        });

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