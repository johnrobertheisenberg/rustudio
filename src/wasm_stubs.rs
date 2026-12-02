//! Lightweight WASM stubs for native-only `rustudio` subsystems (plugins,
//! Roblox cloud/account sync, Team Create, MCP server, local project sync,
//! CLI selftest/update/hyprland) so the real 1:1 desktop `RustudioApp` UI
//! compiles directly to `wasm32-unknown-unknown`.

use std::path::PathBuf;
use rbx_dom_weak::types::{Ref, Variant};
use crate::app::{Editor, Tab};

pub(crate) struct WebLiveActivity {
    pub joined: bool,
    pub last_sent: Option<rustudio_core::time::Instant>,
    pub pending_commits: usize,
    pub unsynced: usize,
    pub sync_failed: bool,
}

pub mod native_loop {
    use std::sync::atomic::AtomicBool;
    pub static NATIVE_FRAMES: AtomicBool = AtomicBool::new(false);
}

pub mod studio_hooks {
    pub fn install() {}
}

pub mod frame_watchdog {
    #[derive(Default)]
    pub struct Watchdog;

    impl Watchdog {
        pub fn new(_ctx: egui::Context) -> Self {
            Self
        }
        pub fn start() -> Self {
            Self
        }
        pub fn tick(&self) {}
        pub fn hidden(&self) {}
        pub fn begin(&self, _active: bool) {}
        pub fn stage(&self, _prev: &'static str, _next: &'static str) {}
        pub fn complete(&self) {}
    }
}

pub mod update {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Action {
        None,
        Restart,
    }

    #[derive(Default)]
    pub struct Updater;

    impl Updater {
        pub fn start() -> Self {
            Self
        }
        pub fn show(&mut self, _ctx: &egui::Context) -> Action {
            Action::None
        }
        pub fn available(&self) -> Option<&str> {
            None
        }
        pub fn ui(&mut self, _ctx: &egui::Context) {}
        pub fn banner(&mut self, _ui: &mut egui::Ui) {}
    }

    pub fn installed_exe() -> Option<std::path::PathBuf> {
        None
    }
}

pub mod hypr {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Placement;

    pub fn float_panel_windows() {}
    pub fn preplace(_app_id: &str, _p: Option<&Placement>, _size: [f32; 2], _pos: Option<[f32; 2]>) {}
    pub fn restore(_app_id: &str, _p: &Placement) -> bool {
        true
    }
    pub fn seen(_app_id: &str) -> Option<Placement> {
        None
    }
    pub fn capture(_app_id: &str) -> Option<Placement> {
        None
    }
}

pub mod collaborate_ui {
    #[derive(Default)]
    pub struct CollaborateState;
}

pub mod cloud_ui {
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::Arc;
    use rbx_dom_weak::types::Ref;
    use rustudio_account::{CloudOrigin, Endpoints, Experience, PlaceCache};
    use rustudio_core::time::Instant;

    type Listing = Option<Result<Vec<Experience>, String>>;

    /// An experience list that loads a page at a time (shared with `start_page.rs`).
    #[derive(Default)]
    pub(crate) struct Paged {
        pub list: Listing,
        pub page: u32,
        pub more: bool,
        pub loading: bool,
        pub refreshing: bool,
    }

    impl Paged {
        pub fn fresh() -> Paged {
            Paged { list: Some(Ok(Vec::new())), more: true, ..Default::default() }
        }

        pub fn next_page(&mut self) -> Option<u32> {
            if self.loading || !self.more {
                return None;
            }
            self.loading = true;
            Some(self.page)
        }

        pub fn arrived(&mut self, page: u32, r: Result<(Vec<Experience>, bool), String>) {
            if page != self.page {
                return;
            }
            self.loading = false;
            let refreshing = std::mem::take(&mut self.refreshing);
            match r {
                Ok((rows, more)) if refreshing => {
                    self.list = Some(Ok(rows));
                    self.page = 1;
                    self.more = more;
                }
                Err(_) if refreshing => self.more = false,
                Ok((rows, more)) => {
                    if let Some(Ok(list)) = &mut self.list {
                        list.extend(rows);
                    }
                    self.page += 1;
                    self.more = more;
                }
                Err(e) => {
                    self.list = Some(Err(e));
                    self.more = false;
                }
            }
        }
    }

    #[derive(Debug, Clone)]
    pub(crate) struct LivePeerInfo {
        pub user_id: u64,
        pub name: String,
        pub is_self: bool,
        pub cframe: Option<rbx_types::CFrame>,
        pub idle: bool,
        pub script_guid: String,
        pub script_line: i64,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PickerTab {
        Recent,
        Mine,
        Groups,
        Shared,
    }

    pub mod live_status {
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum Leave {
            Free,
            Ask { lacking: Vec<String>, note: String },
        }
    }

    #[derive(Default)]
    pub struct CloudStatus {
        pub enabled: Option<bool>,
    }

    impl CloudStatus {
        pub fn describe(&self) -> String {
            String::new()
        }
    }

    pub(crate) struct LiveView {
        pub universe: u64,
        pub place: u64,
        pub session: rustudio_net::live::LiveSession,
        pub model: rustudio_net::model::LiveModel,
        pub drafts: crate::live_drafts::DraftStore,
        pub document_id: Option<u64>,
        pub origin: Option<CloudOrigin>,
        pub owner_user: Option<u64>,
        pub own_player: Option<u64>,
        pub players: HashMap<u64, u64>,
        pub selections: HashMap<u64, Vec<u64>>,
        pub collaborators: HashSet<Ref>,
        pub publish_service: Option<u64>,
        pub script_service: Option<u64>,
        pub script_configuration_sent: bool,
        pub next_script_request: u64,
        pub script_commits: HashMap<u64, (u64, Instant, String)>,
        pub labels: HashMap<u64, String>,
        pub unsynced: Vec<String>,
        pub sync_failed: bool,
        pub last_camera: Option<[f32; 5]>,
        pub last_selection: Option<Vec<Ref>>,
        pub last_active: Option<bool>,
        pub last_presence: Instant,
        pub last_activity: Instant,
    }

    pub(crate) enum CloudOpenMsg {
        Opened {
            origin: CloudOrigin,
            bytes: Vec<u8>,
        },
        TeamCreateFound(CloudOrigin),
        Failed(String),
        Done,
    }

    pub struct CloudUi {
        pub open: bool,
        pub tab: Option<PickerTab>,
        pub picker_open: bool,
        pub settings_open: bool,
        pub open_when_ready: Option<(u64, Option<u64>, bool)>,
        pub picker_when_ready: Option<PickerTab>,
        pub status: Option<(u64, CloudStatus)>,
        pub live_collaborators_open: bool,
        pub collaborator_labels: Vec<(glam::Vec3, String)>,
        pub endpoints: Endpoints,
        pub cache: PlaceCache,
        pub open_error: Option<String>,
        pub join: Option<crate::join_ui::JoinProgress>,
        pub(crate) live: Option<LiveView>,
        pub(crate) live_origin: Option<CloudOrigin>,
        pub(crate) tc_confirm: Option<CloudOrigin>,
        pub(crate) tc_dont_show_again: bool,
        pub(crate) tc_risk_accepted: bool,
        pub(crate) open_cancel: Arc<AtomicBool>,
        pub(crate) open_tx: Sender<CloudOpenMsg>,
        pub(crate) open_rx: Receiver<CloudOpenMsg>,
        pub(crate) open_jobs: usize,
        pub(crate) drafts_panel: crate::drafts_panel::DraftsPanelState,
    }

    impl Default for CloudUi {
        fn default() -> Self {
            Self::new()
        }
    }

    impl CloudUi {
        pub fn new() -> Self {
            let (open_tx, open_rx) = channel();
            let accepted = web_sys::window()
                .and_then(|w| w.local_storage().ok().flatten())
                .and_then(|s| s.get_item("rustudio_tc_warning_accepted").ok().flatten())
                .is_some_and(|v| v == "1");
            Self {
                open: false,
                tab: None,
                picker_open: false,
                settings_open: false,
                open_when_ready: None,
                picker_when_ready: None,
                status: None,
                live_collaborators_open: false,
                collaborator_labels: Vec::new(),
                endpoints: Endpoints::default(),
                cache: PlaceCache::default(),
                open_error: None,
                join: None,
                live: None,
                live_origin: None,
                tc_confirm: None,
                tc_dont_show_again: accepted,
                tc_risk_accepted: accepted,
                open_cancel: Arc::new(AtomicBool::new(false)),
                open_tx,
                open_rx,
                open_jobs: 0,
                drafts_panel: crate::drafts_panel::DraftsPanelState::default(),
            }
        }
        pub fn busy(&self) -> bool {
            self.open_jobs > 0 || self.join.is_some()
        }
        pub fn forget_lists(&mut self) {
            self.open_error = None;
        }
        pub fn open_picker(&mut self, _tab: PickerTab) {}
        pub fn refresh(&mut self, _client: Option<rustudio_core::assets::SharedClient>, _tab: Option<PickerTab>) {}
        pub fn icon(&self, _universe: u64) -> Option<egui::TextureHandle> {
            None
        }
        pub fn drop_live(&mut self) {
            self.live = None;
            self.live_origin = None;
            self.collaborator_labels.clear();
        }
        pub fn cancel_open(&mut self) {
            self.open_cancel.store(true, Ordering::Release);
            self.open_cancel = Arc::new(AtomicBool::new(false));
        }
    }
}

pub mod char_builder {
    #[derive(Default)]
    pub struct CharBuilder {
        pub open: bool,
    }
}

pub mod file_sync {
    #[derive(Default)]
    pub struct FileSync {
        pub pick: String,
    }

    impl FileSync {
        pub fn connected(&self) -> bool {
            false
        }
    }
}

pub mod project {
    use std::path::{Path, PathBuf};
    pub fn name_of(p: &Path) -> String {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
    pub fn project_files(_dir: &Path) -> Vec<PathBuf> {
        Vec::new()
    }
}

pub mod project_config {
    pub fn set_active(_cfg: Option<()>) {}
}
pub mod project_export {}

pub mod project_sync {
    pub struct ProjectState;
}

pub mod project_ui {
    pub struct ExportDialog {
        pub parent: String,
    }
    pub struct SettingsDialog;
}

pub mod selftest {
    pub struct SelfTest;
    impl SelfTest {
        pub fn inject(&mut self, _raw: &mut egui::RawInput) {}
    }
    pub fn running() -> bool {
        false
    }
}

pub mod ui_shots {
    pub struct UiShots;
    impl UiShots {
        pub fn inject(&mut self, _raw: &mut egui::RawInput) {}
    }
}

pub mod toolbox {
    use std::collections::HashMap;
    use rbx_dom_weak::types::Ref;

    #[derive(Default)]
    pub struct Preview;

    impl Preview {
        pub fn frames(
            &mut self,
            _doc: &mut rustudio_core::doc::Document,
        ) -> HashMap<Ref, rustudio_render::render::vf::Request> {
            HashMap::new()
        }
        pub fn set_texture<F>(&mut self, _f: F)
        where
            F: Fn(Ref) -> Option<(egui::TextureId, [u32; 2])>,
        {
        }
    }

    #[derive(Default)]
    pub struct ToolboxUi {
        pub card_rects: Vec<(u64, egui::Rect)>,
        pub ask_buttons: Vec<(String, egui::Rect)>,
        pub want_width: Option<f32>,
        pub action_seq: u64,
    }

    #[derive(Default)]
    pub struct Toolbox {
        pub ui: ToolboxUi,
        pub preview: Preview,
    }

    pub mod ui {
        #[derive(Clone, Debug)]
        pub struct ToolboxDrag(pub u64);
    }

    pub mod insert {
        #[derive(Clone, Copy, Debug)]
        pub enum Target {
            Parent(rbx_dom_weak::types::Ref),
        }
    }
}

pub mod asset_manager {
    #[derive(Default)]
    pub struct AssetManager;
}

pub mod game_settings_ui {
    use rbx_dom_weak::types::{Ref, Variant};

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum SettingsPage {
        BasicInfo,
        Permissions,
        Communication,
        Security,
        Monetization,
        #[default]
        World,
        AdditionalSettings,
    }

    impl SettingsPage {
        pub fn parse(s: &str) -> Option<Self> {
            match s.to_ascii_lowercase().as_str() {
                "basicinfo" | "basic_info" | "basic" => Some(Self::BasicInfo),
                "permissions" => Some(Self::Permissions),
                "communication" => Some(Self::Communication),
                "security" => Some(Self::Security),
                "monetization" => Some(Self::Monetization),
                "world" => Some(Self::World),
                "additional" | "additionalsettings" | "additional_settings" => Some(Self::AdditionalSettings),
                _ => None,
            }
        }
    }

    #[derive(Default)]
    pub struct GameSettingsState {
        pub open: bool,
        pub page: SettingsPage,
        pub gravity: f32,
        pub walk_speed: f32,
        pub jump_height: f32,
        pub auto_jump: bool,
        pub http_enabled: bool,
    }

    impl GameSettingsState {
        pub fn reset_for_new_place(&mut self) {
            self.open = false;
        }
    }

    impl crate::app::Editor {
        pub fn open_game_settings(&mut self) {
            let doc = &self.game.doc;
            let find_svc = |name: &str| -> Option<Ref> {
                doc.dom
                    .root()
                    .children()
                    .iter()
                    .copied()
                    .find(|&r| doc.dom.get_by_ref(r).is_some_and(|i| i.class == name))
            };
            self.game_settings.gravity = find_svc("Workspace")
                .and_then(|r| match doc.prop(r, "Gravity") {
                    Some(Variant::Float32(v)) => Some(v),
                    _ => None,
                })
                .unwrap_or(196.2);
            self.game_settings.walk_speed = find_svc("StarterPlayer")
                .and_then(|r| match doc.prop(r, "CharacterWalkSpeed") {
                    Some(Variant::Float32(v)) => Some(v),
                    _ => None,
                })
                .unwrap_or(16.0);
            self.game_settings.jump_height = find_svc("StarterPlayer")
                .and_then(|r| match doc.prop(r, "CharacterJumpHeight") {
                    Some(Variant::Float32(v)) => Some(v),
                    _ => None,
                })
                .unwrap_or(7.2);
            self.game_settings.auto_jump = find_svc("StarterPlayer")
                .and_then(|r| match doc.prop(r, "AutoJumpEnabled") {
                    Some(Variant::Bool(v)) => Some(v),
                    _ => None,
                })
                .unwrap_or(true);
            self.game_settings.http_enabled = find_svc("HttpService")
                .and_then(|r| match doc.prop(r, "HttpEnabled") {
                    Some(Variant::Bool(v)) => Some(v),
                    _ => None,
                })
                .unwrap_or(false);
            self.game_settings.open = true;
        }

