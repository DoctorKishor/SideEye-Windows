use std::fs;
use std::hash::Hash;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;

use egui::{
    Align, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Layout,
    Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};

use crate::settings::ThemeMode;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub bg_canvas: Color32,
    pub bg_card: Color32,
    pub bg_subcard: Color32,
    pub bg_control: Color32,
    pub bg_hover: Color32,
    pub border_subtle: Color32,
    pub border_strong: Color32,
    pub divider: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_dim: Color32,
    pub accent_border: Color32,
    pub warn: Color32,
    pub warn_dim: Color32,
    pub danger: Color32,
    pub danger_dim: Color32,
    pub danger_border: Color32,
    pub gauge_center_tick: Color32,
    pub thumb_ring: Color32,
    pub colorref: u32,
    pub clear_rgba: [f32; 4],
}

impl ThemePalette {
    /// Soft warm-neutral alabaster + muted sage light palette.
    pub const LIGHT: Self = Self {
        is_dark: false,
        bg_canvas: Color32::from_rgb(244, 243, 240),     // #F4F3F0
        bg_card: Color32::from_rgb(252, 252, 251),       // #FCFCFB
        bg_subcard: Color32::from_rgb(247, 246, 244),    // #F7F6F4
        bg_control: Color32::from_rgb(236, 234, 229),    // #ECEAE5
        bg_hover: Color32::from_rgb(227, 224, 218),      // #E3E0DA
        border_subtle: Color32::from_rgb(228, 226, 220), // #E4E2DC
        border_strong: Color32::from_rgb(209, 206, 198), // #D1CEC6
        divider: Color32::from_rgb(236, 234, 229),       // #ECEAE5
        text_primary: Color32::from_rgb(35, 38, 42),     // #23262A
        text_secondary: Color32::from_rgb(95, 101, 109), // #5F656D
        text_muted: Color32::from_rgb(138, 143, 152),    // #8A8F98
        accent: Color32::from_rgb(63, 125, 99),          // #3F7D63
        accent_dim: Color32::from_rgb(230, 239, 234),    // #E6EFEA
        accent_border: Color32::from_rgb(176, 206, 192),
        warn: Color32::from_rgb(183, 121, 31),           // #B7791F
        warn_dim: Color32::from_rgb(246, 238, 220),      // #F6EEDC
        danger: Color32::from_rgb(185, 74, 72),          // #B94A48
        danger_dim: Color32::from_rgb(247, 232, 231),    // #F7E8E7
        danger_border: Color32::from_rgb(232, 200, 198),
        gauge_center_tick: Color32::from_rgba_premultiplied(10, 10, 12, 70),
        thumb_ring: Color32::from_rgba_premultiplied(0, 0, 0, 26),
        colorref: 0x00F0_F3F4,
        clear_rgba: [244.0 / 255.0, 243.0 / 255.0, 240.0 / 255.0, 1.0],
    };

    /// Soft matte charcoal-slate + muted sage dark palette (zero harsh black, zero neon).
    pub const DARK: Self = Self {
        is_dark: true,
        bg_canvas: Color32::from_rgb(26, 27, 30),        // #1A1B1E
        bg_card: Color32::from_rgb(34, 36, 40),          // #222428
        bg_subcard: Color32::from_rgb(30, 32, 36),       // #1E2024
        bg_control: Color32::from_rgb(42, 45, 51),       // #2A2D33
        bg_hover: Color32::from_rgb(51, 55, 62),         // #33373E
        border_subtle: Color32::from_rgb(46, 49, 56),    // #2E3138
        border_strong: Color32::from_rgb(63, 68, 78),    // #3F444E
        divider: Color32::from_rgb(43, 46, 53),          // #2B2E35
        text_primary: Color32::from_rgb(230, 232, 235),  // #E6E8EB
        text_secondary: Color32::from_rgb(160, 166, 176),// #A0A6B0
        text_muted: Color32::from_rgb(116, 123, 134),    // #747B86
        accent: Color32::from_rgb(95, 163, 135),         // #5FA387
        accent_dim: Color32::from_rgb(29, 48, 40),       // #1D3028
        accent_border: Color32::from_rgb(62, 108, 89),
        warn: Color32::from_rgb(214, 160, 75),           // #D6A04B
        warn_dim: Color32::from_rgb(49, 40, 24),         // #312818
        danger: Color32::from_rgb(217, 120, 117),        // #D97875
        danger_dim: Color32::from_rgb(51, 32, 33),       // #332021
        danger_border: Color32::from_rgb(96, 54, 54),
        gauge_center_tick: Color32::from_rgba_premultiplied(81, 82, 83, 90),
        thumb_ring: Color32::from_rgba_premultiplied(0, 0, 0, 80),
        colorref: 0x001E_1B1A,
        clear_rgba: [26.0 / 255.0, 27.0 / 255.0, 30.0 / 255.0, 1.0],
    };

