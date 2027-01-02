use std::cell::RefCell;
use std::time::{Duration, Instant};

use sdl2::event::{Event, WindowEvent};
use sdl2::keyboard::Keycode;
use sdl2::pixels::PixelFormatEnum;
use sdl2::render::{Canvas, Texture, TextureCreator};
use sdl2::video::{Window, WindowContext, GLContext};
use std::sync::atomic::Ordering;

use super::{Engine_settings, Screen};

pub struct SdlState {
    pub sdl: sdl2::Sdl,
    pub _video: sdl2::VideoSubsystem,
    pub event_pump: sdl2::EventPump,
    pub canvas: Canvas<Window>,
    pub texture: Option<Texture>,
    pub gl_ctx: Option<GLContext>,
    pub mouse: sdl2::mouse::MouseUtil,
    pub is_captured: bool,
}

thread_local! {
    static SDL: RefCell<Option<SdlState>> = RefCell::new(None);
    static LAST_FRAME: RefCell<Instant> = RefCell::new(Instant::now());
    static MOUSE_DELTA: RefCell<(i32, i32, i32)> = RefCell::new((0, 0, 0));
    static GUI_EVENTS: RefCell<Vec<Event>> = RefCell::new(Vec::new());
}

fn drain_into_delta(pump: &mut sdl2::EventPump, is_captured: bool) {
    for event in pump.poll_iter() {
        match &event {
            Event::Quit { .. } => std::process::exit(0),
            Event::Window { win_event: WindowEvent::Close, .. } => std::process::exit(0),
            Event::MouseMotion { xrel, yrel, .. } => {
                if is_captured {
                    MOUSE_DELTA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.0 += *xrel;
                        d.1 += *yrel;
                    });
                }
            }
            Event::MouseWheel { y, .. } => {
                if is_captured {
                    MOUSE_DELTA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.2 += *y;
                    });
                }
            }
            _ => {}
        }
        GUI_EVENTS.with(|q| q.borrow_mut().push(event));
    }
}

pub fn Create_window() {
    let s = Engine_settings.lock().unwrap();
    let name = s.window_name.clone();
    let width = s.window_width as u32;
    let height = s.window_height as u32;
    drop(s);

    let sdl = sdl2::init().expect("SDL init failed");
    let video = sdl.video().expect("SDL video subsystem init failed");
    let mouse = sdl.mouse();
    let use_opengl = super::render::USE_OPENGL.load(Ordering::Relaxed);

    if use_opengl {
        let gl_attr = video.gl_attr();
        gl_attr.set_double_buffer(true);
        gl_attr.set_depth_size(24);
    }

    let mut wb = video.window(&name, width, height);
    wb.position_centered().resizable();
    if use_opengl {
        wb.opengl();
    }
    let window = wb.build().expect("failed to create window");

    let gl_ctx = if use_opengl {
        let ctx = window.gl_create_context().expect("gl_create_context failed");
        window.gl_make_current(&ctx).expect("gl_make_current failed");
        gl::load_with(|symbol| {
            video.gl_get_proc_address(symbol) as *const _
        });
        println!("[Window]OpenGL context ready");
        Some(ctx)
    } else {
        None
    };

    let canvas = if use_opengl {
        window.into_canvas().accelerated().build().expect("failed to create canvas")
    } else {
        window.into_canvas().build().expect("failed to create canvas")
    };

    let texture = if use_opengl {
        None
    } else {
        let texture_creator: &'static TextureCreator<WindowContext> =
            Box::leak(Box::new(canvas.texture_creator()));
        Some(texture_creator
            .create_texture_streaming(PixelFormatEnum::RGB888, width, height)
            .expect("failed to create texture"))
    };

    let event_pump = sdl.event_pump().expect("failed to create event pump");

    SDL.with(|c| {
        *c.borrow_mut() = Some(SdlState {
            sdl,
            _video: video,
            event_pump,
            canvas,
            texture,
            gl_ctx,
            mouse,
            is_captured: false,
        });
    });

    println!("[Window]Window created (opengl={})", use_opengl);
}

pub fn Make_gl_current() {
    SDL.with(|c| {
        let guard = c.borrow();
        let state = match guard.as_ref() {
            Some(s) => s,
            None => { eprintln!("[Window] SDL отсутствует на этом потоке"); return; }
        };
        let gl_ctx = match state.gl_ctx.as_ref() {
            Some(c) => c,
            None => { eprintln!("[Window] gl_ctx = None"); return; }
        };
        if let Err(e) = state.canvas.window().gl_make_current(gl_ctx) {
            eprintln!("[Window] gl_make_current FAILED: {}", e);
        }
    });
}

pub fn Drawable_size() -> (usize, usize) {
    SDL.with(|c| {
        let guard = c.borrow();
        let state = guard.as_ref().expect("window not created");
        let (w, h) = state.canvas.window().drawable_size();
        (w as usize, h as usize)
    })
}

pub fn With_canvas_and_pump<F, R>(f: F) -> R
where
    F: FnOnce(&mut Canvas<Window>, &mut sdl2::EventPump) -> R,
{
    SDL.with(|c| {
        let mut guard = c.borrow_mut();
        let state = guard.as_mut().expect("window not created");
        f(&mut state.canvas, &mut state.event_pump)
    })
}