        pub fn game_settings_picked_image(&mut self, _is_icon: bool, _path: std::path::PathBuf) {}

        pub fn game_settings_window(&mut self, ctx: &egui::Context) {
            if !self.game_settings.open {
                return;
            }
            let mut open = true;
            let mut apply = false;
            egui::Window::new("Experience Settings (Local)")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(360.0)
                .show(ctx, |ui| {
                    ui.heading("World");
                    ui.add(egui::Slider::new(&mut self.game_settings.gravity, 0.0..=500.0).text("Gravity"));
                    ui.add(egui::Slider::new(&mut self.game_settings.walk_speed, 0.0..=100.0).text("WalkSpeed"));
                    ui.add(egui::Slider::new(&mut self.game_settings.jump_height, 0.0..=50.0).text("JumpHeight"));
                    ui.checkbox(&mut self.game_settings.auto_jump, "AutoJumpEnabled");
                    ui.separator();
                    ui.heading("Security");
                    ui.checkbox(&mut self.game_settings.http_enabled, "Allow HTTP Requests (HttpEnabled)");
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            apply = true;
                        }
                        if ui.button("Cancel").clicked() {
                            self.game_settings.open = false;
                        }
                    });
                });
            if !open {
                self.game_settings.open = false;
            }
            if apply {
                let mut set_p = |svc: &str, prop: &str, val: Variant| {
                    let target = self
                        .game
                        .doc
                        .dom
                        .root()
                        .children()
                        .iter()
                        .copied()
                        .find(|&r| self.game.doc.dom.get_by_ref(r).is_some_and(|i| i.class == svc));
                    if let Some(r) = target {
                        self.game.doc.set_prop_live(r, rbx_dom_weak::ustr(prop), val);
                    }
                };
                set_p("Workspace", "Gravity", Variant::Float32(self.game_settings.gravity));
                set_p("StarterPlayer", "CharacterWalkSpeed", Variant::Float32(self.game_settings.walk_speed));
                set_p("StarterPlayer", "CharacterJumpHeight", Variant::Float32(self.game_settings.jump_height));
                set_p("StarterPlayer", "AutoJumpEnabled", Variant::Bool(self.game_settings.auto_jump));
                set_p("HttpService", "HttpEnabled", Variant::Bool(self.game_settings.http_enabled));
                self.game_settings.open = false;
            }
        }
    }
}

pub mod plugin_host {
    use std::collections::HashSet;
    use rbx_dom_weak::types::Ref;

    pub use rustudio_engine::runtime::domains::plugin_api::PluginId;

    #[derive(Clone, Debug)]
    pub enum PluginSource {
        Native(String),
    }

    #[derive(Clone, Debug)]
    pub struct PluginInfo {
        pub id: PluginId,
        pub name: String,
        pub source: PluginSource,
        pub running: bool,
        pub errors: Vec<String>,
    }

    pub struct DummyRt {
        pub lua: (),
    }

    #[derive(Clone, Debug, Default)]
    pub struct BuiltinButton {
        pub icon: String,
        pub active: bool,
        pub enabled: bool,
    }

    pub struct PluginHost {
        native: crate::plugin_host::native::NativePluginHost,
        next: u32,
    }

    impl Default for PluginHost {
        fn default() -> Self {
            Self {
                native: crate::plugin_host::native::NativePluginHost::default(),
                next: 1,
            }
        }
    }

    impl PluginHost {
        pub fn set_repaint_context(&mut self, _ctx: egui::Context) {}
        pub fn has_active_mouse(&self) -> bool {
            false
        }
        pub fn wants_keyboard(&self) -> bool {
            false
        }
        pub fn selected_ribbon_tool(&self) -> Option<&str> {
            None
        }
        pub fn active_plugin(&self) -> Option<PluginId> {
            None
        }
        pub fn deactivate_all(&mut self) {}
        pub fn loaded_ids(&self) -> HashSet<String> {
            HashSet::new()
        }
        pub fn alloc_id(&mut self) -> PluginId {
            let id = PluginId(self.next);
            self.next += 1;
            id
        }
        pub fn native(&self) -> &crate::plugin_host::native::NativePluginHost {
            &self.native
        }
        pub fn native_mut(&mut self) -> &mut crate::plugin_host::native::NativePluginHost {
            &mut self.native
        }
        pub fn register_native_factory(&mut self, entry: crate::plugin_host::native::NativePluginEntry) {
            self.native.register_factory(entry);
        }
        pub fn load_native(&mut self, native_id: &str) -> Result<PluginId, String> {
            let next = &mut self.next;
            self.native.load(native_id, || {
                let id = PluginId(*next);
                *next += 1;
                id
            })
        }
        pub fn unload_native(
            &mut self,
            native_id: &str,
            ctx: Option<&mut crate::plugin_host::native::NativeHostCtx<'_>>,
        ) -> bool {
            self.native.unload(native_id, ctx)
        }
        pub fn sync_native_builtins(
            &mut self,
            choices: rustudio_core::rustudio_settings::BuiltinToolChoices,
            ctx: Option<&mut crate::plugin_host::native::NativeHostCtx<'_>>,
        ) {
            let next = &mut self.next;
            self.native.sync_builtin_choices(
                choices,
                || {
                    let id = PluginId(*next);
                    *next += 1;
                    id
                },
                ctx,
            );
        }
        pub fn native_plugin<T: crate::plugin_host::native::NativePlugin>(&self, native_id: &str) -> Option<&T> {
            self.native.get::<T>(native_id)
        }
        pub fn native_plugin_mut<T: crate::plugin_host::native::NativePlugin>(&mut self, native_id: &str) -> Option<&mut T> {
            self.native.get_mut::<T>(native_id)
        }
        pub fn script_opened(&mut self, _r: Ref) {}
        pub fn script_closed(&mut self, _r: Ref) {}
        pub fn script_changed(&mut self, _r: Ref) {}
        pub fn replace_builtins(&mut self, _choices: rustudio_core::rustudio_settings::BuiltinToolChoices) {}
        pub fn wake_plugin_by_name(&mut self, _name: &str) {}
        pub fn needs_idle_tick(&self) -> bool {
            false
        }
        pub fn with_edit<F, R>(&mut self, _doc: &mut rustudio_core::doc::Document, _f: F) -> Option<R>
        where
            F: FnOnce(&mut DummyRt) -> R,
        {
            None
        }
    }

    pub mod api {
        pub mod script_editor {
            use rbx_dom_weak::types::Ref;
            pub fn has_callbacks(_lua: &()) -> (bool, bool) {
                (false, false)
            }
            pub fn autocomplete(_lua: &(), _r: Ref, _line: i64, _ch: i64) -> Result<Vec<(String, String)>, ()> {
                Ok(Vec::new())
            }
            pub fn analyze(_lua: &(), _r: Ref) -> Result<Vec<(i64, String)>, ()> {
                Ok(Vec::new())
            }
        }
    }

    pub mod script_docs {
        use rbx_dom_weak::types::Ref;

        pub fn sync_tabs(_tabs: &[Ref]) {}
        pub fn set_active(_r: Option<Ref>) {}
        pub fn is_open(_r: Ref) -> bool {
            false
        }
        pub fn open(_r: Ref, _src: Option<&str>, _show: bool) {}
        pub fn pos_of(text: &str, idx: usize) -> (i64, i64) {
            let mut line = 1i64;
            let mut col = 1i64;
            for (i, ch) in text.chars().enumerate() {
                if i >= idx {
                    break;
                }
                if ch == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
            }
            (line, col)
        }
        pub fn index_of(text: &str, want_line: i64, want_col: i64) -> usize {
            let mut line = 1i64;
            let mut col = 1i64;
            for (i, ch) in text.chars().enumerate() {
                if line == want_line && col == want_col {
                    return i;
                }
                if ch == '\n' {
                    if line == want_line {
                        return i;
                    }
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
            }
            text.chars().count()
        }
        pub fn set_selection(_r: Ref, _sel: (i64, i64, i64, i64), _focused: bool) {}
        pub fn take_selection_request(_r: Ref) -> Option<(i64, i64, i64, i64)> {
            None
        }
        pub fn diff(_old: &str, _new: &str) -> Option<()> {
            None
        }
        pub fn changed(_r: Ref, _changes: Vec<()>) {}
    }

    pub mod builtin_lazy {
        pub const ATTACHMENT_MENU_ITEMS: &[(&str, &str)] = &[];
        pub const CONSTRAINT_MENU_ITEMS: &[Option<(&str, &str)>] = &[];
    }

    pub mod ui_ribbon {
        #[derive(Default)]
        pub struct ShortcutsUi {
            pub open: bool,
        }

        #[derive(Default)]
        pub struct PluginUi {
            pub shortcuts: ShortcutsUi,
        }
    }

    pub mod widgets_ui {
        use std::collections::HashMap;
        use std::path::PathBuf;
        use rbx_dom_weak::types::Ref;

        #[derive(Default)]
        pub struct PluginUi {
            pub press_taken: bool,
        }

        impl PluginUi {
            pub fn has_text_focus(&self) -> bool {
                false
            }
            pub fn collect_viewport_frames(&self, _out: &mut std::collections::HashSet<Ref>) {}
            pub fn collect_vf_requests(
                &self,
                _doc: &rustudio_core::doc::Document,
                _out: &mut HashMap<Ref, rustudio_render::render::vf::Request>,
            ) {
            }
            pub fn vf_size_of(&self, _r: Ref) -> Option<[u32; 2]> {
                None
            }
            pub fn set_vf_textures<F>(&mut self, _f: F)
            where
                F: Fn(Ref) -> Option<(egui::TextureId, [u32; 2])>,
            {
            }
        }

        pub fn set_persist_dir(_dir: Option<PathBuf>) {}
        pub fn on_exit() {}
        pub fn float_size(_tab: &crate::app::Tab) -> Option<[f32; 2]> {
            None
        }
        pub fn set_dock_area(_rect: egui::Rect) {}
        pub fn is_studio_placed_plugin_tab(_tab: &crate::app::Tab) -> bool {
            false
        }
        pub fn window_title(_key: &str) -> Option<String> {
            None
        }
        pub fn slot_placement(_key: &str) -> Option<(&'static str, String, Option<&'static str>)> {
            None
        }
        pub fn slot_key(_n: u32) -> &'static str {
            "plugin"
        }
    }
}

pub mod plugin_store {
    use std::path::PathBuf;

    pub fn default_root() -> PathBuf {
        PathBuf::new()
    }

    pub fn default_plugins_dir() -> PathBuf {
        PathBuf::new()
    }

    pub struct Store {
        pub plugins_dir: PathBuf,
    }

    impl Store {
        pub fn open(_root: PathBuf, dir: PathBuf, _uid: u64) -> Self {
            Self { plugins_dir: dir }
        }
        pub fn ensure_plugins_dir(&self) -> Result<(), String> {
            Ok(())
        }
        pub fn local_save_path(&self, name: &str, ext: &str) -> PathBuf {
            PathBuf::from(format!("{name}.{ext}"))
        }
    }

    pub mod runtime {
        #[derive(Default)]
        pub struct HostBridge;
    }

    pub mod ui {
        #[derive(Default)]
        pub struct ManagerUi {
            pub open: bool,
            pub find: bool,
            pub query: String,
            pub perms_page: Option<String>,
        }

        pub fn open_plugins_folder(_mgr: &mut super::manager::PluginManager) {}
    }

    pub mod manager {
        pub struct PluginManager {
            pub open: bool,
            pub ui: super::ui::ManagerUi,
            pub store: super::Store,
        }

        impl PluginManager {
            pub fn new(store: super::Store, _bridge: Box<super::runtime::HostBridge>) -> Self {
                Self {
                    open: false,
                    ui: Default::default(),
                    store,
                }
            }
            pub fn on_place_opened(&mut self) {}
            pub fn search(&mut self, _client: Option<rustudio_core::assets::SharedClient>, _q: String) {}
            pub fn set_enabled(&mut self, _client: Option<rustudio_core::assets::SharedClient>, _id: &str, _on: bool) {}
            pub fn save_local(&mut self, _path: &std::path::Path, _bytes: &[u8]) -> Result<(), String> {
                Err("Local plugins are not supported in browser yet".into())
            }
        }
    }
}

fn live_source_text(value: &rustudio_net::replicator::PropValue) -> Option<String> {
    use rustudio_net::replicator::PropValue as P;
    match value {
        P::String(s) => Some(s.clone()),
        P::SharedString(b) | P::CachedSharedString { bytes: b, .. } => {
            Some(String::from_utf8_lossy(b).into_owned())
        }
        _ => None,
    }
}

fn to_doc_cloud_origin(o: &rustudio_account::CloudOrigin) -> rustudio_core::doc::CloudOrigin {
    rustudio_core::doc::CloudOrigin {
        universe_id: o.universe_id,
        place_id: o.place_id,
        version: o.version,
        name: o.name.clone(),
        experience: o.experience.clone(),
        root_place_id: o.root_place_id,
        creator_id: o.creator_id,
        creator_type: o.creator_type.enum_value(),
    }
}

fn persist_tc_warning_accepted_web() {
    if let Some(s) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = s.set_item("rustudio_tc_warning_accepted", "1");
    }
}