    pub fn resolve(mode: ThemeMode, system_light: bool) -> &'static Self {
        match mode {
            ThemeMode::Light => &Self::LIGHT,
            ThemeMode::Dark => &Self::DARK,
            ThemeMode::System => {
                if system_light {
                    &Self::LIGHT
                } else {
                    &Self::DARK
                }
            }
        }
    }
}

const INBOX_PROPORTIONAL_FONT: &str = "C:\\Windows\\Fonts\\segoeui.ttf";
const INBOX_MONOSPACE_FONT: &str = "C:\\Windows\\Fonts\\consola.ttf";

/// Loads static Windows inbox fonts once at startup (0 bytes embedded into the exe).
/// Falls back silently to default `egui` fonts if either file is unavailable.
pub fn load_system_fonts(ctx: &Context) {
    if let Some(defs) = load_font_pair_from_paths(
        Path::new(INBOX_PROPORTIONAL_FONT),
        Path::new(INBOX_MONOSPACE_FONT),
    ) {
        ctx.set_fonts(defs);
    }
}

pub fn load_font_pair_from_paths(
    proportional_path: &Path,
    monospace_path: &Path,
) -> Option<FontDefinitions> {
    let mut defs = FontDefinitions::default();
    let mut loaded_any = false;

    if let Ok(bytes) = fs::read(proportional_path) {
        defs.font_data
            .insert("segoe_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        defs.families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_owned());
        loaded_any = true;
    }
    if let Ok(bytes) = fs::read(monospace_path) {
        defs.font_data
            .insert("consolas".to_owned(), Arc::new(FontData::from_owned(bytes)));
        defs.families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".to_owned());
        loaded_any = true;
    }

    if loaded_any {
        Some(defs)
    } else {
        None
    }
}

pub fn configure_theme(ctx: &Context, pal: &ThemePalette) {
    let target_theme = if pal.is_dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(target_theme);
    let mut style = (*ctx.style_of(target_theme)).clone();
    let mut visuals = if pal.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.panel_fill = pal.bg_canvas;
    visuals.window_fill = pal.bg_card;
    visuals.extreme_bg_color = pal.bg_subcard;
    visuals.faint_bg_color = pal.bg_control;
    visuals.hyperlink_color = pal.accent;
    visuals.selection.bg_fill = pal.accent_dim;
    visuals.selection.stroke = Stroke::new(1.0, pal.accent);
    visuals.override_text_color = Some(pal.text_primary);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.menu_corner_radius = CornerRadius::same(6);
    visuals.window_stroke = Stroke::new(1.0, pal.border_subtle);
    visuals.popup_shadow = egui::Shadow::NONE;
    visuals.window_shadow = egui::Shadow::NONE;

    visuals.widgets.noninteractive.bg_fill = pal.bg_card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.divider);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = pal.bg_control;
    visuals.widgets.inactive.weak_bg_fill = pal.bg_control;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border_strong);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = pal.bg_hover;
    visuals.widgets.hovered.weak_bg_fill = pal.bg_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = pal.accent_dim;
    visuals.widgets.active.weak_bg_fill = pal.accent_dim;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, pal.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(6.0, 5.0);
    style.spacing.button_padding = Vec2::new(9.0, 4.0);
    style.spacing.scroll.floating = true;
    style.spacing.scroll.bar_width = 5.0;
    ctx.set_style_of(target_theme, style);
}

