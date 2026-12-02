//! Immersive desktop viewport. The dock tree is never resized or replaced:
//! app.rs simply skips drawing it until the original window is restored.

use std::collections::BTreeSet;
use std::time::Duration;

use egui::{Context, Event, Key, KeyboardShortcut, Modifiers, RawInput, ViewportCommand};
use rustudio_core::time::Instant;
use rustudio_engine::theme;

use crate::app::Editor;

const HINT_TIME: Duration = Duration::from_secs(2);

pub(crate) fn supported() -> bool {
    !cfg!(any(target_arch = "wasm32", target_os = "android"))
        && !rustudio_core::rustudio_settings::mobile_ui()
}

struct Session {
    entered: Instant,
    window_was_fullscreen: bool,
    game_was_fullscreen: bool,
    was_playing: bool,
    acknowledged: bool,
    original_content_size: egui::Vec2,
}

struct Restoring {
    requested: Instant,
    original_content_size: egui::Vec2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Toggle,
    Exit,
    Stop,
}

/// Transient state only: never serialized with the user layout.
#[derive(Default)]
pub(crate) struct State {
    session: Option<Session>,
    pending: Option<Action>,
    swallowed: BTreeSet<Key>,
    reopen_panels: bool,
    save_layout: bool,
    restoring: Option<Restoring>,
}

impl State {
    pub(crate) fn active(&self) -> bool {
        self.session.is_some()
    }

    pub(crate) fn hiding_chrome(&self) -> bool {
        self.active() || self.restoring.is_some()
    }

    /// A close/open confirmation needs the editor immediately.
    pub(crate) fn finish_restoring(&mut self) {
        self.restoring = None;
    }

    pub(crate) fn take_save_layout(&mut self) -> bool {
        std::mem::take(&mut self.save_layout)
    }

    pub(crate) fn take_reopen_panels(&mut self) -> bool {
        std::mem::take(&mut self.reopen_panels)
    }
}

fn matches_binding(binding: KeyboardShortcut, key: Key, mods: Modifiers) -> bool {
    binding.logical_key == key
        && mods.matches_logically(binding.modifiers)
        && mods.shift == binding.modifiers.shift
        && mods.alt == binding.modifiers.alt
}

