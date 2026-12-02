//! Script editor tabs: Luau syntax highlighting, line numbers and a live
//! compile check that underlines the line of the first syntax error.

use std::collections::HashMap;
use std::sync::Arc;
use rustudio_core::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText, Stroke};
use rbx_dom_weak::types::{Ref, Variant};

use crate::app::Editor;

pub mod analysis;
mod autocomplete;
pub mod decor;
pub mod edit_ops;
mod indent;
mod pairs;
use rustudio_engine::runtime;
use rustudio_engine::theme;

const KEYWORDS: &[&str] = &[
    "and", "break", "continue", "do", "else", "elseif", "end", "export", "false", "for",
    "function", "if", "in", "local", "nil", "not", "or", "repeat", "return", "then", "true",
    "type", "until", "while",
];

const GLOBALS: &[&str] = &[
    "game",
    "workspace",
    "Workspace",
    "script",
    "Instance",
    "Vector3",
    "Vector2",
    "CFrame",
    "Color3",
    "BrickColor",
    "UDim",
    "UDim2",
    "Enum",
    "task",
    "print",
    "warn",
    "error",
    "require",
    "typeof",
    "type",
    "math",
    "string",
    "table",
    "pcall",
    "xpcall",
    "pairs",
    "ipairs",
    "next",
    "select",
    "tostring",
    "tonumber",
    "setmetatable",
    "getmetatable",
    "assert",
    "wait",
    "spawn",
    "delay",
    "tick",
    "time",
    "coroutine",
    "buffer",
    "bit32",
    "utf8",
    "os",
    "debug",
    "self",
    "shared",
    "_G",
    "rawget",
    "rawset",
    "rawequal",
    "unpack",
];


#[derive(Debug, Clone, Copy, PartialEq)]
enum Tok {
    Plain,
    Keyword,
    Global,
    Str,
    Num,
    Comment,
    Op,
}

/// Splits Luau source into coloured spans (byte ranges).
fn tokenize(src: &str) -> Vec<(std::ops::Range<usize>, Tok)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    // `[[ ... ]]` / `[==[ ... ]==]` long brackets; returns the end index.
    let long_bracket = |at: usize| -> Option<usize> {
        if b.get(at) != Some(&b'[') {
            return None;
        }
        let mut j = at + 1;
        let mut level = 0;
        while b.get(j) == Some(&b'=') {
            level += 1;
            j += 1;
        }
        if b.get(j) != Some(&b'[') {
            return None;
        }
        let close: String = format!("]{}]", "=".repeat(level));
        Some(
            src[j + 1..]
                .find(&close)
                .map(|p| j + 1 + p + close.len())
                .unwrap_or(src.len()),
        )
    };
    while i < b.len() {
        let c = b[i];
        let start = i;
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            i = long_bracket(i + 2)
                .unwrap_or_else(|| src[i..].find('\n').map(|p| i + p).unwrap_or(src.len()));
            out.push((start..i, Tok::Comment));
        } else if c == b'"' || c == b'\'' || c == b'`' {
            i += 1;
            while i < b.len() && b[i] != c && b[i] != b'\n' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i = (i + 1).min(b.len());
            out.push((start..i, Tok::Str));
        } else if let Some(end) = (c == b'[').then(|| long_bracket(i)).flatten() {
            i = end;
            out.push((start..i, Tok::Str));
        } else if c.is_ascii_digit()
            || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_') {
                i += 1;
            }
            out.push((start..i, Tok::Num));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let word = &src[start..i];
            let after_dot = start > 0 && b[start - 1] == b'.' || start > 0 && b[start - 1] == b':';
            let t = if KEYWORDS.contains(&word) {
                Tok::Keyword
            } else if GLOBALS.contains(&word) && !after_dot {
                Tok::Global
            } else {
                Tok::Plain
            };
            out.push((start..i, t));
        } else if c.is_ascii_punctuation() {
            i += 1;
            out.push((start..i, Tok::Op));
        } else {
            // Whitespace and anything else (including multi-byte UTF-8).
            i += 1;
            while i < b.len() && !src.is_char_boundary(i) {
                i += 1;
            }
            out.push((start..i, Tok::Plain));
        }
    }
    out
}