pub fn section_label(ui: &mut egui::Ui, pal: &ThemePalette, text: &str) {
    ui.add_space(3.0);
    ui.label(RichText::new(text).size(9.5).strong().color(pal.text_muted));
}

pub fn card(ui: &mut egui::Ui, pal: &ThemePalette, add_contents: impl FnOnce(&mut egui::Ui)) {
    let inner_w = (ui.available_width() - 22.0).max(200.0);
    egui::Frame::new()
        .fill(pal.bg_card)
        .stroke(Stroke::new(1.0, pal.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
            add_contents(ui);
        });
}

pub fn subcard(ui: &mut egui::Ui, pal: &ThemePalette, add_contents: impl FnOnce(&mut egui::Ui)) {
    let inner_w = (ui.available_width() - 18.0).max(180.0);
    egui::Frame::new()
        .fill(pal.bg_subcard)
        .stroke(Stroke::new(1.0, pal.border_subtle))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 7))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            add_contents(ui);
        });
}

pub fn row_divider(ui: &mut egui::Ui, pal: &ThemePalette) {
    let w = ui.available_width().max(100.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 3.0), Sense::hover());
    let y = rect.center().y;
    ui.painter().line_segment(
        [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
        Stroke::new(1.0, pal.divider),
    );
}

pub fn status_pill(ui: &mut egui::Ui, label: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(9.5).strong().color(fg));
        });
}

pub fn keycap(ui: &mut egui::Ui, pal: &ThemePalette, label: &str) {
    egui::Frame::new()
        .fill(pal.bg_control)
        .stroke(Stroke::new(1.0, pal.border_subtle))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(label)
                    .font(FontId::monospace(9.0))
                    .color(pal.text_secondary),
            );
        });
}

pub fn secondary_button(ui: &mut egui::Ui, pal: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(11.0).color(pal.text_primary))
            .fill(pal.bg_card)
            .stroke(Stroke::new(1.0, pal.border_strong))
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(0.0, 24.0)),
    )
}

pub fn ghost_button(ui: &mut egui::Ui, pal: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(10.5).color(pal.text_secondary))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(0.0, 24.0)),
    )
}

pub fn danger_button(ui: &mut egui::Ui, pal: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(11.0).color(pal.danger))
            .fill(pal.danger_dim)
            .stroke(Stroke::new(1.0, pal.danger_border))
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(0.0, 24.0)),
    )
}

pub fn primary_button(ui: &mut egui::Ui, pal: &ThemePalette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(11.0).strong().color(Color32::WHITE))
            .fill(pal.accent)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(0.0, 24.0)),
    )
}

/// Compact 3-option segmented control for `Light | Dark | System` appearance switching.
pub fn segmented_theme_control(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    mode: &mut ThemeMode,
) -> bool {
    let mut changed = false;
    let options = [
        (ThemeMode::Light, "Light"),
        (ThemeMode::Dark, "Dark"),
        (ThemeMode::System, "System"),
    ];
    egui::Frame::new()
        .fill(pal.bg_control)
        .stroke(Stroke::new(1.0, pal.border_subtle))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (opt, label) in options {
                    let active = *mode == opt;
                    let fill = if active {
                        pal.bg_card
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if active {
                        Stroke::new(1.0, pal.border_strong)
                    } else {
                        Stroke::NONE
                    };
                    let text_color = if active {
                        pal.text_primary
                    } else {
                        pal.text_secondary
                    };
                    let btn = egui::Button::new(
                        RichText::new(label).size(10.0).color(text_color),
                    )
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(CornerRadius::same(4))
                    .min_size(Vec2::new(38.0, 19.0));
                    if ui.add(btn).clicked() && !active {
                        *mode = opt;
                        changed = true;
                    }
                }
            });
        });
    changed
}

