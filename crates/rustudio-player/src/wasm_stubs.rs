//! Lightweight WASM shims for native-only `rustudio-player` subsystems
//! (Roblox account OAuth, edit audio preview, gilrs gamepad, play worker thread,
//! CLI harness). Real Luau 745 Play Mode (`play.rs`, `play_game.rs`) runs directly
//! on the main thread on `wasm32`.

use crate::game::Game;

pub mod asset_report {}

pub mod edit_audio {
    use rbx_dom_weak::types::Ref;

    #[derive(Default)]
    pub struct EditAudio;

    impl EditAudio {
        pub fn reset(&mut self) {}
        pub fn has_active(&self) -> bool {
            false
        }
        pub fn preview_state(&self, _r: Ref) -> (bool, f64, f64) {
            (false, 0.0, 0.0)
        }
        pub fn set_muted(&mut self, _muted: bool) {}
        pub fn stop_all(&mut self) {}
        pub fn stop_playback(&mut self) {}
        pub fn toggle(&mut self, _r: Ref, _uri: &str) {}
        pub fn is_playing(&self, _r: Ref) -> bool {
            false
        }
    }
}

pub mod gamepad {
    use glam::{Vec2, Vec3};

    pub struct Input {
        pub slot: usize,
        pub key: &'static str,
        pub state: &'static str,
        pub position: Vec3,
        pub delta: Vec2,
    }

    #[derive(Default)]
    pub struct Frame {
        pub connected: u8,
        pub added: u8,
        pub removed: u8,
        pub vacated: u8,
        pub inputs: Vec<Input>,
    }

    #[derive(Default)]
    pub struct Gamepads {
        reserved: Option<usize>,
    }

    impl Gamepads {
        pub fn new() -> Self {
            Self::default()
        }
        pub fn reserve(&mut self, on: bool) -> Option<usize> {
            self.reserved = on.then_some(0);
            self.reserved
        }
        pub fn poll(&mut self, _active: bool) -> Frame {
            Frame::default()
        }
    }
}

pub mod offscreen {}

pub mod play_teleport {
    pub struct TeleportJob;
    pub struct Teleport {
        pub doc: rustudio_core::doc::Document,
        pub place_id: u64,
        pub universe_id: u64,
        pub arrival: rustudio_engine::play_teleport::Arrival,
    }
}

pub mod play_worker {
    use rbx_dom_weak::types::Ref;
    use crate::game::Game;

    pub struct ThreadedPlay;

    #[derive(Default)]
    pub(crate) struct PlayView {
        pub(crate) has_character: bool,
        pub(crate) skip: rustc_hash::FxHashSet<Ref>,
        pub(crate) chat_on: bool,
        pub(crate) topbar_inset: Option<rustudio_engine::ltypes::LRect>,
        pub(crate) backpack_on: bool,
        pub(crate) hotbar: Vec<(String, String, bool)>,
        pub(crate) status: String,
        pub(crate) settings: Option<crate::play::game::game_menu::MenuSettings>,
    }

    impl Game {
        pub fn use_gameplay_worker(&self) -> bool {
            false
        }
        pub fn has_play_worker(&self) -> bool {
            false
        }
        pub(crate) fn on_play_worker<R: Send + 'static>(
            &mut self,
            _f: impl FnOnce(&mut Game) -> R + Send + 'static,
        ) -> Option<R> {
            None
        }
        pub(crate) fn stop_play_worker(&mut self) {}
        pub(crate) fn show_worker_side(
            &mut self,
            _side: rustudio_engine::runtime::Side,
            _host: &mut dyn crate::game::GameHost,
        ) {
        }
        pub(crate) fn threaded_step(
            &mut self,
            _keyboard: crate::play::PlayKeyboard,
            _dt: f32,
            _host: &mut dyn crate::game::GameHost,
        ) {
        }
        pub(crate) fn threaded_luau(
            &mut self,
            _side: rustudio_engine::runtime::Side,
            _code: &str,
            _identity: u8,
        ) -> Option<String> {
            None
        }
        pub(crate) fn threaded_status(&self) -> Option<String> {
            self.play.as_ref()?.presentation.as_ref().map(|view| view.status.clone())
        }
        pub(crate) fn play_worker_step(
            &mut self,
            _ctx: &egui::Context,
            _dt: f32,
            _host: &mut dyn crate::game::GameHost,
            _no_ui: bool,
            _shift: bool,
        ) {
        }
        pub(crate) fn play_worker_step_hidden(
            &mut self,
            _dt: f32,
            _host: &mut dyn crate::game::GameHost,
            _no_ui: bool,
        ) {
        }
        pub(crate) fn play_worker_sync_ui(&mut self) {}
        pub(crate) fn play_worker_toggle_pause(&mut self) {}
        pub(crate) fn play_worker_show_side(
            &mut self,
            _side: rustudio_engine::runtime::Side,
            _host: &mut dyn crate::game::GameHost,
        ) {
        }
    }
}