fn action_for_key(
    bindings: &[(KeyboardShortcut, &'static str)],
    active: bool,
    escape_captured: bool,
    key: Key,
    mods: Modifiers,
) -> Option<Action> {
    // Keep an emergency exit even if F11 was unbound or changed. Escape is
    // left to the game while its menu, TextBox or locked mouse owns input.
    if active && mods.is_none() {
        if key == Key::F11 {
            return Some(Action::Exit);
        }
        if key == Key::Escape && !escape_captured {
            return Some(Action::Exit);
        }
    }
    for &(binding, action) in bindings {
        if !matches_binding(binding, key, mods) {
            continue;
        }
        match action {
            "full_screen" => return Some(Action::Toggle),
            "exit_viewport_fullscreen" if active && (key != Key::Escape || !escape_captured) => return Some(Action::Exit),
            "stop" if active => return Some(Action::Stop),
            _ => {}
        }
    }
    None
}

impl Editor {
    /// Reserve the immersive shortcuts before the physical key tracker and
    /// game see them, including repeats and the corresponding release.
    pub(crate) fn fullscreen_input(&mut self, raw: &mut RawInput) {
        if raw.viewport_id != egui::ViewportId::ROOT
            || !raw.events.iter().any(|event| matches!(event, Event::Key { .. } | Event::WindowFocused(false)))
        {
            return;
        }
        let active = self.viewport_fullscreen.hiding_chrome();
        let enabled = supported() && !self.start.visible && !self.harness.run.no_ui
            && !self.plugin_bar.shortcuts.open;
        let captured = active && self.game.play_game_input()
            && (self.game.gui.focus.is_some() || self.game.game_grab.is_some() || self.game.any_menu_open());
        let bindings = if enabled {
            let mut keys = self.ui.shortcuts.global_bindings().to_vec();
            keys.extend_from_slice(self.ui.shortcuts.non_global_bindings());
            keys
        } else {
            Vec::new()
        };
        let state = &mut self.viewport_fullscreen;
        raw.events.retain(|event| {
            match event {
                Event::WindowFocused(false) => {
                    state.swallowed.clear();
                }
                Event::Key { key, physical_key, modifiers, pressed, repeat, .. } => {
                    let physical = physical_key.unwrap_or(*key);
                    if !pressed {
                        return !state.swallowed.remove(&physical);
                    }
                    if state.swallowed.contains(&physical) {
                        return false;
                    }
                    if enabled {
                        if let Some(action) = action_for_key(&bindings, active, captured, *key, *modifiers) {
                            state.swallowed.insert(physical);
                            if !repeat && state.pending.is_none() {
                                state.pending = Some(action);
                            }
                            return false;
                        }
                    }
                }
                _ => {}
            }
            true
        });
    }

    pub(crate) fn toggle_viewport_fullscreen(&mut self, ctx: &Context) {
        if self.viewport_fullscreen.active() {
            self.leave_viewport_fullscreen(ctx);
            return;
        }
        if self.viewport_fullscreen.restoring.is_some() || !supported() || self.start.visible || self.harness.run.no_ui {
            return;
        }
        // Do not interrupt an edit drag/selection transaction mid-gesture.
        if self.drag.is_some() || self.part_drag.is_some() || self.marquee.is_some() {
            return;
        }
        let window_was_fullscreen = ctx.input(|i| i.viewport().fullscreen).unwrap_or(self.game.fullscreen);
        self.viewport_fullscreen.save_layout = true;
        self.viewport_fullscreen.session = Some(Session {
            entered: Instant::now(),
            window_was_fullscreen,
            game_was_fullscreen: self.game.fullscreen,
            was_playing: self.game.is_playing(),
            acknowledged: window_was_fullscreen,
            original_content_size: ctx.content_rect().size(),
        });
        // Clear editor keyboard focus and popup layers before the game owns
        // the entire root view. The dock's active tabs stay untouched.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        egui::Popup::close_all(ctx);
        self.game.fullscreen = true;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
        ctx.request_repaint();
    }

    pub(crate) fn leave_viewport_fullscreen(&mut self, ctx: &Context) {
        let Some(session) = self.viewport_fullscreen.session.take() else { return };
        self.viewport_fullscreen.reopen_panels = true;
        // Do not run DockArea over the fullscreen-sized root during the
        // asynchronous exit resize. The first dock frame uses the old window.
        if !session.window_was_fullscreen && ctx.input(|i| i.viewport().fullscreen) != Some(false) {
            self.viewport_fullscreen.restoring = Some(Restoring {
                requested: Instant::now(),
                original_content_size: session.original_content_size,
            });
        }
        self.game.fullscreen = session.game_was_fullscreen;
        self.game.release_game_mouse(ctx);
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(session.window_was_fullscreen));
        ctx.request_repaint();
    }

    /// Called after the shared Play tick, before any editor chrome is drawn.
    pub(crate) fn fullscreen_dispatch(&mut self, ctx: &Context) {
        match self.viewport_fullscreen.pending.take() {
            Some(Action::Toggle) => self.toggle_viewport_fullscreen(ctx),
            Some(Action::Exit) => self.leave_viewport_fullscreen(ctx),
            Some(Action::Stop) => {
                if self.game.is_playing() {
                    self.stop_play();
                }
                self.leave_viewport_fullscreen(ctx);
            }
            None => {}
        }
        if let Some(restoring) = &self.viewport_fullscreen.restoring {
            let resized = (ctx.content_rect().size() - restoring.original_content_size).length() <= 2.0;
            let windowed = ctx.input(|i| i.viewport().fullscreen) != Some(true);
            // Compositors may choose a different windowed size (e.g. after
            // changing monitors); don't wait forever for the exact geometry.
            if windowed && (resized || restoring.requested.elapsed() >= HINT_TIME) {
                self.viewport_fullscreen.finish_restoring();
            } else if restoring.requested.elapsed() >= HINT_TIME {
                self.viewport_fullscreen.finish_restoring();
                self.warn("Viewport Fullscreen: window manager did not confirm exit");
            } else {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        let Some(session) = self.viewport_fullscreen.session.as_mut() else { return };
        let (fullscreen, focused) = ctx.input(|i| (i.viewport().fullscreen, i.focused));
        if fullscreen == Some(true) {
            session.acknowledged = true;
        }
        // Do not mistake the asynchronous entry resize (or alt-tab) for exit.
        let externally_left = session.acknowledged && focused && fullscreen == Some(false);
        let refused = !session.acknowledged && focused && fullscreen == Some(false)
            && session.entered.elapsed() >= HINT_TIME;
        let stopped = session.was_playing && !self.game.is_playing();
        session.was_playing |= self.game.is_playing();
        if refused {
            self.warn("Viewport Fullscreen was not accepted by the window manager");
        }
        if externally_left || refused || stopped || self.start.visible || !supported() || !self.game.fullscreen {
            self.leave_viewport_fullscreen(ctx);
        }
    }

    pub(crate) fn fullscreen_hint(&self, ctx: &Context) {
        let Some(session) = &self.viewport_fullscreen.session else { return };
        let elapsed = session.entered.elapsed();
        if elapsed >= HINT_TIME {
            return;
        }
        // Painted only, so it cannot take game mouse/keyboard input.
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("viewport_fullscreen_hint")));
        let text = painter.layout_no_wrap("F11 to exit fullscreen".into(), egui::FontId::proportional(14.0), theme::TEXT);
        let rect = egui::Rect::from_center_size(
            egui::pos2(ctx.content_rect().center().x, ctx.content_rect().top() + 30.0),
            text.size() + egui::vec2(24.0, 12.0),
        );
        painter.rect_filled(rect, 6.0, theme::PANEL_DARK);
        painter.galley(rect.center() - text.size() * 0.5, text, theme::TEXT);
        ctx.request_repaint_after(HINT_TIME.saturating_sub(elapsed));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bindings() -> [(KeyboardShortcut, &'static str); 3] {
        [
            (KeyboardShortcut::new(Modifiers::NONE, Key::F11), "full_screen"),
            (KeyboardShortcut::new(Modifiers::NONE, Key::Escape), "exit_viewport_fullscreen"),
            (KeyboardShortcut::new(Modifiers::SHIFT, Key::F5), "stop"),
        ]
    }

    #[test]
    fn fullscreen_shortcuts_respect_game_capture() {
        let b = bindings();
        assert_eq!(action_for_key(&b, false, false, Key::F11, Modifiers::NONE), Some(Action::Toggle));
        assert_eq!(action_for_key(&b, false, false, Key::Escape, Modifiers::NONE), None);
        assert_eq!(action_for_key(&b, true, false, Key::Escape, Modifiers::NONE), Some(Action::Exit));
        assert_eq!(action_for_key(&b, true, true, Key::Escape, Modifiers::NONE), None);
        assert_eq!(action_for_key(&b, true, true, Key::F11, Modifiers::NONE), Some(Action::Exit));
        assert_eq!(action_for_key(&b, true, true, Key::F5, Modifiers::SHIFT), Some(Action::Stop));
        assert_eq!(action_for_key(&b, true, true, Key::W, Modifiers::NONE), None);
        assert_eq!(action_for_key(&[], true, true, Key::F11, Modifiers::NONE), Some(Action::Exit));
    }

    #[test]
    fn fullscreen_is_transient_by_default() {
        let mut state = State::default();
        assert!(!state.active());
        assert!(!state.hiding_chrome());
        assert!(!state.take_reopen_panels());
        state.reopen_panels = true;
        assert!(state.take_reopen_panels());
        assert!(!state.take_reopen_panels());
    }
}
