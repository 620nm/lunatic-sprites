//! "Modify" tool: select pixel clusters and correct Normal or Light Mask values by hand.

use eframe::egui::{self, Color32, Key, Pos2, Rect, Sense, Stroke, Vec2, pos2, vec2};
use image::{Rgba, RgbaImage};

use crate::app::MapSource;
use crate::loader::Slot;
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Wand,
    Pencil,
    Marquee,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    Replace,
    Add,
    Remove,
}

pub enum Outcome {
    Open { changed: bool },
    Apply,
    Cancel,
}

struct Snapshot {
    unscaled: RgbaImage,
    selection: Vec<bool>,
}

pub struct Editor {
    pub slot: Slot,
    pub name: String,
    pub backup: Option<MapSource>,
    /// Edited map with Normal Strength applied (what the preview uses).
    pub image: RgbaImage,
    /// Edited map before Normal Strength scaling.
    unscaled: RgbaImage,
    pub show_texture: bool,
    selection: Vec<bool>,
    tool: Tool,
    source: Slot,
    contiguous: bool,
    tilt_deg: f32,
    strength_pct: f32,
    brightness_pct: f32,
    fixed: bool,
    adjust_base: Option<RgbaImage>,
    select_color: Color32,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    drag_start: Option<Pos2>,
    drag_now: Option<Pos2>,
    drag_op: Op,
    changed: bool,
    pending_merge: bool,
}

const DIRECTIONS: [(&str, f32, f32); 9] = [
    ("Up left", -1.0, 1.0),
    ("Up", 0.0, 1.0),
    ("Up right", 1.0, 1.0),
    ("Left", -1.0, 0.0),
    ("Front", 0.0, 0.0),
    ("Right", 1.0, 0.0),
    ("Down left", -1.0, -1.0),
    ("Down", 0.0, -1.0),
    ("Down right", 1.0, -1.0),
];

impl Editor {
    pub fn new(slot: Slot, image: RgbaImage, name: String, backup: Option<MapSource>) -> Self {
        let n = image.pixels().len();
        Self {
            slot,
            name,
            backup,
            unscaled: image.clone(),
            image,
            show_texture: true,
            selection: vec![false; n],
            tool: Tool::Wand,
            source: Slot::Albedo,
            contiguous: true,
            tilt_deg: 45.0,
            strength_pct: 100.0,
            brightness_pct: 100.0,
            fixed: false,
            adjust_base: None,
            select_color: Color32::from_rgb(0x6d, 0x99, 0xc5),
            undo: Vec::new(),
            redo: Vec::new(),
            drag_start: None,
            drag_now: None,
            drag_op: Op::Replace,
            changed: false,
            pending_merge: false,
        }
    }

    fn width(&self) -> u32 {
        self.image.width()
    }