pub mod player_app {}

pub mod run_harness {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicI32;

    pub static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

    pub fn frame_grid(dt: f32) -> f32 {
        dt
    }

    pub fn save_png(_image: &egui::ColorImage, _path: &std::path::Path) -> Result<(), String> {
        Err("save_png is not supported on wasm32".into())
    }

    #[derive(Debug, Clone)]
    pub enum HarnessAction {
        UiAction(String),
        PointerAt(f32, f32),
        Shift(bool),
    }

    #[derive(Default)]
    pub struct HarnessInput {
        pub actions: Vec<(f32, HarnessAction)>,
        pub pointer: Option<(f32, f32)>,
        pub shift: bool,
    }

    pub struct BenchCfg {
        pub play: bool,
    }

    pub struct RunHarness {
        pub shot_after: Option<f32>,
        pub log_out: Option<PathBuf>,
        pub input: HarnessInput,
        pub started: rustudio_core::time::Instant,
        pub held: f32,
        pub screenshot: Option<PathBuf>,
        pub screenshot_requested: bool,
        pub start_play: bool,
        pub camera: Option<[f32; 5]>,
        pub shots: Vec<f32>,
        pub shot_next: usize,
        pub shot_lines: Vec<String>,
        pub from_play: bool,
        pub play_started: Option<rustudio_core::time::Instant>,
        pub play_game_time: Option<f32>,
        pub frame_ms: Vec<f32>,
        pub last_frame: Option<rustudio_core::time::Instant>,
        pub no_ui: bool,
        pub no_render: bool,
        pub show_core_gui: bool,
        pub show_core_gui_explicit: bool,
        pub end_after: Option<f32>,
        pub fail_on_error: bool,
        pub result: Option<PathBuf>,
        pub end_value: Option<String>,
        pub run_frames: Vec<f32>,
        pub run_last: Option<rustudio_core::time::Instant>,
        pub run_playing: bool,
        pub finished: bool,
        pub bench: Option<BenchCfg>,
        pub profile: Option<PathBuf>,
    }

    impl RunHarness {
        pub fn bench_frame(&mut self, _game: &mut crate::game::Game, _ctx: &egui::Context, _work_ms: f32, _dt: f32) -> bool {
            false
        }
    }

    impl Default for RunHarness {
        fn default() -> Self {
            Self {
                shot_after: None,
                log_out: None,
                input: HarnessInput::default(),
                started: rustudio_core::sim_clock::now(),
                held: 0.0,
                screenshot: None,
                screenshot_requested: false,
                start_play: false,
                camera: None,
                shots: Vec::new(),
                shot_next: 0,
                shot_lines: Vec::new(),
                from_play: false,
                play_started: None,
                play_game_time: None,
                frame_ms: Vec::new(),
                last_frame: None,
                no_ui: false,
                no_render: false,
                show_core_gui: true,
                show_core_gui_explicit: false,
                end_after: None,
                fail_on_error: false,
                result: None,
                end_value: None,
                run_frames: Vec::new(),
                run_last: None,
                run_playing: false,
                finished: false,
                bench: None,
                profile: None,
            }
        }
    }
}

impl Game {
    pub fn edit_audio_preview_toggle(&mut self, _r: rbx_dom_weak::types::Ref) -> bool {
        false
    }

    pub fn edit_audio_preview_seek(&mut self, _r: rbx_dom_weak::types::Ref, _pos: f64) {}
}