pub fn toggle_switch(ui: &mut egui::Ui, pal: &ThemePalette, on: &mut bool) -> bool {
    let size = Vec2::new(32.0, 18.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
    let track_bg = Color32::from_rgb(
        (pal.bg_control.r() as f32 + how_on * (pal.accent.r() as f32 - pal.bg_control.r() as f32))
            as u8,
        (pal.bg_control.g() as f32 + how_on * (pal.accent.g() as f32 - pal.bg_control.g() as f32))
            as u8,
        (pal.bg_control.b() as f32 + how_on * (pal.accent.b() as f32 - pal.bg_control.b() as f32))
            as u8,
    );
    let border = Color32::from_rgb(
        (pal.border_strong.r() as f32
            + how_on * (pal.accent.r() as f32 - pal.border_strong.r() as f32)) as u8,
        (pal.border_strong.g() as f32
            + how_on * (pal.accent.g() as f32 - pal.border_strong.g() as f32)) as u8,
        (pal.border_strong.b() as f32
            + how_on * (pal.accent.b() as f32 - pal.border_strong.b() as f32)) as u8,
    );
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(9), track_bg);
    p.rect_stroke(rect, CornerRadius::same(9), Stroke::new(1.0, border), StrokeKind::Inside);

    let cx = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, how_on);
    let cy = rect.center().y;
    p.circle_filled(Pos2::new(cx, cy), 6.2, Color32::WHITE);
    p.circle_stroke(Pos2::new(cx, cy), 6.2, Stroke::new(0.8, pal.thumb_ring));
    response.changed()
}

pub fn precision_slider(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    value: &mut f64,
    range: RangeInclusive<f64>,
    step: Option<f64>,
) -> bool {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-9);
    let width = ui.available_width().max(120.0);
    let height = 18.0;
    let (rect, mut response) =
        ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());

    let thumb_r = 6.0;
    let track_left = rect.left() + thumb_r;
    let track_right = rect.right() - thumb_r;
    let track_w = (track_right - track_left).max(1.0);

    if (response.clicked() || response.dragged()) && response.interact_pointer_pos().is_some() {
        let px = response.interact_pointer_pos().unwrap().x;
        let t = ((px - track_left) / track_w).clamp(0.0, 1.0) as f64;
        let mut next = min + t * span;
        if let Some(s) = step {
            if s > 0.0 {
                next = (min + ((next - min) / s).round() * s).clamp(min, max);
            }
        }
        if (next - *value).abs() > 1e-6 {
            *value = next;
            response.mark_changed();
        }
    }

    let frac = ((*value - min) / span).clamp(0.0, 1.0) as f32;
    let cy = rect.center().y;
    let thumb_x = track_left + frac * track_w;

    let p = ui.painter();
    let track_rect = Rect::from_min_max(
        Pos2::new(track_left, cy - 2.0),
        Pos2::new(track_right, cy + 2.0),
    );
    p.rect_filled(track_rect, CornerRadius::same(2), pal.bg_control);
    let fill_rect = Rect::from_min_max(
        Pos2::new(track_left, cy - 2.0),
        Pos2::new(thumb_x.max(track_left + 1.0), cy + 2.0),
    );
    p.rect_filled(fill_rect, CornerRadius::same(2), pal.accent);

    let r = if response.hovered() || response.dragged() {
        thumb_r + 0.8
    } else {
        thumb_r
    };
    p.circle_filled(Pos2::new(thumb_x, cy), r, pal.bg_card);
    p.circle_stroke(Pos2::new(thumb_x, cy), r, Stroke::new(1.5, pal.accent));

    response.changed()
}

pub fn precision_slider_f32(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    value: &mut f32,
    range: RangeInclusive<f32>,
    step: f32,
) -> bool {
    let mut v = *value as f64;
    let changed = precision_slider(
        ui,
        pal,
        &mut v,
        (*range.start() as f64)..=(*range.end() as f64),
        Some(step as f64),
    );
    if changed {
        *value = v as f32;
    }
    changed
}