/// Byte start offsets of each 1-based line in `src`.
fn line_starts(src: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// Byte range of a 1-based line (excluding trailing `\n` / `\r`).
fn line_range_from(src: &str, starts: &[usize], line: usize) -> Option<std::ops::Range<usize>> {
    let idx = line.checked_sub(1)?;
    let start = *starts.get(idx)?;
    let mut end = starts
        .get(idx + 1)
        .map_or(src.len(), |next| next.saturating_sub(1));
    if end > start && src.as_bytes()[end - 1] == b'\r' {
        end -= 1;
    }
    Some(start..end)
}

/// Clamp a byte index inside `src` to a valid UTF-8 char boundary.
fn snap_char_boundary(src: &str, mut pos: usize) -> usize {
    pos = pos.min(src.len());
    while pos > 0 && !src.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

/// Resolve a `ScriptDiag` to a highlighted byte span in `src`.
fn diag_span(src: &str, starts: &[usize], d: &runtime::ScriptDiag) -> Option<std::ops::Range<usize>> {
    let lr = line_range_from(src, starts, d.line)?;
    let begin = snap_char_boundary(src, (lr.start + d.col.saturating_sub(1)).min(lr.end));
    let end = if d.end_line == d.line && d.end_col > d.col {
        snap_char_boundary(src, (lr.start + d.end_col.saturating_sub(1)).min(lr.end))
    } else if d.end_line > d.line {
        line_range_from(src, starts, d.end_line)
            .map(|er| snap_char_boundary(src, (er.start + d.end_col.saturating_sub(1)).min(er.end)))
            .unwrap_or(lr.end)
    } else {
        begin
    };
    if end > begin {
        return Some(begin..end);
    }
    // Zero-width span (e.g. "expected X at end of line"): underline the line's
    // non-whitespace code range rather than leading indentation.
    let line_str = &src[lr.clone()];
    let lead = line_str.len() - line_str.trim_start_matches([' ', '\t']).len();
    let trail = line_str.len() - line_str.trim_end_matches([' ', '\t']).len();
    let a = lr.start + lead;
    let z = lr.end.saturating_sub(trail);
    if z > a {
        Some(a..z)
    } else if lr.end > lr.start {
        Some(lr)
    } else {
        None
    }
}

/// A highlighted layout job with diagnostics, matching bracket/block highlights,
/// and Find match highlights.
pub fn highlight_with_overlays(
    src: &str,
    diags: &[runtime::ScriptDiag],
    bracket_pair: Option<&(std::ops::Range<usize>, std::ops::Range<usize>)>,
    search_matches: &[std::ops::Range<usize>],
    active_match: Option<usize>,
    font: FontId,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let starts = if diags.is_empty() { Vec::new() } else { line_starts(src) };
    let spans: Vec<(std::ops::Range<usize>, runtime::DiagSeverity)> = diags
        .iter()
        .filter_map(|d| diag_span(src, &starts, d).map(|r| (r, d.severity)))
        .collect();
    // Studio Settings > Script Editor > Theme.
    let sc = crate::studio_settings::script_colors();
    for (range, tok) in tokenize(src) {
        let color = match tok {
            Tok::Plain => sc.text,
            Tok::Keyword => sc.keyword,
            Tok::Global => sc.builtin,
            Tok::Str => sc.string,
            Tok::Num => sc.number,
            Tok::Comment => sc.comment,
            Tok::Op => sc.operator,
        };
        let mut cuts = vec![range.start, range.end];
        for (e, _) in &spans {
            if e.end <= range.start || e.start >= range.end {
                continue;
            }
            for p in [e.start, e.end] {
                if p > range.start && p < range.end {
                    cuts.push(p);
                }
            }
        }
        if let Some((b1, b2)) = bracket_pair {
            for b in [b1, b2] {
                for p in [b.start, b.end] {
                    if p > range.start && p < range.end {
                        cuts.push(p);
                    }
                }
            }
        }
        for m in search_matches {
            if m.end <= range.start || m.start >= range.end {
                continue;
            }
            for p in [m.start, m.end] {
                if p > range.start && p < range.end {
                    cuts.push(p);
                }
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        for w in cuts.windows(2) {
            let (a, z) = (w[0], w[1]);
            if a == z {
                continue;
            }
            let mut sev: Option<runtime::DiagSeverity> = None;
            for (e, s) in &spans {
                if a >= e.start && z <= e.end && e.start != e.end {
                    sev = match (sev, *s) {
                        (Some(runtime::DiagSeverity::Error), _) | (_, runtime::DiagSeverity::Error) => {
                            Some(runtime::DiagSeverity::Error)
                        }
                        _ => Some(runtime::DiagSeverity::Warning),
                    };
                }
            }
            let in_bracket = bracket_pair.is_some_and(|(b1, b2)| {
                (a >= b1.start && z <= b1.end) || (a >= b2.start && z <= b2.end)
            });
            let mut match_kind: u8 = 0; // 1 = other match, 2 = active match
            for (mi, m) in search_matches.iter().enumerate() {
                if a >= m.start && z <= m.end && m.start != m.end {
                    match_kind = if active_match == Some(mi) { 2 } else { match_kind.max(1) };
                }
            }

            let underline = match sev {
                Some(runtime::DiagSeverity::Error) => Stroke::new(1.5, theme::ERROR),
                Some(runtime::DiagSeverity::Warning) => Stroke::new(1.5, theme::WARN),
                None => Stroke::NONE,
            };
            let background = if match_kind == 2 {
                Color32::from_rgba_unmultiplied(245, 185, 65, 95)
            } else if match_kind == 1 {
                Color32::from_rgba_unmultiplied(90, 165, 255, 48)
            } else if in_bracket {
                Color32::from_rgba_unmultiplied(110, 175, 255, 58)
            } else {
                match sev {
                    Some(runtime::DiagSeverity::Error) => Color32::from_rgba_unmultiplied(240, 96, 86, 26),
                    Some(runtime::DiagSeverity::Warning) => Color32::from_rgba_unmultiplied(240, 190, 70, 20),
                    None => Color32::TRANSPARENT,
                }
            };
            let fmt = TextFormat {
                font_id: font.clone(),
                color,
                italics: tok == Tok::Comment,
                underline,
                background,
                ..Default::default()
            };
            job.append(&src[a..z], 0.0, fmt);
        }
    }
    job
}

/// A highlighted layout job; error and warning spans get underlines and tints.
pub fn highlight_with_diags(
    src: &str,
    diags: &[runtime::ScriptDiag],
    font: FontId,
) -> LayoutJob {
    highlight_with_overlays(src, diags, None, &[], None, font)
}

/// A highlighted layout job; the error line gets a red wavy-looking underline.
pub fn highlight(src: &str, error_line: Option<usize>, font: FontId) -> LayoutJob {
    let one: Vec<runtime::ScriptDiag> = error_line
        .into_iter()
        .map(|line| runtime::ScriptDiag {
            severity: runtime::DiagSeverity::Error,
            line,
            col: 1,
            end_line: line,
            end_col: 1,
            message: String::new(),
        })
        .collect();
    highlight_with_diags(src, &one, font)
}

pub struct ScriptBuf {
    pub text: String,
    pub analysis: analysis::AnalysisResult,
    pub show_diags: bool,
    checked: Option<String>,
    checked_dom_rev: u64,
    edited: Instant,
    /// Plugins' ScriptEditorService analysis results (line, message) and
    /// autocomplete items (label, text) for the text they were made for.
    plugin_diags: Vec<(i64, String)>,
    plugin_checked: Option<String>,
    completions: Vec<(String, String)>,
    autocomplete: autocomplete::State,
    pub find: edit_ops::FindState,
    pub goto_line: edit_ops::GotoLineState,
    fn_spans: Vec<decor::FnSpan>,
    fn_spans_for: Option<String>,
    diff_lines: HashMap<usize, decor::LineDiff>,
    diff_sig: Option<(usize, usize)>,
    pub(crate) last_cursor: (usize, usize),
    last_scroll_y: f32,
    pending_scroll_y: Option<f32>,
}

#[derive(Default)]
pub struct ScriptTabs {
    pub bufs: HashMap<Ref, ScriptBuf>,
    /// Lines (1-based) to put the cursor on and scroll to once the tab
    /// draws (the profiler's "Open script at line N").
    pub goto: HashMap<Ref, usize>,
    pub global_find: edit_ops::GlobalFindState,
    pub close_requested: Option<Ref>,
    pub next_tab_requested: bool,
    pub split_requested: Option<Ref>,
}

#[derive(Clone, Copy)]
pub enum ScriptMobileAction<'a> {
    SelectAll,
    Copy,
    Cut,
    Insert(&'a str),
    /// Inserts text and moves the cursor back by `cursor_back` chars (e.g. `1`
    /// for `"()"`, `"{}"`, `"\"\""` so the caret lands inside the pair).
    InsertWithOffset(&'a str, usize),
}

impl Editor {
    /// Touch-friendly Select All / Copy / Cut / Paste / snippet insert that operates
    /// directly on the active script's `TextEditState` without dropping cursor focus.
    pub fn script_mobile_action(
        &mut self,
        ctx: &egui::Context,
        r: Ref,
        action: ScriptMobileAction<'_>,
    ) -> Option<String> {
        let source = match self.game.doc.prop(r, "Source") {
            Some(Variant::String(s)) => s,
            _ => String::new(),
        };
        let editor_id = egui::Id::new(("script_text", r));
        let buf = self.scripts.bufs.entry(r).or_insert_with(|| ScriptBuf {
            text: source.clone(),
            analysis: analysis::AnalysisResult::default(),
            show_diags: false,
            checked: None,
            checked_dom_rev: u64::MAX,
            edited: Instant::now(),
            plugin_diags: Vec::new(),
            plugin_checked: None,
            completions: Vec::new(),
            autocomplete: autocomplete::State::default(),
            find: edit_ops::FindState::default(),
            goto_line: edit_ops::GotoLineState::default(),
            fn_spans: Vec::new(),
            fn_spans_for: None,
            diff_lines: HashMap::new(),
            diff_sig: None,
            last_cursor: (1, 1),
            last_scroll_y: 0.0,
            pending_scroll_y: None,
        });
        let chars: Vec<char> = buf.text.chars().collect();
        let len = chars.len();
        let mut st = egui::TextEdit::load_state(ctx, editor_id).unwrap_or_default();
        let (lo, hi) = st
            .cursor
            .char_range()
            .map(|cr| {
                let a = cr.primary.index.0.min(len);
                let b = cr.secondary.index.0.min(len);
                (a.min(b), a.max(b))
            })
            .unwrap_or((len, len));

        match action {
            ScriptMobileAction::SelectAll => {
                st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(len),
                )));
                st.store(ctx, editor_id);
                ctx.memory_mut(|m| m.request_focus(editor_id));
                None
            }
            ScriptMobileAction::Copy => {
                let copied: String = if lo < hi {
                    chars[lo..hi].iter().collect()
                } else {
                    buf.text.clone()
                };
                ctx.memory_mut(|m| m.request_focus(editor_id));
                (!copied.is_empty()).then_some(copied)
            }
            ScriptMobileAction::Cut => {
                let (cut_lo, cut_hi) = if lo < hi { (lo, hi) } else { (0, len) };
                if cut_lo == cut_hi {
                    ctx.memory_mut(|m| m.request_focus(editor_id));
                    return None;
                }
                let copied: String = chars[cut_lo..cut_hi].iter().collect();
                let mut next: String = chars[..cut_lo].iter().collect();
                next.extend(&chars[cut_hi..]);
                buf.text = next.clone();
                buf.edited = Instant::now();
                buf.checked = None;
                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(cut_lo),
                )));
                st.store(ctx, editor_id);
                ctx.memory_mut(|m| m.request_focus(editor_id));
                self.game.doc.set_props(
                    "Edit script",
                    vec![(r, rbx_dom_weak::ustr("Source"), Variant::String(next))],
                    Some(format!("source:{r:?}")),
                );
                Some(copied)
            }
            ScriptMobileAction::Insert(ins) | ScriptMobileAction::InsertWithOffset(ins, _) => {
                let back = match action {
                    ScriptMobileAction::InsertWithOffset(_, n) => n,
                    _ => 0,
                };
                if ins.is_empty() {
                    ctx.memory_mut(|m| m.request_focus(editor_id));
                    return None;
                }
                let ins_len = ins.chars().count();
                let mut next: String = chars[..lo].iter().collect();
                next.push_str(ins);
                next.extend(&chars[hi..]);
                let new_pos = (lo + ins_len).saturating_sub(back.min(ins_len));
                buf.text = next.clone();
                buf.edited = Instant::now();
                buf.checked = None;
                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(new_pos),
                )));
                st.store(ctx, editor_id);
                ctx.memory_mut(|m| m.request_focus(editor_id));
                self.game.doc.set_props(
                    "Edit script",
                    vec![(r, rbx_dom_weak::ustr("Source"), Variant::String(next))],
                    Some(format!("source:{r:?}")),
                );
                None
            }
        }
    }

    pub fn script_title(&self, r: Ref) -> String {
        match self.game.doc.dom.get_by_ref(r) {
            Some(i) => i.name.clone(),
            None => "Script".to_string(),
        }
    }

    pub fn script_tab_ui(&mut self, ui: &mut egui::Ui, r: Ref) {
        self.live_script_opened(r);
        self.live_draft_toolbar(ui,r);
        let Some(_inst) = self.game.doc.dom.get_by_ref(r) else {
            ui.add_space(12.0);
            ui.label(RichText::new("This script is not in the DataModel being shown (it may belong to the edit copy while playing).").color(theme::TEXT_DIM));
            return;
        };
        let remote_cursors = self.live_script_remote_cursors(r);
        let source = match self.game.doc.prop(r, "Source") {
            Some(Variant::String(s)) => s,
            _ => String::new(),
        };
        let full_name = self.full_name(r);
        let follow_live_source = self.live_script_has_draft(r) == Some(false);
        let base_source = self.live_script_base_source(r);
        let dom_rev = self.game.doc.journal_end() as u64;
        // A tab on screen is an open ScriptEditorService document.
        if !crate::plugin_host::script_docs::is_open(r) {
            crate::plugin_host::script_docs::open(r, None, true);
        }
        let buf = self.scripts.bufs.entry(r).or_insert_with(|| ScriptBuf {
            text: source.clone(),
            analysis: analysis::AnalysisResult::default(),
            show_diags: false,
            checked: None,
            checked_dom_rev: u64::MAX,
            edited: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            plugin_diags: Vec::new(),
            plugin_checked: None,
            completions: Vec::new(),
            autocomplete: autocomplete::State::default(),
            find: edit_ops::FindState::default(),
            goto_line: edit_ops::GotoLineState::default(),
            fn_spans: Vec::new(),
            fn_spans_for: None,
            diff_lines: HashMap::new(),
            diff_sig: None,
            last_cursor: (1, 1),
            last_scroll_y: 0.0,
            pending_scroll_y: None,
        });
        let editor_id = egui::Id::new(("script_text", r));
        let mut goto = self.scripts.goto.get(&r).copied();
        let mut jump_range: Option<std::ops::Range<usize>> = None;
        let mut jump_target: Option<analysis::GotoTarget> = None;
        let focused = ui.ctx().memory(|m| m.has_focus(editor_id));
        // Undo/redo or a script change elsewhere: follow the document.
        if (!focused || follow_live_source) && buf.text != source {
            buf.text = source.clone();
            buf.checked = None;
            buf.autocomplete.dismiss();
        }
        // Full Luau + live DataModel static analysis once typing pauses (or when DOM changes).
        let need_analyze = buf.checked.as_deref() != Some(buf.text.as_str())
            || buf.checked_dom_rev != dom_rev;
        if need_analyze && buf.edited.elapsed() > Duration::from_millis(220) {
            buf.analysis =
                analysis::analyze_script(&buf.text, &full_name, Some(&self.game.doc.dom), Some(r));
            buf.checked = Some(buf.text.clone());
            buf.checked_dom_rev = dom_rev;
        }
        if buf.fn_spans_for.as_deref() != Some(buf.text.as_str()) {
            buf.fn_spans = decor::function_spans(&buf.text);
            buf.fn_spans_for = Some(buf.text.clone());
        }
        if let Some(base) = &base_source {
            let sig = (base.len(), buf.text.len());
            if buf.diff_sig != Some(sig) || buf.diff_lines.is_empty() && base != &buf.text {
                buf.diff_lines = decor::compute_line_diff(base, &buf.text);
                buf.diff_sig = Some(sig);
            }
        } else if !buf.diff_lines.is_empty() {
            buf.diff_lines.clear();
            buf.diff_sig = None;
        }
        // Plugins' script analysis callbacks (ScriptEditorService), once
        // typing pauses too.
        let analyze = buf.plugin_checked.as_deref() != Some(buf.text.as_str())
            && buf.edited.elapsed() > Duration::from_millis(250);
        if analyze {
            buf.plugin_checked = Some(buf.text.clone());
            let diags = self
                .plugins
                .with_edit(&mut self.game.doc, |rt| {
                    let lua = &rt.lua;
                    if crate::plugin_host::api::script_editor::has_callbacks(lua).1 {
                        crate::plugin_host::api::script_editor::analyze(lua, r).unwrap_or_default()
                    } else {
                        Vec::new()
                    }
                })
                .unwrap_or_default();
            if let Some(b) = self.scripts.bufs.get_mut(&r) {
                b.plugin_diags = diags;
            }
        }
        let Some(buf) = self.scripts.bufs.get_mut(&r) else { return };

        let mut all_diags = buf.analysis.diags.clone();
        for (line, msg) in &buf.plugin_diags {
            let ln = (*line).max(1) as usize;
            all_diags.push(runtime::ScriptDiag {
                severity: runtime::DiagSeverity::Error,
                line: ln,
                col: 1,
                end_line: ln,
                end_col: 1,
                message: msg.clone(),
            });
        }
        all_diags.sort_by_key(|d| (d.line, d.col, matches!(d.severity, runtime::DiagSeverity::Warning)));
        let error_count = all_diags
            .iter()
            .filter(|d| d.severity == runtime::DiagSeverity::Error)
            .count();
        let warning_count = all_diags
            .iter()
            .filter(|d| d.severity == runtime::DiagSeverity::Warning)
            .count();
        if all_diags.is_empty() {
            buf.show_diags = false;
        }

        // Studio Settings > Script Editor > Font, Theme, Wrap, Auto-Indent, Pairs, Autocomplete.
        let font = FontId::monospace(crate::studio_settings::font_px("Studio", "Font"));
        let row_h = ui.fonts_mut(|f| f.row_height(&font));
        let char_w = ui.fonts_mut(|f| f.glyph_width(&font, ' ')).max(6.0);
        let wrap = crate::studio_settings::flag("Studio", "Text Wrapping", false);
        let bg = crate::studio_settings::script_colors().background;
        let mut indent_cfg = indent::Cfg::from_settings();
        let file_indent = edit_ops::detect_file_indent(&buf.text, &indent_cfg);
        indent_cfg.spaces = file_indent.spaces;
        indent_cfg.width = file_indent.width;
        let pairs_cfg = pairs::Cfg::from_settings();
        let ac_cfg = autocomplete::Cfg::from_settings();
        let ac_colors = autocomplete::ThemeColors::from_settings();

        let total_lines = buf.text.split('\n').count().max(1);
        let mut open_global_find = false;

        let mut line_sev: HashMap<usize, runtime::DiagSeverity> = HashMap::new();
        for d in &all_diags {
            line_sev
                .entry(d.line)
                .and_modify(|s| {
                    if d.severity == runtime::DiagSeverity::Error {
                        *s = runtime::DiagSeverity::Error;
                    }
                })
                .or_insert(d.severity);
        }
        let mut changed = false;

        // 1. Autocomplete shortcuts (Ctrl+Space, Up/Down, Tab/Enter accept, Esc)
        let ac_action = if focused {
            autocomplete::handle_keys(ui.ctx(), editor_id, &mut buf.text, &mut buf.autocomplete, &ac_cfg)
        } else {
            autocomplete::KeyAction::None
        };
        if ac_action == autocomplete::KeyAction::Accepted {
            changed = true;
            buf.edited = Instant::now();
            buf.completions.clear();
        }

        // 2. Daily editing shortcuts (Ctrl+/, Alt+Up/Down, Shift+Alt+Down, Shift+Tab, Ctrl+D, Ctrl+F/H/G/W/Tab, F12)
        let shortcut = if focused {
            edit_ops::handle_shortcuts(ui.ctx(), editor_id, &mut buf.text, file_indent)
        } else {
            edit_ops::ShortcutOutcome::default()
        };
        if shortcut.text_changed {
            changed = true;
            buf.edited = Instant::now();
        }
        if shortcut.open_find || shortcut.open_replace {
            buf.find.open = true;
            buf.find.focus_query = true;
            if shortcut.open_replace {
                buf.find.show_replace = true;
            }
            // Pre-fill Find query with current single-line selection if non-empty.
            if let Some(st) = egui::TextEdit::load_state(ui.ctx(), editor_id) {
                if let Some(cr) = st.cursor.char_range() {
                    let (a, b) = (cr.primary.index.0.min(cr.secondary.index.0), cr.primary.index.0.max(cr.secondary.index.0));
                    if b > a {
                        let sel: String = buf.text.chars().skip(a).take(b - a).collect();
                        if !sel.contains('\n') && sel.len() <= 80 {
                            buf.find.query = sel;
                        }
                    }
                }
            }
        }
        if shortcut.open_global_find {
            open_global_find = true;
        }
        if shortcut.open_goto_line {
            buf.goto_line.open = true;
            buf.goto_line.focus = true;
            buf.goto_line.input.clear();
        }
        let f12_goto = shortcut.goto_definition;
        let req_close_tab = shortcut.close_tab;
        let req_next_tab = shortcut.next_tab;

        // 3. Studio's auto-indent, auto-`end` & auto-closing pairs
        let indented = focused
            && indent::handle_keys_with_pairs(ui.ctx(), editor_id, &mut buf.text, &indent_cfg, &pairs_cfg);
        if indented {
            changed = true;
            buf.edited = Instant::now();
        }

        // Compute active Find matches & bracket match pair for this frame's layout.
        let search_matches = if buf.find.open && !buf.find.query.is_empty() {
            edit_ops::find_matches(&buf.text, &buf.find)
        } else {
            Vec::new()
        };
        let active_match = if search_matches.is_empty() {
            None
        } else {
            Some(buf.find.current % search_matches.len())
        };
        let pre_cursor_byte = egui::TextEdit::load_state(ui.ctx(), editor_id)
            .and_then(|st| st.cursor.char_range())
            .map(|cr| {
                buf.text
                    .char_indices()
                    .nth(cr.primary.index.0)
                    .map_or(buf.text.len(), |(idx, _)| idx)
            });
        let bracket_pair = pre_cursor_byte.and_then(|cb| decor::matching_pair(&buf.text, cb));

        // ----------------------------------------- Code Canvas + Overview Ruler + Bottom Problems Drawer + Status Footer
        let full_avail = ui.available_rect_before_wrap();
        let footer_h = 22.0;
        let problems_h = if buf.show_diags && !all_diags.is_empty() {
            140.0_f32.min((full_avail.height() - footer_h - 60.0).max(0.0))
        } else {
            0.0
        };
        let canvas_bottom = (full_avail.max.y - footer_h - problems_h).max(full_avail.min.y + 40.0);
        let canvas_rect = egui::Rect::from_min_max(
            full_avail.min,
            egui::pos2(full_avail.max.x, canvas_bottom),
        );
        let problems_rect = egui::Rect::from_min_max(
            egui::pos2(full_avail.min.x, canvas_bottom),
            egui::pos2(full_avail.max.x, (full_avail.max.y - footer_h).max(canvas_bottom)),
        );
        let footer_rect = egui::Rect::from_min_max(
            egui::pos2(full_avail.min.x, problems_rect.max.y),
            full_avail.max,
        );
        ui.painter().rect_filled(canvas_rect, 0.0, bg);
        let ruler_w = 13.0;
        let code_rect = egui::Rect::from_min_max(
            canvas_rect.min,
            egui::pos2((canvas_rect.max.x - ruler_w).max(canvas_rect.min.x + 80.0), canvas_rect.max.y),
        );
        let ruler_rect = egui::Rect::from_min_max(
            egui::pos2(code_rect.max.x, canvas_rect.min.y),
            canvas_rect.max,
        );

        let center_y_for = |line: usize| -> f32 {
            let total_h = (total_lines as f32 * row_h).max(code_rect.height());
            let max_scroll = (total_h - code_rect.height()).max(0.0);
            (((line.saturating_sub(1) as f32) + 0.5) * row_h - code_rect.height() * 0.5)
                .clamp(0.0, max_scroll)
        };
        if let Some(line) = goto {
            buf.pending_scroll_y = Some(center_y_for(line));
        }

        let mut caret_rect: Option<egui::Rect> = None;
        let mut scroll_clip: Option<egui::Rect> = None;
        let mut hover_card_data: Option<(egui::Pos2, Option<analysis::HoverInfo>, Vec<runtime::ScriptDiag>)> = None;

        let mut code_ui = ui.new_child(egui::UiBuilder::new().max_rect(code_rect));
        // Comfortably thick, always-visible vertical scrollbar.
        {
            let sc = &mut code_ui.style_mut().spacing.scroll;
            sc.floating = false;
            sc.bar_width = 12.0;
            sc.bar_inner_margin = 2.0;
            sc.bar_outer_margin = 1.0;
            sc.handle_min_length = 32.0;
        }
        let mut scroll_area = egui::ScrollArea::both()
            .auto_shrink([false, false])
            .id_salt(("script_scroll", r));
        if let Some(sy) = buf.pending_scroll_y.take() {
            scroll_area = scroll_area.vertical_scroll_offset(sy);
        }
        let scroll_out = scroll_area
            .show(&mut code_ui, |ui| {
                scroll_clip = Some(ui.clip_rect());
                ui.horizontal_top(|ui| {
                    // Line numbers + Team Create draft diff gutter
                    let lines = buf.text.split('\n').count().max(1);
                    let digits = lines.to_string().len().max(2);
                    let caret_line = Some(buf.last_cursor.0);
                    let mut gutter = LayoutJob::default();
                    for n in 1..=lines {
                        let c = match line_sev.get(&n) {
                            Some(runtime::DiagSeverity::Error) => theme::ERROR,
                            Some(runtime::DiagSeverity::Warning) => theme::WARN,
                            None if caret_line == Some(n) => theme::TEXT,
                            None => theme::TEXT_DIM,
                        };
                        let nl = if n == lines { "" } else { "\n" };
                        gutter.append(
                            &format!("{n:>digits$}{nl}"),
                            0.0,
                            TextFormat {
                                font_id: font.clone(),
                                color: c,
                                ..Default::default()
                            },
                        );
                    }
                    let galley = ui.fonts_mut(|f| f.layout_job(gutter));
                    let (rect, gutter_resp) = ui.allocate_exact_size(
                        egui::vec2(galley.size().x + 14.0, galley.size().y.max(row_h)),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(rect, 0.0, theme::PANEL_DARK);
                    ui.painter()
                        .galley(rect.min + egui::vec2(5.0, 2.0), galley, theme::TEXT_DIM);
                    decor::paint_diff_gutter(ui.painter(), rect, rect.min.y + 2.0, row_h, &buf.diff_lines);
                    if gutter_resp.hovered() {
                        if let Some(pos) = ui.ctx().pointer_hover_pos() {
                            let hovered_line = (((pos.y - rect.min.y - 2.0) / row_h).floor().max(0.0) as usize) + 1;
                            let line_diags: Vec<runtime::ScriptDiag> = all_diags
                                .iter()
                                .filter(|d| d.line == hovered_line)
                                .cloned()
                                .collect();
                            if !line_diags.is_empty() {
                                hover_card_data = Some((pos, None, line_diags));
                            }
                        }
                    }

                    let mut layouter = |ui: &egui::Ui,
                                        text: &dyn egui::TextBuffer,
                                        wrap_w: f32|
                     -> Arc<egui::Galley> {
                        let mut job = highlight_with_overlays(
                            text.as_str(),
                            &all_diags,
                            bracket_pair.as_ref(),
                            &search_matches,
                            active_match,
                            font.clone(),
                        );
                        if wrap {
                            job.wrap.max_width = wrap_w;
                        }
                        ui.fonts_mut(|f| f.layout_job(job))
                    };
                    let out = egui::TextEdit::multiline(&mut buf.text)
                        .id(editor_id)
                        .code_editor()
                        .frame(egui::Frame::NONE)
                        .desired_width(f32::INFINITY)
                        .desired_rows(lines.max(24))
                        .lock_focus(true)
                        .layouter(&mut layouter)
                        .show(ui);
                    let resp = out.response.response;

                    // Paint subtle active-line tint + vertical indent guides aligned to text metrics.
                    let guide_rect = egui::Rect::from_min_max(
                        out.galley_pos,
                        egui::pos2(resp.rect.max.x.max(code_rect.max.x), resp.rect.max.y),
                    );
                    decor::paint_editor_guides(
                        ui.painter(),
                        out.galley_pos,
                        guide_rect,
                        &buf.text,
                        row_h,
                        char_w,
                        file_indent.width,
                        Some(buf.last_cursor.0),
                    );

                    // Paint Team Create remote collaborator selections, carets, and name pills.
                    if !remote_cursors.is_empty() {
                        let painter = ui.painter();
                        for (peer_name, rgb, spans) in &remote_cursors {
                            let peer_col = Color32::from_rgb(
                                (rgb[0].clamp(0.0, 1.0) * 255.0) as u8,
                                (rgb[1].clamp(0.0, 1.0) * 255.0) as u8,
                                (rgb[2].clamp(0.0, 1.0) * 255.0) as u8,
                            );
                            let sel_fill = Color32::from_rgba_unmultiplied(
                                peer_col.r(),
                                peer_col.g(),
                                peer_col.b(),
                                60,
                            );
                            for span in spans {
                                let a_idx = crate::plugin_host::script_docs::index_of(
                                    &buf.text,
                                    span.anchor_line.max(1) as i64,
                                    span.anchor_col.max(1) as i64,
                                );
                                let p_idx = crate::plugin_host::script_docs::index_of(
                                    &buf.text,
                                    span.pos_line.max(1) as i64,
                                    span.pos_col.max(1) as i64,
                                );
                                let (lo, hi) = (a_idx.min(p_idx), a_idx.max(p_idx));
                                if lo < hi {
                                    let p_lo = out
                                        .galley
                                        .pos_from_cursor(egui::text::CCursor::new(lo))
                                        .translate(out.galley_pos.to_vec2());
                                    let p_hi = out
                                        .galley
                                        .pos_from_cursor(egui::text::CCursor::new(hi))
                                        .translate(out.galley_pos.to_vec2());
                                    if (p_lo.min.y - p_hi.min.y).abs() < row_h * 0.5 {
                                        let r_sel = egui::Rect::from_min_max(
                                            egui::pos2(p_lo.min.x, p_lo.min.y),
                                            egui::pos2(p_hi.max.x.max(p_lo.min.x + 2.0), p_hi.max.y),
                                        );
                                        painter.rect_filled(r_sel, 2.0, sel_fill);
                                    } else {
                                        let r_first = egui::Rect::from_min_max(
                                            p_lo.min,
                                            egui::pos2(guide_rect.max.x, p_lo.max.y),
                                        );
                                        painter.rect_filled(r_first, 1.0, sel_fill);
                                        if p_hi.min.y > p_lo.max.y + 1.0 {
                                            let r_mid = egui::Rect::from_min_max(
                                                egui::pos2(out.galley_pos.x, p_lo.max.y),
                                                egui::pos2(guide_rect.max.x, p_hi.min.y),
                                            );
                                            painter.rect_filled(r_mid, 0.0, sel_fill);
                                        }
                                        let r_last = egui::Rect::from_min_max(
                                            egui::pos2(out.galley_pos.x, p_hi.min.y),
                                            egui::pos2(p_hi.max.x, p_hi.max.y),
                                        );
                                        painter.rect_filled(r_last, 1.0, sel_fill);
                                    }
                                }
                                let caret = out
                                    .galley
                                    .pos_from_cursor(egui::text::CCursor::new(p_idx))
                                    .translate(out.galley_pos.to_vec2());
                                let bar = egui::Rect::from_min_size(
                                    caret.min,
                                    egui::vec2(2.0, caret.height().max(row_h)),
                                );
                                painter.rect_filled(bar, 1.0, peer_col);
                                // Compact collaborator name tag above the caret
                                let tag_galley = painter.layout_no_wrap(
                                    peer_name.clone(),
                                    FontId::proportional(10.0),
                                    Color32::WHITE,
                                );
                                let tag_sz = tag_galley.size() + egui::vec2(8.0, 2.0);
                                let tag_y = (bar.min.y - tag_sz.y).max(code_rect.min.y + 2.0);
                                let tag_rect = egui::Rect::from_min_size(
                                    egui::pos2(bar.min.x, tag_y),
                                    tag_sz,
                                );
                                painter.rect_filled(tag_rect, 3.0, peer_col);
                                painter.galley(
                                    tag_rect.min + egui::vec2(4.0, 1.0),
                                    tag_galley,
                                    Color32::WHITE,
                                );
                            }
                        }
                    }

                    // Hover card (type + docs + diagnostics) and Ctrl+Click Go-to-Definition!
                    if resp.hovered() {
                        if let Some(pos) = ui.ctx().pointer_hover_pos() {
                            let ccursor = out.galley.cursor_from_pos(pos - out.galley_pos);
                            let byte_idx = buf
                                .text
                                .char_indices()
                                .nth(ccursor.index.0)
                                .map_or(buf.text.len(), |(idx, _)| idx);
                            let hover = buf.analysis.hover_at(byte_idx).cloned();
                            let starts = line_starts(&buf.text);
                            let hit_diags: Vec<runtime::ScriptDiag> = all_diags
                                .iter()
                                .filter(|d| {
                                    diag_span(&buf.text, &starts, d)
                                        .is_some_and(|sp| byte_idx >= sp.start && byte_idx <= sp.end)
                                })
                                .cloned()
                                .collect();
                            let ctrl_held = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
                            if ctrl_held && hover.as_ref().is_some_and(|h| h.goto.is_some()) {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                if ui.input(|i| i.pointer.primary_clicked()) {
                                    jump_target = hover.as_ref().and_then(|h| h.goto.clone());
                                }
                            } else if !buf.autocomplete.open && (hover.is_some() || !hit_diags.is_empty()) {
                                hover_card_data = Some((pos, hover, hit_diags));
                            }
                        }
                    }

                    if let Some(c) = out.cursor_range {
                        let at = out.galley.pos_from_cursor(c.primary).translate(out.galley_pos.to_vec2());
                        caret_rect = Some(at);
                        if indented || shortcut.text_changed || ac_action == autocomplete::KeyAction::Accepted {
                            ui.scroll_to_rect(at, None);
                        }
                    }
                    if resp.changed() {
                        changed = true;
                        buf.edited = Instant::now();
                    }
                });
            });
        buf.last_scroll_y = scroll_out.state.offset.y;

        // Overview minimap / diagnostic scrollbar strip on right edge
        let search_lines: Vec<usize> = if search_matches.is_empty() {
            Vec::new()
        } else {
            let starts = line_starts(&buf.text);
            search_matches
                .iter()
                .map(|m| match starts.binary_search(&m.start) {
                    Ok(i) => i + 1,
                    Err(i) => i.max(1),
                })
                .collect()
        };
        let total_doc_h = (total_lines as f32 * row_h).max(code_rect.height()).max(1.0);
        let vp_top = (buf.last_scroll_y / total_doc_h).clamp(0.0, 1.0);
        let vp_bot = ((buf.last_scroll_y + code_rect.height()) / total_doc_h).clamp(vp_top, 1.0);
        if let Some(clicked_line) = decor::paint_overview_ruler(
            ui,
            ruler_rect,
            total_lines,
            &all_diags,
            &search_lines,
            &buf.diff_lines,
            Some(buf.last_cursor.0),
            Some((vp_top, vp_bot)),
        ) {
            let target_y = center_y_for(clicked_line);
            buf.pending_scroll_y = Some(target_y);
            buf.last_scroll_y = target_y;
            ui.ctx().request_repaint();
        }

        // Floating Sticky Scroll overlay pinned to the top edge of code_rect (ZERO layout shift!).
        let top_vis_line = ((buf.last_scroll_y / row_h).floor().max(0.0) as usize) + 1;
        let sticky_fn = buf
            .fn_spans
            .iter()
            .rev()
            .find(|f| top_vis_line > f.start_line && top_vis_line <= f.end_line)
            .cloned();
        if let Some(sf) = sticky_fn {
            let sticky_w = (code_rect.width() - 180.0).clamp(120.0, (code_rect.width() - 24.0).max(120.0));
            let sticky_rect = egui::Rect::from_min_size(code_rect.min, egui::vec2(sticky_w, 22.0));
            let sticky_resp = ui.interact(
                sticky_rect,
                egui::Id::new(("script_sticky_overlay", r)),
                egui::Sense::click(),
            );
            let sticky_bg = if sticky_resp.hovered() {
                theme::HOVER_BG
            } else {
                Color32::from_rgba_unmultiplied(
                    bg.r().saturating_add(10),
                    bg.g().saturating_add(10),
                    bg.b().saturating_add(14),
                    238,
                )
            };
            ui.painter().rect_filled(sticky_rect, 0.0, sticky_bg);
            ui.painter().line_segment(
                [sticky_rect.left_bottom(), sticky_rect.right_bottom()],
                Stroke::new(1.0, theme::DIVIDER),
            );
            ui.painter().line_segment(
                [sticky_rect.right_top(), sticky_rect.right_bottom()],
                Stroke::new(1.0, theme::DIVIDER),
            );
            ui.painter().with_clip_rect(sticky_rect.shrink2(egui::vec2(8.0, 0.0))).text(
                egui::pos2(sticky_rect.min.x + 10.0, sticky_rect.center().y),
                egui::Align2::LEFT_CENTER,
                format!("{:>4}  {}", sf.start_line, sf.header),
                FontId::monospace(11.5),
                theme::TEXT_DIM,
            );
            if sticky_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if sticky_resp.on_hover_text("Click to jump to function definition").clicked() {
                goto = Some(sf.start_line);
                buf.pending_scroll_y = Some(center_y_for(sf.start_line));
                ui.ctx().request_repaint();
            }
        }

        // Floating Top-Right Overlay Pill (diagnostic counts + search + global find, NO duplicate title!)
        let overlay_anchor = egui::pos2((code_rect.max.x - 18.0).max(code_rect.min.x + 80.0), code_rect.min.y + 8.0);
        egui::Area::new(egui::Id::new(("script_top_right_overlay", r)))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::RIGHT_TOP)
            .fixed_pos(overlay_anchor)
            .show(ui.ctx(), |ui| {
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(
                        theme::PANEL.r(),
                        theme::PANEL.g(),
                        theme::PANEL.b(),
                        236,
                    ))
                    .stroke(Stroke::new(1.0, theme::DIVIDER))
                    .corner_radius(6.0)
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 3],
                        blur: 10,
                        spread: 0,
                        color: Color32::from_black_alpha(95),
                    })
                    .inner_margin(egui::Margin::symmetric(6, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            if error_count == 0 && warning_count == 0 {
                                let ok_color = Color32::from_rgb(110, 200, 130);
                                ui.label(rustudio_engine::ti::text("check", 12.0).color(ok_color));
                                ui.label(RichText::new("0").size(11.5).color(ok_color));
                            } else {
                                if error_count > 0 {
                                    let btn = egui::Button::new(
                                        RichText::new(format!("✖ {error_count}")).size(11.5).color(theme::ERROR),
                                    )
                                    .fill(if buf.show_diags { theme::ACTIVE_TAB } else { Color32::TRANSPARENT })
                                    .stroke(if buf.show_diags {
                                        Stroke::new(1.0, theme::DIVIDER)
                                    } else {
                                        Stroke::NONE
                                    })
                                    .corner_radius(4.0);
                                    if ui.add(btn).on_hover_text("Toggle Problems panel").clicked() {
                                        buf.show_diags = !buf.show_diags;
                                    }
                                }
                                if warning_count > 0 {
                                    let btn = egui::Button::new(
                                        RichText::new(format!("⚠ {warning_count}")).size(11.5).color(theme::WARN),
                                    )
                                    .fill(if buf.show_diags { theme::ACTIVE_TAB } else { Color32::TRANSPARENT })
                                    .stroke(if buf.show_diags {
                                        Stroke::new(1.0, theme::DIVIDER)
                                    } else {
                                        Stroke::NONE
                                    })
                                    .corner_radius(4.0);
                                    if ui.add(btn).on_hover_text("Toggle Problems panel").clicked() {
                                        buf.show_diags = !buf.show_diags;
                                    }
                                }
                            }

                            // Subtle vertical hairline between diagnostics and search icons
                            let (sep_rect, _) = ui.allocate_exact_size(egui::vec2(5.0, 14.0), egui::Sense::hover());
                            ui.painter().line_segment(
                                [
                                    egui::pos2(sep_rect.center().x, sep_rect.min.y),
                                    egui::pos2(sep_rect.center().x, sep_rect.max.y),
                                ],
                                Stroke::new(1.0, theme::DIVIDER),
                            );

                            if decor::crisp_icon_btn(ui, "search", buf.find.open, "Find & Replace (Ctrl+F / Ctrl+H)") {
                                buf.find.open = !buf.find.open;
                                if buf.find.open {
                                    buf.find.focus_query = true;
                                }
                            }
                            if decor::crisp_icon_btn(ui, "file-search", false, "Find in All Scripts (Ctrl+Shift+F)") {
                                open_global_find = true;
                            }
                        });
                    });
            });

        // Collapsible Bottom Problems Drawer (above status footer — never shifts the top of code!)
        if problems_rect.height() >= 32.0 && buf.show_diags && !all_diags.is_empty() {
            ui.painter().rect_filled(problems_rect, 0.0, theme::PANEL);
            ui.painter().line_segment(
                [problems_rect.left_top(), problems_rect.right_top()],
                Stroke::new(1.0, theme::DIVIDER),
            );
            let mut prob_ui = ui.new_child(
                egui::UiBuilder::new().max_rect(problems_rect.shrink2(egui::vec2(8.0, 4.0))),
            );
            prob_ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Problems ({})", all_diags.len()))
                        .size(11.5)
                        .strong()
                        .color(theme::TEXT_DIM),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if decor::crisp_icon_btn(ui, "x", false, "Close Problems") {
                        buf.show_diags = false;
                    }
                });
            });
            egui::ScrollArea::vertical()
                .id_salt(("script_diags", r))
                .auto_shrink([false, false])
                .show(&mut prob_ui, |ui| {
                    for d in &all_diags {
                        let (glyph, color) = match d.severity {
                            runtime::DiagSeverity::Error => ("✖", theme::ERROR),
                            runtime::DiagSeverity::Warning => ("⚠", theme::WARN),
                        };
                        let row_w = ui.available_width();
                        let (rr, resp) = ui.allocate_exact_size(egui::vec2(row_w, 20.0), egui::Sense::click());
                        if resp.hovered() {
                            ui.painter().rect_filled(rr, 4.0, theme::HOVER_BG);
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        ui.painter().text(
                            egui::pos2(rr.min.x + 6.0, rr.center().y),
                            egui::Align2::LEFT_CENTER,
                            glyph,
                            FontId::proportional(11.5),
                            color,
                        );
                        ui.painter().text(
                            egui::pos2(rr.min.x + 22.0, rr.center().y),
                            egui::Align2::LEFT_CENTER,
                            format!("Ln {:>4}", d.line),
                            FontId::monospace(11.0),
                            theme::TEXT_DIM,
                        );
                        ui.painter().text(
                            egui::pos2(rr.min.x + 84.0, rr.center().y),
                            egui::Align2::LEFT_CENTER,
                            &d.message,
                            FontId::proportional(11.5),
                            theme::TEXT,
                        );
                        if resp.clicked() {
                            goto = Some(d.line);
                            buf.pending_scroll_y = Some(center_y_for(d.line));
                            ui.ctx().request_repaint();
                        }
                    }
                });
        }

        // Sleek bottom status footer (`Ln X, Col Y` · `Outline` · `Tabs: 4` · `N lines` · `Luau`)
        if footer_rect.height() >= 16.0 {
            ui.painter().rect_filled(footer_rect, 0.0, theme::PANEL_DARK);
            ui.painter().line_segment(
                [egui::pos2(footer_rect.min.x, footer_rect.min.y), egui::pos2(footer_rect.max.x, footer_rect.min.y)],
                Stroke::new(1.0, theme::DIVIDER),
            );
            let mut footer_ui = ui.new_child(
                egui::UiBuilder::new().max_rect(footer_rect.shrink2(egui::vec2(10.0, 0.0))),
            );
            footer_ui.horizontal_centered(|ui| {
                let ln_btn = ui
                    .add(
                        egui::Button::new(
                            RichText::new(format!("Ln {}, Col {}", buf.last_cursor.0, buf.last_cursor.1))
                                .size(11.0)
                                .color(theme::TEXT_DIM),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .corner_radius(3.0),
                    )
                    .on_hover_text("Go to Line (Ctrl+G)");
                if ln_btn.clicked() {
                    buf.goto_line.open = true;
                    buf.goto_line.focus = true;
                    buf.goto_line.input.clear();
                }
                if !buf.fn_spans.is_empty() && footer_rect.width() >= 420.0 {
                    let cur_fn = buf
                        .fn_spans
                        .iter()
                        .rev()
                        .find(|f| buf.last_cursor.0 >= f.start_line && buf.last_cursor.0 <= f.end_line)
                        .map(|f| f.name.as_str())
                        .unwrap_or("Outline");
                    ui.label(RichText::new("·").size(11.0).color(theme::TEXT_DIM));
                    egui::ComboBox::from_id_salt(("script_outline", r))
                        .selected_text(RichText::new(cur_fn).size(11.0).color(theme::TEXT_DIM))
                        .width(120.0)
                        .show_ui(ui, |ui| {
                            for f in &buf.fn_spans {
                                let label = format!("{}  (Ln {})", f.name, f.start_line);
                                if ui.selectable_label(false, RichText::new(label).size(11.5)).clicked() {
                                    goto = Some(f.start_line);
                                    buf.pending_scroll_y = Some(center_y_for(f.start_line));
                                    ui.ctx().request_repaint();
                                }
                            }
                        });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}  ·  {} lines  ·  Luau",
                            file_indent.status_label(),
                            total_lines
                        ))
                        .size(11.0)
                        .color(theme::TEXT_DIM),
                    );
                });
            });
        }

        // Floating Find & Replace bar (right-aligned directly underneath the top-right overlay pill)
        if buf.find.open {
            let bar_pos = egui::pos2((code_rect.max.x - 18.0).max(code_rect.min.x + 80.0), code_rect.min.y + 42.0);
            egui::Area::new(egui::Id::new(("script_find_area", r)))
                .order(egui::Order::Foreground)
                .pivot(egui::Align2::RIGHT_TOP)
                .fixed_pos(bar_pos)
                .show(ui.ctx(), |ui| {
                    match decor::draw_find_bar(ui, &mut buf.find, &search_matches, editor_id) {
                        decor::FindAction::Jump(rng) => jump_range = Some(rng),
                        decor::FindAction::ReplaceCurrent => {
                            if let Some(mi) = active_match {
                                if let Some(rng) = search_matches.get(mi).cloned() {
                                    buf.text.replace_range(rng.clone(), &buf.find.replace_with);
                                    let end = rng.start + buf.find.replace_with.len();
                                    jump_range = Some(end..end);
                                    changed = true;
                                    buf.edited = Instant::now();
                                }
                            }
                        }
                        decor::FindAction::ReplaceAll => {
                            if !search_matches.is_empty() {
                                for rng in search_matches.iter().rev() {
                                    buf.text.replace_range(rng.clone(), &buf.find.replace_with);
                                }
                                buf.find.current = 0;
                                changed = true;
                                buf.edited = Instant::now();
                            }
                        }
                        decor::FindAction::None => {}
                    }
                });
        }

        // Floating Go-to-Line pill (`Ctrl+G`)
        if buf.goto_line.open {
            let pos = egui::pos2((code_rect.center().x - 110.0).max(code_rect.min.x + 8.0), code_rect.min.y + 8.0);
            egui::Area::new(egui::Id::new(("script_goto_area", r)))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(ui.ctx(), |ui| {
                    if let Some(ln) = decor::draw_goto_line_bar(ui, &mut buf.goto_line, total_lines, editor_id) {
                        goto = Some(ln);
                        buf.pending_scroll_y = Some(center_y_for(ln));
                        ui.ctx().request_repaint();
                    }
                });
        }

        // Paint unified hover card (type + docs + diagnostics)
        if let Some((pos, hover, diags)) = &hover_card_data {
            let refs: Vec<&runtime::ScriptDiag> = diags.iter().collect();
            decor::paint_hover_card(ui.ctx(), *pos, hover.as_ref(), &refs);
        }

        // Cursor / selection sync & F12 Go-to-Definition
        let mut state = egui::TextEdit::load_state(ui.ctx(), editor_id);
        let mut word_end: Option<usize> = None;
        let mut cursor_byte: Option<usize> = None;
        let mut live_cursor_span: Option<(usize, usize, usize, usize)> = None;
        if let Some(st) = state.as_mut() {
            if let Some(cr) = st.cursor.char_range() {
                let (a, b) = (cr.primary.index.0, cr.secondary.index.0);
                let pa = crate::plugin_host::script_docs::pos_of(&buf.text, a);
                let pb = crate::plugin_host::script_docs::pos_of(&buf.text, b);
                buf.last_cursor = (pa.0.max(1) as usize, pa.1.max(1) as usize);
                live_cursor_span = Some((
                    pb.0.max(1) as usize,
                    pb.1.max(1) as usize,
                    pa.0.max(1) as usize,
                    pa.1.max(1) as usize,
                ));
                crate::plugin_host::script_docs::set_selection(r, (pa.0, pa.1, pb.0, pb.1), true);
                if a == b {
                    word_end = Some(a);
                    cursor_byte = Some(buf.text.char_indices().nth(a).map_or(buf.text.len(), |(i, _)| i));
                }
            }
        }
        if f12_goto {
            if let Some(cb) = cursor_byte {
                jump_target = buf.analysis.goto_at(cb);
            }
        }

        // Paint floating Signature Help pill above caret when inside a call (and autocomplete isn't open).
        if focused && !buf.autocomplete.open {
            if let (Some(cb), Some(cr)) = (cursor_byte, caret_rect) {
                if let Some(sig) = analysis::signature_help_at(&buf.text, cb, &buf.analysis) {
                    decor::paint_signature_popup(ui.ctx(), cr, &sig);
                }
            }
        }

        if let Some(rng) = jump_range {
            if let Some(mut st) = state.clone() {
                let a = buf.text[..rng.start.min(buf.text.len())].chars().count();
                let b = buf.text[..rng.end.min(buf.text.len())].chars().count();
                st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(a),
                    egui::text::CCursor::new(b),
                )));
                st.store(ui.ctx(), editor_id);
                let ln = buf.text[..rng.start.min(buf.text.len())].bytes().filter(|&c| c == b'\n').count() + 1;
                buf.pending_scroll_y = Some(center_y_for(ln));
                ui.ctx().request_repaint();
            }
        }
        if let (Some(line), Some(mut st)) = (goto, state.clone()) {
            let at = crate::plugin_host::script_docs::index_of(&buf.text, line as i64, 1);
            st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(at))));
            st.store(ui.ctx(), editor_id);
            ui.ctx().memory_mut(|m| m.request_focus(editor_id));
            self.scripts.goto.remove(&r);
        }
        if let Some((sel, mut st)) = crate::plugin_host::script_docs::take_selection_request(r).zip(state) {
            let a = crate::plugin_host::script_docs::index_of(&buf.text, sel.0, sel.1);
            let b = crate::plugin_host::script_docs::index_of(&buf.text, sel.2, sel.3);
            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(b), egui::text::CCursor::new(a))));
            st.store(ui.ctx(), editor_id);
        }

        let manual_trigger = ac_action == autocomplete::KeyAction::ManualTrigger;
        if changed || manual_trigger {
            let text = buf.text.clone();
            if changed {
                if let Some(c) = crate::plugin_host::script_docs::diff(&source, &text) {
                    crate::plugin_host::script_docs::changed(r, vec![c]);
                }
                self.game.doc.set_props(
                    "Edit script",
                    vec![(r, rbx_dom_weak::ustr("Source"), Variant::String(text.clone()))],
                    Some(format!("source:{r:?}")),
                );
            }
            let pos = word_end.map(|i| crate::plugin_host::script_docs::pos_of(&text, i));
            let typing_word = manual_trigger
                || word_end.is_some_and(|i| {
                    let c: Vec<char> = text.chars().collect();
                    i > 0 && (c[i - 1].is_alphanumeric() || c[i - 1] == '_' || c[i - 1] == '.' || c[i - 1] == ':')
                });
            let items = match (pos, typing_word) {
                (Some((line, ch)), true) => self
                    .plugins
                    .with_edit(&mut self.game.doc, |rt| {
                        let lua = &rt.lua;
                        if crate::plugin_host::api::script_editor::has_callbacks(lua).0 {
                            crate::plugin_host::api::script_editor::autocomplete(lua, r, line, ch).unwrap_or_default()
                        } else {
                            Vec::new()
                        }
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            if let Some(b) = self.scripts.bufs.get_mut(&r) {
                b.completions = items;
            }
        }

        // Apply deferred cross-tab / global actions safely outside `buf` borrow
        if let Some((al, ac, pl, pc)) = live_cursor_span {
            self.live_script_cursor_moved(r, al, ac, pl, pc);
        }
        if open_global_find {
            self.scripts.global_find.open = true;
            self.scripts.global_find.focus = true;
            self.scripts.global_find.last_query_key.clear();
        }
        if req_close_tab {
            self.scripts.close_requested = Some(r);
        }
        if req_next_tab {
            self.scripts.next_tab_requested = true;
        }
        if let Some(target) = jump_target {
            match target {
                analysis::GotoTarget::Local { line, .. } => {
                    self.scripts.goto.insert(r, line);
                }
                analysis::GotoTarget::Script(target_ref) => {
                    self.open_script.push(target_ref);
                }
                analysis::GotoTarget::Instance(target_ref) => {
                    self.game.doc.selection = vec![target_ref];
                }
            }
        }

        // Update built-in + plugin autocomplete state.
        if let Some(b) = self.scripts.bufs.get_mut(&r) {
            if manual_trigger {
                if let Some(at) = cursor_byte {
                    b.autocomplete.refresh(
                        &b.text,
                        at,
                        Some(&self.game.doc.dom),
                        Some(r),
                        &b.completions,
                        &ac_cfg,
                        true,
                    );
                } else {
                    b.autocomplete.dismiss();
                }
            } else if changed {
                if ac_action == autocomplete::KeyAction::Accepted
                    || !ac_cfg.enabled
                    || (!ac_cfg.on_type && !b.autocomplete.open)
                {
                    b.autocomplete.dismiss();
                } else if let Some(at) = cursor_byte {
                    b.autocomplete.refresh(
                        &b.text,
                        at,
                        Some(&self.game.doc.dom),
                        Some(r),
                        &b.completions,
                        &ac_cfg,
                        false,
                    );
                } else {
                    b.autocomplete.dismiss();
                }
            } else if b.autocomplete.open && cursor_byte != b.autocomplete.last_cursor {
                b.autocomplete.dismiss();
            }

            // Paint inline ghost-text preview clipped to the editor viewport.
            if ac_cfg.enabled && b.autocomplete.open {
                if let (Some(rect), Some(clip)) = (caret_rect, scroll_clip) {
                    autocomplete::paint_inline_ghost(
                        &ui.painter().with_clip_rect(clip),
                        &b.text,
                        rect,
                        &b.autocomplete,
                        &font,
                        &ac_colors,
                    );
                }
            }

            // Render floating completion popup anchored at the caret.
            let clicked = if ac_cfg.enabled {
                autocomplete::show_popup(ui.ctx(), editor_id, caret_rect, &mut b.autocomplete, &font, &ac_colors)
            } else {
                None
            };

            if let Some(idx) = clicked {
                let before = b.text.clone();
                if autocomplete::accept_index(
                    ui.ctx(),
                    editor_id,
                    &mut b.text,
                    &mut b.autocomplete,
                    idx,
                    autocomplete::AcceptKey::Click,
                    &ac_cfg,
                ) {
                    b.completions.clear();
                    b.edited = Instant::now();
                    let after = b.text.clone();
                    ui.ctx().memory_mut(|m| m.request_focus(editor_id));
                    ui.ctx().request_repaint();
                    if let Some(c) = crate::plugin_host::script_docs::diff(&before, &after) {
                        crate::plugin_host::script_docs::changed(r, vec![c]);
                    }
                    self.game.doc.set_props(
                        "Edit script",
                        vec![(r, rbx_dom_weak::ustr("Source"), Variant::String(after))],
                        Some(format!("source:{r:?}")),
                    );
                }
            } else if b.autocomplete.open {
                let now_focused = ui.ctx().memory(|m| m.has_focus(editor_id));
                if !now_focused {
                    let pointer_in_popup = b.autocomplete.popup_rect.is_some_and(|pr| {
                        ui.ctx()
                            .input(|i| i.pointer.interact_pos().is_some_and(|p| pr.contains(p)))
                    });
                    if !pointer_in_popup {
                        b.autocomplete.dismiss();
                    }
                }
            }
        }

        if buf_needs_repaint(self.scripts.bufs.get(&r)) {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
    }

    /// Global Find in All Scripts (`Ctrl+Shift+F`) modal window.
    pub fn script_global_find_ui(&mut self, ctx: &egui::Context) {
        let open_shortcut = ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::F,
            ))
        });
        if open_shortcut {
            self.scripts.global_find.open = true;
            self.scripts.global_find.focus = true;
            self.scripts.global_find.last_query_key.clear();
        }
        if !self.scripts.global_find.open {
            return;
        }
        let dom = &self.game.doc.dom;
        let live_bufs: HashMap<Ref, String> = self
            .scripts
            .bufs
            .iter()
            .map(|(&r, b)| (r, b.text.clone()))
            .collect();
        if let Some((script_ref, line)) = decor::draw_global_find_window(
            ctx,
            &mut self.scripts.global_find,
            |q, mc, ww| edit_ops::search_all_scripts(dom, &live_bufs, q, mc, ww),
        ) {
            self.open_script.push(script_ref);
            self.scripts.goto.insert(script_ref, line);
            self.scripts.global_find.open = false;
        }
    }

    /// Opens the script at instance path `path` (as the profiler names it),
    /// at `line` if given. False when no script has that path.
    pub fn open_script_named(&mut self, path: &str, line: Option<u32>) -> bool {
        let found = self
            .game
            .doc
            .dom
            .descendants()
            .filter(|i| matches!(i.class.as_str(), "Script" | "LocalScript" | "ModuleScript"))
            .map(|i| i.referent())
            .find(|&r| self.full_name(r) == path);
        match found {
            Some(r) => {
                self.open_script.push(r);
                if let Some(l) = line {
                    self.scripts.goto.insert(r, l as usize);
                }
                true
            }
            None => {
                self.warn(format!("MicroProfiler: no script named {path} in the DataModel being shown"));
                false
            }
        }
    }

    fn full_name(&self, r: Ref) -> String {
        let root = self.game.doc.dom.root_ref();
        let mut parts = Vec::new();
        let mut cur = r;
        while let Some(i) = self.game.doc.dom.get_by_ref(cur) {
            if cur == root {
                break;
            }
            parts.push(i.name.clone());
            cur = i.parent();
        }
        parts.reverse();
        parts.join(".")
    }
}

