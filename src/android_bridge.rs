//! Platform bridge for touch/mobile browsers (`wasm32`) and native preview.
//!
//! Provides safe-area insets (`env(safe-area-inset-*)`), web haptics
//! (`navigator.vibrate`), clipboard/share helpers, `localStorage` persistence
//! for custom `MobileLayoutConfig`s, and automatic mobile-browser detection.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HapticKind {
    Tick = 0,
    Click = 1,
    Heavy = 2,
    Double = 3,
}

static HAPTICS_ENABLED: AtomicBool = AtomicBool::new(true);
static ORIENTATION_MODE: AtomicU8 = AtomicU8::new(0);
static LAST_CLIPBOARD: Mutex<String> = Mutex::new(String::new());

/// Returns `[left, top, right, bottom]` safe-area insets in logical egui points.
pub fn safe_insets_dp(_ppp: f32) -> [f32; 4] {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            if let Ok(fn_val) = js_sys::Reflect::get(&win, &"__rswSafeInsets".into()) {
                if let Ok(func) = wasm_bindgen::JsCast::dyn_into::<js_sys::Function>(fn_val) {
                    if let Ok(arr_val) = func.call0(&wasm_bindgen::JsValue::NULL) {
                        let arr = js_sys::Array::from(&arr_val);
                        if arr.length() >= 4 {
                            let l = arr.get(0).as_f64().unwrap_or(0.0).max(0.0) as f32;
                            let t = arr.get(1).as_f64().unwrap_or(0.0).max(0.0) as f32;
                            let r = arr.get(2).as_f64().unwrap_or(0.0).max(0.0) as f32;
                            let b = arr.get(3).as_f64().unwrap_or(0.0).max(0.0) as f32;
                            return [l, t, r, b];
                        }
                    }
                }
            }
        }
    }
    [0.0; 4]
}

pub fn ime_height_dp(_ppp: f32) -> f32 {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            if let Ok(fn_val) = js_sys::Reflect::get(&win, &"__rswImeHeight".into()) {
                if let Ok(func) = wasm_bindgen::JsCast::dyn_into::<js_sys::Function>(fn_val) {
                    if let Ok(v) = func.call0(&wasm_bindgen::JsValue::NULL) {
                        return v.as_f64().unwrap_or(0.0).max(0.0) as f32;
                    }
                }
            }
        }
    }
    0.0
}

pub fn is_ime_visible() -> bool {
    ime_height_dp(1.0) > 40.0
}

pub fn sync_keyboard(_wants_keyboard: bool) -> bool {
    false
}

pub fn keep_keyboard_alive() {}
pub fn show_keyboard_now() {}
pub fn hide_keyboard_now() {}
pub fn push_ime_text(_text: String) {}

pub fn set_orientation(mode: u8) {
    ORIENTATION_MODE.store(mode.min(2), Ordering::Relaxed);
}

pub fn orientation_mode() -> u8 {
    ORIENTATION_MODE.load(Ordering::Relaxed)
}

pub fn orientation_label(mode: u8) -> &'static str {
    match mode {
        1 => "Landscape",
        2 => "Portrait",
        _ => "Auto",
    }
}

pub fn set_haptics_enabled(enabled: bool) {
    HAPTICS_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn haptics_enabled() -> bool {
    HAPTICS_ENABLED.load(Ordering::Relaxed)
}

pub fn haptic(kind: HapticKind) {
    if !HAPTICS_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            if let Ok(fn_val) = js_sys::Reflect::get(&win, &"__rswHaptic".into()) {
                if let Ok(func) = wasm_bindgen::JsCast::dyn_into::<js_sys::Function>(fn_val) {
                    let _ = func.call1(&wasm_bindgen::JsValue::NULL, &wasm_bindgen::JsValue::from(kind as u32));
                }
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = kind;
}

pub fn clipboard_set(text: &str) {
    if let Ok(mut g) = LAST_CLIPBOARD.lock() {
        *g = text.to_string();
    }
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            if let Ok(fn_val) = js_sys::Reflect::get(&win, &"__rswCopyText".into()) {
                if let Ok(func) = wasm_bindgen::JsCast::dyn_into::<js_sys::Function>(fn_val) {
                    let _ = func.call1(&wasm_bindgen::JsValue::NULL, &wasm_bindgen::JsValue::from_str(text));
                }
            }
        }
    }
}

