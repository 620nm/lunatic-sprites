//! Dark navy palette taken from the original tool's stylesheet.

use eframe::egui::{self, Color32, CornerRadius, Stroke};

pub const BACKGROUND: Color32 = Color32::from_rgb(23, 25, 28);
pub const SURFACE: Color32 = Color32::from_rgb(0x27, 0x2a, 0x30);
pub const SURFACE_HI: Color32 = Color32::from_rgb(52, 59, 68);
pub const ACCENT: Color32 = Color32::from_rgb(0x72, 0x97, 0xbb);
pub const BORDER: Color32 = Color32::from_rgb(0x5d, 0x63, 0x6b);
pub const DIVIDER: Color32 = Color32::from_rgb(0x3e, 0x43, 0x49);
pub const TEXT: Color32 = Color32::from_rgb(0xef, 0xf0, 0xf2);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0xae, 0xb6, 0xc0);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0xb3, 0xb9, 0xc0);
pub const TEXT_DISABLED: Color32 = Color32::from_rgb(0x85, 0x8b, 0x92);
pub const LOGO: Color32 = Color32::from_rgb(0xf1, 0xf1, 0xd4);
pub const CHECK_DARK: Color32 = Color32::from_rgb(53, 58, 65);
pub const CHECK_LIGHT: Color32 = Color32::from_rgb(65, 72, 82);

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.global_style_mut(|style| {
        let v = &mut style.visuals;
        v.dark_mode = true;
        v.override_text_color = Some(TEXT);
        v.panel_fill = BACKGROUND;
        v.window_fill = SURFACE;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = Color32::from_rgb(19, 19, 19);
        v.faint_bg_color = SURFACE;
        v.selection.bg_fill = ACCENT.gamma_multiply(0.6);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.hyperlink_color = ACCENT;
        v.slider_trailing_fill = true;
        let w = &mut v.widgets;
        for (state, fill) in [
            (&mut w.noninteractive, SURFACE),
            (&mut w.inactive, SURFACE_HI),
            (&mut w.hovered, Color32::from_rgb(65, 72, 82)),
            (&mut w.active, ACCENT),
            (&mut w.open, SURFACE_HI),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.corner_radius = CornerRadius::same(5);
        }
        w.noninteractive.bg_stroke = Stroke::new(1.0, DIVIDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
        w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
        w.active.bg_stroke = Stroke::new(1.0, ACCENT);
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.interact_size.y = 24.0;
    });
}