pub fn disclosure_row(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    id_source: impl Hash + std::fmt::Debug,
    title: &str,
    summary: Option<&str>,
    default_open: bool,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let id = ui.make_persistent_id(id_source);
    let mut open = ui
        .ctx()
        .data_mut(|d| *d.get_persisted_mut_or(id, default_open));

    let width = ui.available_width().max(120.0);
    let (header_rect, resp) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::click());
    if resp.clicked() {
        open = !open;
        ui.ctx().data_mut(|d| d.insert_persisted(id, open));
    }

    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(header_rect, CornerRadius::same(5), pal.bg_subcard);
    }

    let cx = header_rect.left() + 6.0;
    let cy = header_rect.center().y;
    let chev_stroke = Stroke::new(1.3, pal.text_secondary);
    if open {
        p.line_segment(
            [Pos2::new(cx - 3.5, cy - 1.5), Pos2::new(cx, cy + 2.0)],
            chev_stroke,
        );
        p.line_segment(
            [Pos2::new(cx, cy + 2.0), Pos2::new(cx + 3.5, cy - 1.5)],
            chev_stroke,
        );
    } else {
        p.line_segment(
            [Pos2::new(cx - 1.5, cy - 3.5), Pos2::new(cx + 2.0, cy)],
            chev_stroke,
        );
        p.line_segment(
            [Pos2::new(cx + 2.0, cy), Pos2::new(cx - 1.5, cy + 3.5)],
            chev_stroke,
        );
    }

    let title_color = if open {
        pal.text_primary
    } else {
        pal.text_secondary
    };
    let title_galley = p.layout_no_wrap(title.to_string(), FontId::proportional(11.5), title_color);
    p.galley(
        Pos2::new(header_rect.left() + 15.0, cy - title_galley.size().y * 0.5),
        title_galley,
        title_color,
    );

    if let Some(sum) = summary {
        let sum_galley = p.layout_no_wrap(sum.to_string(), FontId::monospace(9.5), pal.text_muted);
        p.galley(
            Pos2::new(
                header_rect.right() - sum_galley.size().x - 4.0,
                cy - sum_galley.size().y * 0.5,
            ),
            sum_galley,
            pal.text_muted,
        );
    }

    if open {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(0.0);
            ui.vertical(|ui| {
                add_contents(ui);
            });
        });
    }
}