    fn push_undo(&mut self) {
        self.undo.push(Snapshot {
            unscaled: self.unscaled.clone(),
            selection: self.selection.clone(),
        });
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn restore(&mut self, from_undo: bool) {
        let (src, dst) = if from_undo {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        if let Some(s) = src.pop() {
            dst.push(Snapshot {
                unscaled: std::mem::replace(&mut self.unscaled, s.unscaled),
                selection: std::mem::replace(&mut self.selection, s.selection),
            });
            self.adjust_base = None;
            self.rescale();
        }
    }

    /// Recompute `image` from `unscaled` with the Normal Strength factor.
    fn rescale(&mut self) {
        self.changed = true;
        if self.slot != Slot::Normal || (self.strength_pct - 100.0).abs() < 1e-3 {
            self.image = self.unscaled.clone();
            return;
        }
        let s = self.strength_pct / 100.0;
        self.image = self.unscaled.clone();
        for p in self.image.pixels_mut() {
            let [x, y, z] = decode(*p);
            *p = encode([x * s, y * s, z], p[3]);
        }
    }

    fn selected_count(&self) -> usize {
        self.selection.iter().filter(|s| **s).count()
    }

    // ------------------------------------------------------------ edits

    fn apply_normal(&mut self, n: [f32; 3]) {
        if self.selected_count() == 0 {
            return;
        }
        self.push_undo();
        for (i, p) in self.unscaled.pixels_mut().enumerate() {
            if self.selection[i] {
                *p = encode(n, p[3]);
            }
        }
        self.rescale();
    }

    fn apply_direction(&mut self, dx: f32, dy: f32) {
        let len = (dx * dx + dy * dy).sqrt();
        let n = if len < 1e-3 {
            [0.0, 0.0, 1.0]
        } else {
            let t = self.tilt_deg.to_radians();
            [dx / len * t.sin(), dy / len * t.sin(), t.cos()]
        };
        self.apply_normal(n);
    }

    fn average_normal(&self) -> Option<[f32; 3]> {
        let mut sum = [0.0f32; 3];
        let mut count = 0;
        for (i, p) in self.unscaled.pixels().enumerate() {
            if self.selection[i] {
                let n = decode(*p);
                for c in 0..3 {
                    sum[c] += n[c];
                }
                count += 1;
            }
        }
        (count > 0).then(|| normalize(sum))
    }

    fn adjust_brightness(&mut self) {
        if self.selected_count() == 0 {
            return;
        }
        if self.adjust_base.is_none() {
            self.push_undo();
            self.adjust_base = Some(self.unscaled.clone());
        }
        let base = self.adjust_base.as_ref().unwrap();
        let f = self.brightness_pct / 100.0;
        for (i, (p, b)) in self.unscaled.pixels_mut().zip(base.pixels()).enumerate() {
            if self.selection[i] {
                let v = if self.fixed {
                    f * 255.0
                } else {
                    f32::from(b[0]) * f
                };
                let v = v.round().clamp(0.0, 255.0) as u8;
                *p = Rgba([v, v, v, b[3]]);
            }
        }
        self.rescale();
    }

    fn fill_holes(&mut self) {
        let (w, h) = (self.width() as usize, self.image.height() as usize);
        let mut seen = vec![false; w * h];
        let mut fills = Vec::new();
        for start in 0..w * h {
            if self.selection[start] || seen[start] {
                continue;
            }
            let (region, touches_edge) = flood(w, h, start, |i| !self.selection[i], &mut seen);
            if !touches_edge && region.len() <= 4 {
                fills.extend(region);
            }
        }
        if !fills.is_empty() {
            self.push_undo();
            for i in fills {
                self.selection[i] = true;
            }
        }
    }

    /// Grow the selection into adjacent dark outline pixels of the albedo.
    fn merge_outlines(&mut self, albedo: Option<&RgbaImage>) {
        let Some(albedo) = albedo else { return };
        let (w, h) = (self.width() as usize, self.image.height() as usize);
        let luma = |p: &Rgba<u8>| {
            0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2])
        };
        let (mut sum, mut n) = (0.0, 0.0);
        for (i, p) in albedo.pixels().enumerate() {
            if self.selection[i] {
                sum += luma(p);
                n += 1.0;
            }
        }
        if n == 0.0 {
            return;
        }
        let threshold = (sum / n) * 0.6;
        let mut add = Vec::new();
        for i in 0..w * h {
            if self.selection[i] {
                continue;
            }
            let p = albedo.get_pixel((i % w) as u32, (i / w) as u32);
            if p[3] == 0 || luma(p) > threshold {
                continue;
            }
            let (x, y) = (i % w, i / w);
            let near = [(0i32, -1i32), (0, 1), (-1, 0), (1, 0)]
                .iter()
                .any(|(dx, dy)| {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    nx >= 0
                        && ny >= 0
                        && (nx as usize) < w
                        && (ny as usize) < h
                        && self.selection[ny as usize * w + nx as usize]
                });
            if near {
                add.push(i);
            }
        }
        if !add.is_empty() {
            self.push_undo();
            for i in add {
                self.selection[i] = true;
            }
        }
    }

    fn set_pixels(&mut self, pixels: &[usize], op: Op) {
        if op == Op::Replace {
            self.selection.iter_mut().for_each(|s| *s = false);
        }
        for &i in pixels {
            self.selection[i] = op != Op::Remove;
        }
        self.adjust_base = None;
    }

    fn wand(&self, at: (u32, u32), source: &RgbaImage, hidden: &[bool]) -> Vec<usize> {
        let (w, h) = (source.width() as usize, source.height() as usize);
        let start = at.1 as usize * w + at.0 as usize;
        let target = *source.get_pixel(at.0, at.1);
        let same = |i: usize| {
            let p = source.get_pixel((i % w) as u32, (i / w) as u32);
            p[3] > 0 && *p == target && !hidden.get(i).copied().unwrap_or(false)
        };
        if !same(start) {
            return Vec::new();
        }
        if self.contiguous {
            let mut seen = vec![false; w * h];
            flood(w, h, start, same, &mut seen).0
        } else {
            (0..w * h).filter(|&i| same(i)).collect()
        }
    }

