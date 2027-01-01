use std::sync::Mutex;
use std::time::Instant;

const PHYSICS_TICK_MULTIPLIER: u128 = 5;

struct TickState {
    start: Instant,
    tick_ms: u128,
}

static Tick_state: Mutex<Option<TickState>> = Mutex::new(None);

pub fn Init_tick_system() {
    let tick_ms = super::Engine_settings.lock().unwrap().tick_speed.max(1) as u128;
    let physics_tick_ms = (tick_ms / PHYSICS_TICK_MULTIPLIER).max(1);
    let mut state = Tick_state.lock().unwrap();
    *state = Some(TickState {
        start: Instant::now(),
        tick_ms,
    });
    println!(
        "[Tick system] Initialized with {} ms per tick ({} ticks/s) and physics ticks ~{} ms ({}x faster)",
        tick_ms,
        1000 / tick_ms,
        physics_tick_ms,
        PHYSICS_TICK_MULTIPLIER
    );
}

pub fn Get_current_tick() -> u128 {
    let state = Tick_state.lock().unwrap();
    match &*state {
        Some(s) => s.start.elapsed().as_millis() / s.tick_ms,
        None => 0,
    }
}

pub fn Get_current_physics_tick() -> u128 {
    let state = Tick_state.lock().unwrap();
    match &*state {
        Some(s) => (s.start.elapsed().as_millis() * PHYSICS_TICK_MULTIPLIER) / s.tick_ms,
        None => 0,
    }
}