//! In-editor find / replace. The widget's layout, sizes and behaviour follow
//! VS Code's `editor/contrib/find/browser/findWidget.{ts,css}`.

use super::editor::char_index_to_byte;
use super::*;
use egui::{pos2, vec2, FontId, Key, Rect, Vec2};

const WIDGET_WIDTH: f32 = 419.0; // FIND_WIDGET_INITIAL_WIDTH
const MIN_WIDGET_WIDTH: f32 = 300.0;
const ROW: f32 = 25.0;
const PAD: f32 = 4.0;
const INPUT_X: f32 = 24.0;
const COUNT_WIDTH: f32 = 100.0;
const BUTTON: f32 = 22.0;
const TOGGLE: f32 = 20.0;

struct FindColors {
    widget_bg: Color32,
    widget_border: Color32,
    input_bg: Color32,
    input_border: Color32,
    fg: Color32,
    fg_dim: Color32,
    accent: Color32,
    error: Color32,
    hover: Color32,
    checked: Color32,
}

impl FindColors {
    /// Derived from the theme so custom themes work too; for the built-in
    /// dark and light themes these land on VS Code's own values.
    fn new(theme: &Theme) -> Self {
        let dark = theme.is_dark();
        let widget_bg = if dark { theme.panel_bg } else { theme.bg };
        let input_bg = if dark { mix(widget_bg, theme.fg, 0.10) } else { theme.editor_bg };
        Self {
            widget_bg,
            widget_border: mix(widget_bg, theme.fg, 0.11),
            input_bg,
            input_border: mix(input_bg, theme.fg, if dark { 0.07 } else { 0.24 }),
            fg: theme.fg,
            fg_dim: theme.fg_dim,
            accent: theme.accent,
            error: theme.error,
            hover: if dark {
                Color32::from_rgba_unmultiplied(0x5a, 0x5d, 0x5e, 0x50)
            } else {
                Color32::from_rgba_unmultiplied(0xb8, 0xb8, 0xb8, 0x50)
            },
            checked: theme.accent.gamma_multiply(if dark { 0.4 } else { 0.25 }),
        }
    }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// A codicon button or in-input toggle. Returns whether it was clicked.
#[allow(clippy::too_many_arguments)]
fn find_button(
    ui: &mut egui::Ui,
    c: &FindColors,
    rect: Rect,
    key: &str,
    icon: &str,
    tooltip: &str,
    enabled: bool,
    checked: bool,
) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, egui::Id::new(("find_button", key)), sense);
    if checked {
        ui.painter().rect(rect, 3.0, c.checked, Stroke::new(1.0_f32, c.accent));
    } else if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 5.0, c.hover);
    }
    let color = if enabled { c.fg } else { c.fg_dim.gamma_multiply(0.6) };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, icon, crate::codicons::font_id(16.0), color);
    response.on_hover_text(tooltip).clicked()
}

/// A VS Code input box; `reserved` points on the right stay free for toggles.
#[allow(clippy::too_many_arguments)]
fn find_input(
    ui: &mut egui::Ui,
    c: &FindColors,
    rect: Rect,
    id: egui::Id,
    text: &mut String,
    hint: &str,
    reserved: f32,
    invalid: bool,
) -> egui::Response {
    let border = if invalid {
        c.error
    } else if ui.memory(|m| m.has_focus(id)) {
        c.accent
    } else {
        c.input_border
    };
    ui.painter().rect(rect, 4.0, c.input_bg, Stroke::new(1.0_f32, border));

    let font = FontId::proportional(13.0);
    let line = ui.fonts(|f| f.row_height(&font));
    let text_rect = Rect::from_min_size(
        pos2(rect.left() + 6.0, rect.center().y - line / 2.0),
        vec2(rect.width() - 10.0 - reserved, line),
    );
    ui.put(
        text_rect,
        egui::TextEdit::singleline(text)
            .id(id)
            .font(font)
            .frame(false)
            .margin(Margin::same(0.0))
            .desired_width(text_rect.width())
            .hint_text(RichText::new(hint).color(c.fg_dim)),
    )
}