fn buf_needs_repaint(b: Option<&ScriptBuf>) -> bool {
    b.is_some_and(|b| b.checked.as_deref() != Some(b.text.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        let t = tokenize("local x = 5 -- hi\nprint(\"a\")");
        let kinds: Vec<Tok> = t
            .iter()
            .filter(|(_, k)| *k != Tok::Plain || false)
            .map(|(_, k)| *k)
            .collect();
        assert_eq!(kinds[0], Tok::Keyword);
        assert!(
            kinds.contains(&Tok::Num)
                && kinds.contains(&Tok::Comment)
                && kinds.contains(&Tok::Str)
                && kinds.contains(&Tok::Global)
        );
    }

    #[test]
    fn syntax_error_line() {
        let e = runtime::check_syntax("local a = 1\nlocal = 2\n", "Workspace.S").unwrap();
        assert_eq!(e.0, 2, "{e:?}");
    }

    #[test]
    fn diagnostics_report_multiple_syntax_errors_and_warnings() {
        let src = "wait(1)\nlocal a = 1\ne\npoop\nlocal x = task.wait(1)\nshared.po\n";
        let diags = runtime::check_diagnostics(src, "Workspace.S");
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == runtime::DiagSeverity::Error)
            .collect();
        let warnings: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == runtime::DiagSeverity::Warning)
            .collect();
        assert!(errors.len() >= 3, "expected multiple syntax errors, got {errors:?}");
        assert_eq!(warnings.len(), 1, "expected 1 deprecation warning for bare wait(), got {warnings:?}");
        assert_eq!(warnings[0].line, 1);
    }

    #[test]
    fn shift_click_preserves_selection_across_rapid_clicks_and_focus_loss() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("shift_click_test_ed");
        let mut text = "alpha beta gamma delta\nepsilon zeta eta theta".to_string();

        let mut step = |events: Vec<egui::Event>, time: f64| -> (Arc<egui::Galley>, egui::Pos2) {
            let mut raw = egui::RawInput::default();
            raw.time = Some(time);
            raw.events = events;
            raw.focused = true;
            let mut res = None;
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let out = egui::TextEdit::multiline(&mut text).id(id).show(ui);
                    res = Some((out.galley, out.galley_pos));
                });
            });
            full.textures_delta.clear();
            res.unwrap()
        };

        let (g, gp) = step(vec![], 0.0);
        let pos_of = |ch: usize| {
            let r = g.pos_from_cursor(egui::text::CCursor::new(ch));
            gp + r.center().to_vec2()
        };
        let p0 = pos_of(0);
        let p1 = pos_of(12);
        let p2 = pos_of(14);
        let p3 = pos_of(30);

        // 1. Click at char 0
        step(
            vec![
                egui::Event::PointerMoved(p0),
                egui::Event::PointerButton {
                    pos: p0,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            1.0,
        );
        step(
            vec![egui::Event::PointerButton {
                pos: p0,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            1.05,
        );

        // 2. Shift+Click at char 12
        step(
            vec![
                egui::Event::PointerMoved(p1),
                egui::Event::PointerButton {
                    pos: p1,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::SHIFT,
                },
            ],
            1.1,
        );
        step(
            vec![egui::Event::PointerButton {
                pos: p1,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::SHIFT,
            }],
            1.15,
        );

        // 3. Rapid second Shift+Click right next to p1 (within 0.4s & 6px) must NOT trigger double-click!
        step(
            vec![
                egui::Event::PointerMoved(p2),
                egui::Event::PointerButton {
                    pos: p2,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::SHIFT,
                },
            ],
            1.2,
        );
        let st = egui::TextEdit::load_state(&ctx, id).unwrap();
        let cr = st.cursor.char_range().unwrap();
        let (lo, hi) = (cr.primary.index.0.min(cr.secondary.index.0), cr.primary.index.0.max(cr.secondary.index.0));
        assert_eq!(lo, 0, "rapid Shift+Click must keep anchor at 0, got {cr:?}");
        assert!(hi >= 12, "rapid Shift+Click must extend selection past 12, got {cr:?}");

        // 4. Briefly surrender focus (e.g. clicking scrollbar), then Shift+Click further down -> anchor MUST survive!
        ctx.memory_mut(|m| m.surrender_focus(id));
        step(vec![], 2.0);
        step(
            vec![
                egui::Event::PointerMoved(p3),
                egui::Event::PointerButton {
                    pos: p3,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::SHIFT,
                },
            ],
            2.1,
        );
        let st2 = egui::TextEdit::load_state(&ctx, id).unwrap();
        let cr2 = st2.cursor.char_range().unwrap();
        let (lo2, hi2) = (cr2.primary.index.0.min(cr2.secondary.index.0), cr2.primary.index.0.max(cr2.secondary.index.0));
        assert_eq!(lo2, 0, "Shift+Click after focus loss must keep anchor at 0, got {cr2:?}");
        assert!(hi2 >= 25, "Shift+Click after focus loss must extend to ~30, got {cr2:?}");
    }
}