    // ------------------------------------------------------------ canvas

    #[allow(clippy::too_many_arguments)]
    pub fn canvas_input(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        img_pos: Option<Pos2>,
        mods: egui::Modifiers,
        albedo: Option<&RgbaImage>,
        normal: Option<&RgbaImage>,
        mask: Option<&RgbaImage>,
        hidden: &[bool],
    ) {
        let (w, h) = self.image.dimensions();
        let op = if mods.alt {
            Op::Remove
        } else if mods.shift {
            Op::Add
        } else {
            Op::Replace
        };
        let pixel = img_pos
            .filter(|p| p.x >= 0.0 && p.y >= 0.0 && p.x < w as f32 && p.y < h as f32)
            .map(|p| (p.x as u32, p.y as u32));
        let source = match self.source {
            Slot::Albedo => albedo,
            Slot::Normal => normal,
            Slot::Mask => mask,
        }
        .unwrap_or(&self.image)
        .clone();

        if response.drag_started_by(egui::PointerButton::Primary) || response.clicked() {
            self.push_undo();
            self.drag_start = img_pos;
            self.drag_op = op;
            if let Some(px) = pixel {
                let i = px.1 as usize * w as usize + px.0 as usize;
                match self.tool {
                    Tool::Wand => {
                        let region = self.wand(px, &source, hidden);
                        // A plain click on an already-selected cluster deselects it.
                        let op = if op == Op::Replace && self.selection[i] && response.clicked() {
                            Op::Remove
                        } else {
                            op
                        };
                        self.drag_op = if op == Op::Replace { Op::Add } else { op };
                        self.set_pixels(&region, op);
                    }
                    Tool::Pencil => {
                        self.set_pixels(&[i], op);
                        self.drag_op = if op == Op::Replace { Op::Add } else { op };
                    }
                    Tool::Marquee => {}
                }
            }
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            self.drag_now = img_pos;
            if let Some(px) = pixel {
                let i = px.1 as usize * w as usize + px.0 as usize;
                match self.tool {
                    Tool::Wand => {
                        // Quick-select: sweep over clusters to add (or remove) them.
                        if self.selection[i] != (self.drag_op != Op::Remove) {
                            let region = self.wand(px, &source, hidden);
                            self.set_pixels(&region, self.drag_op);
                        }
                    }
                    Tool::Pencil => self.set_pixels(&[i], self.drag_op),
                    Tool::Marquee => {}
                }
            }
        }
        if response.drag_stopped() {
            if self.tool == Tool::Marquee
                && let (Some(a), Some(b)) = (self.drag_start, self.drag_now)
            {
                let r = Rect::from_two_pos(a, b);
                let x0 = r.min.x.floor().max(0.0) as u32;
                let y0 = r.min.y.floor().max(0.0) as u32;
                let x1 = (r.max.x.ceil() as u32).min(w);
                let y1 = (r.max.y.ceil() as u32).min(h);
                let pixels: Vec<usize> = (y0..y1)
                    .flat_map(|y| (x0..x1).map(move |x| (y * w + x) as usize))
                    .filter(|&i| !hidden.get(i).copied().unwrap_or(false))
                    .collect();
                self.set_pixels(&pixels, self.drag_op);
            }
            self.drag_start = None;
            self.drag_now = None;
        }
        let _ = ui;
    }