pub fn clipboard_get() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            if let Ok(fn_val) = js_sys::Reflect::get(&win, &"__rswPromptPaste".into()) {
                if let Ok(func) = wasm_bindgen::JsCast::dyn_into::<js_sys::Function>(fn_val) {
                    if let Ok(v) = func.call0(&wasm_bindgen::JsValue::NULL) {
                        if let Some(s) = v.as_string() {
                            if !s.trim().is_empty() {
                                return Some(s);
                            }
                        }
                    }
                }
            }
        }
    }
    LAST_CLIPBOARD.lock().ok().filter(|s| !s.is_empty()).map(|s| s.clone())
}

pub fn share_text(title: &str, text: &str) -> bool {
    clipboard_set(text);
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            if let Ok(fn_val) = js_sys::Reflect::get(&win, &"__rswShareText".into()) {
                if let Ok(func) = wasm_bindgen::JsCast::dyn_into::<js_sys::Function>(fn_val) {
                    if let Ok(v) = func.call2(
                        &wasm_bindgen::JsValue::NULL,
                        &wasm_bindgen::JsValue::from_str(title),
                        &wasm_bindgen::JsValue::from_str(text),
                    ) {
                        return v.as_bool().unwrap_or(false);
                    }
                }
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (title, text);
    false
}

pub fn open_url(url: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            let _ = win.open_with_url_and_target(url, "_blank");
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = url;
    }
}

/// Persists the customizable Mobile UI layout in `localStorage` on web, or disk on native.
pub fn save_mobile_layout(layout: &rustudio_core::mobile_layout::MobileLayoutConfig) {
    #[cfg(target_arch = "wasm32")]
    {
        if let Ok(json) = layout.to_json_pretty() {
            if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
                let _ = storage.set_item("rustudio_mobile_layout_v1", &json);
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        layout.save_to_disk();
    }
}

/// Loads the saved customizable Mobile UI layout from `localStorage` on web, or disk on native.
pub fn load_mobile_layout() -> rustudio_core::mobile_layout::MobileLayoutConfig {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
            if let Ok(Some(raw)) = storage.get_item("rustudio_mobile_layout_v1") {
                let saved_version = serde_json::from_str::<serde_json::Value>(&raw)
                    .ok()
                    .and_then(|v| v.get("version")?.as_u64())
                    .unwrap_or(1) as u32;
                if let Ok(mut prev) = rustudio_core::mobile_layout::MobileLayoutConfig::decode_import(&raw) {
                    if prev.layout.migrate_saved(saved_version) {
                        save_mobile_layout(&prev.layout);
                    }
                    return prev.layout;
                }
            }
        }
        return rustudio_core::mobile_layout::MobileLayoutConfig::default_ergonomic();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        rustudio_core::mobile_layout::MobileLayoutConfig::load_or_default()
    }
}

/// Detects whether the current browser is a touch phone/tablet (e.g. iPhone/iPad
/// Safari) or explicitly requested `?mobile=1` in the URL query string.
pub fn detect_mobile_browser() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(win) = web_sys::window() {
            if let Ok(search) = win.location().search() {
                for p in search.trim_start_matches('?').split('&') {
                    if p == "mobile=1" || p == "mobile=true" {
                        return true;
                    }
                    if p == "mobile=0" || p == "mobile=false" {
                        return false;
                    }
                }
            }
            if let Ok(fn_val) = js_sys::Reflect::get(&win, &"__rswIsMobile".into()) {
                if let Ok(func) = wasm_bindgen::JsCast::dyn_into::<js_sys::Function>(fn_val) {
                    if let Ok(v) = func.call0(&wasm_bindgen::JsValue::NULL) {
                        return v.as_bool().unwrap_or(false);
                    }
                }
            }
        }
    }
    false
}
