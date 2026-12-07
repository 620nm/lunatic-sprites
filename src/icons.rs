//! Icons drawn with the painter, so they look the same on every OS. egui's bundled fonts have
//! no emoji or arrow glyphs, and system fonts differ between Linux and Windows.

use eframe::egui::{self, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, Vec2, vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Icon {
    Reset,
    Download,
    Plus,
    Minus,
    Play,
    Pause,
    Info,
    /// A direction arrow in normal-map space (+y up); (0, 0) draws a front-facing dot.
    Arrow(f32, f32),
}

/// A framed button showing `icon`.
pub fn button(ui: &mut egui::Ui, icon: Icon, size: Vec2, enabled: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if ui.is_rect_visible(rect) {
        let visuals = if enabled {
            ui.style().interact(&response)
        } else {
            &ui.style().visuals.widgets.noninteractive
        };
        ui.painter().rect(
            rect,
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let color = if enabled {
            visuals.fg_stroke.color
        } else {
            ui.style().visuals.weak_text_color()
        };
        paint(ui.painter(), icon, rect.shrink(rect.height() * 0.22), color);
    }
    response
}

/// A frameless small icon (e.g. slider reset), dimmed when disabled.
pub fn small(ui: &mut egui::Ui, icon: Icon, enabled: bool) -> Response {
    let size = Vec2::splat(ui.text_style_height(&egui::TextStyle::Body));
    let (rect, response) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let color = if !enabled {
        ui.style()
            .visuals
            .widgets
            .noninteractive
            .fg_stroke
            .color
            .gamma_multiply(0.4)
    } else if response.hovered() {
        ui.style().visuals.widgets.hovered.fg_stroke.color
    } else {
        ui.style().visuals.widgets.inactive.fg_stroke.color
    };
    paint(ui.painter(), icon, rect.shrink(2.0), color);
    response
}

pub fn paint(painter: &egui::Painter, icon: Icon, r: Rect, color: Color32) {
    let stroke = Stroke::new((r.height() * 0.14).clamp(1.2, 2.2), color);
    let c = r.center();
    let s = r.height().min(r.width()) * 0.5;
    match icon {
        Icon::Reset => {
            // Three-quarter circle with an arrowhead at its end.
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = -1.9 + i as f32 / 24.0 * 4.7;
                    c + vec2(a.cos(), a.sin()) * s * 0.8
                })
                .collect();
            let end = pts[0];
            painter.add(Shape::line(pts, stroke));
            painter.add(Shape::convex_polygon(
                vec![
                    end + vec2(-s * 0.45, -s * 0.05),
                    end + vec2(s * 0.25, -s * 0.4),
                    end + vec2(s * 0.2, s * 0.35),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Download => {
            painter.line_segment([c - vec2(0.0, s), c + vec2(0.0, s * 0.35)], stroke);
            painter.add(Shape::convex_polygon(
                vec![
                    c + vec2(-s * 0.55, 0.0),
                    c + vec2(s * 0.55, 0.0),
                    c + vec2(0.0, s * 0.6),
                ],
                color,
                Stroke::NONE,
            ));
            painter.line_segment([c + vec2(-s, s), c + vec2(s, s)], stroke);
        }
        Icon::Plus => {
            painter.line_segment([c - vec2(s * 0.8, 0.0), c + vec2(s * 0.8, 0.0)], stroke);
            painter.line_segment([c - vec2(0.0, s * 0.8), c + vec2(0.0, s * 0.8)], stroke);
        }
        Icon::Minus => {
            painter.line_segment([c - vec2(s * 0.8, 0.0), c + vec2(s * 0.8, 0.0)], stroke);
        }
        Icon::Play => {
            painter.add(Shape::convex_polygon(
                vec![
                    c + vec2(-s * 0.6, -s * 0.8),
                    c + vec2(s * 0.8, 0.0),
                    c + vec2(-s * 0.6, s * 0.8),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Pause => {
            for dx in [-0.4, 0.4] {
                let bar = Rect::from_center_size(c + vec2(s * dx, 0.0), vec2(s * 0.35, s * 1.6));
                painter.rect_filled(bar, 1.0, color);
            }
        }
        Icon::Info => {
            painter.circle_stroke(c, s * 0.95, stroke);
            painter.circle_filled(c - vec2(0.0, s * 0.45), stroke.width * 0.8, color);
            painter.line_segment([c - vec2(0.0, s * 0.1), c + vec2(0.0, s * 0.55)], stroke);
        }
        Icon::Arrow(dx, dy) => {
            let len = (dx * dx + dy * dy).sqrt();
            if len < 1e-3 {
                painter.circle_filled(c, s * 0.4, color);
                painter.circle_stroke(c, s * 0.75, stroke);
                return;
            }
            // Screen y grows downward; normal-map +y is up.
            let d = vec2(dx, -dy) / len;
            let n = vec2(-d.y, d.x);
            let tip = c + d * s * 0.85;
            let tail = c - d * s * 0.85;
            painter.line_segment([tail, tip - d * s * 0.3], stroke);
            painter.add(Shape::convex_polygon(
                vec![
                    tip,
                    tip - d * s * 0.7 + n * s * 0.45,
                    tip - d * s * 0.7 - n * s * 0.45,
                ],
                color,
                Stroke::NONE,
            ));
        }
    }
}

/// Default square size for icon buttons next to standard widgets.
pub fn square(ui: &egui::Ui) -> Vec2 {
    Vec2::splat(ui.spacing().interact_size.y)
}