    pub fn paint_overlay(&self, painter: &egui::Painter, image_rect: Rect, zoom: f32) {
        let w = self.width() as usize;
        let fill = self.select_color.gamma_multiply(0.45);
        let edge = Stroke::new(1.0, self.select_color);
        let mut shapes = Vec::new();
        for (i, &s) in self.selection.iter().enumerate() {
            if !s {
                continue;
            }
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            let min = image_rect.min + vec2(x, y) * zoom;
            shapes.push(egui::Shape::rect_filled(
                Rect::from_min_size(min, Vec2::splat(zoom)),
                0.0,
                fill,
            ));
            // Outline edges that border unselected pixels.
            let sel = |dx: i32, dy: i32| {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                nx >= 0
                    && ny >= 0
                    && (nx as usize) < w
                    && (ny as usize) < self.selection.len() / w
                    && self.selection[ny as usize * w + nx as usize]
            };
            let max = min + Vec2::splat(zoom);
            if !sel(0, -1) {
                shapes.push(egui::Shape::line_segment([min, pos2(max.x, min.y)], edge));
            }
            if !sel(0, 1) {
                shapes.push(egui::Shape::line_segment([pos2(min.x, max.y), max], edge));
            }
            if !sel(-1, 0) {
                shapes.push(egui::Shape::line_segment([min, pos2(min.x, max.y)], edge));
            }
            if !sel(1, 0) {
                shapes.push(egui::Shape::line_segment([pos2(max.x, min.y), max], edge));
            }
        }
        if let (Some(a), Some(b)) = (self.drag_start, self.drag_now)
            && self.tool == Tool::Marquee
        {
            let r = Rect::from_two_pos(
                image_rect.min + a.to_vec2() * zoom,
                image_rect.min + b.to_vec2() * zoom,
            );
            painter.rect_stroke(
                r,
                0.0,
                Stroke::new(1.0, Color32::BLACK),
                egui::StrokeKind::Middle,
            );
            shapes.extend(egui::Shape::dashed_line(
                &[
                    r.left_top(),
                    r.right_top(),
                    r.right_bottom(),
                    r.left_bottom(),
                    r.left_top(),
                ],
                Stroke::new(1.0, Color32::WHITE),
                4.0,
                4.0,
            ));
        }
        painter.extend(shapes);
    }

    // ------------------------------------------------------------ window