pub fn Convert_frame() -> (Vec<u32>, usize, usize) {
    let screen = Screen.lock().unwrap();
    let h = screen.len();
    let w = screen.first().map_or(0, |r| r.len());
    let mut buf = vec![0u32; w * h];

    let num_threads = super::render::RENDER_THREADS
        .load(std::sync::atomic::Ordering::Relaxed)
        .min(h)
        .max(1);
    let chunk_size = (h + num_threads - 1) / num_threads;
    let buf_slice: &mut [u32] = &mut buf[..];

    std::thread::scope(|s| {
        let mut row_start = 0usize;
        for (src, dst) in screen
            .chunks(chunk_size)
            .zip(buf_slice.chunks_mut(chunk_size * w))
        {
            let cur_start = row_start;
            row_start += src.len();
            let w_loc = w;
            s.spawn(move || {
                for (y_rel, row) in src.iter().enumerate() {
                    let base = y_rel * w_loc;
                    for (x, px) in row.iter().enumerate() {
                        let [r, g, b] = px.color;
                        dst[base + x] = ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
                    }
                }
                let _ = cur_start;
            });
        }
    });

    (buf, w, h)
}

pub fn Update_frame() -> Vec<String> {
    let mut actions = Vec::new();

    SDL.with(|c| {
        let mut guard = c.borrow_mut();
        let state = guard.as_mut().expect("window not created");

        drain_into_delta(&mut state.event_pump, state.is_captured);

        if state.gl_ctx.is_some() {
            if !super::render::FRAME_RENDERED.swap(false, Ordering::Relaxed) {
                let (w, h) = state.canvas.window().drawable_size();
                let gl_ctx = state.gl_ctx.as_ref().unwrap();
                let _ = state.canvas.window().gl_make_current(gl_ctx);

                if !super::render::Restore_cached_frame(w as usize, h as usize) {
                    let empty_color = super::Empty_pixel.lock().unwrap().color;
                    unsafe {
                        gl::BindFramebuffer(gl::FRAMEBUFFER, 0);
                        gl::Viewport(0, 0, w as i32, h as i32);
                        gl::Disable(gl::SCISSOR_TEST);
                        gl::ColorMask(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE);
                        gl::DepthMask(gl::TRUE);
                        gl::ClearColor(empty_color[0] as f32 / 255.0, empty_color[1] as f32 / 255.0, empty_color[2] as f32 / 255.0, 1.0);
                        gl::ClearDepth(1.0);
                        gl::Clear(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT);
                    }
                }
            }

            GUI_EVENTS.with(|q| {
                let mut q = q.borrow_mut();
                let events = std::mem::take(&mut *q);
                let SdlState { canvas, .. } = &mut *state;
                actions = super::gui::Update_gui(canvas, &events);
            });

            state.canvas.present();
            return;
        }

        let (buf, w, h) = Convert_frame();
        let buf_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 4)
        };
        state
            .texture
            .as_mut()
            .expect("software texture not created")
            .update(None, buf_bytes, w * 4)
            .expect("texture update failed");
        state.canvas.clear();
        state
            .canvas
            .copy(state.texture.as_ref().expect("software texture not created"), None, None)
            .expect("canvas copy failed");

        GUI_EVENTS.with(|q| {
            let mut q = q.borrow_mut();
            let events = std::mem::take(&mut *q);
            let SdlState { canvas, .. } = &mut *state;
            actions = super::gui::Update_gui(canvas, &events);
        });

        state.canvas.present();
    });

    actions
}

pub fn Get_pressed_keys() -> Vec<i32> {
    SDL.with(|c| {
        let mut guard = c.borrow_mut();
        let state = guard.as_mut().expect("window not created");

        drain_into_delta(&mut state.event_pump, state.is_captured);

        let mut keys: Vec<i32> = state
            .event_pump
            .keyboard_state()
            .scancodes()
            .filter(|&(_sc, pressed)| pressed)
            .map(|(sc, _)| sc as i32)
            .collect();

        let mouse = state.event_pump.mouse_state();
        if mouse.left() {
            keys.push(-1);
        }
        if mouse.middle() {
            keys.push(-2);
        }
        if mouse.right() {
            keys.push(-3);
        }
        if mouse.x1() {
            keys.push(-4);
        }
        if mouse.x2() {
            keys.push(-5);
        }
        keys
    })
}

pub fn Mouse_capture() {
    SDL.with(|c| {
        let mut guard = c.borrow_mut();
        let state = guard.as_mut().expect("window not created");
        state.mouse.set_relative_mouse_mode(true);
        state.mouse.show_cursor(false);
        let _ = state.canvas.window_mut().set_grab(true);
        state.is_captured = true;
    });
}

pub fn Return_mouse() {
    SDL.with(|c| {
        let mut guard = c.borrow_mut();
        let state = guard.as_mut().expect("window not created");
        state.mouse.set_relative_mouse_mode(false);
        state.mouse.show_cursor(true);
        let _ = state.canvas.window_mut().set_grab(false);
        state.is_captured = false;
    });
}

pub fn Get_mouse() -> Vec<i32> {
    SDL.with(|c| {
        let mut guard = c.borrow_mut();
        let state = guard.as_mut().expect("window not created");

        let (xrel, yrel, wheel) = MOUSE_DELTA.with(|d| {
            let mut d = d.borrow_mut();
            let v = *d;
            *d = (0, 0, 0);
            v
        });

        let m = state.event_pump.mouse_state();
        let mut buttons: i32 = 0;
        if m.left() { buttons |= 1; }
        if m.middle() { buttons |= 2; }
        if m.right() { buttons |= 4; }
        if m.x1() { buttons |= 8; }
        if m.x2() { buttons |= 16; }

        let (dx, dy) = if state.is_captured { (xrel, yrel) } else { (0, 0) };
        vec![m.x(), m.y(), dx, dy, buttons, wheel]
    })
}

pub fn Return_properties() -> &'static RefCell<Option<SdlState>> {
    SDL.with(|c| unsafe {
        &*(c as *const RefCell<Option<SdlState>>)
    })
}