impl Editor {
    pub fn open_team_create(&mut self, universe: u64, place: u64) {
        let pending_origin = self
            .cloud
            .live_origin
            .take()
            .filter(|o| o.place_id == place && (o.universe_id == 0 || o.universe_id == universe));
        self.cloud.drop_live();
        self.cloud.open_error = None;
        let j = self
            .cloud
            .join
            .get_or_insert_with(|| crate::join_ui::JoinProgress::new(place));
        if j.place != place {
            *j = crate::join_ui::JoinProgress::new(place);
        }
        if j.universe == 0 {
            let name = pending_origin
                .as_ref()
                .map(|o| o.name.as_str())
                .unwrap_or("");
            let exp = pending_origin
                .as_ref()
                .map(|o| o.experience.as_str())
                .unwrap_or("");
            j.found(universe, name, exp);
        }
        match rustudio_net::live::LiveSession::connect(universe, place) {
            Ok(session) => {
                let now = rustudio_core::time::Instant::now();
                let origin = pending_origin;
                self.cloud.live = Some(cloud_ui::LiveView {
                    universe,
                    place,
                    session,
                    model: rustudio_net::model::LiveModel::new(),
                    drafts: crate::live_drafts::DraftStore::for_place(place),
                    document_id: None,
                    origin,
                    owner_user: None,
                    own_player: None,
                    players: std::collections::HashMap::new(),
                    selections: std::collections::HashMap::new(),
                    collaborators: std::collections::HashSet::new(),
                    publish_service: None,
                    script_service: None,
                    script_configuration_sent: false,
                    next_script_request: 1,
                    script_commits: std::collections::HashMap::new(),
                    labels: std::collections::HashMap::new(),
                    unsynced: Vec::new(),
                    sync_failed: false,
                    last_camera: None,
                    last_selection: None,
                    last_active: None,
                    last_presence: now,
                    last_activity: now,
                });
            }
            Err(e) => {
                let msg = e.to_string();
                if let Some(j) = self.cloud.join.as_mut() {
                    j.fail(msg.clone());
                }
                self.cloud.open_error = Some(msg.clone());
                self.error(format!("Team Create: {msg}"));
            }
        }
    }

    pub fn begin_team_create_join(&mut self, o: rustudio_account::CloudOrigin) {
        let j = self
            .cloud
            .join
            .get_or_insert_with(|| crate::join_ui::JoinProgress::new(o.place_id));
        j.found(o.universe_id, &o.name, &o.experience);
        self.info(format!(
            "Team Create is on for {} (universe {}): joining the live session",
            o.experience, o.universe_id
        ));
        self.cloud.live_origin = Some(o.clone());
        self.open_team_create(o.universe_id, o.place_id);
    }