    pub fn window(&mut self, ctx: &egui::Context, canvas: Rect) -> Outcome {
        self.changed = false;
        let mut outcome = None;
        let title = if self.slot == Slot::Normal {
            "Modify Normal Map"
        } else {
            "Modify Light Mask"
        };
        // Shortcuts (ignored while typing in a field).
        if !ctx.egui_wants_keyboard_input() {
            ctx.input_mut(|i| {
                if i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::Z) {
                    self.restore(false);
                } else if i.consume_key(egui::Modifiers::COMMAND, Key::Z) {
                    self.restore(true);
                }
                if i.consume_key(egui::Modifiers::COMMAND, Key::D) {
                    self.push_undo();
                    self.selection.iter_mut().for_each(|s| *s = false);
                }
                if i.consume_key(egui::Modifiers::NONE, Key::W) {
                    self.tool = Tool::Wand;
                }
                if i.consume_key(egui::Modifiers::NONE, Key::B) {
                    self.tool = Tool::Pencil;
                }
                if i.consume_key(egui::Modifiers::NONE, Key::M) {
                    self.tool = Tool::Marquee;
                }
                if i.consume_key(egui::Modifiers::NONE, Key::S) {
                    self.show_texture = !self.show_texture;
                }
            });
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
                self.fill_holes();
            }
            if ctx.input(|i| i.key_pressed(Key::Enter)) {
                outcome = Some(Outcome::Apply);
            }
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                outcome = Some(Outcome::Cancel);
            }
        }
        let mut merge = false;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::RIGHT_TOP).default_pos(canvas.right_top() + vec2(-12.0, 48.0))
            .show(ctx, |ui| {
                ui.set_width(290.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.tool, Tool::Wand, "Wand (W)");
                    ui.selectable_value(&mut self.tool, Tool::Pencil, "Pencil (B)");
                    ui.selectable_value(&mut self.tool, Tool::Marquee, "Marquee (M)");
                });
                ui.separator();
                if self.slot == Slot::Normal {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label("Apply Direction").on_hover_text("Applies the direction to the selection at Angle Strength.");
                            egui::Grid::new("dirs").spacing([2.0, 2.0]).show(ui, |ui| {
                                for (k, (tip, dx, dy)) in DIRECTIONS.iter().enumerate() {
                                    let icon = crate::icons::Icon::Arrow(*dx, *dy);
                                    if crate::icons::button(ui, icon, vec2(28.0, 24.0), true).on_hover_text(*tip).clicked() {
                                        self.apply_direction(*dx, *dy);
                                    }
                                    if k % 3 == 2 {
                                        ui.end_row();
                                    }
                                }
                            });
                            if ui.button("Average Angle").on_hover_text("Apply one averaged direction to the selection.").clicked()
                                && let Some(n) = self.average_normal()
                            {
                                self.apply_normal(n);
                            }
                        });
                        ui.vertical(|ui| {
                            ui.label("Face Angle").on_hover_text("Click the sphere to apply that facing to the selection.");
                            if let Some(n) = self.sphere(ui) {
                                self.apply_normal(n);
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Angle Strength");
                        ui.add(egui::Slider::new(&mut self.tilt_deg, 0.0..=85.0).suffix("°"));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Normal Strength").on_hover_text("Scales the entire map's tilt.");
                        if ui.add(egui::Slider::new(&mut self.strength_pct, 0.0..=300.0).suffix("%")).changed() {
                            self.rescale();
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.label("Brightness");
                        if ui.add(egui::Slider::new(&mut self.brightness_pct, 0.0..=100.0).suffix("%")).changed() {
                            self.adjust_brightness();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Adjustment").on_hover_text("Relative scales the original value; Fixed sets the selection to one value.");
                        let before = self.fixed;
                        ui.selectable_value(&mut self.fixed, false, "Relative");
                        ui.selectable_value(&mut self.fixed, true, "Fixed");
                        if before != self.fixed {
                            self.adjust_brightness();
                        }
                    });
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Wand Source");
                    egui::ComboBox::from_id_salt("wand-src").selected_text(self.source.label()).show_ui(ui, |ui| {
                        for s in Slot::ALL {
                            ui.selectable_value(&mut self.source, s, s.label());
                        }
                    });
                    ui.checkbox(&mut self.contiguous, "Contiguous");
                    ui.color_edit_button_srgba(&mut self.select_color).on_hover_text("Selection color");
                });
                ui.label(
                    egui::RichText::new("Click: select/deselect cluster · Drag: sweep clusters · Shift adds · Alt removes")
                        .small()
                        .color(theme::TEXT_MUTED),
                );
                ui.label(egui::RichText::new(format!("{} px selected", self.selected_count())).small());
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Undo")).on_hover_text("Undo (Ctrl+Z)").clicked() {
                        self.restore(true);
                    }
                    if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo")).on_hover_text("Redo (Ctrl+Shift+Z)").clicked() {
                        self.restore(false);
                    }
                    if ui.button("Clear Selection").on_hover_text("Ctrl+D").clicked() {
                        self.push_undo();
                        self.selection.iter_mut().for_each(|s| *s = false);
                    }
                    if ui.button("Fill Holes").on_hover_text("Fill enclosed gaps of up to four pixels (Ctrl+F)").clicked() {
                        self.fill_holes();
                    }
                    if ui.button("Merge Outlines").on_hover_text("Add adjacent dark outline pixels to the selection").clicked() {
                        merge = true;
                    }
                });
                ui.checkbox(&mut self.show_texture, "Show Texture (S)")
                    .on_hover_text("Show the edited map. Uncheck to judge the lighting result.");
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        outcome = Some(Outcome::Cancel);
                    }
                    if ui.button("Apply").on_hover_text("Apply changes (Enter)").clicked() {
                        outcome = Some(Outcome::Apply);
                    }
                });
            });
        if merge {
            self.pending_merge = true;
        }
        outcome.unwrap_or(Outcome::Open {
            changed: self.changed,
        })
    }

    /// Interactive hemisphere; returns the clicked normal.
    fn sphere(&mut self, ui: &mut egui::Ui) -> Option<[f32; 3]> {
        let size = 92.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
        let painter = ui.painter_at(rect);
        let c = rect.center();
        let r = size * 0.5 - 2.0;
        // Shade the sphere as a normal-map swatch so it reads like the Normal view.
        let steps = 14;
        let cell = size / steps as f32;
        for yi in 0..steps {
            for xi in 0..steps {
                let p = rect.min + vec2(xi as f32 + 0.5, yi as f32 + 0.5) * cell;
                let (nx, ny) = ((p.x - c.x) / r, (c.y - p.y) / r);
                if nx * nx + ny * ny > 1.0 {
                    continue;
                }
                let nz = (1.0 - nx * nx - ny * ny).sqrt();
                let px = encode([nx, ny, nz], 255);
                painter.rect_filled(
                    Rect::from_center_size(p, Vec2::splat(cell + 0.5)),
                    0.0,
                    Color32::from_rgb(px[0], px[1], px[2]),
                );
            }
        }
        painter.circle_stroke(c, r, Stroke::new(1.0, theme::BORDER));
        if let Some(n) = self.average_normal() {
            painter.circle(
                c + vec2(n[0], -n[1]) * r,
                3.5,
                Color32::WHITE,
                Stroke::new(1.0, Color32::BLACK),
            );
        }
        if let Some(h) = resp.hover_pos() {
            painter.circle_stroke(h, 3.0, Stroke::new(1.0, Color32::BLACK));
        }
        let clicked = resp
            .clicked()
            .then(|| resp.interact_pointer_pos())
            .flatten()?;
        let (mut nx, mut ny) = ((clicked.x - c.x) / r, (c.y - clicked.y) / r);
        let len = (nx * nx + ny * ny).sqrt();
        if len > 0.99 {
            nx *= 0.99 / len;
            ny *= 0.99 / len;
        }
        Some([nx, ny, (1.0 - nx * nx - ny * ny).max(0.0).sqrt()])
    }

    pub fn take_merge_request(&mut self, albedo: Option<&RgbaImage>) {
        if std::mem::take(&mut self.pending_merge) {
            self.merge_outlines(albedo);
        }
    }
}