impl EditApp {
    /// Find only works on a tab that has a `TextEdit` behind it.
    fn find_available(&self) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(|t| !t.is_special() && !t.large && !t.loading)
    }

    /// Ctrl+F / the Search activity-bar icon. Like VS Code, a one-line
    /// selection in the editor becomes the query.
    pub(super) fn try_open_search(&mut self) {
        if !self.find_available() {
            return;
        }
        let tab = &self.tabs[self.active];
        if let Some((id, lo, hi)) = self.last_selection {
            if id == tab.id {
                if let Some(selected) = tab.content.get(lo..hi).filter(|s| !s.contains('\n')) {
                    self.search.query = if self.search.use_regex {
                        regex::escape(selected)
                    } else {
                        selected.to_string()
                    };
                }
            }
        }
        self.search.open();
        self.search_cache_key = None;
        self.select_match_near_cursor();
    }

    pub(super) fn close_search(&mut self, ctx: &egui::Context) {
        self.search.close();
        if let Some(tab) = self.tabs.get(self.active) {
            ctx.memory_mut(|m| m.request_focus(tab.id));
        }
    }

    /// Byte ranges of every match in the active tab, recomputed only when the
    /// tab, its content, the query or an option changed. Shared by the
    /// editor's highlight overlay and the widget.
    pub(super) fn search_matches(&mut self) -> Vec<(usize, usize)> {
        if !self.search.open || self.search.query.is_empty() || !self.find_available() {
            return Vec::new();
        }
        let tab = &self.tabs[self.active];
        let options = [self.search.match_case, self.search.whole_word, self.search.use_regex];
        let key = (tab.id, tab.version, tab.content.len(), self.search.query.clone(), options);
        if self.search_cache_key.as_ref() != Some(&key) {
            self.search_cache_ranges = self.search.find_all(&tab.content);
            self.search_cache_key = Some(key);
        }
        self.search_cache_ranges.clone()
    }

    /// Makes the first match at or after the editor's selection / cursor the
    /// current one, as VS Code does while you type.
    pub(super) fn select_match_near_cursor(&mut self) {
        let matches = self.search_matches();
        let Some(tab) = self.tabs.get(self.active) else { return };
        let from = match (self.last_selection, self.cursor_cache) {
            (Some((id, lo, _)), _) if id == tab.id => lo,
            (_, Some((id, chars, _))) if id == tab.id => char_index_to_byte(&tab.content, chars),
            _ => 0,
        };
        self.search.current_match = matches.iter().position(|&(s, _)| s >= from).unwrap_or(0);
        self.scroll_to_match = !matches.is_empty();
    }

    fn find_step(&mut self, delta: isize) {
        let total = self.search_matches().len();
        if total == 0 {
            return;
        }
        let current = self.search.current_match.min(total - 1) as isize;
        self.search.current_match = (current + delta).rem_euclid(total as isize) as usize;
        self.scroll_to_match = true;
    }

    /// F3 / Shift+F3.
    pub(super) fn find_next_or_open(&mut self, delta: isize) {
        if self.search.open {
            self.find_step(delta);
        } else {
            self.try_open_search();
        }
    }

    fn replace_current(&mut self, ctx: &egui::Context) {
        let matches = self.search_matches();
        if matches.is_empty() {
            return;
        }
        let (start, end) = matches[self.search.current_match.min(matches.len() - 1)];
        let content = &self.tabs[self.active].content;
        let Some(new) = self.search.replacement_at(content, start) else { return };
        let mut updated = content.clone();
        updated.replace_range(start..end, &new);
        self.apply_replacement(ctx, updated, start);

        // Move on to the first match after the text just inserted.
        let after = start + new.len();
        let matches = self.search_matches();
        self.search.current_match = matches.iter().position(|&(s, _)| s >= after).unwrap_or(0);
        self.scroll_to_match = true;
    }

    pub(super) fn replace_all_matches(&mut self, ctx: &egui::Context) {
        if !self.find_available() {
            return;
        }
        let content = &self.tabs[self.active].content;
        let Some((updated, first, count)) = self.search.replace_all(content) else { return };
        self.apply_replacement(ctx, updated, first);
        self.search.current_match = 0;
        self.status_message = Some(crate::i18n::replaced_count(self.lang, count));
    }

    /// Swaps in the new text and records an undo point, so Ctrl+Z in the
    /// editor brings the old text back.
    fn apply_replacement(&mut self, ctx: &egui::Context, updated: String, at: usize) {
        let tab = &mut self.tabs[self.active];
        let chars = tab.content.get(..at).map_or(0, |s| s.chars().count());
        let cursor = egui::text::CCursorRange::one(egui::text::CCursor::new(chars));

        let mut state = egui::text_edit::TextEditState::load(ctx, tab.id).unwrap_or_default();
        let mut undoer = state.undoer();
        undoer.add_undo(&(cursor, tab.content.clone()));
        state.set_undoer(undoer);
        state.store(ctx, tab.id);

        tab.content = updated;
        tab.dirty = true;
        tab.touch();
        self.last_selection = None;
    }

    /// The floating widget in the top-right corner of the editor area.
    pub(super) fn find_widget(&mut self, ctx: &egui::Context, editor_area: Rect) {
        if !self.search.open || !self.find_available() {
            return;
        }
        let colors = FindColors::new(&self.theme);
        let width = (editor_area.width() - 28.0).clamp(MIN_WIDGET_WIDTH, WIDGET_WIDTH);
        let rows = if self.search.show_replace { 2.0 } else { 1.0 };
        let height = rows * (ROW + PAD) + PAD;
        let position = pos2(editor_area.right() - width - 16.0, editor_area.top() + 4.0);

        egui::Area::new(egui::Id::new("find_widget"))
            .order(egui::Order::Middle)
            .fixed_pos(position)
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .inner_margin(Margin::same(0.0))
                    .rounding(8.0)
                    .fill(colors.widget_bg)
                    .stroke(Stroke::new(1.0_f32, colors.widget_border))
                    .show(ui, |ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                        self.find_widget_contents(ui, &colors, rect);
                    });
            });
    }

    fn find_widget_contents(&mut self, ui: &mut egui::Ui, c: &FindColors, rect: Rect) {
        let find_id = egui::Id::new("find_input");
        let replace_id = egui::Id::new("replace_input");
        let show_replace = self.search.show_replace;
        let (enter, shift) = ui.input(|i| (i.key_pressed(Key::Enter), i.modifiers.shift));
        let mut refocus = None;

        // Columns, right to left: close, next, previous, match count, input.
        let row_y = rect.top() + PAD;
        let button = |x: f32, y: f32| Rect::from_min_size(pos2(x, y + (ROW - BUTTON) / 2.0), Vec2::splat(BUTTON));
        let close_x = rect.right() - 4.0 - BUTTON;
        let next_x = close_x - BUTTON - 3.0;
        let previous_x = next_x - BUTTON - 3.0;
        // A narrow widget drops the counter so the input stays usable.
        let count_width = if rect.width() >= 380.0 { COUNT_WIDTH } else { 0.0 };
        let input = Rect::from_min_max(
            pos2(rect.left() + INPUT_X, row_y),
            pos2(previous_x - count_width - 3.0, row_y + ROW),
        );

        // The chevron that expands the replace row.
        let chevron = Rect::from_min_max(
            rect.min + vec2(2.0, 2.0),
            pos2(rect.left() + 20.0, rect.bottom() - 2.0),
        );
        let icon = if show_replace { crate::codicons::CHEVRON_DOWN } else { crate::codicons::CHEVRON_RIGHT };
        if find_button(ui, c, chevron, "expand", icon, self.t("search.toggle_replace"), true, false) {
            self.search.show_replace = !show_replace;
            refocus = Some(find_id);
        }

        // Ctrl+F selects the whole query, so typing replaces it.
        if self.search.focus_requested {
            let end = egui::text::CCursor::new(self.search.query.chars().count());
            let mut state = egui::text_edit::TextEditState::load(ui.ctx(), find_id).unwrap_or_default();
            state.set_ccursor_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), end)));
            state.store(ui.ctx(), find_id);
        }

        let invalid = self.search.is_invalid();
        let hint = self.t("search.find");
        let response = find_input(ui, c, input, find_id, &mut self.search.query, hint, 3.0 * (TOGGLE + 2.0), invalid);
        if self.search.focus_requested {
            if response.has_focus() {
                self.search.focus_requested = false;
            } else {
                response.request_focus();
                ui.ctx().request_repaint();
            }
        }
        if response.changed() {
            self.select_match_near_cursor();
        }
        if response.lost_focus() && enter {
            self.find_step(if shift { -1 } else { 1 });
            response.request_focus();
        }

        // Aa / ab / .* inside the right edge of the input.
        let toggle = |n: f32| {
            Rect::from_min_size(
                pos2(input.right() - n * (TOGGLE + 2.0), input.center().y - TOGGLE / 2.0),
                Vec2::splat(TOGGLE),
            )
        };
        let mut options_changed = false;
        let tip = self.t("search.case_sensitive");
        if find_button(ui, c, toggle(3.0), "case", crate::codicons::CASE_SENSITIVE, tip, true, self.search.match_case) {
            self.search.match_case = !self.search.match_case;
            options_changed = true;
        }
        let tip = self.t("search.whole_word");
        if find_button(ui, c, toggle(2.0), "word", crate::codicons::WHOLE_WORD, tip, true, self.search.whole_word) {
            self.search.whole_word = !self.search.whole_word;
            options_changed = true;
        }
        let tip = self.t("search.regex");
        if find_button(ui, c, toggle(1.0), "regex", crate::codicons::REGEX, tip, true, self.search.use_regex) {
            self.search.use_regex = !self.search.use_regex;
            options_changed = true;
        }
        if options_changed {
            self.select_match_near_cursor();
            refocus = Some(find_id);
        }

        // "1 of 5" / "No results".
        let matches = self.search_matches();
        let total = matches.len();
        if count_width > 0.0 {
            let (label, color) = if total > 0 {
                let current = self.search.current_match.min(total - 1) + 1;
                (crate::i18n::match_count(self.lang, current, total), c.fg)
            } else {
                let color = if self.search.query.is_empty() { c.fg_dim } else { c.error };
                (self.t("search.no_matches").to_string(), color)
            };
            ui.painter().text(
                pos2(input.right() + 8.0, input.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(12.0),
                color,
            );
        }

        let tip = self.t("search.previous");
        if find_button(ui, c, button(previous_x, row_y), "previous", crate::codicons::ARROW_UP, tip, total > 0, false) {
            self.find_step(-1);
            refocus = Some(find_id);
        }
        let tip = self.t("search.next");
        if find_button(ui, c, button(next_x, row_y), "next", crate::codicons::ARROW_DOWN, tip, total > 0, false) {
            self.find_step(1);
            refocus = Some(find_id);
        }
        let tip = self.t("search.close");
        if find_button(ui, c, button(close_x, row_y), "close", crate::codicons::CLOSE, tip, true, false) {
            self.close_search(ui.ctx());
            return;
        }

        if show_replace {
            let y = row_y + ROW + PAD;
            let field = Rect::from_min_size(pos2(input.left(), y), input.size());
            let hint = self.t("search.replace");
            let response = find_input(ui, c, field, replace_id, &mut self.search.replacement, hint, 0.0, false);
            if response.lost_focus() && enter {
                self.replace_current(ui.ctx());
                response.request_focus();
            }

            let one = button(field.right() + 5.0, y);
            let all = button(one.right() + 3.0, y);
            let tip = self.t("search.replace_one");
            if find_button(ui, c, one, "replace", crate::codicons::REPLACE, tip, total > 0, false) {
                self.replace_current(ui.ctx());
                refocus = Some(replace_id);
            }
            let tip = self.t("search.replace_all");
            if find_button(ui, c, all, "replace_all", crate::codicons::REPLACE_ALL, tip, total > 0, false) {
                self.replace_all_matches(ui.ctx());
                refocus = Some(replace_id);
            }
        }

        // Clicking a button takes focus away from the input; give it back.
        if let Some(id) = refocus {
            ui.memory_mut(|m| m.request_focus(id));
        }
    }
}