    fn tc_confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(origin) = self.cloud.tc_confirm.clone() else {
            return;
        };
        let mut choice: Option<&str> = None;
        egui::Window::new("Team Create Warning")
            .id(egui::Id::new("tc_confirm_modal"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([440.0, 0.0])
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(format!("\"{}\" has Team Create enabled.", origin.experience))
                        .strong(),
                );
                ui.add_space(6.0);
                ui.label(
                    "Joining a live Team Create session from Rustudio Web runs RUPP + QUIC v1 + \
                     TLS 1.3 directly in your browser over the local WebSocket-to-UDP relay. \
                     Using an unofficial client may risk account moderation or sync issues \
                     compared to opening a local copy.",
                );
                ui.add_space(8.0);
                ui.checkbox(&mut self.cloud.tc_dont_show_again, "Don't show this warning again");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Open Local Copy (Safe)").clicked() {
                        choice = Some("copy");
                    }
                    if ui
                        .add(egui::Button::new(
                            egui::RichText::new("Join Live Session Anyway")
                                .color(egui::Color32::from_rgb(255, 200, 140)),
                        ))
                        .clicked()
                    {
                        choice = Some("join");
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some("cancel");
                    }
                });
            });
        match choice {
            Some("join") => {
                self.cloud.tc_confirm = None;
                self.cloud.tc_risk_accepted = true;
                if self.cloud.tc_dont_show_again {
                    persist_tc_warning_accepted_web();
                }
                self.begin_team_create_join(origin);
            }
            Some("copy") => {
                self.cloud.tc_confirm = None;
                self.perform_open_cloud(origin.place_id, None, true);
            }
            Some("cancel") => {
                self.cloud.tc_confirm = None;
            }
            _ => {}
        }
    }

    pub fn reset_cloud_save_dialogs(&mut self) {}

    pub fn cloud_poll(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.cloud.open_rx.try_recv() {
            match msg {
                cloud_ui::CloudOpenMsg::Opened { origin, bytes } => {
                    self.cloud.open_error = None;
                    self.cloud.join = None;
                    let title = if origin.name.is_empty() {
                        format!("Place {}", origin.place_id)
                    } else {
                        origin.name.clone()
                    };
                    match rustudio_core::doc::Document::from_place_bytes(&bytes, title.clone()) {
                        Ok(mut doc) => {
                            crate::start_page::templates::migrate_lighting(&mut doc);
                            doc.cloud = Some(to_doc_cloud_origin(&origin));
                            self.cloud.cache.remember_recent(origin.clone());
                            self.set_document(doc);
                            self.info(format!(
                                "Opened {title} (place {}, v{})",
                                origin.place_id, origin.version
                            ));
                        }
                        Err(e) => {
                            let msg = format!("Couldn't open {title}: {e}");
                            self.cloud.open_error = Some(msg.clone());
                            self.error(msg);
                        }
                    }
                    ctx.request_repaint();
                }
                cloud_ui::CloudOpenMsg::TeamCreateFound(origin) => {
                    self.cloud.open_error = None;
                    if self.cloud.tc_risk_accepted {
                        self.begin_team_create_join(origin);
                    } else {
                        self.cloud.join = None;
                        self.cloud.tc_confirm = Some(origin);
                    }
                    ctx.request_repaint();
                }
                cloud_ui::CloudOpenMsg::Failed(e) => {
                    if let Some(j) = self.cloud.join.as_mut() {
                        j.fail(e.clone());
                    }
                    self.cloud.open_error = Some(e.clone());
                    self.error(format!("Open from Roblox failed: {e}"));
                    ctx.request_repaint();
                }
                cloud_ui::CloudOpenMsg::Done => {
                    self.cloud.open_jobs = self.cloud.open_jobs.saturating_sub(1);
                    ctx.request_repaint();
                }
            }
        }
        self.poll_live_web(ctx);
    }

    fn poll_live_web(&mut self, ctx: &egui::Context) {
        self.game.extra_adorn.clear();
        self.game.extra_highlights.clear();
        self.cloud.collaborator_labels.clear();
        let Some(mut live) = self.cloud.live.take() else {
            return;
        };
        if let Some(live_doc) = live.document_id {
            if live_doc != self.game.doc.id {
                // Play shows its own document and keeps the live one aside: keep
                // the Team Create session alive (server changes wait in its queue
                // and apply when Play stops).
                if self.game.play_saved_doc().is_some_and(|d| d.id == live_doc) {
                    self.cloud.live = Some(live);
                    return;
                }
                return;
            }
        }

        // 1. Plan and transmit local edits from the change journal.
        if live.document_id == Some(self.game.doc.id) {
            match self.game.doc.marks_for(rustudio_core::doc::Reader::TeamCreate) {
                rustudio_core::doc::Marks::All => {
                    live.sync_failed = true;
                    live.unsynced.push("a burst of edits too large for the change journal".into());
                    self.error("Team Create: too many edits at once for the change journal");
                }
                rustudio_core::doc::Marks::Some(marks) if !marks.is_empty() => {
                    let plan = crate::live_sync::plan(&self.game.doc, &mut live.model, &marks, &mut || {
                        live.session.allocate_id().map_err(|e| e.to_string())
                    });
                    for (_, msg) in plan.unsynced {
                        live.sync_failed = true;
                        self.error(format!("Team Create: {msg}"));
                        live.unsynced.push(msg);
                    }
                    for (_, msg) in plan.skipped {
                        self.warn(format!("Team Create: {msg}"));
                        live.unsynced.push(msg);
                    }
                    for op in plan.ops {
                        match op {
                            crate::live_sync::LiveOp::Create {
                                reference,
                                id,
                                class,
                                parent,
                                props,
                            } => {
                                live.labels
                                    .insert(id, crate::live_sync::path(&self.game.doc, reference));
                                if let Err(e) = live.session.send_create(id, class, parent, props) {
                                    live.sync_failed = true;
                                    self.error(format!("Team Create: {e}"));
                                }
                            }
                            crate::live_sync::LiveOp::Reparent { reference, id, parent } => {
                                live.labels
                                    .insert(id, crate::live_sync::path(&self.game.doc, reference));
                                if let Err(e) = live.session.send_reparent(id, parent) {
                                    live.sync_failed = true;
                                    self.error(format!("Team Create: {e}"));
                                }
                            }
                            crate::live_sync::LiveOp::Property {
                                reference,
                                id,
                                class,
                                name,
                                value,
                            } => {
                                live.labels
                                    .insert(id, crate::live_sync::path(&self.game.doc, reference));
                                if let Err(e) = live.session.send_property(id, class, name, value) {
                                    live.sync_failed = true;
                                    self.error(format!("Team Create: {e}"));
                                }
                            }
                            crate::live_sync::LiveOp::Source { id, text } => {
                                if let Err(e) = live.drafts.edit(id, text) {
                                    self.warn(format!("Team Create draft: {e}"));
                                }
                            }
                            crate::live_sync::LiveOp::Delete { reference, id } => {
                                live.labels
                                    .insert(id, crate::live_sync::path(&self.game.doc, reference));
                                if let Err(e) = live.session.send_delete(id) {
                                    live.sync_failed = true;
                                    self.error(format!("Team Create: {e}"));
                                }
                            }
                        }
                    }
                }
                rustudio_core::doc::Marks::Some(_) => {}
            }
        }

        // 2. Drain incoming live events from the WebSocket/QUIC worker.
        let mut keep = true;
        let mut changed = false;
        let mut live_rebuild = false;
        let mut live_marks: Vec<rustudio_core::doc::Mark> = Vec::new();
        let was_dirty = self.game.doc.dirty();
        let joining = live.document_id.is_none();

        while let Ok(event) = live.session.events.try_recv() {
            use rustudio_net::live::LiveEvent;
            match event {
                LiveEvent::Stage(s) => {
                    if let Some(j) = self.cloud.join.as_mut() {
                        j.stage(s);
                    }
                }
                LiveEvent::Waiting(attempt, msg) => {
                    if let Some(j) = self.cloud.join.as_mut() {
                        j.waiting(attempt, msg);
                    }
                }
                LiveEvent::Identity(user) => {
                    live.owner_user = Some(user);
                }
                LiveEvent::Batch(ops) => {
                    if live.document_id.is_some() {
                        std::mem::swap(live.model.dom_mut(), &mut self.game.doc.dom);
                    }
                    for op in ops {
                        if let rustudio_net::replicator::RepOp::Event { id, name, args } = &op {
                            if name == "Player.CloudEditSelectionChanged" {
                                let refs = args
                                    .first()
                                    .and_then(|v| match v {
                                        rustudio_net::replicator::PropValue::Array(a) => Some(
                                            a.iter()
                                                .filter_map(|x| match x {
                                                    rustudio_net::replicator::PropValue::Ref(Some(r)) => Some(*r),
                                                    _ => None,
                                                })
                                                .collect::<Vec<_>>(),
                                        ),
                                        _ => None,
                                    })
                                    .unwrap_or_default();
                                log::info!(
                                    "Team Create (web) peer selection: player={id:#x} count={}",
                                    refs.len()
                                );
                                live.selections.insert(*id, refs);
                            }
                            if Some(*id) == live.script_service
                                && name == "LiveScriptingService.AtomicOperationStatus"
                            {
                                use rustudio_net::replicator::PropValue as P;
                                let req = args.first().and_then(|v| match v {
                                    P::Int(n) | P::Int64(n) => Some(*n as u64),
                                    _ => None,
                                });
                                let ok = args.get(1).is_some_and(|v| matches!(v, P::Bool(true)));
                                if let Some(req_id) = req {
                                    if let Some((script_id, _, committed_text)) =
                                        live.script_commits.remove(&req_id)
                                    {
                                        if ok {
                                            live.drafts.confirmed(script_id, committed_text);
                                            self.info("Script commit confirmed by Team Create server");
                                        } else {
                                            live.drafts.rejected(script_id);
                                            self.warn("Script commit rejected by Team Create server (newer version exists)");
                                        }
                                    }
                                }
                            }
                        }
                        if let rustudio_net::replicator::RepOp::ChangeProperty { id, name, value } = &op {
                            if name == "UserId" {
                                if let rustudio_net::replicator::PropValue::Int(u)
                                | rustudio_net::replicator::PropValue::Int64(u) = value
                                {
                                    let is_player = live
                                        .model
                                        .reference(*id)
                                        .and_then(|r| live.model.dom_mut().get_by_ref(r))
                                        .is_some_and(|i| i.class.as_str() == "Player");
                                    if is_player {
                                        let user = *u as u64;
                                        live.players.insert(*id, user);
                                        if Some(user) == live.owner_user
                                            && live.own_player.is_none_or(|prev| *id > prev)
                                        {
                                            live.own_player = Some(*id);
                                        }
                                    }
                                }
                            }
                        }
                        if let rustudio_net::replicator::RepOp::NewInstance {
                            id,
                            class,
                            props,
                            ..
                        } = &op
                        {
                            if class == "Player" {
                                if let Some(user) = props.iter().find_map(|(k, v)| {
                                    if k == "UserId" {
                                        match v {
                                            rustudio_net::replicator::PropValue::Int(u)
                                            | rustudio_net::replicator::PropValue::Int64(u) => {
                                                Some(*u as u64)
                                            }
                                            _ => None,
                                        }
                                    } else {
                                        None
                                    }
                                }) {
                                    live.players.insert(*id, user);
                                    if Some(user) == live.owner_user
                                        && live.own_player.is_none_or(|prev| *id > prev)
                                    {
                                        live.own_player = Some(*id);
                                    }
                                }
                            }
                        }
                        let source_id = match &op {
                            rustudio_net::replicator::RepOp::NewInstance { id, props, .. } => {
                                let source = props
                                    .iter()
                                    .find_map(|(k, v)| (k == "Source").then(|| live_source_text(v)).flatten());
                                if let Some(source) = source {
                                    let guid = props.iter().find_map(|(k, v)| {
                                        if k == "ScriptGuid" {
                                            if let rustudio_net::replicator::PropValue::String(g) = v {
                                                Some(g.as_str())
                                            } else {
                                                None
                                            }
                                        } else {
                                            None
                                        }
                                    });
                                    if let Err(err) = live.drafts.register(*id, guid, source) {
                                        self.warn(err);
                                    }
                                    Some(*id)
                                } else {
                                    None
                                }
                            }
                            rustudio_net::replicator::RepOp::ChangeProperty { id, name, value }
                                if name == "Source" =>
                            {
                                if let Some(source) = live_source_text(value) {
                                    live.drafts.receive(*id, source);
                                }
                                Some(*id)
                            }
                            _ => None,
                        };
                        let collaborator = match &op {
                            rustudio_net::replicator::RepOp::NewInstance { id, class, .. }
                                if class == "Collaborator" =>
                            {
                                Some(*id)
                            }
                            _ => None,
                        };
                        use rustudio_net::replicator::RepOp as Op;
                        let touched = match &op {
                            Op::NewInstance { id, .. } | Op::Reparent { id, .. } => Some((*id, None)),
                            Op::ChangeProperty { id, name, .. } => Some((*id, Some(name.clone()))),
                            Op::ChangeAttribute { id, .. } => Some((*id, Some("Attributes".to_string()))),
                            Op::DeleteInstance { .. } | Op::JoinDataBegin | Op::Services(_) => {
                                live_rebuild = true;
                                None
                            }
                            _ => None,
                        };
                        live.model.apply(op);
                        for r in live.model.take_resolved() {
                            live_marks.push(rustudio_core::doc::Mark::Prop(
                                r,
                                rbx_dom_weak::ustr("SolidMeshHolder"),
                            ));
                        }
                        if let Some((id, prop)) = touched {
                            if let Some(r) = live
                                .model
                                .reference(id)
                                .filter(|r| live.model.dom_mut().get_by_ref(*r).is_some())
                            {
                                live_marks.push(match prop {
                                    Some(name) => {
                                        rustudio_core::doc::Mark::Prop(r, rbx_dom_weak::ustr(&name))
                                    }
                                    None => rustudio_core::doc::Mark::Tree(r),
                                });
                            }
                        }
                        if let Some(id) = source_id {
                            if let Some(draft) = live.drafts.get(id).filter(|d| !d.submitted) {
                                let text = draft.text.clone();
                                if let Some(reference) = live.model.reference(id) {
                                    if let Some(inst) = live.model.dom_mut().get_by_ref_mut(reference) {
                                        inst.properties
                                            .insert("Source".into(), Variant::String(text));
                                    }
                                }
                            }
                        }
                        if let Some(reference) = collaborator.and_then(|id| live.model.reference(id)) {
                            live.collaborators.insert(reference);
                        }
                    }
                    if live.document_id.is_some() {
                        std::mem::swap(live.model.dom_mut(), &mut self.game.doc.dom);
                        changed = true;
                    }
                    if joining {
                        let n = live.model.instance_count();
                        if let Some(j) = self.cloud.join.as_mut() {
                            j.data(n);
                        }
                    }
                }
                LiveEvent::Ready => {
                    self.cloud.join = None;
                    if live.document_id.is_none() {
                        let dom = std::mem::replace(
                            live.model.dom_mut(),
                            rbx_dom_weak::WeakDom::new(rbx_dom_weak::InstanceBuilder::new("DataModel")),
                        );
                        let title = live
                            .origin
                            .as_ref()
                            .map(|o| o.name.clone())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| format!("Place {}", live.place));
                        let mut document =
                            rustudio_core::doc::Document::from_play_dom(dom, format!("{title} (Live)"));
                        document.cloud = live.origin.as_ref().map(to_doc_cloud_origin);
                        document.ensure_current_camera();
                        if let Some(origin) = live.origin.clone() {
                            self.cloud.cache.remember_recent(origin);
                        }
                        self.set_document(document);
                        live.document_id = Some(self.game.doc.id);
                        self.game.doc.marks_for(rustudio_core::doc::Reader::TeamCreate);
                        Self::sync_live_peers_from_dom(&self.game.doc.dom, &mut live);
                        log::info!(
                            "Team Create (web) ready peers: {} players, {} collaborators, own_player={:?}",
                            live.players.len(),
                            live.collaborators.len(),
                            live.own_player.map(|id| format!("{id:#x}"))
                        );
                        live.publish_service = self
                            .game
                            .doc
                            .dom
                            .descendants()
                            .find(|i| i.class.as_str() == "TeamCreatePublishService")
                            .and_then(|i| live.model.server_id(i.referent()));
                        live.script_service = self
                            .game
                            .doc
                            .dom
                            .descendants()
                            .find(|i| i.class.as_str() == "LiveScriptingService")
                            .and_then(|i| live.model.server_id(i.referent()));
                        self.cloud.open = false;
                        self.info(format!(
                            "Joined live Team Create place {}: {} instances",
                            live.place,
                            live.model.instance_count()
                        ));
                    }
                }
                LiveEvent::EditRejected(message) => {
                    live.sync_failed = true;
                    self.error(format!("Team Create: {message}"));
                }
                LiveEvent::EditFailed { id, error } => {
                    live.sync_failed = true;
                    let reference = live.model.reference(id);
                    let what = live
                        .labels
                        .get(&id)
                        .cloned()
                        .or_else(|| reference.map(|r| crate::live_sync::path(&self.game.doc, r)))
                        .unwrap_or_else(|| format!("instance {id:#x}"));
                    self.error(format!("Team Create: {what} did not reach the server: {error}"));
                    live.unsynced.push(format!("{what}: {error}"));
                }
                LiveEvent::PropertySkipped { id, name, reason } => {
                    let reference = live.model.reference(id);
                    let what = live
                        .labels
                        .get(&id)
                        .cloned()
                        .or_else(|| reference.map(|r| crate::live_sync::path(&self.game.doc, r)))
                        .unwrap_or_else(|| format!("instance {id:#x}"));
                    self.warn(format!("Team Create: {what} was created without {name}: {reason}"));
                    live.unsynced.push(format!("{what}.{name}: {reason}"));
                }
                LiveEvent::Notice(msg) => self.warn(format!("Team Create: {msg}")),
                LiveEvent::Error(e) => {
                    if live.document_id.is_none() {
                        if let Some(j) = self.cloud.join.as_mut() {
                            j.fail(e.clone());
                        }
                    }
                    self.error(format!("Team Create: {e}"));
                    self.cloud.open_error = Some(e);
                    keep = false;
                    break;
                }
                LiveEvent::Disconnected(e) => {
                    if live.document_id.is_none() {
                        if let Some(j) = self.cloud.join.as_mut() {
                            j.fail(e.clone());
                        }
                    }
                    self.warn(format!("Team Create disconnected: {e}"));
                    keep = false;
                    break;
                }
            }
        }

        if changed {
            Self::sync_live_peers_from_dom(&self.game.doc.dom, &mut live);
            if live_rebuild || live_marks.len() > rustudio_core::mech::JOURNAL_READER_LAG / 2 {
                self.game.doc.mark_all();
            } else {
                for m in live_marks {
                    match m {
                        rustudio_core::doc::Mark::Prop(r, name) => self.game.doc.mark_prop(r, name),
                        rustudio_core::doc::Mark::Tree(r) => self.game.doc.mark_tree(r),
                    }
                }
            }
            self.game.doc.marks_for(rustudio_core::doc::Reader::TeamCreate);
            if !was_dirty {
                self.game.doc.mark_saved_at(self.game.doc.revision);
            }
        }

        // 3. Send collaborator presence (camera, selection, active) every 200ms.
        if ctx.input(|i| !i.raw.events.is_empty()) {
            live.last_activity = rustudio_core::time::Instant::now();
        }
        if live.document_id.is_some()
            && live.last_presence.elapsed() >= rustudio_core::time::Duration::from_millis(200)
        {
            let camera = [
                self.game.cam.pos.x,
                self.game.cam.pos.y,
                self.game.cam.pos.z,
                self.game.cam.yaw,
                self.game.cam.pitch,
            ];
            if live.last_camera != Some(camera) {
                if let Some(id) = live.own_player {
                    let right = self.game.cam.right();
                    let up = self.game.cam.up();
                    let back = -self.game.cam.forward();
                    let value = rustudio_net::replicator::PropValue::CFrame {
                        pos: self.game.cam.pos.to_array(),
                        rot: [right.x, up.x, back.x, right.y, up.y, back.y, right.z, up.z, back.z],
                    };
                    if live
                        .session
                        .send_property(id, "Player".into(), "CloudEditCameraCoordinateFrame".into(), value)
                        .is_ok()
                    {
                        live.last_camera = Some(camera);
                    }
                }
            }
            if let Some(player) = live.own_player {
                if live.last_selection.as_ref() != Some(&self.game.doc.selection) {
                    let refs = self
                        .game
                        .doc
                        .selection
                        .iter()
                        .filter_map(|r| live.model.server_id(*r))
                        .take(512)
                        .map(|id| rustudio_net::replicator::PropValue::Ref(Some(id)))
                        .collect();
                    if live
                        .session
                        .send_event(
                            player,
                            "Player".into(),
                            "CloudEditSelectionChanged".into(),
                            vec![rustudio_net::replicator::PropValue::Array(refs)],
                        )
                        .is_ok()
                    {
                        live.last_selection = Some(self.game.doc.selection.clone());
                    }
                }
                let active =
                    live.last_activity.elapsed() < rustudio_core::time::Duration::from_secs(300);
                if live.last_active != Some(active)
                    && live
                        .session
                        .send_property(
                            player,
                            "Player".into(),
                            "CloudEditPlayerActive".into(),
                            rustudio_net::replicator::PropValue::Bool(active),
                        )
                        .is_ok()
                {
                    live.last_active = Some(active);
                }
            }
            live.last_presence = rustudio_core::time::Instant::now();
        }

        if live.document_id.is_some() {
            self.collect_live_collaborators_web(&live);
        }

        let timed_out: Vec<_> = live
            .script_commits
            .iter()
            .filter_map(|(req, (_, sent, _))| {
                (sent.elapsed() > rustudio_core::time::Duration::from_secs(60)).then_some(*req)
            })
            .collect();
        for req in timed_out {
            live.script_commits.remove(&req);
            self.warn("The server has not confirmed the script commit; the local draft is retained");
        }
        if let Err(err) = live.drafts.flush_due() {
            self.warn(err);
        }

        if keep {
            self.cloud.live = Some(live);
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }

    /// Rebuild `live.collaborators`, `live.players`, and `live.own_player` strictly
    /// from live children of `CollaboratorsService` and `Players` (ignoring any dead
    /// instances destroyed or reparented to root on disconnect).
    fn sync_live_peers_from_dom(dom: &rbx_dom_weak::WeakDom, live: &mut cloud_ui::LiveView) {
        let prev_players = live.players.len();
        let prev_collabs = live.collaborators.len();
        let prev_own = live.own_player;
        live.collaborators.clear();
        live.players.clear();
        live.own_player = None;
        for &top in dom.root().children() {
            let Some(svc) = dom.get_by_ref(top) else {
                continue;
            };
            match svc.class.as_str() {
                "CollaboratorsService" => {
                    for &c in svc.children() {
                        if dom.get_by_ref(c).is_some_and(|i| i.class.as_str() == "Collaborator") {
                            live.collaborators.insert(c);
                        }
                    }
                }
                "Players" => {
                    for &p in svc.children() {
                        let Some(inst) = dom.get_by_ref(p) else {
                            continue;
                        };
                        if inst.class.as_str() != "Player" {
                            continue;
                        }
                        if let (Some(sid), Some(user)) = (
                            live.model.server_id(p),
                            inst.properties.get(&"UserId".into()).and_then(|v| match v {
                                Variant::Int64(id) if *id > 0 => Some(*id as u64),
                                Variant::Int32(id) if *id > 0 => Some(*id as u64),
                                _ => None,
                            }),
                        ) {
                            live.players.insert(sid, user);
                            if Some(user) == live.owner_user
                                && live.own_player.is_none_or(|prev| sid > prev)
                            {
                                live.own_player = Some(sid);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        live.selections.retain(|pid, _| live.players.contains_key(pid));
        if live.own_player != prev_own {
            live.last_camera = None;
            live.last_selection = None;
            live.last_active = None;
        }
        if live.players.len() != prev_players
            || live.collaborators.len() != prev_collabs
            || live.own_player != prev_own
        {
            log::info!(
                "Team Create (web) live peers: {} players, {} collaborators (own_player={:?})",
                live.players.len(),
                live.collaborators.len(),
                live.own_player.map(|id| format!("{id:#x}"))
            );
        }
    }

    fn live_peer_count(dom: &rbx_dom_weak::WeakDom, live: &cloud_ui::LiveView) -> usize {
        let mut users: std::collections::HashSet<u64> = std::collections::HashSet::new();
        let mut unnamed = 0usize;
        for &r in &live.collaborators {
            let Some(inst) = dom.get_by_ref(r) else {
                continue;
            };
            match inst.properties.get(&"UserId".into()) {
                Some(Variant::Int64(v)) if *v > 0 => {
                    users.insert(*v as u64);
                }
                Some(Variant::Int32(v)) if *v > 0 => {
                    users.insert(*v as u64);
                }
                _ => unnamed += 1,
            }
        }
        for &uid in live.players.values() {
            if uid > 0 {
                users.insert(uid);
            }
        }
        users.len() + unnamed
    }

    fn live_player_for<'a>(
        dom: &'a rbx_dom_weak::WeakDom,
        live: &cloud_ui::LiveView,
        uid: Option<u64>,
        name: &str,
    ) -> Option<(u64, &'a rbx_dom_weak::Instance)> {
        let mut best: Option<((u8, u64), u64, &'a rbx_dom_weak::Instance)> = None;
        for (&pid, &puid) in &live.players {
            let Some(p) = live.model.reference(pid).and_then(|r| dom.get_by_ref(r)) else {
                continue;
            };
            let matched = match uid {
                Some(u) if u > 0 => puid == u,
                _ => !name.is_empty() && p.name.eq_ignore_ascii_case(name),
            };
            if !matched {
                continue;
            }
            let has_cam = matches!(
                p.properties.get(&"CloudEditCameraCoordinateFrame".into()),
                Some(Variant::CFrame(_))
            );
            let has_sel = live.selections.get(&pid).is_some_and(|s| !s.is_empty());
            let score = (u8::from(has_cam) * 2) + u8::from(has_sel);
            let key = (score, pid);
            if best.is_none_or(|(bkey, _, _)| key > bkey) {
                best = Some((key, pid, p));
            }
        }
        best.map(|(_, pid, p)| (pid, p))
    }

    fn collect_live_collaborators_web(&mut self, live: &cloud_ui::LiveView) {
        let mut entries: Vec<(f32, rustudio_core::math::Xform, [f32; 3], String)> = Vec::new();
        let mut seen_users: std::collections::HashSet<u64> = std::collections::HashSet::new();
        let mut seen_players: std::collections::HashSet<u64> = std::collections::HashSet::new();
        let push_selection_highlight =
            |doc: &rustudio_core::doc::Document,
             scene: &rustudio_render::scene::Scene,
             extra_highlights: &mut Vec<rustudio_render::highlight::HighlightDraw>,
             selection: &[u64],
             color: [f32; 3]| {
                let mut items = Vec::new();
                for id in selection {
                    let Some(sel_ref) = live
                        .model
                        .reference(*id)
                        .filter(|r| doc.dom.get_by_ref(*r).is_some())
                    else {
                        continue;
                    };
                    if scene.get(sel_ref).is_some() {
                        items.push(sel_ref);
                    } else {
                        for desc in doc.dom.descendants_of(sel_ref).take(512) {
                            if scene.get(desc.referent()).is_some() {
                                items.push(desc.referent());
                            }
                        }
                    }
                }
                if !items.is_empty() {
                    extra_highlights.push(rustudio_render::highlight::HighlightDraw {
                        items,
                        fill: [color[0], color[1], color[2], 0.25],
                        outline: [color[0], color[1], color[2], 1.0],
                        on_top: false,
                    });
                }
            };

        // Deduplicate Collaborator instances by UserId (preferring active ones with
        // CollaboratorColor3 / CFrame, breaking ties by newest server id).
        let mut best_collabs: Vec<((u8, u64), Ref)> = live
            .collaborators
            .iter()
            .filter_map(|&r| {
                let inst = self.game.doc.dom.get_by_ref(r)?;
                let has_cf = matches!(inst.properties.get(&"CFrame".into()), Some(Variant::CFrame(_)));
                let has_col = matches!(
                    inst.properties.get(&"CollaboratorColor3".into()),
                    Some(Variant::Color3(_))
                );
                let not_idle = !matches!(inst.properties.get(&"IsIdle".into()), Some(Variant::Bool(true)));
                let score = (u8::from(not_idle) * 4) + (u8::from(has_cf) * 2) + u8::from(has_col);
                let sid = live.model.server_id(r).unwrap_or(0);
                Some(((score, sid), r))
            })
            .collect();
        best_collabs.sort_by(|a, b| b.0.cmp(&a.0));

        for (_, reference) in best_collabs {
            let Some(inst) = self.game.doc.dom.get_by_ref(reference) else {
                continue;
            };
            let user = inst.properties.get(&"UserId".into()).and_then(|v| match v {
                Variant::Int64(id) if *id > 0 => Some(*id as u64),
                Variant::Int32(id) if *id > 0 => Some(*id as u64),
                _ => None,
            });
            if user.is_some() && user == live.owner_user {
                continue;
            }
            if let Some(uid) = user {
                if !seen_users.insert(uid) {
                    continue;
                }
            }
            let collab_name = match inst.properties.get(&"Username".into()) {
                Some(Variant::String(s)) if !s.is_empty() => s.as_str(),
                _ => inst.name.as_str(),
            };
            let matched_player = Self::live_player_for(&self.game.doc.dom, live, user, collab_name);
            let player_server_id = matched_player.map(|(pid, _)| pid);
            let player_inst = matched_player.map(|(_, p)| p);
            if let Some(pid) = player_server_id {
                seen_players.insert(pid);
            }
            let color = match inst.properties.get(&"CollaboratorColor3".into()) {
                Some(Variant::Color3(c)) => [c.r, c.g, c.b],
                _ => [80.0 / 255.0, 190.0 / 255.0, 1.0],
            };
            if let Some(selection) = player_server_id.and_then(|id| live.selections.get(&id)) {
                push_selection_highlight(
                    &self.game.doc,
                    &self.game.scene,
                    &mut self.game.extra_highlights,
                    selection,
                    color,
                );
            }
            let is_idle = match inst.properties.get(&"IsIdle".into()) {
                Some(Variant::Bool(b)) => *b,
                _ => player_inst.is_some_and(|p| {
                    matches!(
                        p.properties.get(&"CloudEditPlayerActive".into()),
                        Some(Variant::Bool(false))
                    )
                }),
            };
            if is_idle {
                continue;
            }
            let cframe = player_inst
                .and_then(|p| match p.properties.get(&"CloudEditCameraCoordinateFrame".into()) {
                    Some(Variant::CFrame(cf)) => Some(*cf),
                    _ => None,
                })
                .or_else(|| match inst.properties.get(&"CFrame".into()) {
                    Some(Variant::CFrame(cf)) => Some(*cf),
                    _ => None,
                });
            let Some(frame) = cframe else { continue };
            let xf = rustudio_core::math::Xform::from_cframe(&frame);
            let name = player_inst
                .map(|p| p.name.clone())
                .unwrap_or_else(|| collab_name.to_string());
            let dist_sq = (xf.pos - self.game.cam.pos).length_squared();
            entries.push((dist_sq, xf, color, name));
        }

        // Fallback: also render any active remote Player that didn't match a
        // Collaborator instance (e.g. before Collaborator replicates).
        for (&pid, &uid) in &live.players {
            if Some(uid) == live.owner_user || seen_players.contains(&pid) || seen_users.contains(&uid) {
                continue;
            }
            let Some(player_inst) = live
                .model
                .reference(pid)
                .and_then(|r| self.game.doc.dom.get_by_ref(r))
            else {
                continue;
            };
            let color = [80.0 / 255.0, 190.0 / 255.0, 1.0];
            if let Some(selection) = live.selections.get(&pid) {
                push_selection_highlight(
                    &self.game.doc,
                    &self.game.scene,
                    &mut self.game.extra_highlights,
                    selection,
                    color,
                );
            }
            if matches!(
                player_inst.properties.get(&"CloudEditPlayerActive".into()),
                Some(Variant::Bool(false))
            ) {
                continue;
            }
            let Some(Variant::CFrame(frame)) =
                player_inst.properties.get(&"CloudEditCameraCoordinateFrame".into())
            else {
                continue;
            };
            let xf = rustudio_core::math::Xform::from_cframe(frame);
            let dist_sq = (xf.pos - self.game.cam.pos).length_squared();
            entries.push((dist_sq, xf, color, player_inst.name.clone()));
        }

        entries.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, xf, color, name) in entries {
            self.game
                .extra_adorn
                .extend(rustudio_render::adorn::collaborator_camera_draws(xf, color));
            self.cloud.collaborator_labels.push((xf.pos, name));
        }
    }

    fn live_collaborators_window_web(&mut self, ctx: &egui::Context) {
        if !self.cloud.live_collaborators_open {
            return;
        }
        let mut fly = None;
        let mut open_guid = None;
        let live = self.cloud.live.as_ref();
        let mut peers: Vec<(String, bool, Option<rbx_types::CFrame>, bool, String, i64)> = Vec::new();
        if let Some(live) = live {
            let mut best_collabs: Vec<((u8, u64), Ref)> = live
                .collaborators
                .iter()
                .filter_map(|&r| {
                    let inst = self.game.doc.dom.get_by_ref(r)?;
                    let has_cf = matches!(inst.properties.get(&"CFrame".into()), Some(Variant::CFrame(_)));
                    let has_col = matches!(
                        inst.properties.get(&"CollaboratorColor3".into()),
                        Some(Variant::Color3(_))
                    );
                    let not_idle =
                        !matches!(inst.properties.get(&"IsIdle".into()), Some(Variant::Bool(true)));
                    let score = (u8::from(not_idle) * 4) + (u8::from(has_cf) * 2) + u8::from(has_col);
                    let sid = live.model.server_id(r).unwrap_or(0);
                    Some(((score, sid), r))
                })
                .collect();
            best_collabs.sort_by(|a, b| b.0.cmp(&a.0));
            let mut seen_users: std::collections::HashSet<u64> = std::collections::HashSet::new();
            let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
            for (_, r) in best_collabs {
                let Some(inst) = self.game.doc.dom.get_by_ref(r) else {
                    continue;
                };
                let user = match inst.properties.get(&"UserId".into()) {
                    Some(Variant::Int64(v)) if *v > 0 => Some(*v as u64),
                    Some(Variant::Int32(v)) if *v > 0 => Some(*v as u64),
                    _ => None,
                };
                let collab_name = match inst.properties.get(&"Username".into()) {
                    Some(Variant::String(v)) if !v.is_empty() => v.clone(),
                    _ => inst.name.clone(),
                };
                if let Some(u) = user {
                    if !seen_users.insert(u) {
                        continue;
                    }
                } else if !seen_names.insert(collab_name.to_ascii_lowercase()) {
                    continue;
                }
                let own = user.is_some() && user == live.owner_user;
                let player_inst =
                    Self::live_player_for(&self.game.doc.dom, live, user, &collab_name).map(|(_, p)| p);
                let name = player_inst.map(|p| p.name.clone()).unwrap_or(collab_name);
                let frame = player_inst
                    .and_then(|p| match p.properties.get(&"CloudEditCameraCoordinateFrame".into()) {
                        Some(Variant::CFrame(v)) => Some(*v),
                        _ => None,
                    })
                    .or_else(|| match inst.properties.get(&"CFrame".into()) {
                        Some(Variant::CFrame(v)) => Some(*v),
                        _ => None,
                    });
                let idle = matches!(inst.properties.get(&"IsIdle".into()), Some(Variant::Bool(true)));
                let guid = match inst.properties.get(&"CurDocGUID".into()) {
                    Some(Variant::String(v)) => v.clone(),
                    _ => String::new(),
                };
                let line = match inst.properties.get(&"CurScriptLineNumber".into()) {
                    Some(Variant::Int64(v)) => *v,
                    Some(Variant::Int32(v)) => i64::from(*v),
                    _ => 0,
                };
                peers.push((name, own, frame, idle, guid, line));
            }
            for (&pid, &uid) in &live.players {
                if !seen_users.insert(uid) {
                    continue;
                }
                let Some(p) = live
                    .model
                    .reference(pid)
                    .and_then(|r| self.game.doc.dom.get_by_ref(r))
                else {
                    continue;
                };
                let own = Some(uid) == live.owner_user;
                let frame = match p.properties.get(&"CloudEditCameraCoordinateFrame".into()) {
                    Some(Variant::CFrame(v)) => Some(*v),
                    _ => None,
                };
                let idle = matches!(
                    p.properties.get(&"CloudEditPlayerActive".into()),
                    Some(Variant::Bool(false))
                );
                peers.push((p.name.clone(), own, frame, idle, String::new(), 0));
            }
            peers.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }
        let universe = live
            .map(|l| l.universe)
            .or_else(|| self.game.doc.cloud.as_ref().map(|o| o.universe_id));
        egui::Window::new("Live Collaborators")
            .id(egui::Id::new("live_collaborators_window"))
            .open(&mut self.cloud.live_collaborators_open)
            .show(ctx, |ui| {
                if self.cloud.live.is_none() {
                    ui.label("Open a Team Create place to join its live session.");
                }
                for (name, own, frame, idle, guid, line) in peers {
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "{name}{}{}",
                            if own { " (you)" } else { "" },
                            if idle { " · idle" } else { "" }
                        ));
                        if !own && frame.is_some() && ui.small_button("Fly to").clicked() {
                            fly = frame;
                        }
                        if !guid.is_empty() && ui.small_button(format!("Script · line {line}")).clicked() {
                            open_guid = Some(guid);
                        }
                    });
                }
                if let Some(universe) = universe {
                    ui.hyperlink_to(
                        "Manage collaborators",
                        format!("https://create.roblox.com/dashboard/creations/experiences/{universe}/collaborators"),
                    );
                }
            });
        if let Some(frame) = fly {
            self.game.cam.pos = glam::Vec3::new(frame.position.x, frame.position.y, frame.position.z);
            let m = frame.orientation;
            self.game.cam.set_rotation(glam::Mat3::from_cols_array(&[
                m.x.x, m.y.x, m.z.x, m.x.y, m.y.y, m.z.y, m.x.z, m.y.z, m.z.z,
            ]));
            self.game.cam.focus = self.game.cam.pos + self.game.cam.forward() * 32.0;
        }
        if let Some(guid) = open_guid {
            if let Some(reference) = self
                .game
                .doc
                .dom
                .descendants()
                .find(|i| {
                    matches!(i.properties.get(&"ScriptGuid".into()), Some(Variant::String(g)) if *g == guid)
                })
                .map(|i| i.referent())
            {
                self.open_script.push(reference);
            }
        }
    }

    pub fn cloud_windows(&mut self, ctx: &egui::Context) {
        self.cloud_poll(ctx);
        self.tc_confirm_modal(ctx);
        self.join_modal(ctx);
        self.live_collaborators_window_web(ctx);
        self.game_settings_window(ctx);
    }

    pub fn place_loading(&self) -> bool {
        self.cloud.open_jobs > 0 || self.live_join_pending()
    }

    pub fn live_join_pending(&self) -> bool {
        self.cloud
            .live
            .as_ref()
            .is_some_and(|l| l.document_id.is_none())
    }

    fn matches_live_doc(&self, live_doc: Option<u64>) -> bool {
        live_doc == Some(self.game.doc.id)
            || self
                .game
                .play_saved_doc()
                .is_some_and(|d| Some(d.id) == live_doc)
    }

    pub fn live_session_open(&self) -> bool {
        self.cloud
            .live
            .as_ref()
            .is_some_and(|l| self.matches_live_doc(l.document_id))
    }

    pub fn live_team_create_ids(&self) -> Option<(u64, u64)> {
        self.cloud
            .live
            .as_ref()
            .filter(|l| self.matches_live_doc(l.document_id))
            .map(|l| (l.universe, l.place))
    }

    pub fn live_status_ui(&mut self, ui: &mut egui::Ui) {
        let Some(live) = self
            .cloud
            .live
            .as_ref()
            .filter(|l| self.matches_live_doc(l.document_id))
        else {
            return;
        };
        let live_dom = self
            .game
            .play_saved_doc()
            .filter(|d| Some(d.id) == live.document_id)
            .map(|d| &d.dom)
            .unwrap_or(&self.game.doc.dom);
        let collab_count = Self::live_peer_count(live_dom, live);
        let draft_count = live.drafts.ids().count();
        let unsynced = live.unsynced.len();
        let mut disconnect = false;
        ui.horizontal(|ui| {
            let dot = if live.sync_failed || unsynced > 0 {
                rustudio_engine::theme::WARN
            } else {
                egui::Color32::from_rgb(76, 195, 114)
            };
            ui.label(egui::RichText::new("● Live").color(dot).strong());
            if collab_count > 0 {
                ui.label(
                    egui::RichText::new(format!("{collab_count} online"))
                        .small()
                        .color(rustudio_engine::theme::TEXT_DIM),
                );
            }
            if draft_count > 0 {
                ui.label(
                    egui::RichText::new(format!("{draft_count} draft(s)"))
                        .small()
                        .color(rustudio_engine::theme::WARN),
                );
            }
            if ui.small_button("Disconnect").clicked() {
                disconnect = true;
            }
        });
        if disconnect {
            self.cloud.drop_live();
            self.info("Disconnected from live Team Create session");
        }
    }

    pub fn leave_check(&mut self) -> cloud_ui::live_status::Leave {
        let Some(live) = self
            .cloud
            .live
            .as_ref()
            .filter(|l| self.matches_live_doc(l.document_id))
        else {
            return cloud_ui::live_status::Leave::Free;
        };
        let mut lacking = Vec::new();
        if live.drafts.has_unsubmitted() {
            lacking.push("Uncommitted local script drafts".into());
        }
        if !live.script_commits.is_empty() {
            lacking.push("Script commits waiting for server confirmation".into());
        }
        if live.sync_failed || !live.unsynced.is_empty() {
            lacking.push("Some edits could not be synchronized".into());
        }
        if lacking.is_empty() {
            cloud_ui::live_status::Leave::Free
        } else {
            cloud_ui::live_status::Leave::Ask {
                lacking,
                note: "Leaving now will disconnect your live Team Create session.".into(),
            }
        }
    }

    pub fn open_cloud(&mut self, place_id: u64, ver: Option<u64>, copy: bool) {
        self.perform_open_cloud(place_id, ver, copy);
    }

    pub fn perform_open_cloud(&mut self, place_id: u64, ver: Option<u64>, copy: bool) {
        self.cloud.open_error = None;
        let session = self
            .game
            .account
            .shared_client()
            .and_then(|c| c.lock().ok().and_then(|g| g.as_ref().map(|cl| cl.session.downloader())));
        let Some(session) = session else {
            self.cloud.open_error = Some("Sign in to Roblox to open cloud places.".into());
            self.game.account.open = true;
            return;
        };
        let ep = self.cloud.endpoints.clone();
        let tx = self.cloud.open_tx.clone();
        let cancel = self.cloud.open_cancel.clone();
        self.cloud.open_jobs += 1;
        if !copy && ver.is_none() {
            self.cloud.join = Some(crate::join_ui::JoinProgress::new(place_id));
        }
        self.info(format!("Opening place {place_id} from Roblox…"));
        wasm_bindgen_futures::spawn_local(async move {
            use std::sync::atomic::Ordering;
            let api = rustudio_account::CloudApi::new(session, ep, None);
            if !copy && ver.is_none() {
                let origin = api.place_origin_async(place_id, 0).await;
                if cancel.load(Ordering::Acquire) {
                    let _ = tx.send(cloud_ui::CloudOpenMsg::Done);
                    return;
                }
                if origin.team_create == Some(true) && origin.universe_id != 0 {
                    let _ = tx.send(cloud_ui::CloudOpenMsg::TeamCreateFound(origin));
                    let _ = tx.send(cloud_ui::CloudOpenMsg::Done);
                    return;
                }
            }
            match api.download_place_async(place_id, ver).await {
                Ok((bytes, version)) => {
                    if !cancel.load(Ordering::Acquire) {
                        let mut origin = api.place_origin_async(place_id, version).await;
                        origin.local_copy = copy;
                        let _ = tx.send(cloud_ui::CloudOpenMsg::Opened { origin, bytes });
                    }
                }
                Err(e) => {
                    if !cancel.load(Ordering::Acquire) {
                        let _ = tx.send(cloud_ui::CloudOpenMsg::Failed(e.0));
                    }
                }
            }
            let _ = tx.send(cloud_ui::CloudOpenMsg::Done);
        });
    }

    pub fn live_draft_toolbar(&mut self, ui: &mut egui::Ui, reference: Ref) {
        let Some(live) = self
            .cloud
            .live
            .as_ref()
            .filter(|l| l.document_id == Some(self.game.doc.id))
        else {
            return;
        };
        let Some(id) = live.model.server_id(reference) else {
            return;
        };
        let Some(draft) = live.drafts.get(id).cloned() else {
            ui.label(
                egui::RichText::new("Live script edits are kept as private drafts until you commit them")
                    .small()
                    .color(rustudio_engine::theme::TEXT_DIM),
            );
            return;
        };
        let conflict = live.drafts.conflict(id);
        let committing = live.script_commits.values().any(|(script, _, _)| *script == id);
        let server = live.drafts.source(id).unwrap_or("").to_string();
        let mut action = 0;
        ui.horizontal(|ui| {
            ui.label(if conflict {
                "Draft conflicts with a newer server version"
            } else if draft.submitted {
                "Draft sent to server"
            } else {
                "Local draft"
            });
            if !draft.submitted
                && ui
                    .add_enabled(
                        !committing,
                        egui::Button::new(if conflict {
                            "Replace server with my draft"
                        } else {
                            "Commit draft"
                        }),
                    )
                    .clicked()
            {
                action = 1;
            }
            if ui
                .add_enabled(!committing, egui::Button::new("Use server version"))
                .clicked()
            {
                action = 2;
            }
        });
        if conflict {
            egui::CollapsingHeader::new("Compare server and draft").show(ui, |ui| {
                ui.columns(2, |cols| {
                    cols[0].label("Server");
                    egui::ScrollArea::both()
                        .id_salt(("server_source_diff", id))
                        .max_height(180.0)
                        .show(&mut cols[0], |ui| {
                            ui.monospace(&server);
                        });
                    cols[1].label("My draft");
                    egui::ScrollArea::both()
                        .id_salt(("draft_source_diff", id))
                        .max_height(180.0)
                        .show(&mut cols[1], |ui| {
                            ui.monospace(&draft.text);
                        });
                });
            });
        }
        if action == 1 {
            let live = self.cloud.live.as_mut().unwrap();
            let result = live.drafts.commit_text(id, conflict).and_then(|text| {
                let inst = self
                    .game
                    .doc
                    .dom
                    .get_by_ref(reference)
                    .ok_or("The script was removed")?;
                let guid = inst.properties.get(&"ScriptGuid".into()).and_then(|v| {
                    if let Variant::String(g) = v {
                        Some(g.clone())
                    } else {
                        None
                    }
                });
                if let (Some(service), Some(guid)) = (live.script_service, guid) {
                    if !live.script_configuration_sent {
                        live.session
                            .send_event(
                                service,
                                "LiveScriptingService".into(),
                                "LiveEditingClientConfiguration".into(),
                                vec![rustudio_net::scripts::client_configuration()],
                            )
                            .map_err(|e| e.to_string())?;
                        live.script_configuration_sent = true;
                    }
                    let request = live.next_script_request;
                    live.next_script_request = live
                        .next_script_request
                        .checked_add(1)
                        .ok_or("Script request counter exhausted")?;
                    let base = live
                        .drafts
                        .source(id)
                        .ok_or("The server source is unavailable")?;
                    let args = rustudio_net::scripts::replace(request as i64, &guid, base, &text);
                    live.session
                        .send_event(
                            service,
                            "LiveScriptingService".into(),
                            "SendAtomicOperation".into(),
                            args,
                        )
                        .map_err(|e| e.to_string())?;
                    live.script_commits
                        .insert(request, (id, rustudio_core::time::Instant::now(), text));
                    Ok(true)
                } else {
                    live.session
                        .send_property(
                            id,
                            inst.class.to_string(),
                            "Source".into(),
                            rustudio_net::replicator::PropValue::String(text),
                        )
                        .map_err(|e| e.to_string())?;
                    live.drafts.submitted(id);
                    Ok(false)
                }
            });
            match result {
                Ok(true) => self.info("Waiting for the server to confirm the script commit"),
                Ok(false) => self.info("Script draft sent; its recovery copy is retained"),
                Err(error) => self.error(error),
            }
        } else if action == 2 {
            let source = self
                .cloud
                .live
                .as_mut()
                .and_then(|live| live.model.server_id(reference).and_then(|id| live.drafts.discard(id)));
            if let Some(source) = source {
                self.game
                    .doc
                    .set_prop_live(reference, rbx_dom_weak::ustr("Source"), Variant::String(source));
                self.game.doc.marks_for(rustudio_core::doc::Reader::TeamCreate);
                self.info("Restored server version of script");
            }
        }
    }

    pub fn live_script_has_draft(&self, reference: Ref) -> Option<bool> {
        let live = self
            .cloud
            .live
            .as_ref()
            .filter(|l| l.document_id == Some(self.game.doc.id))?;
        let id = live.model.server_id(reference)?;
        Some(live.drafts.get(id).is_some_and(|d| !d.submitted))
    }

    pub fn live_script_base_source(&self, reference: Ref) -> Option<String> {
        let live = self
            .cloud
            .live
            .as_ref()
            .filter(|l| l.document_id == Some(self.game.doc.id))?;
        let id = live.model.server_id(reference)?;
        live.drafts.source(id).map(str::to_string)
    }

    pub fn disconnect_live_session(&mut self) {
        self.cloud.live = None;
    }

    pub fn live_script_opened(&mut self, _reference: Ref) {}

    pub fn live_script_closed(&mut self, _reference: Ref) {}

    pub fn live_script_remote_cursors(
        &self,
        _reference: Ref,
    ) -> Vec<(String, [f32; 3], Vec<rustudio_net::jupiter::CursorSpan>)> {
        Vec::new()
    }

    pub fn live_script_cursor_moved(
        &mut self,
        _reference: Ref,
        _anchor_line: usize,
        _anchor_col: usize,
        _pos_line: usize,
        _pos_col: usize,
    ) {
    }

    pub fn live_peer_selecting(&self, reference: Ref) -> Option<(String, [f32; 3])> {
        let live = self
            .cloud
            .live
            .as_ref()
            .filter(|l| l.document_id == Some(self.game.doc.id))?;
        let sid = live.model.server_id(reference)?;
        for (&pid, sel) in &live.selections {
            if Some(pid) == live.own_player || !sel.contains(&sid) {
                continue;
            }
            let uid = live.players.get(&pid).copied().unwrap_or(0);
            if Some(uid) == live.owner_user {
                continue;
            }
            let player_inst = live
                .model
                .reference(pid)
                .and_then(|r| self.game.doc.dom.get_by_ref(r));
            if player_inst.is_some_and(|p| {
                matches!(
                    p.properties.get(&rbx_dom_weak::ustr("CloudEditPlayerActive")),
                    Some(rbx_types::Variant::Bool(false))
                )
            }) {
                continue;
            }
            let name = player_inst
                .map(|p| p.name.clone())
                .unwrap_or_else(|| format!("Collaborator {uid}"));
            let color = live
                .collaborators
                .iter()
                .filter_map(|&r| self.game.doc.dom.get_by_ref(r))
                .find(|c| {
                    matches!(
                        c.properties.get(&rbx_dom_weak::ustr("UserId")),
                        Some(rbx_types::Variant::Int64(u)) if *u as u64 == uid
                    )
                })
                .and_then(|c| match c.properties.get(&rbx_dom_weak::ustr("CollaboratorColor3")) {
                    Some(rbx_types::Variant::Color3(col)) => Some([col.r, col.g, col.b]),
                    _ => None,
                })
                .unwrap_or([80.0 / 255.0, 190.0 / 255.0, 1.0]);
            return Some((name, color));
        }
        None
    }

    pub(crate) fn live_peer_infos(&self) -> Vec<crate::cloud_ui::LivePeerInfo> {
        let Some(live) = self.cloud.live.as_ref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for &r in &live.collaborators {
            let Some(inst) = self.game.doc.dom.get_by_ref(r) else {
                continue;
            };
            let user_id = match inst.properties.get(&rbx_dom_weak::ustr("UserId")) {
                Some(rbx_types::Variant::Int64(u)) => *u as u64,
                _ => continue,
            };
            if !seen.insert(user_id) {
                continue;
            }
            let name = match inst.properties.get(&rbx_dom_weak::ustr("Username")) {
                Some(rbx_types::Variant::String(s)) if !s.is_empty() => s.clone(),
                _ => inst.name.clone(),
            };
            let idle = matches!(
                inst.properties.get(&rbx_dom_weak::ustr("IsIdle")),
                Some(rbx_types::Variant::Bool(true))
            );
            let cframe = match inst.properties.get(&rbx_dom_weak::ustr("CFrame")) {
                Some(rbx_types::Variant::CFrame(cf)) => Some(*cf),
                _ => None,
            };
            out.push(crate::cloud_ui::LivePeerInfo {
                user_id,
                name,
                is_self: Some(user_id) == live.owner_user,
                cframe,
                idle,
                script_guid: String::new(),
                script_line: 0,
            });
        }
        out
    }

    pub fn drafts_panel_ui(&mut self, ui: &mut egui::Ui) {
        let (live_active, entries) = if let Some(live) = self
            .cloud
            .live
            .as_ref()
            .filter(|l| l.document_id == Some(self.game.doc.id))
        {
            let mut list = Vec::new();
            let mut ids: Vec<u64> = live.drafts.ids().collect();
            ids.sort_unstable();
            for sid in ids {
                let Some(draft) = live.drafts.get(sid) else {
                    continue;
                };
                let server_source = live.drafts.source(sid).unwrap_or("").to_string();
                let script_ref = live
                    .model
                    .reference(sid)
                    .filter(|r| self.game.doc.dom.get_by_ref(*r).is_some());
                let (name, full_path, class_name, script_guid, deleted_on_server) =
                    if let Some(r) = script_ref {
                        let inst = self.game.doc.dom.get_by_ref(r).unwrap();
                        let guid = match inst.properties.get(&rbx_dom_weak::ustr("ScriptGuid")) {
                            Some(rbx_types::Variant::String(g)) => g.clone(),
                            _ => String::new(),
                        };
                        (
                            inst.name.clone(),
                            crate::live_sync::path(&self.game.doc, r),
                            inst.class.to_string(),
                            guid,
                            false,
                        )
                    } else {
                        (
                            format!("Script #{sid}"),
                            format!("Deleted script #{sid}"),
                            "Script".to_string(),
                            String::new(),
                            true,
                        )
                    };
                let status = if deleted_on_server {
                    crate::drafts_panel::DraftEntryStatus::DeletedOnServer
                } else if live.drafts.conflict(sid) {
                    crate::drafts_panel::DraftEntryStatus::Conflict
                } else if draft.submitted {
                    crate::drafts_panel::DraftEntryStatus::Submitted
                } else {
                    crate::drafts_panel::DraftEntryStatus::Modified
                };
                list.push(crate::drafts_panel::DraftEntry {
                    script_ref,
                    server_id: sid,
                    script_guid,
                    name,
                    full_path,
                    class_name,
                    status,
                    base_source: draft.base.clone(),
                    draft_source: draft.text.clone(),
                    server_source,
                    peer_editors: Vec::new(),
                });
            }
            (true, list)
        } else {
            (false, Vec::new())
        };
        let actions = crate::drafts_panel::drafts_panel_ui(
            ui,
            &mut self.cloud.drafts_panel,
            &entries,
            live_active,
            false,
        );
        for action in actions {
            match action {
                crate::drafts_panel::DraftsAction::OpenScript(r) => {
                    self.open_script.push(r);
                }
                crate::drafts_panel::DraftsAction::Commit(ids) => {
                    for sid in ids {
                        let r = self
                            .cloud
                            .live
                            .as_ref()
                            .and_then(|l| l.model.reference(sid));
                        if let Some(r) = r {
                            self.live_commit_script_by_ref(r, false);
                        }
                    }
                }
                crate::drafts_panel::DraftsAction::CommitReplacing(sid) => {
                    let r = self
                        .cloud
                        .live
                        .as_ref()
                        .and_then(|l| l.model.reference(sid));
                    if let Some(r) = r {
                        self.live_commit_script_by_ref(r, true);
                    }
                }
                crate::drafts_panel::DraftsAction::Discard(ids) => {
                    for sid in ids {
                        let restored = self
                            .cloud
                            .live
                            .as_mut()
                            .and_then(|l| l.drafts.discard(sid).map(|s| (l.model.reference(sid), s)));
                        if let Some((Some(r), text)) = restored {
                            self.game.doc.set_prop_live(
                                r,
                                rbx_dom_weak::ustr("Source"),
                                Variant::String(text),
                            );
                            self.game.doc.marks_for(rustudio_core::doc::Reader::TeamCreate);
                        }
                    }
                }
                crate::drafts_panel::DraftsAction::Restore(_) => {}
            }
        }
    }

    fn live_commit_script_by_ref(&mut self, reference: Ref, replace_conflict: bool) {
        let Some(live) = self
            .cloud
            .live
            .as_mut()
            .filter(|l| l.document_id == Some(self.game.doc.id))
        else {
            return;
        };
        let Some(id) = live.model.server_id(reference) else {
            return;
        };
        let conflict = live.drafts.conflict(id);
        if conflict && !replace_conflict {
            return;
        }
        let result = live.drafts.commit_text(id, conflict).and_then(|text| {
            let inst = self
                .game
                .doc
                .dom
                .get_by_ref(reference)
                .ok_or("The script was removed")?;
            let guid = inst.properties.get(&"ScriptGuid".into()).and_then(|v| {
                if let Variant::String(g) = v {
                    Some(g.clone())
                } else {
                    None
                }
            });
            if let (Some(service), Some(guid)) = (live.script_service, guid) {
                if !live.script_configuration_sent {
                    live.session
                        .send_event(
                            service,
                            "LiveScriptingService".into(),
                            "LiveEditingClientConfiguration".into(),
                            vec![rustudio_net::scripts::client_configuration()],
                        )
                        .map_err(|e| e.to_string())?;
                    live.script_configuration_sent = true;
                }
                let request = live.next_script_request;
                live.next_script_request = live
                    .next_script_request
                    .checked_add(1)
                    .ok_or("Script request counter exhausted")?;
                let base = live
                    .drafts
                    .source(id)
                    .ok_or("The server source is unavailable")?;
                let args = rustudio_net::scripts::replace(request as i64, &guid, base, &text);
                live.session
                    .send_event(
                        service,
                        "LiveScriptingService".into(),
                        "SendAtomicOperation".into(),
                        args,
                    )
                    .map_err(|e| e.to_string())?;
                live.script_commits
                    .insert(request, (id, rustudio_core::time::Instant::now(), text));
                Ok(true)
            } else {
                live.session
                    .send_property(
                        id,
                        inst.class.to_string(),
                        "Source".into(),
                        rustudio_net::replicator::PropValue::String(text),
                    )
                    .map_err(|e| e.to_string())?;
                live.drafts.submitted(id);
                Ok(false)
            }
        });
        match result {
            Ok(true) => self.info("Waiting for the server to confirm the script commit"),
            Ok(false) => self.info("Script draft sent; its recovery copy is retained"),
            Err(error) => self.error(error),
        }
    }

    pub(crate) fn mcp_live_activity(&self) -> Option<WebLiveActivity> {
        let live = self.cloud.live.as_ref()?;
        Some(WebLiveActivity {
            joined: live.document_id == Some(self.game.doc.id),
            last_sent: Some(live.last_activity),
            pending_commits: live.script_commits.len(),
            unsynced: live.unsynced.len(),
            sync_failed: live.sync_failed,
        })
    }

    pub(crate) fn mcp_live_drafts(&self) -> Vec<Ref> {
        let Some(live) = self.cloud.live.as_ref().filter(|l| l.document_id == Some(self.game.doc.id)) else {
            return Vec::new();
        };
        self.game
            .doc
            .dom
            .descendants()
            .filter(|i| matches!(i.class.as_str(), "Script" | "LocalScript" | "ModuleScript"))
            .map(|i| i.referent())
            .filter(|r| live.model.server_id(*r).is_some_and(|id| live.drafts.get(id).is_some()))
            .collect()
    }

    pub(crate) fn mcp_live_status(&self) -> serde_json::Value {
        use serde_json::json;
        let Some(live) = self.cloud.live.as_ref() else {
            return json!({ "state": "none", "note": "This tab has no Team Create session (join_team_create opens one)." });
        };
        let joined = live.document_id == Some(self.game.doc.id);
        let state = match live.document_id {
            None => "joining",
            Some(_) if joined => "connected",
            Some(_) => "connected (another document is shown)",
        };
        let path = |r: Ref| crate::mcp::tree::path(&self.game.doc, r);
        let drafts: Vec<serde_json::Value> = self
            .mcp_live_drafts()
            .into_iter()
            .filter_map(|r| {
                let id = live.model.server_id(r)?;
                let d = live.drafts.get(id)?;
                Some(json!({ "path": path(r), "submitted": d.submitted, "conflict": live.drafts.conflict(id), "rejected": d.rejected }))
            })
            .collect();
        let commits: Vec<serde_json::Value> = live
            .script_commits
            .values()
            .map(|(id, at, _)| {
                json!({
                    "script": live.labels.get(id).cloned().or_else(|| live.model.reference(*id).map(path)).unwrap_or_else(|| format!("server #{id}")),
                    "seconds": at.elapsed().as_secs_f32()
                })
            })
            .collect();
        json!({
            "state": state,
            "universe_id": live.universe,
            "place_id": live.place,
            "place_name": live.origin.as_ref().map(|o| o.name.clone()),
            "instances": live.model.instance_count(),
            "sync_failed": live.sync_failed,
            "unsynced": live.unsynced,
            "drafts": drafts,
            "pending_commits": commits,
        })
    }

    pub(crate) fn mcp_commit_draft(&mut self, reference: Ref) -> Result<String, String> {
        let Some(live) = self.cloud.live.as_ref().filter(|l| l.document_id == Some(self.game.doc.id)) else {
            return Err("This tab isn't in a live Team Create session".into());
        };
        let Some(id) = live.model.server_id(reference) else {
            return Err("That script isn't on the Team Create server yet".into());
        };
        let Some(d) = live.drafts.get(id) else {
            return Err("That script has no draft".into());
        };
        if d.submitted {
            return Ok("already sent".into());
        }
        if live.script_commits.values().any(|(script, _, _)| *script == id) {
            return Ok("a commit is already waiting for the server".into());
        }
        self.live_commit_script_by_ref(reference, true);
        Ok("commit sent; waiting for the server".into())
    }

    pub(crate) fn discard_live_draft(&mut self, reference: Ref) {
        let Some(live) = self.cloud.live.as_mut().filter(|l| l.document_id == Some(self.game.doc.id)) else {
            return;
        };
        let Some(id) = live.model.server_id(reference) else { return };
        if let Some(base) = live.drafts.discard(id) {
            self.game.doc.set_props(
                "Discard live draft (MCP)",
                vec![(reference, rbx_dom_weak::ustr("Source"), Variant::String(base.clone()))],
                None,
            );
            if let Some(buf) = self.scripts.bufs.get_mut(&reference) {
                buf.text = base;
            }
        }
    }

    pub fn file_sync_top_button(&mut self, _ui: &mut egui::Ui) {}
    pub fn file_sync_panel_ui(&mut self, ui: &mut egui::Ui) {
        ui.centered_and_justified(|ui| {
            ui.label("File Sync is available in the desktop app.");
        });
    }
    pub fn file_sync_popover_ui(&mut self, _ctx: &egui::Context) {}
    pub fn file_sync_tick(&mut self) {}
    pub fn file_sync_open_external(&mut self) {}

    pub fn project_windows(&mut self, _ctx: &egui::Context) {}
    pub fn open_export_dialog(&mut self) {}
    pub fn open_settings_dialog(&mut self) {}

    pub fn toolbox_ui(&mut self, ui: &mut egui::Ui) {
        ui.centered_and_justified(|ui| {
            ui.label("Toolbox (Creator Store) is coming in Milestone 5.");
        });
    }
    pub fn toolbox_tick(&mut self, _ctx: &egui::Context) {}
    pub fn toolbox_harness_tick(&mut self) {}
    pub fn toolbox_action(&mut self, _action: &str) {}
    pub fn toolbox_insert(&mut self, _payload: u64, _target: toolbox::insert::Target) {}
    pub fn toolbox_viewport_drop(&mut self, _ctx: &egui::Context, _rect: egui::Rect, _resp: &egui::Response) {}

    pub fn asset_manager_ui(&mut self, ui: &mut egui::Ui) {
        ui.centered_and_justified(|ui| {
            ui.label("Asset Manager is coming in Milestone 5.");
        });
    }
    pub fn asset_manager_tick(&mut self, _ctx: &egui::Context) {}
    pub fn asset_manager_import_files(&mut self, _paths: Vec<PathBuf>) {}

    pub fn character_builder_window(&mut self, _ctx: &egui::Context) {}
    pub fn toggle_character_builder(&mut self) {
        self.warn("Character Builder is coming soon on Web.");
    }
    pub fn character_action(&mut self, _action: &str) {}

    pub fn ui_shots_tick(&mut self, _ctx: &egui::Context) {}
    pub fn edit_audio_tick(&mut self) {}
    pub fn live_sound_prop(&self, _r: Ref, _prop: &str) -> Option<Variant> {
        None
    }

    pub fn start_play(&mut self, mode: rustudio_engine::runtime::RunMode) {
        if self.game.is_playing() {
            return;
        }
        let clear_output = rustudio_core::rustudio_settings::studio_flag(
            "Studio",
            "Clear Output On Start",
            true,
        );
        struct WebGameHost<'a> {
            explorer: &'a mut crate::explorer::ExplorerState,
            drag: &'a mut Option<crate::viewport::GizmoDrag>,
        }
        impl crate::game::GameHost for WebGameHost<'_> {
            fn document_changed(&mut self, doc: &rustudio_core::doc::Document) {
                self.explorer.expand_defaults(doc);
                *self.drag = None;
            }
        }
        let live_ids = self.live_team_create_ids();
        if let Some(place) = live_ids
            .map(|(_, p)| p)
            .or_else(|| self.game.doc.cloud.as_ref().map(|c| c.place_id))
            .filter(|&p| p != 0)
        {
            rustudio_account::session::set_place_context(place);
        }
        if rustudio_core::rustudio_settings::mobile_ui() {
            // Reclaim Edit-mode loose CPU pixel copies and raw downloaded asset
            // bytes before Play clones the Server & Client DataModels + Luau VMs.
            self.game.textures.evict_all_loose();
            self.game.assets.trim_memory();
            rustudio_core::studio_vfs::trim_rbx_assets(8 * 1024 * 1024);
        }
        let mut host = WebGameHost {
            explorer: &mut self.explorer,
            drag: &mut self.drag,
        };
        self.game.start_play(mode, &mut host, clear_output, live_ids);
    }
    pub fn stop_play(&mut self) {
        struct WebGameHost<'a> {
            explorer: &'a mut crate::explorer::ExplorerState,
            drag: &'a mut Option<crate::viewport::GizmoDrag>,
        }
        impl crate::game::GameHost for WebGameHost<'_> {
            fn document_changed(&mut self, doc: &rustudio_core::doc::Document) {
                self.explorer.expand_defaults(doc);
                *self.drag = None;
            }
        }
        let mut host = WebGameHost {
            explorer: &mut self.explorer,
            drag: &mut self.drag,
        };
        self.game.stop_play(&mut host);
        if rustudio_core::rustudio_settings::mobile_ui() {
            self.game.textures.evict_all_loose();
            self.game.assets.trim_memory();
            rustudio_core::studio_vfs::trim_rbx_assets(8 * 1024 * 1024);
        }
    }
    pub fn play_tick(&mut self, ctx: &egui::Context, dt: f32) {
        struct WebGameHost<'a> {
            explorer: &'a mut crate::explorer::ExplorerState,
            drag: &'a mut Option<crate::viewport::GizmoDrag>,
        }
        impl crate::game::GameHost for WebGameHost<'_> {
            fn document_changed(&mut self, doc: &rustudio_core::doc::Document) {
                self.explorer.expand_defaults(doc);
                *self.drag = None;
            }
        }
        let mut host = WebGameHost {
            explorer: &mut self.explorer,
            drag: &mut self.drag,
        };
        let (no_ui, shift) = (self.harness.run.no_ui, self.harness.run.input.shift);
        self.game.play_tick(ctx, dt, &mut host, no_ui, shift);
    }
    pub fn play_tick_hidden(&mut self, dt: f32) {
        let mut host = ();
        let no_ui = self.harness.run.no_ui;
        self.game.play_tick_hidden(dt, &mut host, no_ui);
    }
    pub fn show_play_side(&mut self, side: rustudio_engine::runtime::Side) {
        struct WebGameHost<'a> {
            explorer: &'a mut crate::explorer::ExplorerState,
            drag: &'a mut Option<crate::viewport::GizmoDrag>,
        }
        impl crate::game::GameHost for WebGameHost<'_> {
            fn document_changed(&mut self, doc: &rustudio_core::doc::Document) {
                self.explorer.expand_defaults(doc);
                *self.drag = None;
            }
        }
        let mut host = WebGameHost {
            explorer: &mut self.explorer,
            drag: &mut self.drag,
        };
        self.game.show_play_side(side, &mut host);
    }

    pub fn init_native_plugin_suite(&mut self) {
        crate::plugin_host::native::register_default_suite(self.plugins.native_mut());
        self.sync_native_builtins();
    }
    pub fn native_tool_loaded(&self, native_id: &str) -> bool {
        self.plugins.native().is_loaded(native_id)
    }
    pub fn sync_native_builtins(&mut self) {
        let mut reqs = Vec::new();
        let is_playing = self.game.is_playing();
        let play_side = self.game.play.as_ref().map(|p| match p.showing {
            rustudio_engine::runtime::Side::Server => "Server",
            rustudio_engine::runtime::Side::Client => "Client",
        });
        {
            let mut ctx = crate::plugin_host::native::NativeHostCtx {
                doc: &mut self.game.doc,
                cam: &mut self.game.cam,
                is_playing,
                play_side,
                interactive: true,
                requests: &mut reqs,
            };
            self.plugins.sync_native_builtins(self.builtin_tools, Some(&mut ctx));
        }
        self.apply_native_plugin_requests_web(None, reqs);
    }
    fn apply_native_plugin_requests_web(
        &mut self,
        plugin_id: Option<&str>,
        reqs: Vec<crate::plugin_host::native::NativePluginRequest>,
    ) {
        use crate::plugin_host::native::NativePluginRequest;
        for req in reqs {
            match req {
                NativePluginRequest::Log(level, msg) => self.push_log(level, msg),
                NativePluginRequest::Select(refs) => self.select(refs),
                NativePluginRequest::OpenFileDialog { .. } => {}
                NativePluginRequest::SetWidgetOpen(open) => {
                    if let Some(pid) = plugin_id {
                        self.plugins.native_mut().set_widget_open(pid, open);
                    }
                }
                NativePluginRequest::RunLuau { code } => {
                    self.run_command_bar_luau(&code);
                }
            }
        }
    }
    pub fn run_command_bar_luau(&mut self, code: &str) {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return;
        }
        let preview = trimmed.lines().next().unwrap_or(trimmed);
        let suffix = if trimmed.lines().count() > 1 { " …" } else { "" };
        self.push_log(crate::app::Level::System, format!("> {preview}{suffix}"));
        self.command_eval_seq = self.command_eval_seq.wrapping_add(1);
        let id = (1u64 << 62) | self.command_eval_seq;
        if let Some(side) = self.game.play.as_ref().map(|p| p.showing) {
            match self.game.mcp_eval_start(side, code, id) {
                Ok(()) => self.command_evals.push((Some(side), id)),
                Err(e) => self.push_log(crate::app::Level::Error, format!("Command Bar: {e}")),
            }
        } else {
            self.push_log(
                crate::app::Level::Warn,
                "Command Bar runs during Play on web (click Play first).".to_string(),
            );
        }
    }
    pub fn native_plugins_bottom_bars(&mut self, ui: &mut egui::Ui) {
        let mut all_reqs = Vec::new();
        let is_playing = self.game.is_playing();
        let play_side = self.game.play.as_ref().map(|p| match p.showing {
            rustudio_engine::runtime::Side::Server => "Server",
            rustudio_engine::runtime::Side::Client => "Client",
        });
        for hosted in self.plugins.native_mut().loaded_mut() {
            if !hosted.meta.has_bottom_bar {
                continue;
            }
            let mut r = Vec::new();
            let mut ctx = crate::plugin_host::native::NativeHostCtx {
                doc: &mut self.game.doc,
                cam: &mut self.game.cam,
                is_playing,
                play_side,
                interactive: true,
                requests: &mut r,
            };
            hosted.plugin.render_bottom_bar(ui, &mut ctx);
            if !r.is_empty() {
                all_reqs.push((hosted.meta.id.to_string(), r));
            }
        }
        for (pid, r) in all_reqs {
            self.apply_native_plugin_requests_web(Some(&pid), r);
        }
    }
    pub fn native_plugins_on_place_changed(&mut self) {
        let mut reqs = Vec::new();
        let is_playing = self.game.is_playing();
        let play_side = self.game.play.as_ref().map(|p| match p.showing {
            rustudio_engine::runtime::Side::Server => "Server",
            rustudio_engine::runtime::Side::Client => "Client",
        });
        for hosted in self.plugins.native_mut().loaded_mut() {
            let mut r = Vec::new();
            let mut ctx = crate::plugin_host::native::NativeHostCtx {
                doc: &mut self.game.doc,
                cam: &mut self.game.cam,
                is_playing,
                play_side,
                interactive: true,
                requests: &mut r,
            };
            hosted.plugin.on_place_changed(&mut ctx);
            if !r.is_empty() {
                reqs.push((hosted.meta.id.to_string(), r));
            }
        }
        for (pid, r) in reqs {
            self.apply_native_plugin_requests_web(Some(&pid), r);
        }
    }
    pub fn native_plugins_tick(&mut self) {
        if !self.command_evals.is_empty() {
            let pending = std::mem::take(&mut self.command_evals);
            for (side, id) in pending {
                if let Some(s) = side {
                    match self.game.mcp_eval_poll(s, id) {
                        Some(val) => {
                            if val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                                if let Some(err) = val.get("error").and_then(|v| v.as_str()) {
                                    self.push_log(crate::app::Level::Error, err.to_string());
                                }
                            }
                        }
                        None => self.command_evals.push((side, id)),
                    }
                }
            }
        }
        let mut all_reqs = Vec::new();
        let is_playing = self.game.is_playing();
        let play_side = self.game.play.as_ref().map(|p| match p.showing {
            rustudio_engine::runtime::Side::Server => "Server",
            rustudio_engine::runtime::Side::Client => "Client",
        });
        for hosted in self.plugins.native_mut().loaded_mut() {
            let mut r = Vec::new();
            let mut ctx = crate::plugin_host::native::NativeHostCtx {
                doc: &mut self.game.doc,
                cam: &mut self.game.cam,
                is_playing,
                play_side,
                interactive: true,
                requests: &mut r,
            };
            if hosted.widget_open != hosted.last_notified_open {
                hosted.last_notified_open = hosted.widget_open;
                if hosted.widget_open {
                    hosted.plugin.on_widget_open(&mut ctx);
                } else {
                    hosted.plugin.on_widget_close(&mut ctx);
                }
            }
            hosted.plugin.tick(&mut ctx, hosted.widget_open);
            if !r.is_empty() {
                all_reqs.push((hosted.meta.id.to_string(), r));
            }
        }
        for (pid, r) in all_reqs {
            self.apply_native_plugin_requests_web(Some(&pid), r);
        }
    }
    pub fn native_plugin_handle_file(&mut self, _plugin_id: &str, _tag: &str, _path: PathBuf) {}
    pub fn native_plugins_own_viewport(&self) -> bool {
        self.plugins.native().owns_viewport(self.game.is_playing())
    }
    pub fn native_plugins_suppress_selection(&self) -> bool {
        self.plugins.native().suppress_selection_outline(self.game.is_playing())
    }
    pub fn native_plugins_viewport_lines(&self, lines: &mut Vec<rustudio_render::render::LineVertex>) {
        self.plugins
            .native()
            .append_viewport_lines(&self.game.doc, self.game.is_playing(), lines);
    }
    pub fn native_plugins_viewport_ui(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        resp: &egui::Response,
    ) -> bool {
        let is_playing = self.game.is_playing();
        let snap_move = self.game.snap_move.then_some(self.game.move_inc);
        let snap_rot = self.game.snap_rotate.then_some(self.game.rotate_inc);
        let mut consumed = false;
        let mut all_reqs = Vec::new();
        for hosted in self.plugins.native_mut().loaded_mut() {
            let mut r = Vec::new();
            let mut vctx = crate::plugin_host::native::NativeViewportCtx {
                ctx,
                painter,
                rect,
                resp,
                cam: &self.game.cam,
                scene: &self.game.scene,
                doc: &mut self.game.doc,
                is_playing,
                snap_move,
                snap_rot,
                requests: &mut r,
            };
            consumed |= hosted.plugin.render_viewport(&mut vctx, hosted.widget_open);
            if !r.is_empty() {
                all_reqs.push((hosted.meta.id.to_string(), r));
            }
        }
        for (pid, r) in all_reqs {
            self.apply_native_plugin_requests_web(Some(&pid), r);
        }
        consumed
    }

    pub fn capability_state(&self, cap: &str) -> (bool, Option<bool>) {
        if let Some(hosted) = self.plugins.native().find_by_capability(cap) {
            return (true, Some(hosted.plugin.is_capability_active(hosted.widget_open)));
        }
        (false, Some(false))
    }
    pub fn trigger_capability(&mut self, cap: &str) -> bool {
        let target = self
            .plugins
            .native()
            .find_by_capability(cap)
            .map(|p| (p.meta.id, p.meta.widget.is_some()));
        if let Some((nid, has_widget)) = target {
            if has_widget {
                self.plugins.native_mut().toggle_widget(nid);
            } else {
                let mut reqs = Vec::new();
                let is_playing = self.game.is_playing();
                let play_side = self.game.play.as_ref().map(|p| match p.showing {
                    rustudio_engine::runtime::Side::Server => "Server",
                    rustudio_engine::runtime::Side::Client => "Client",
                });
                if let Some(hosted) = self.plugins.native_mut().find_mut(nid) {
                    let mut ctx = crate::plugin_host::native::NativeHostCtx {
                        doc: &mut self.game.doc,
                        cam: &mut self.game.cam,
                        is_playing,
                        play_side,
                        interactive: true,
                        requests: &mut reqs,
                    };
                    hosted.plugin.on_capability_trigger(&mut ctx);
                }
                self.apply_native_plugin_requests_web(Some(nid), reqs);
            }
            return true;
        }
        false
    }

    pub fn plugin_tick(&mut self, _dt: f64) {}
    pub fn plugin_viewport(
        &mut self,
        _ctx: &egui::Context,
        _painter: &egui::Painter,
        _rect: egui::Rect,
        _resp: &egui::Response,
    ) -> bool {
        false
    }
    pub fn plugin_keys(&mut self, _ctx: &egui::Context) {}
    pub fn plugin_widget_title(&mut self, _slot: u32) -> String {
        "Plugin".to_string()
    }
    pub fn plugin_widget_ui(&mut self, _ui: &mut egui::Ui, _slot: u32) {}
    pub fn plugin_widget_close(&mut self, _slot: u32) {}
    pub fn plugin_widget_rect(&mut self, _who: &str) -> Option<egui::Rect> {
        None
    }
    pub fn plugin_ui_note_open<F: Fn(&Tab) -> bool>(&mut self, _is_open: F) {}
    pub fn plugin_float_fixes(&mut self) -> Vec<(Tab, egui::Vec2)> {
        Vec::new()
    }
    pub fn plugin_drag_tick(&mut self, _ctx: &egui::Context) {}
    pub fn plugin_widget_shots(&mut self, _ctx: &egui::Context) {}
    pub fn plugin_noui_widgets(&mut self, _ctx: &egui::Context) {}
    pub fn plugins_tab_hidden(&mut self) {}
    pub fn plugins_ribbon(&mut self, ui: &mut egui::Ui) {
        ui.label("Plugins require the Luau VM (coming in Milestone 3).");
    }
    pub fn plugins_menu_toolbars(&mut self, _ui: &mut egui::Ui) {}
    pub fn builtin_plugin_button(
        &self,
        _plugin: &str,
        _toolbar: Option<&str>,
        _button: Option<&str>,
    ) -> Option<&plugin_host::BuiltinButton> {
        None
    }
    pub fn builtin_button_state(
        &self,
        _plugin: &str,
        _toolbar: Option<&str>,
        _button: Option<&str>,
    ) -> (bool, Option<bool>) {
        (false, None)
    }
    pub fn promoted_button_state(&self, _name: &str) -> (bool, Option<bool>) {
        (false, None)
    }
    pub fn paint_builtin_icon(
        &mut self,
        _ctx: &egui::Context,
        _painter: &egui::Painter,
        _rect: egui::Rect,
        _icon: &str,
        _tint: egui::Color32,
    ) -> bool {
        false
    }
    pub fn trigger_builtin_plugin_button(
        &mut self,
        _plugin: &str,
        _toolbar: Option<&str>,
        _button: Option<&str>,
    ) -> bool {
        false
    }
    pub fn trigger_promoted_plugin_button(&mut self, _name: &str) -> bool {
        false
    }
    pub fn trigger_promoted_plugin_dropdown(&mut self, _name: &str) -> bool {
        false
    }
    pub fn trigger_dragger_or_native(&mut self, tool: crate::app::Tool, _name: &str) {
        self.tool = self.tool.toggle(tool);
    }
    pub fn active_roblox_dragger_label(&self) -> Option<&'static str> {
        None
    }
}