fn decode(p: Rgba<u8>) -> [f32; 3] {
    normalize([p[0], p[1], p[2]].map(|c| f32::from(c) / 255.0 * 2.0 - 1.0))
}

fn encode(n: [f32; 3], alpha: u8) -> Rgba<u8> {
    let n = normalize(n);
    let [r, g, b] = n.map(|v| ((v * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8);
    Rgba([r, g, b, alpha])
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len < 1e-6 {
        [0.0, 0.0, 1.0]
    } else {
        v.map(|c| c / len)
    }
}

/// 4-connected flood fill from `start` over pixels where `inside` holds.
fn flood(
    w: usize,
    h: usize,
    start: usize,
    inside: impl Fn(usize) -> bool,
    seen: &mut [bool],
) -> (Vec<usize>, bool) {
    let mut out = Vec::new();
    let mut stack = vec![start];
    let mut edge = false;
    seen[start] = true;
    while let Some(i) = stack.pop() {
        out.push(i);
        let (x, y) = (i % w, i / w);
        if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
            edge = true;
        }
        let mut visit = |j: usize| {
            if !seen[j] && inside(j) {
                seen[j] = true;
                stack.push(j);
            }
        };
        if x > 0 {
            visit(i - 1);
        }
        if x + 1 < w {
            visit(i + 1);
        }
        if y > 0 {
            visit(i - w);
        }
        if y + 1 < h {
            visit(i + w);
        }
    }
    (out, edge)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_up_encodes_green_high() {
        let img = RgbaImage::from_pixel(2, 1, Rgba([128, 128, 255, 255]));
        let mut e = Editor::new(Slot::Normal, img, "n".into(), None);
        e.selection[0] = true;
        e.apply_direction(0.0, 1.0);
        assert!(e.image.get_pixel(0, 0)[1] > 200);
        assert_eq!(*e.image.get_pixel(1, 0), Rgba([128, 128, 255, 255]));
        e.restore(true);
        assert_eq!(*e.image.get_pixel(0, 0), Rgba([128, 128, 255, 255]));
    }

    #[test]
    fn fill_holes_closes_small_gaps() {
        let img = RgbaImage::from_pixel(5, 5, Rgba([0, 0, 0, 255]));
        let mut e = Editor::new(Slot::Mask, img, "m".into(), None);
        e.selection = vec![true; 25];
        e.selection[12] = false;
        e.fill_holes();
        assert!(e.selection.iter().all(|s| *s));
    }

    #[test]
    fn fixed_brightness_sets_selection() {
        let img = RgbaImage::from_pixel(2, 1, Rgba([200, 200, 200, 255]));
        let mut e = Editor::new(Slot::Mask, img, "m".into(), None);
        e.selection[1] = true;
        e.fixed = true;
        e.brightness_pct = 50.0;
        e.adjust_brightness();
        assert_eq!(e.image.get_pixel(1, 0)[0], 128);
        assert_eq!(e.image.get_pixel(0, 0)[0], 200);
    }
}