pub fn row_header_toggle(
    ui: &mut egui::Ui,
    pal: &ThemePalette,
    title: &str,
    value: &mut bool,
    tooltip: Option<&str>,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let resp = ui.label(RichText::new(title).size(12.0).color(pal.text_primary));
        if let Some(tip) = tooltip {
            resp.on_hover_text(tip);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if toggle_switch(ui, pal, value) {
                changed = true;
            }
        });
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput};

    fn find_text_center(shape: &egui::epaint::Shape, needle: &str) -> Option<Pos2> {
        match shape {
            egui::epaint::Shape::Text(ts) => {
                if ts.galley.text() == needle {
                    Some(ts.pos + ts.galley.size() * 0.5)
                } else {
                    None
                }
            }
            egui::epaint::Shape::Vec(v) => v.iter().find_map(|s| find_text_center(s, needle)),
            _ => None,
        }
    }

    fn has_text(shape: &egui::epaint::Shape, needle: &str) -> bool {
        match shape {
            egui::epaint::Shape::Text(ts) => ts.galley.text().contains(needle),
            egui::epaint::Shape::Vec(v) => v.iter().any(|s| has_text(s, needle)),
            _ => false,
        }
    }

    #[test]
    fn canvas_color_tokens_match_d3d_clear_and_colorref() {
        for pal in [&ThemePalette::LIGHT, &ThemePalette::DARK] {
            let expected_ref = ((pal.bg_canvas.b() as u32) << 16)
                | ((pal.bg_canvas.g() as u32) << 8)
                | (pal.bg_canvas.r() as u32);
            assert_eq!(pal.colorref, expected_ref);
            assert!((pal.clear_rgba[0] - pal.bg_canvas.r() as f32 / 255.0).abs() < 1e-5);
            assert!((pal.clear_rgba[1] - pal.bg_canvas.g() as f32 / 255.0).abs() < 1e-5);
            assert!((pal.clear_rgba[2] - pal.bg_canvas.b() as f32 / 255.0).abs() < 1e-5);
            assert_eq!(pal.clear_rgba[3], 1.0);
        }
        assert!(!ThemePalette::resolve(ThemeMode::Light, false).is_dark);
        assert!(ThemePalette::resolve(ThemeMode::Dark, true).is_dark);
        assert!(!ThemePalette::resolve(ThemeMode::System, true).is_dark);
        assert!(ThemePalette::resolve(ThemeMode::System, false).is_dark);
    }

    #[test]
    fn missing_font_paths_fall_back_cleanly_without_panic() {
        let bogus_prop = Path::new("Z:\\definitely_missing_sideeye_font_prop.ttf");
        let bogus_mono = Path::new("Z:\\definitely_missing_sideeye_font_mono.ttf");
        assert!(load_font_pair_from_paths(bogus_prop, bogus_mono).is_none());
    }

    #[test]
    fn toggle_switch_and_precision_slider_update_values_on_pointer_input() {
        let ctx = Context::default();
        let pal = &ThemePalette::LIGHT;
        configure_theme(&ctx, pal);
        let mut on = false;
        let mut val = 10.0f64;

        let _ = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 80.0))),
                ..Default::default()
            },
            |ui| {
                let _ = toggle_switch(ui, pal, &mut on);
                let _ = precision_slider(ui, pal, &mut val, 0.0..=100.0, Some(1.0));
            },
        );

        let mut toggle_changed = false;
        let mut slider_changed = false;
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 80.0))),
                    events: vec![
                        Event::PointerMoved(Pos2::new(16.0, 9.0)),
                        Event::PointerButton {
                            pos: Pos2::new(16.0, 9.0),
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    toggle_changed |= toggle_switch(ui, pal, &mut on);
                    slider_changed |= precision_slider(ui, pal, &mut val, 0.0..=100.0, Some(1.0));
                },
            );
        }
        assert!(on && toggle_changed);

        let mid = Pos2::new(120.0, 32.0);
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 80.0))),
                    events: vec![
                        Event::PointerMoved(mid),
                        Event::PointerButton {
                            pos: mid,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let _ = toggle_switch(ui, pal, &mut on);
                    slider_changed |= precision_slider(ui, pal, &mut val, 0.0..=100.0, Some(1.0));
                },
            );
        }
        assert!(slider_changed);
        assert!((40.0..=60.0).contains(&val), "expected midpoint ~50, got {val}");
    }

    #[test]
    fn disclosure_row_toggles_open_on_click() {
        let ctx = Context::default();
        let pal = &ThemePalette::DARK;
        configure_theme(&ctx, pal);

        let out_closed = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                disclosure_row(ui, pal, "test_disc", "Details", Some("ok"), false, |ui| {
                    ui.label("Revealed body");
                });
            },
        );
        assert!(!out_closed.shapes.iter().any(|cs| has_text(&cs.shape, "Revealed body")));

        for pressed in [true, false] {
            let _ = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 120.0))),
                    events: vec![
                        Event::PointerMoved(Pos2::new(40.0, 11.0)),
                        Event::PointerButton {
                            pos: Pos2::new(40.0, 11.0),
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    disclosure_row(ui, pal, "test_disc", "Details", Some("ok"), false, |ui| {
                        ui.label("Revealed body");
                    });
                },
            );
        }

        let out_open = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                disclosure_row(ui, pal, "test_disc", "Details", Some("ok"), false, |ui| {
                    ui.label("Revealed body");
                });
            },
        );
        assert!(out_open.shapes.iter().any(|cs| has_text(&cs.shape, "Revealed body")));
    }

    #[test]
    fn segmented_theme_control_switches_light_dark_and_system() {
        let ctx = Context::default();
        let pal = &ThemePalette::LIGHT;
        configure_theme(&ctx, pal);
        let mut mode = ThemeMode::System;

        let probe = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 48.0))),
                ..Default::default()
            },
            |ui| {
                let _ = segmented_theme_control(ui, pal, &mut mode);
            },
        );
        let dark_pos = probe
            .shapes
            .iter()
            .find_map(|cs| find_text_center(&cs.shape, "Dark"))
            .expect("Dark option missing");

        let mut changed = false;
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 48.0))),
                    events: vec![
                        Event::PointerMoved(dark_pos),
                        Event::PointerButton {
                            pos: dark_pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    changed |= segmented_theme_control(ui, pal, &mut mode);
                },
            );
        }
        assert!(changed);
        assert_eq!(mode, ThemeMode::Dark);
    }
}
