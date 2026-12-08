//! The main window: texture slots, preview toolbar, light sliders and the lit canvas.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, FontId, Key, Pos2, Rect, Sense, Shape, Stroke,
    TextureHandle, TextureOptions, Vec2, pos2, vec2,
};
use image::RgbaImage;

use crate::editor::Editor;
use crate::generate::{self, Algorithm, MaskParams, NormalParams, Preset};
use crate::lighting::{self, Falloff, Light, NormalField, Scene};
use crate::loader::{self, Decoded, Slot};
use crate::theme;
use crate::watch::FileWatcher;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Final,
    Albedo,
    Normal,
    Mask,
}

impl View {
    const ALL: [View; 4] = [View::Final, View::Albedo, View::Normal, View::Mask];
    fn label(self) -> &'static str {
        match self {
            View::Final => "Final",
            View::Albedo => "Albedo",
            View::Normal => "Normal",
            View::Mask => "Light Mask",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorMode {
    Simple,
    Advanced,
    Off,
}

/// Where a Normal or Light Mask map comes from.
#[derive(Clone)]
pub enum MapSource {
    /// A separate image file (watched).
    File {
        path: PathBuf,
        image: RgbaImage,
    },
    /// A dedicated layer of the albedo's Aseprite document (follows frames and reloads).
    Layer,
    /// Created from the albedo; regenerated whenever the albedo changes.
    Normal(NormalParams),
    Mask(MaskParams),
    /// Hand-edited in Modify; frozen until replaced.
    Edited {
        image: RgbaImage,
        name: String,
    },
}

/// The albedo document (one or more frames).
struct AlbedoDoc {
    path: Option<PathBuf>,
    name: String,
    frames: Vec<Decoded>,
    durations: Vec<u32>,
}

/// One file load waiting on the "dimensions do not match" dialog.
struct PendingLoad {
    slot: Slot,
    path: PathBuf,
}

struct GeneratorDialog {
    slot: Slot,
    normal: NormalParams,
    mask: MaskParams,
    backup: Option<MapSource>,
    applied: Option<(NormalParams, MaskParams)>,
    show_texture: bool,
    status: String,
}

/// Everything the canvas texture depends on: revision, view, light bits, frame, background.
type RenderKey = (u64, View, Vec<u32>, usize, bool, [u8; 3], bool);

/// Lights beyond this would make every frame slower without helping the preview.
const MAX_LIGHTS: usize = 32;

/// One point light in the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PointLight {
    /// Position in image pixels.
    pos: Pos2,
    color: Color32,
    brightness: f32,
    falloff: f32,
    height: f32,
}

impl Default for PointLight {
    fn default() -> Self {
        Self {
            pos: pos2(0.0, 0.0),
            color: Color32::WHITE,
            brightness: DEFAULT_BRIGHTNESS,
            falloff: DEFAULT_FALLOFF,
            height: DEFAULT_HEIGHT,
        }
    }
}

impl PointLight {
    fn to_light(self) -> Light {
        let c = self.color;
        Light {
            x: self.pos.x,
            y: self.pos.y,
            height: self.height,
            falloff: self.falloff,
            brightness: self.brightness,
            color: [c.r(), c.g(), c.b()].map(|v| f32::from(v) / 255.0),
        }
    }
}

const DEFAULT_BRIGHTNESS: f32 = 2.5;
const DEFAULT_FALLOFF: f32 = 70.0;
const DEFAULT_HEIGHT: f32 = 25.0;
const DEFAULT_AMBIENT: f32 = 15.0;
const DEFAULT_MASK: f32 = 100.0;

pub struct App {
    albedo: Option<AlbedoDoc>,
    normal: Option<MapSource>,
    mask: Option<MapSource>,
    frame: usize,
    playing: bool,
    frame_started: Instant,
    /// Generated maps for the current frame, invalidated by `revision`.
    generated: [Option<(u64, usize, RgbaImage)>; 2],
    revision: u64,

    // Light
    /// Every light in the scene; `active` is the one the sliders and the mouse control.
    lights: Vec<PointLight>,
    active: usize,
    /// Light tool: click to add lights, drag to move them, right-click to remove.
    light_tool: bool,
    /// Light being dragged by the light tool.
    dragging_light: Option<usize>,
    falloff_model: Falloff,
    ambient: f32,
    mask_strength: f32,
    cursor_mode: CursorMode,
    follow_mouse: bool,
    view: View,

    // Background
    bg_color: [u8; 3],
    hide_bg: bool,

    // Canvas
    zoom: f32,
    pan: Vec2,
    fit_pending: bool,
    texture: Option<TextureHandle>,
    rendered_key: Option<RenderKey>,
    normal_field: Option<(u64, usize, NormalField)>,
    last_canvas: Rect,
    drag_hint: Option<String>,

    // Files
    watcher: FileWatcher,
    dnd_rx: Receiver<crate::DropEvent>,
    dnd_hover: Option<Option<Pos2>>,
    card_rects: [Rect; 3],
    status: String,
    pending: Option<PendingLoad>,
    generator: Option<GeneratorDialog>,
    pub editor: Option<Editor>,
    show_about: bool,
    show_help: bool,
    automation: Automation,
    dnd_shutdown: Option<Box<dyn FnMut()>>,
    reloads: u32,
    /// Successful file loads (initial, dropped, browsed or reloaded).
    loads: u32,
    logged_status: String,
    /// Ctrl+V found nothing through arboard; take egui's own clipboard read next frame.
    paste_fallback: Option<Option<Slot>>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, files: Vec<PathBuf>) -> Self {
        theme::apply(&cc.egui_ctx);
        let (tx, rx) = channel();
        let dnd_shutdown = crate::start_platform_dnd(cc, tx.clone());
        let ctx = cc.egui_ctx.clone();
        let watcher = FileWatcher::new(move |after| ctx.request_repaint_after(after));
        let mut app = Self {
            albedo: None,
            normal: None,
            mask: None,
            frame: 0,
            playing: false,
            frame_started: Instant::now(),
            generated: [None, None],
            revision: 1,
            lights: vec![PointLight::default()],
            active: 0,
            light_tool: false,
            dragging_light: None,
            falloff_model: Falloff::default(),
            ambient: DEFAULT_AMBIENT,
            mask_strength: DEFAULT_MASK,
            cursor_mode: CursorMode::Advanced,
            follow_mouse: true,
            view: View::Final,
            bg_color: [0x2b, 0x7c, 0xa7],
            hide_bg: false,
            zoom: 4.0,
            pan: Vec2::ZERO,
            fit_pending: true,
            texture: None,
            rendered_key: None,
            normal_field: None,
            last_canvas: Rect::NOTHING,
            drag_hint: None,
            watcher,
            dnd_rx: rx,
            dnd_hover: None,
            card_rects: [Rect::NOTHING; 3],
            status: String::new(),
            pending: None,
            generator: None,
            editor: None,
            show_about: false,
            show_help: false,
            automation: Automation::from_env(),
            dnd_shutdown,
            reloads: 0,
            loads: 0,
            logged_status: String::new(),
            paste_fallback: None,
        };
        drop(tx);
        for path in files {
            let slot = if loader::is_aseprite(&path) {
                Slot::Albedo
            } else {
                Slot::guess_from_name(&path)
            };
            app.request_load(slot, path, true);
        }
        app
    }

    // ---------------------------------------------------------------- maps

    fn bump(&mut self) {
        self.revision += 1;
    }

    fn albedo_image(&self) -> Option<&RgbaImage> {
        self.albedo
            .as_ref()
            .map(|d| &d.frames[self.frame.min(d.frames.len() - 1)].albedo)
    }

    pub fn size(&self) -> Option<(u32, u32)> {
        self.albedo_image()
            .map(RgbaImage::dimensions)
            .or_else(|| self.static_map(Slot::Normal).map(RgbaImage::dimensions))
            .or_else(|| self.static_map(Slot::Mask).map(RgbaImage::dimensions))
    }

    fn source(&self, slot: Slot) -> Option<&MapSource> {
        match slot {
            Slot::Albedo => None,
            Slot::Normal => self.normal.as_ref(),
            Slot::Mask => self.mask.as_ref(),
        }
    }

    fn source_mut(&mut self, slot: Slot) -> &mut Option<MapSource> {
        match slot {
            Slot::Normal => &mut self.normal,
            Slot::Mask => &mut self.mask,
            Slot::Albedo => unreachable!("albedo is not a map source"),
        }
    }

    fn static_map(&self, slot: Slot) -> Option<&RgbaImage> {
        match self.source(slot)? {
            MapSource::File { image, .. } | MapSource::Edited { image, .. } => Some(image),
            _ => None,
        }
    }

    /// Pixels hidden as background for the current albedo frame.
    pub fn hidden(&self) -> Vec<bool> {
        match self.albedo_image() {
            Some(a) => lighting::background_mask(a, self.hide_bg.then_some(self.bg_color)),
            None => Vec::new(),
        }
    }

    /// Fill the generated-map cache for the current frame.
    fn prepare_generated(&mut self) {
        for slot in [Slot::Normal, Slot::Mask] {
            let i = slot.index() - 1;
            let wants = matches!(
                self.source(slot),
                Some(MapSource::Normal(_) | MapSource::Mask(_))
            );
            if !wants {
                self.generated[i] = None;
                continue;
            }
            if self.generated[i]
                .as_ref()
                .is_some_and(|(rev, frame, _)| *rev == self.revision && *frame == self.frame)
            {
                continue;
            }
            let Some(albedo) = self.albedo_image() else {
                self.generated[i] = None;
                continue;
            };
            let cut = generate::cutout(albedo, &self.hidden());
            let image = match self.source(slot) {
                Some(MapSource::Normal(p)) => match generate::normal_map(&cut, p) {
                    Ok(img) => img,
                    Err(e) => {
                        self.status = format!("Normal generation failed: {e}");
                        self.generated[i] = None;
                        continue;
                    }
                },
                Some(MapSource::Mask(p)) => generate::light_mask(&cut, p),
                _ => unreachable!(),
            };
            self.generated[i] = Some((self.revision, self.frame, image));
        }
    }

    /// The map currently in effect for `slot`, if any.
    pub fn map(&self, slot: Slot) -> Option<&RgbaImage> {
        match slot {
            Slot::Albedo => self.albedo_image(),
            _ => match self.source(slot)? {
                MapSource::File { image, .. } | MapSource::Edited { image, .. } => Some(image),
                MapSource::Layer => {
                    let doc = self.albedo.as_ref()?;
                    let f = &doc.frames[self.frame.min(doc.frames.len() - 1)];
                    if slot == Slot::Normal {
                        f.normal.as_ref()
                    } else {
                        f.mask.as_ref()
                    }
                }
                MapSource::Normal(_) | MapSource::Mask(_) => self.generated[slot.index() - 1]
                    .as_ref()
                    .filter(|(rev, frame, _)| *rev == self.revision && *frame == self.frame)
                    .map(|(_, _, img)| img),
            },
        }
    }

    fn map_name(&self, slot: Slot) -> Option<String> {
        let file_name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
        match slot {
            Slot::Albedo => self.albedo.as_ref().map(|d| d.name.clone()),
            _ => Some(match self.source(slot)? {
                MapSource::File { path, .. } => file_name(path).unwrap_or_default(),
                MapSource::Layer => format!(
                    "{} · {} layer",
                    self.albedo.as_ref().map_or("", |d| d.name.as_str()),
                    if slot == Slot::Normal {
                        "normal"
                    } else {
                        "mask"
                    }
                ),
                MapSource::Normal(p) => {
                    format!("Created · {} · {}", p.algorithm.label(), p.preset.label())
                }
                MapSource::Mask(_) => "Created from Albedo".into(),
                MapSource::Edited { name, .. } => name.clone(),
            }),
        }
    }

    // ---------------------------------------------------------------- loading

    fn watched_path(&self, slot: Slot) -> Option<&Path> {
        match slot {
            Slot::Albedo => self.albedo.as_ref()?.path.as_deref(),
            _ => match self.source(slot)? {
                MapSource::File { path, .. } => Some(path),
                _ => None,
            },
        }
    }

    fn set_watch(&mut self, old: Option<PathBuf>, new: Option<&Path>) {
        if let Some(old) = old {
            let still_used = Slot::ALL
                .iter()
                .any(|s| self.watched_path(*s).is_some_and(|p| p == old));
            if !still_used {
                self.watcher.unwatch(&old);
            }
        }
        if let Some(new) = new {
            self.watcher.watch(new);
        }
    }

    /// Load `path` into `slot`, asking first if it would mismatch existing maps.
    pub fn request_load(&mut self, slot: Slot, path: PathBuf, ask: bool) {
        let decoded = match loader::load(&path, 0) {
            Ok(d) => d,
            Err(e) => {
                self.status = format!("Could not load: {e:#}");
                return;
            }
        };
        let dims = decoded.albedo.dimensions();
        let conflicts = Slot::ALL.iter().any(|&other| {
            other != slot
                && match other {
                    Slot::Albedo => self.albedo_image().is_some_and(|a| a.dimensions() != dims),
                    _ => self
                        .static_map(other)
                        .is_some_and(|m| m.dimensions() != dims),
                }
        });
        if conflicts && ask {
            self.pending = Some(PendingLoad { slot, path });
            return;
        }
        if conflicts {
            for other in Slot::ALL.into_iter().filter(|&o| o != slot) {
                self.clear(other);
            }
        }
        self.install(slot, path, decoded);
    }

    fn install(&mut self, slot: Slot, path: PathBuf, decoded: Decoded) {
        let old = self.watched_path(slot).map(Path::to_path_buf);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match slot {
            Slot::Albedo => {
                let frames = match Self::frames_for(&path, decoded) {
                    Ok(f) => f,
                    Err(e) => {
                        self.status = format!("Could not load: {e:#}");
                        return;
                    }
                };
                let has_normal = frames.iter().any(|f| f.normal.is_some());
                let has_mask = frames.iter().any(|f| f.mask.is_some());
                let durations = frames[0].durations.clone();
                let resized = self.size() != Some(frames[0].albedo.dimensions());
                let name_for_status = name.clone();
                self.albedo = Some(AlbedoDoc {
                    path: Some(path.clone()),
                    name,
                    frames,
                    durations,
                });
                self.frame = 0;
                if has_normal {
                    self.normal = Some(MapSource::Layer);
                } else if matches!(self.normal, Some(MapSource::Layer)) {
                    self.normal = None;
                }
                if has_mask {
                    self.mask = Some(MapSource::Layer);
                } else if matches!(self.mask, Some(MapSource::Layer)) {
                    self.mask = None;
                }
                if resized {
                    self.fit_pending = true;
                    self.center_light();
                }
                self.status = format!("Loaded {name_for_status}");
            }
            _ => {
                *self.source_mut(slot) = Some(MapSource::File {
                    path: path.clone(),
                    image: decoded.albedo,
                });
                if self.albedo.is_none() {
                    self.fit_pending = true;
                    self.center_light();
                }
                self.status = format!("Loaded {} as {}", path.display(), slot.label());
            }
        }
        self.set_watch(old, Some(&path));
        self.loads += 1;
        self.bump();
    }

    /// All frames of an albedo document; still images are already complete.
    fn frames_for(path: &Path, first: Decoded) -> anyhow::Result<Vec<Decoded>> {
        if first.frames <= 1 {
            Ok(vec![first])
        } else {
            loader::load_all(path)
        }
    }

    fn clear(&mut self, slot: Slot) {
        let old = self.watched_path(slot).map(Path::to_path_buf);
        match slot {
            Slot::Albedo => {
                self.albedo = None;
                self.frame = 0;
                for s in [Slot::Normal, Slot::Mask] {
                    if matches!(
                        self.source(s),
                        Some(MapSource::Layer | MapSource::Normal(_) | MapSource::Mask(_))
                    ) {
                        *self.source_mut(s) = None;
                    }
                }
            }
            _ => *self.source_mut(slot) = None,
        }
        self.set_watch(old, None);
        self.bump();
    }

    /// Re-read files that changed on disk.
    fn poll_watcher(&mut self, ctx: &egui::Context) {
        for path in self.watcher.take_changed() {
            for slot in Slot::ALL {
                let matches = self
                    .watched_path(slot)
                    .is_some_and(|p| crate::watch::normalize(p) == path);
                if !matches {
                    continue;
                }
                let original = self.watched_path(slot).unwrap().to_path_buf();
                match loader::load(&original, 0) {
                    Ok(decoded) => self.reload(slot, original, decoded),
                    // Partial writes fail to parse; the final write triggers another event.
                    Err(e) => self.status = format!("Waiting for a complete save: {e:#}"),
                }
            }
        }
        if self.watcher.has_pending() {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }

    fn reload(&mut self, slot: Slot, path: PathBuf, decoded: Decoded) {
        let frame = self.frame;
        let fit = self.fit_pending;
        let (zoom, pan, lights) = (self.zoom, self.pan, self.lights.clone());
        let resized =
            self.map(slot).map(RgbaImage::dimensions) != Some(decoded.albedo.dimensions());
        self.install(slot, path.clone(), decoded);
        if slot == Slot::Albedo
            && let Some(doc) = &self.albedo
        {
            self.frame = frame.min(doc.frames.len() - 1);
        }
        if !resized {
            // Keep the view exactly where the artist left it.
            self.fit_pending = fit;
            self.zoom = zoom;
            self.pan = pan;
            self.lights = lights;
        }
        self.reloads += 1;
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        self.status = format!("Reloaded {name} (#{})", self.reloads);
    }

    fn center_light(&mut self) {
        if let Some((w, h)) = self.size() {
            self.light_mut().pos = pos2(w as f32 * 0.5, h as f32 * 0.35);
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let mut drops: Vec<(Vec<PathBuf>, Option<Pos2>)> = Vec::new();
        while let Ok(event) = self.dnd_rx.try_recv() {
            match event {
                crate::DropEvent::Hover(pos) => {
                    self.dnd_hover = pos.map(|p| p.map(|(x, y)| pos2(x, y) / ctx.zoom_factor()));
                }
                crate::DropEvent::Drop(paths, (x, y)) => {
                    self.dnd_hover = None;
                    drops.push((paths, Some(pos2(x, y) / ctx.zoom_factor())));
                }
            }
        }
        let (dropped, hovering, pointer) = ctx.input(|i| {
            (
                i.raw
                    .dropped_files
                    .iter()
                    .map(|f| f.path().to_path_buf())
                    .collect::<Vec<_>>(),
                !i.raw.hovered_files.is_empty(),
                i.pointer.latest_pos(),
            )
        });
        if !dropped.is_empty() {
            drops.push((dropped, pointer));
        }
        if hovering {
            self.dnd_hover = Some(pointer);
        } else if self.dnd_hover.is_some() && !cfg!(target_os = "linux") {
            self.dnd_hover = None;
        }
        for (paths, pos) in drops {
            let target = self.card_at(pos);
            self.load_paths(paths, target);
        }
    }

    /// The texture card under `pos`, if any.
    fn card_at(&self, pos: Option<Pos2>) -> Option<Slot> {
        let p = pos?;
        Slot::ALL
            .into_iter()
            .find(|s| self.card_rects[s.index()].contains(p))
    }

    /// Load dropped or pasted files: the first into `target` if given, the rest by name.
    fn load_paths(&mut self, paths: Vec<PathBuf>, target: Option<Slot>) {
        for (n, path) in paths.into_iter().enumerate() {
            let slot = match target {
                Some(slot) if n == 0 => slot,
                _ if loader::is_aseprite(&path) => Slot::Albedo,
                _ => Slot::guess_from_name(&path),
            };
            self.request_load(slot, path, true);
        }
    }

    // ---------------------------------------------------------------- clipboard

    /// Ctrl+V (or Shift+Insert / the Paste key) pastes a file or an image into the card
    /// under the mouse, or into the Albedo. Text fields still get copy, cut and paste.
    fn handle_clipboard(&mut self, ctx: &egui::Context) {
        // Never call other `ctx` methods inside `ctx.input`: its lock is not re-entrant.
        let typing = ctx.egui_wants_keyboard_input();
        let (paste, copy, cut, pointer) = ctx.input(|i| {
            let mut paste = false;
            let mut copy = false;
            let mut cut = false;
            for e in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = e
                {
                    match key {
                        Key::V if modifiers.command && !modifiers.alt => paste = true,
                        Key::Insert if modifiers.shift => paste = true,
                        Key::Paste => paste = true,
                        Key::C if modifiers.command => copy = true,
                        Key::Insert if modifiers.command => copy = true,
                        Key::Copy => copy = true,
                        Key::X if modifiers.command => cut = true,
                        Key::Cut => cut = true,
                        _ => {}
                    }
                }
            }
            (paste, copy, cut, i.pointer.latest_pos())
        });

        // Answers to an earlier RequestPaste.
        if let Some(target) = self.paste_fallback.take() {
            let events = ctx.input(|i| i.events.clone());
            for e in events {
                match e {
                    egui::Event::Paste(text) => {
                        let files = crate::paste::parse_paths(&text);
                        if files.is_empty() {
                            self.status =
                                "Clipboard text is not a path to an image or Aseprite file.".into();
                        } else {
                            self.load_paths(files, target);
                        }
                    }
                    egui::Event::PasteImage(img) => {
                        let bytes: Vec<u8> = img
                            .pixels()
                            .iter()
                            .flat_map(|c| c.to_srgba_unmultiplied())
                            .collect();
                        let [w, h] = img.resolution();
                        match crate::paste::from_rgba(w, h, bytes) {
                            Some(img) => self.load_pasted_image(&img, target),
                            None => self.status = "Clipboard image is empty.".into(),
                        }
                    }
                    _ => {}
                }
            }
        }

        if typing {
            // Text fields: restore the shortcuts eframe no longer translates.
            if copy || cut {
                ctx.input_mut(|i| {
                    i.events.push(if cut {
                        egui::Event::Cut
                    } else {
                        egui::Event::Copy
                    })
                });
            }
            if paste {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            return;
        }
        if !paste || self.pending.is_some() {
            return;
        }
        let target = self.card_at(pointer);
        self.paste(ctx, target);
    }

    /// Load whatever the system clipboard holds into `target` (or by name / the Albedo).
    fn paste(&mut self, ctx: &egui::Context, target: Option<Slot>) {
        match crate::paste::read() {
            Some(crate::paste::Clip::Files(files)) => self.load_paths(files, target),
            Some(crate::paste::Clip::Image(img)) => self.load_pasted_image(&img, target),
            None => {
                // arboard could not read it (e.g. no data-control on this compositor);
                // let eframe's own clipboard backend try.
                self.paste_fallback = Some(target);
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                self.status = "Nothing to paste: copy an image, or a PNG/GIF/Aseprite file.".into();
            }
        }
    }

    fn load_pasted_image(&mut self, img: &RgbaImage, target: Option<Slot>) {
        match crate::paste::save_image(img) {
            Ok(path) => self.request_load(target.unwrap_or(Slot::Albedo), path, true),
            Err(e) => self.status = format!("Could not paste image: {e:#}"),
        }
    }

    // ---------------------------------------------------------------- rendering

    /// The light the sliders and the mouse control.
    fn light(&self) -> &PointLight {
        &self.lights[self.active.min(self.lights.len() - 1)]
    }

    fn light_mut(&mut self) -> &mut PointLight {
        let i = self.active.min(self.lights.len() - 1);
        &mut self.lights[i]
    }

    pub fn scene_lights(&self) -> Vec<Light> {
        self.lights.iter().map(|l| l.to_light()).collect()
    }

    /// Add a copy of the active light at `pos` and make it active.
    fn add_light(&mut self, pos: Pos2) {
        if self.lights.len() >= MAX_LIGHTS {
            self.status = format!("At most {MAX_LIGHTS} lights.");
            return;
        }
        let mut l = *self.light();
        l.pos = pos;
        self.lights.push(l);
        self.active = self.lights.len() - 1;
    }

    fn remove_light(&mut self, i: usize) {
        if self.lights.len() > 1 && i < self.lights.len() {
            self.lights.remove(i);
            if i < self.active {
                self.active -= 1;
            }
            self.active = self.active.min(self.lights.len() - 1);
            self.dragging_light = None;
        }
    }

    /// The image the canvas shows for `view`.
    pub fn render_view(&mut self, view: View) -> Option<RgbaImage> {
        let size = self.size()?;
        let hidden = self.hidden();
        let hide = |mut img: RgbaImage| {
            for (p, &h) in img.pixels_mut().zip(&hidden) {
                if h {
                    p[3] = 0;
                }
            }
            img
        };
        let alpha_of = |x: u32, y: u32, albedo: Option<&RgbaImage>| {
            albedo.map_or(255, |a| a.get_pixel(x, y)[3])
        };
        Some(match view {
            View::Final => {
                let field_ok = self
                    .normal_field
                    .as_ref()
                    .is_some_and(|(rev, frame, _)| *rev == self.revision && *frame == self.frame);
                if !field_ok {
                    self.normal_field = self
                        .map(Slot::Normal)
                        .map(|n| (self.revision, self.frame, NormalField::decode(n)));
                }
                let neutral;
                let albedo = match self.albedo_image() {
                    Some(a) => a,
                    None => {
                        neutral = RgbaImage::from_pixel(
                            size.0,
                            size.1,
                            image::Rgba([160, 160, 160, 255]),
                        );
                        &neutral
                    }
                };
                let normals = self.normal_field.as_ref().map(|(_, _, f)| f);
                let lights = self.scene_lights();
                lighting::shade(
                    albedo,
                    normals,
                    self.map(Slot::Mask),
                    &hidden,
                    &Scene {
                        model: self.falloff_model,
                        ambient: self.ambient / 100.0,
                        mask_strength: self.mask_strength / 100.0,
                        lights: &lights,
                    },
                )
            }
            View::Albedo => hide(self.albedo_image()?.clone()),
            View::Normal => {
                let albedo = self.albedo_image();
                let img = self.map(Slot::Normal).cloned().unwrap_or_else(|| {
                    RgbaImage::from_fn(size.0, size.1, |x, y| {
                        image::Rgba([128, 128, 255, alpha_of(x, y, albedo)])
                    })
                });
                hide(img)
            }
            View::Mask => {
                let albedo = self.albedo_image();
                let img = match self.map(Slot::Mask) {
                    Some(m) => RgbaImage::from_fn(m.width(), m.height(), |x, y| {
                        let p = m.get_pixel(x, y);
                        image::Rgba([p[0], p[0], p[0], p[3]])
                    }),
                    None => RgbaImage::from_fn(size.0, size.1, |x, y| {
                        image::Rgba([255, 255, 255, alpha_of(x, y, albedo)])
                    }),
                };
                hide(img)
            }
        })
    }

    fn displayed_view(&self) -> View {
        if let Some(g) = &self.generator
            && g.show_texture
        {
            return if g.slot == Slot::Normal {
                View::Normal
            } else {
                View::Mask
            };
        }
        if let Some(e) = &self.editor
            && e.show_texture
        {
            return if e.slot == Slot::Normal {
                View::Normal
            } else {
                View::Mask
            };
        }
        self.view
    }

    fn update_texture(&mut self, ctx: &egui::Context) {
        self.prepare_generated();
        let view = self.displayed_view();
        let light_key: Vec<u32> = if view == View::Final {
            let mut k = vec![
                self.falloff_model as u32,
                self.ambient.to_bits(),
                self.mask_strength.to_bits(),
            ];
            for l in &self.lights {
                k.extend([l.pos.x, l.pos.y, l.height, l.falloff, l.brightness].map(f32::to_bits));
                k.push(u32::from_le_bytes(l.color.to_array()));
            }
            k
        } else {
            Vec::new()
        };
        let key = (
            self.revision,
            view,
            light_key,
            self.frame,
            self.hide_bg,
            self.bg_color,
            self.texture.is_some(),
        );
        if self.rendered_key.as_ref() == Some(&key) {
            return;
        }
        self.rendered_key = Some(key);
        let Some(img) = self.render_view(view) else {
            self.texture = None;
            self.rendered_key = None;
            return;
        };
        let color = ColorImage::from_rgba_unmultiplied(
            [img.width() as usize, img.height() as usize],
            img.as_raw(),
        );
        match &mut self.texture {
            Some(t) if t.resolution() == color.resolution() => {
                t.set(color, TextureOptions::NEAREST)
            }
            _ => self.texture = Some(ctx.load_texture("canvas", color, TextureOptions::NEAREST)),
        }
    }

    fn export_slot(&mut self, slot: Slot) {
        let Some(img) = self.map(slot).cloned() else {
            return;
        };
        let stem = self
            .albedo
            .as_ref()
            .and_then(|d| d.path.as_ref())
            .and_then(|p| p.file_stem())
            .map_or("sprite".to_string(), |s| s.to_string_lossy().into_owned());
        let suffix = if slot == Slot::Normal {
            "Normal"
        } else {
            "Light-Mask"
        };
        self.save_png(&img, &format!("{stem}-{suffix}.png"));
    }

    fn export_final(&mut self) {
        if let Some(img) = self.render_view(View::Final) {
            let stem = self.albedo.as_ref().map_or("sprite".to_string(), |d| {
                Path::new(&d.name)
                    .file_stem()
                    .map_or(d.name.clone(), |s| s.to_string_lossy().into_owned())
            });
            self.save_png(&img, &format!("{stem}-Lit.png"));
        }
    }

    fn save_png(&mut self, img: &RgbaImage, name: &str) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("PNG", &["png"])
            .set_file_name(name);
        if let Some(dir) = self
            .albedo
            .as_ref()
            .and_then(|d| d.path.as_ref())
            .and_then(|p| p.parent())
        {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.save_file() {
            self.status = match img.save_with_format(&path, image::ImageFormat::Png) {
                Ok(()) => format!("Saved {}", path.display()),
                Err(e) => format!("Save failed: {e}"),
            };
        }
    }

    fn browse(&mut self, slot: Slot) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Images & Aseprite", &["png", "gif", "aseprite", "ase"])
            .add_filter("All files", &["*"]);
        if let Some(dir) = self
            .albedo
            .as_ref()
            .and_then(|d| d.path.as_ref())
            .and_then(|p| p.parent())
        {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.request_load(slot, path, true);
        }
    }

    // ---------------------------------------------------------------- UI

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if crate::icons::small(ui, crate::icons::Icon::Info, true)
                .on_hover_text("About")
                .clicked()
            {
                self.show_about = true;
            }
            ui.label(
                egui::RichText::new("Lunatic Sprites · Pixel Lighter")
                    .size(20.0)
                    .strong()
                    .color(theme::LOGO),
            );
            ui.label(
                egui::RichText::new(concat!("v ", env!("CARGO_PKG_VERSION")))
                    .color(theme::TEXT_MUTED),
            );
            if ui.small_button("Help").clicked() {
                self.show_help = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let watching: Vec<String> = Slot::ALL
                    .iter()
                    .filter_map(|s| self.watched_path(*s))
                    .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .collect();
                let text = if !self.watcher.is_available() {
                    format!(
                        "Automatic file refresh unavailable: {}",
                        self.watcher.error.as_deref().unwrap_or("unknown error")
                    )
                } else if watching.is_empty() {
                    "Drop a PNG or .aseprite file to start. Files reload automatically.".into()
                } else {
                    format!("Watching {}", watching.join(", "))
                };
                ui.label(egui::RichText::new(text).small().color(theme::TEXT_MUTED));
            });
        });
        ui.add_space(6.0);
        ui.separator();
    }

    fn texture_cards(&mut self, ui: &mut egui::Ui) {
        let mut action: Option<(Slot, &'static str)> = None;
        let width = (ui.available_width() - 24.0) / 3.0;
        ui.horizontal_top(|ui| {
            for slot in Slot::ALL {
                let hovered_drop = self.dnd_hover.is_some();
                let frame = egui::Frame::new()
                    .fill(theme::SURFACE)
                    .stroke(Stroke::new(
                        1.0,
                        if hovered_drop {
                            theme::ACCENT
                        } else {
                            theme::DIVIDER
                        },
                    ))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(10.0);
                let resp = frame.show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(width - 22.0);
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(slot.label()).strong())
                                .on_hover_text(match slot {
                                    Slot::Albedo => "Base color texture. PNG, GIF or Aseprite.",
                                    Slot::Normal => "Surface direction texture.",
                                    Slot::Mask => "Controls how much light each pixel receives.",
                                });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if let Some(m) = self.map(slot) {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} × {}",
                                                m.width(),
                                                m.height()
                                            ))
                                            .small()
                                            .color(theme::TEXT_MUTED),
                                        );
                                    }
                                    let name = self.map_name(slot).unwrap_or_else(|| "—".into());
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(name)
                                                .small()
                                                .color(theme::TEXT_SECONDARY),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                        });
                        ui.horizontal(|ui| {
                            if ui
                                .button("Browse")
                                .on_hover_text(format!("Browse or drop a {} file.", slot.label()))
                                .clicked()
                            {
                                action = Some((slot, "browse"));
                            }
                            let has = match slot {
                                Slot::Albedo => self.albedo.is_some(),
                                _ => self.source(slot).is_some(),
                            };
                            if ui.add_enabled(has, egui::Button::new("Remove")).clicked() {
                                action = Some((slot, "remove"));
                            }
                        });
                        if slot != Slot::Albedo {
                            ui.horizontal(|ui| {
                                let can_create = self.albedo.is_some();
                                if ui
                                    .add_enabled(can_create, egui::Button::new("Create"))
                                    .on_hover_text(format!(
                                        "Create a {} texture from the Albedo.",
                                        slot.label()
                                    ))
                                    .clicked()
                                {
                                    action = Some((slot, "create"));
                                }
                                let has_map = self.map(slot).is_some();
                                if ui
                                    .add_enabled(has_map, egui::Button::new("Modify"))
                                    .on_hover_text(format!(
                                        "Manually edit the {} texture.",
                                        slot.label()
                                    ))
                                    .clicked()
                                {
                                    action = Some((slot, "modify"));
                                }
                                if ui
                                    .add_enabled(has_map, egui::Button::new("Export"))
                                    .on_hover_text("Save this texture as a PNG file.")
                                    .clicked()
                                {
                                    action = Some((slot, "export"));
                                }
                            });
                        }
                    })
                });
                self.card_rects[slot.index()] = resp.response.rect;
            }
        });
        if let Some((slot, what)) = action {
            match what {
                "browse" => self.browse(slot),
                "remove" => self.clear(slot),
                "create" => self.open_generator(slot),
                "modify" => self.open_editor(slot),
                "export" => self.export_slot(slot),
                _ => {}
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("View").on_hover_text("Final (1) · Albedo (2) · Normal (3) · Light Mask (4)");
            egui::ComboBox::from_id_salt("view")
                .selected_text(self.view.label())
                .width(110.0)
                .show_ui(ui, |ui| {
                    for v in View::ALL {
                        ui.selectable_value(&mut self.view, v, v.label());
                    }
                });
            ui.separator();
            ui.label("Lighting").on_hover_text("Falloff model. Hover an option to see its formula.");
            egui::ComboBox::from_id_salt("falloff_model")
                .selected_text(self.falloff_model.label())
                .width(120.0)
                .show_ui(ui, |ui| {
                    for m in Falloff::ALL {
                        ui.selectable_value(&mut self.falloff_model, m, m.label())
                            .on_hover_text(
                                egui::RichText::new(format!("{}\n\n{}", m.origin(), m.formula()))
                                    .monospace(),
                            );
                    }
                })
                .response
                .on_hover_text(
                    egui::RichText::new(format!(
                        "{}\n\n{}",
                        self.falloff_model.origin(),
                        self.falloff_model.formula()
                    ))
                    .monospace(),
                );
            ui.separator();
            ui.label("Light Color").on_hover_text("Color of the selected light.");
            let mut color = self.light().color;
            if ui.color_edit_button_srgba(&mut color).changed() {
                self.light_mut().color = color;
            }
            ui.separator();
            ui.label("Light Cursor")
                .on_hover_text("Simple (7) · Advanced (8) · Off (9)");
            egui::ComboBox::from_id_salt("cursor")
                .selected_text(format!("{:?}", self.cursor_mode))
                .width(90.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.cursor_mode, CursorMode::Simple, "Simple");
                    ui.selectable_value(&mut self.cursor_mode, CursorMode::Advanced, "Advanced");
                    ui.selectable_value(&mut self.cursor_mode, CursorMode::Off, "Off");
                });
            ui.checkbox(&mut self.follow_mouse, "Follow Mouse")
                .on_hover_text("Makes the selected light follow your mouse. Press F to toggle. Otherwise click or drag to place it.");
            ui.separator();
            self.lights_ui(ui);
            ui.separator();
            ui.label("BG Color").on_hover_text("Color used to identify the background.");
            let before = (self.bg_color, self.hide_bg);
            ui.color_edit_button_srgb(&mut self.bg_color);
            if ui
                .add_enabled(self.albedo.is_some(), egui::Button::new("Detect BG"))
                .on_hover_text("Sample the most common color along the image border.")
                .clicked()
                && let Some(c) = self.albedo_image().and_then(lighting::detect_background)
            {
                self.bg_color = c;
                self.hide_bg = true;
            }
            ui.checkbox(&mut self.hide_bg, "Hide BG")
                .on_hover_text("Hide pixels matching the background color.");
            if before != (self.bg_color, self.hide_bg) {
                // Generated maps exclude the background from the silhouette.
                self.bump();
            }
        });
    }

    fn sliders(&mut self, ui: &mut egui::Ui) {
        let width = (ui.available_width() - 4.0 * 16.0) / 5.0;
        let mut l = *self.light();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            slider(
                ui,
                width,
                "Brightness",
                "Strength of the selected light. Shift+Drag on canvas.",
                &mut l.brightness,
                0.0..=25.0,
                DEFAULT_BRIGHTNESS,
                0.1,
                "",
            );
            slider(
                ui,
                width,
                "Falloff",
                "Distance over which the selected light fades. Ctrl+Drag on canvas.",
                &mut l.falloff,
                10.0..=200.0,
                DEFAULT_FALLOFF,
                1.0,
                " px",
            );
            slider(
                ui,
                width,
                "Height",
                "Height of the selected light above the surface. Alt+Drag on canvas.",
                &mut l.height,
                5.0..=200.0,
                DEFAULT_HEIGHT,
                1.0,
                " px",
            );
            slider(
                ui,
                width,
                "Ambient",
                "Uses albedo color to set ambient light intensity.",
                &mut self.ambient,
                0.0..=100.0,
                DEFAULT_AMBIENT,
                1.0,
                "%",
            );
            slider(
                ui,
                width,
                "Light Mask",
                "How strongly the Light Mask limits direct light.",
                &mut self.mask_strength,
                0.0..=100.0,
                DEFAULT_MASK,
                1.0,
                "%",
            );
        });
        *self.light_mut() = l;
    }

    /// Light list: select, add, remove, and the light tool toggle.
    fn lights_ui(&mut self, ui: &mut egui::Ui) {
        ui.label("Lights").on_hover_text(
            "Every light adds up. The selected light follows the sliders, Light Color and the mouse.",
        );
        let mut select = None;
        for (i, l) in self.lights.iter().enumerate() {
            let selected = i == self.active;
            let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
            let p = ui.painter();
            if selected {
                p.rect_stroke(
                    rect,
                    CornerRadius::same(4),
                    Stroke::new(1.5, theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
            } else if resp.hovered() {
                p.rect_filled(rect, CornerRadius::same(4), Color32::from_white_alpha(20));
            }
            p.circle(
                rect.center(),
                6.0,
                l.color,
                Stroke::new(1.0, Color32::from_black_alpha(200)),
            );
            p.text(
                rect.right_bottom() - vec2(1.0, 0.0),
                Align2::RIGHT_BOTTOM,
                format!("{}", i + 1),
                FontId::monospace(9.0),
                theme::TEXT_SECONDARY,
            );
            let resp = resp.on_hover_text(format!(
                "Light {} · ×{:.1} · falloff {:.0} · height {:.0}\nClick to select, right-click to remove.",
                i + 1,
                l.brightness,
                l.falloff,
                l.height
            ));
            if resp.clicked() {
                select = Some((i, false));
            } else if resp.secondary_clicked() {
                select = Some((i, true));
            }
        }
        match select {
            Some((i, false)) => self.active = i,
            Some((i, true)) => self.remove_light(i),
            None => {}
        }
        if crate::icons::button(ui, crate::icons::Icon::Plus, crate::icons::square(ui), self.lights.len() < MAX_LIGHTS)
            .on_hover_text("Add a light (a copy of the selected one). Or use the Light Tool (L) and click the canvas.")
            .clicked()
        {
            let pos = self.light().pos + vec2(8.0, 8.0);
            self.add_light(pos);
        }
        if crate::icons::button(
            ui,
            crate::icons::Icon::Minus,
            crate::icons::square(ui),
            self.lights.len() > 1,
        )
        .on_hover_text("Remove the selected light (Delete).")
        .clicked()
        {
            self.remove_light(self.active);
        }
        ui.toggle_value(&mut self.light_tool, "Light Tool").on_hover_text(
            "L: click the canvas to add a light, drag a light to move it, right-click a light to remove it.",
        );
    }

    fn status_line(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some((w, h)) = self.size() {
                ui.label(egui::RichText::new(format!("{w} × {h}")).color(theme::TEXT_SECONDARY));
            }
            for slot in Slot::ALL {
                let on = self.map(slot).is_some();
                let text = egui::RichText::new(match slot {
                    Slot::Albedo => "Albedo",
                    Slot::Normal => "Normal Map",
                    Slot::Mask => "Light Mask",
                })
                .small();
                ui.label(if on {
                    text.color(theme::ACCENT)
                } else {
                    text.color(theme::TEXT_DISABLED).strikethrough()
                });
            }
            if let Some(doc) = &self.albedo
                && doc.frames.len() > 1
            {
                let count = doc.frames.len();
                ui.separator();
                ui.label("Frame");
                let mut f = self.frame + 1;
                if ui
                    .add(egui::DragValue::new(&mut f).range(1..=count))
                    .changed()
                {
                    self.frame = f - 1;
                }
                ui.label(format!("/ {count}"));
                let icon = if self.playing {
                    crate::icons::Icon::Pause
                } else {
                    crate::icons::Icon::Play
                };
                if crate::icons::button(ui, icon, crate::icons::square(ui), true)
                    .on_hover_text("Play / pause the animation (P)")
                    .clicked()
                {
                    self.playing = !self.playing;
                    self.frame_started = Instant::now();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&self.status)
                            .small()
                            .color(theme::TEXT_MUTED),
                    )
                    .truncate(),
                );
            });
        });
    }

    fn advance_animation(&mut self, ctx: &egui::Context) {
        let Some(doc) = &self.albedo else { return };
        if !self.playing || doc.frames.len() < 2 {
            return;
        }
        let dur = Duration::from_millis(u64::from(
            doc.durations[self.frame.min(doc.durations.len() - 1)],
        ));
        let elapsed = self.frame_started.elapsed();
        if elapsed >= dur {
            self.frame = (self.frame + 1) % doc.frames.len();
            self.frame_started = Instant::now();
            ctx.request_repaint_after(Duration::from_millis(u64::from(doc.durations[self.frame])));
        } else {
            ctx.request_repaint_after(dur - elapsed);
        }
    }

    fn stage(&mut self, ui: &mut egui::Ui) {
        let zoom_bar_h = 30.0;
        let avail = ui.available_rect_before_wrap();
        let canvas = Rect::from_min_max(
            avail.min,
            pos2(
                avail.max.x,
                (avail.max.y - zoom_bar_h - 6.0).max(avail.min.y + 120.0),
            ),
        );
        self.last_canvas = canvas;
        let response = ui.allocate_rect(canvas, Sense::click_and_drag());
        let painter = ui.painter_at(canvas);
        checkerboard(&painter, canvas);

        if self.fit_pending {
            self.fit();
        }

        let to_screen = |zoom: f32, pan: Vec2, p: Pos2| canvas.min + pan + p.to_vec2() * zoom;
        let to_image = |zoom: f32, pan: Vec2, s: Pos2| ((s - canvas.min - pan) / zoom).to_pos2();

        // --- input
        let (mods, scroll, zoom_delta, space, middle_down, hover) = ui.input(|i| {
            (
                i.modifiers,
                i.smooth_scroll_delta,
                i.zoom_delta(),
                i.key_down(Key::Space),
                i.pointer.middle_down(),
                i.pointer.hover_pos(),
            )
        });
        let over_canvas = hover.is_some_and(|p| canvas.contains(p)) && response.hovered();
        if over_canvas {
            if zoom_delta != 1.0
                && let Some(p) = hover
            {
                self.zoom_at(p, self.zoom * zoom_delta);
            } else if scroll != Vec2::ZERO {
                self.pan += scroll;
            }
        }
        let panning = (space || middle_down) && (response.dragged() || middle_down);
        if panning && over_canvas {
            self.pan += ui.input(|i| i.pointer.delta());
        }
        self.drag_hint = None;
        let editor_active = self.editor.is_some();
        if !panning && editor_active {
            let (zoom, pan) = (self.zoom, self.pan);
            let img_pos = hover.map(|p| to_image(zoom, pan, p));
            self.editor_canvas_input(ui, &response, img_pos, mods);
        } else if !panning {
            let dx = response.drag_delta().x;
            if response.dragged_by(egui::PointerButton::Primary)
                && (mods.shift || mods.command || mods.alt)
            {
                let l = self.light_mut();
                let hint = if mods.shift {
                    l.brightness = (l.brightness + dx * 0.05).clamp(0.0, 25.0);
                    format!("Brightness {:.1}", l.brightness)
                } else if mods.command {
                    l.falloff = (l.falloff + dx * 0.5).clamp(10.0, 2000.0);
                    format!("Falloff {:.0} px", l.falloff)
                } else {
                    l.height = (l.height + dx * 0.5).clamp(5.0, 2000.0);
                    format!("Height {:.0} px", l.height)
                };
                self.drag_hint = Some(hint);
            } else if self.light_tool {
                let (zoom, pan) = (self.zoom, self.pan);
                self.light_tool_input(
                    &response,
                    hover.filter(|_| over_canvas),
                    |s| to_screen(zoom, pan, s),
                    |p| to_image(zoom, pan, p),
                );
            } else if let Some(p) = hover.filter(|_| over_canvas) {
                let place = self.follow_mouse
                    || response.is_pointer_button_down_on()
                        && ui.input(|i| i.pointer.primary_down());
                if place {
                    let pos = to_image(self.zoom, self.pan, p);
                    self.light_mut().pos = pos;
                }
            }
        }
        let cursor = if panning || space {
            egui::CursorIcon::Grabbing
        } else if self.light_tool {
            if self.dragging_light.is_some() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Crosshair
            }
        } else if editor_active || self.follow_mouse || self.cursor_mode == CursorMode::Off {
            egui::CursorIcon::Crosshair
        } else {
            egui::CursorIcon::PointingHand
        };
        if over_canvas {
            ui.ctx().set_cursor_icon(cursor);
        }

        // --- draw
        if let (Some(tex), Some((w, h))) = (&self.texture, self.size()) {
            let rect = Rect::from_min_size(
                to_screen(self.zoom, self.pan, Pos2::ZERO),
                vec2(w as f32, h as f32) * self.zoom,
            );
            painter.image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            if let Some(editor) = &self.editor {
                editor.paint_overlay(&painter, rect, self.zoom);
            }
            if self.editor.is_none() {
                for (i, l) in self.lights.iter().enumerate() {
                    if i != self.active {
                        self.paint_light_marker(
                            &painter,
                            to_screen(self.zoom, self.pan, l.pos),
                            i,
                            l,
                        );
                    }
                }
                self.paint_light_cursor(&painter, to_screen(self.zoom, self.pan, self.light().pos));
            }
        } else {
            painter.text(
                canvas.center(),
                Align2::CENTER_CENTER,
                "Drop a PNG, GIF or .aseprite file here\n(or onto a texture card above)",
                FontId::proportional(18.0),
                theme::TEXT_SECONDARY,
            );
        }
        if let Some(hint) = &self.drag_hint
            && let Some(p) = hover
        {
            painter.text(
                p + vec2(14.0, -14.0),
                Align2::LEFT_BOTTOM,
                hint,
                FontId::monospace(13.0),
                Color32::WHITE,
            );
        }
        if self.dnd_hover.is_some() {
            painter.rect_stroke(
                canvas.shrink(2.0),
                CornerRadius::same(7),
                Stroke::new(2.0, theme::ACCENT),
                egui::StrokeKind::Inside,
            );
        }

        // Export button over the canvas.
        let export_rect = Rect::from_min_size(
            pos2(canvas.max.x - 40.0, canvas.min.y + 8.0),
            vec2(32.0, 28.0),
        );
        if ui
            .put(export_rect, |ui: &mut egui::Ui| {
                crate::icons::button(ui, crate::icons::Icon::Download, export_rect.size(), true)
            })
            .on_hover_text("Save Final lighting as a PNG file.")
            .clicked()
        {
            self.export_final();
        }

        // --- zoom bar
        let bar = Rect::from_min_max(
            pos2(canvas.min.x, canvas.max.y + 6.0),
            pos2(canvas.max.x, canvas.max.y + 6.0 + zoom_bar_h),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
            ui.horizontal_centered(|ui| {
                ui.label("Zoom");
                if crate::icons::button(
                    ui,
                    crate::icons::Icon::Minus,
                    crate::icons::square(ui),
                    true,
                )
                .on_hover_text("Zoom out")
                .clicked()
                {
                    self.zoom_at(canvas.center(), self.zoom / 1.25);
                }
                let mut pct = self.zoom * 100.0;
                ui.spacing_mut().slider_width = (bar.width() - 330.0).max(80.0);
                if ui
                    .add(
                        egui::Slider::new(&mut pct, 10.0..=6400.0)
                            .logarithmic(true)
                            .show_value(false),
                    )
                    .changed()
                {
                    self.zoom_at(canvas.center(), pct / 100.0);
                }
                if crate::icons::button(
                    ui,
                    crate::icons::Icon::Plus,
                    crate::icons::square(ui),
                    true,
                )
                .on_hover_text("Zoom in")
                .clicked()
                {
                    self.zoom_at(canvas.center(), self.zoom * 1.25);
                }
                let mut pct = (self.zoom * 100.0).round();
                if ui
                    .add(
                        egui::DragValue::new(&mut pct)
                            .range(10.0..=6400.0)
                            .suffix(" %"),
                    )
                    .changed()
                {
                    self.zoom_at(canvas.center(), pct / 100.0);
                }
                if ui
                    .button("Fit")
                    .on_hover_text("Fit the whole image inside the canvas.")
                    .clicked()
                {
                    self.fit();
                }
                if ui
                    .button("1:1")
                    .on_hover_text("Integer zoom closest to Fit for crisp pixels.")
                    .clicked()
                {
                    self.fit();
                    let z = self.zoom.floor().max(1.0);
                    self.zoom_at(canvas.center(), z);
                }
            });
        });
    }

    fn zoom_at(&mut self, anchor: Pos2, new_zoom: f32) {
        let new_zoom = new_zoom.clamp(0.1, 64.0);
        let canvas = self.last_canvas;
        let img = (anchor - canvas.min - self.pan) / self.zoom;
        self.zoom = new_zoom;
        self.pan = anchor - canvas.min - img * new_zoom;
    }

    fn fit(&mut self) {
        let canvas = self.last_canvas;
        let Some((w, h)) = self.size() else { return };
        if !canvas.is_positive() {
            return;
        }
        self.fit_pending = false;
        self.zoom = ((canvas.width() - 16.0) / w as f32)
            .min((canvas.height() - 16.0) / h as f32)
            .clamp(0.1, 64.0);
        self.pan = (canvas.size() - vec2(w as f32, h as f32) * self.zoom) * 0.5;
    }

    /// Screen distance within which a click picks a light marker.
    const LIGHT_PICK_RADIUS: f32 = 11.0;

    /// The light whose marker is under `screen`, nearest first.
    fn light_at(&self, screen: Pos2, to_screen: impl Fn(Pos2) -> Pos2) -> Option<usize> {
        self.lights
            .iter()
            .enumerate()
            .map(|(i, l)| (i, to_screen(l.pos).distance(screen)))
            .filter(|&(_, d)| d <= Self::LIGHT_PICK_RADIUS)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    fn light_tool_input(
        &mut self,
        response: &egui::Response,
        hover: Option<Pos2>,
        to_screen: impl Fn(Pos2) -> Pos2,
        to_image: impl Fn(Pos2) -> Pos2,
    ) {
        if response.drag_started_by(egui::PointerButton::Primary)
            && let Some(p) = response.interact_pointer_pos()
            && let Some(i) = self.light_at(p, &to_screen)
        {
            self.active = i;
            self.dragging_light = Some(i);
        }
        if let Some(i) = self.dragging_light {
            if response.dragged_by(egui::PointerButton::Primary)
                && let Some(p) = hover.or(response.interact_pointer_pos())
                && let Some(l) = self.lights.get_mut(i)
            {
                l.pos = to_image(p);
            }
            if response.drag_stopped() {
                self.dragging_light = None;
            }
            return;
        }
        let Some(p) = response.interact_pointer_pos() else {
            return;
        };
        if response.clicked_by(egui::PointerButton::Primary) {
            match self.light_at(p, &to_screen) {
                Some(i) => self.active = i,
                None => self.add_light(to_image(p)),
            }
        } else if response.secondary_clicked()
            && let Some(i) = self.light_at(p, &to_screen)
        {
            self.remove_light(i);
        }
    }

    /// A light that is not selected: a small dot in its colour with its number.
    fn paint_light_marker(&self, painter: &egui::Painter, center: Pos2, i: usize, l: &PointLight) {
        if self.cursor_mode == CursorMode::Off && !self.light_tool {
            return;
        }
        let outline = Stroke::new(1.5, Color32::from_black_alpha(200));
        if self.light_tool {
            let reach = self.falloff_model.reach(l.falloff, l.height) * self.zoom;
            if reach > 1.0 {
                painter.circle_stroke(
                    center,
                    reach,
                    Stroke::new(1.0, l.color.gamma_multiply(0.35)),
                );
            }
        }
        painter.circle(center, 4.5, l.color, outline);
        painter.text(
            center + vec2(7.0, -7.0),
            Align2::LEFT_BOTTOM,
            format!("{}", i + 1),
            FontId::monospace(10.0),
            Color32::from_white_alpha(190),
        );
    }

    fn paint_light_cursor(&self, painter: &egui::Painter, center: Pos2) {
        let light = *self.light();
        let color = light.color;
        let outline = Stroke::new(1.5, Color32::from_black_alpha(200));
        match self.cursor_mode {
            CursorMode::Off => {}
            CursorMode::Simple => {
                painter.circle(center, 6.0, color, outline);
                painter.circle_stroke(
                    center,
                    9.0,
                    Stroke::new(1.0, Color32::from_white_alpha(140)),
                );
            }
            CursorMode::Advanced => {
                let z = self.zoom;
                // Lunatic/Linear: where light reaches zero. Inverse square: where it halves.
                let reach = self.falloff_model.reach(light.falloff, light.height) * z;
                if reach > 1.0 {
                    let pts: Vec<Pos2> = (0..=96)
                        .map(|i| {
                            let a = i as f32 / 96.0 * std::f32::consts::TAU;
                            center + vec2(a.cos(), a.sin()) * reach
                        })
                        .collect();
                    painter.extend(Shape::dashed_line(
                        &pts,
                        Stroke::new(1.0, color.gamma_multiply(0.8)),
                        6.0,
                        5.0,
                    ));
                }
                // Height ring: radius equal to the light's elevation (45° incidence).
                painter.circle_stroke(
                    center,
                    light.height * z,
                    Stroke::new(1.0, Color32::from_white_alpha(70)),
                );
                painter.line_segment(
                    [center - vec2(12.0, 0.0), center + vec2(12.0, 0.0)],
                    outline,
                );
                painter.line_segment(
                    [center - vec2(0.0, 12.0), center + vec2(0.0, 12.0)],
                    outline,
                );
                painter.circle(center, 5.5, color, outline);
                painter.text(
                    center + vec2(10.0, 10.0),
                    Align2::LEFT_TOP,
                    if self.lights.len() > 1 {
                        format!(
                            "#{} · h {:.0} · f {:.0} · ×{:.1}",
                            self.active + 1,
                            light.height,
                            light.falloff,
                            light.brightness
                        )
                    } else {
                        format!(
                            "h {:.0} · f {:.0} · ×{:.1}",
                            light.height, light.falloff, light.brightness
                        )
                    },
                    FontId::monospace(11.0),
                    Color32::from_white_alpha(200),
                );
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.generator.is_some() || self.pending.is_some() {
            return;
        }
        ctx.input(|i| {
            if i.modifiers.any() {
                return;
            }
            let views = [
                (Key::Num1, View::Final),
                (Key::Num2, View::Albedo),
                (Key::Num3, View::Normal),
                (Key::Num4, View::Mask),
            ];
            for (k, v) in views {
                if i.key_pressed(k) {
                    self.view = v;
                }
            }
            for (k, m) in [
                (Key::Num7, CursorMode::Simple),
                (Key::Num8, CursorMode::Advanced),
                (Key::Num9, CursorMode::Off),
            ] {
                if i.key_pressed(k) {
                    self.cursor_mode = m;
                }
            }
            if self.editor.is_none() && i.key_pressed(Key::F) {
                self.follow_mouse = !self.follow_mouse;
            }
            if self.editor.is_none() && i.key_pressed(Key::L) {
                self.light_tool = !self.light_tool;
            }
            if self.editor.is_none()
                && (i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace))
            {
                self.remove_light(self.active);
            }
            if i.key_pressed(Key::P) {
                self.playing = !self.playing;
                self.frame_started = Instant::now();
            }
        });
    }

    // ---------------------------------------------------------------- dialogs

    fn open_generator(&mut self, slot: Slot) {
        let backup = self.source(slot).cloned();
        let (normal, mask) = match &backup {
            Some(MapSource::Normal(p)) => (p.clone(), MaskParams::default()),
            Some(MapSource::Mask(p)) => (NormalParams::default(), p.clone()),
            _ => (NormalParams::default(), MaskParams::default()),
        };
        self.editor = None;
        self.generator = Some(GeneratorDialog {
            slot,
            normal,
            mask,
            backup,
            applied: None,
            show_texture: true,
            status: String::new(),
        });
    }

    fn generator_ui(&mut self, ctx: &egui::Context) {
        let Some(mut g) = self.generator.take() else {
            return;
        };
        let mut close: Option<bool> = None; // Some(true) = apply
        let title = if g.slot == Slot::Normal {
            "Create Normal Map"
        } else {
            "Create Light Mask"
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::RIGHT_TOP).default_pos(self.last_canvas.right_top() + vec2(-12.0, 48.0))
            .show(ctx, |ui| {
                ui.set_width(300.0);
                if g.slot == Slot::Normal {
                    let p = &mut g.normal;
                    ui.horizontal(|ui| {
                        ui.label("Algorithm").on_hover_text("How surface directions are estimated from the albedo.");
                        for algorithm in Algorithm::ALL {
                            if ui
                                .selectable_label(p.algorithm == algorithm, algorithm.label())
                                .on_hover_text(algorithm.tooltip())
                                .clicked()
                            {
                                p.algorithm = algorithm;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Preset").on_hover_text("Starting point for the selected subject type.");
                        egui::ComboBox::from_id_salt("preset").selected_text(p.preset.label()).show_ui(ui, |ui| {
                            for preset in Preset::ALL {
                                if ui.selectable_label(p.preset == preset, preset.label()).clicked() {
                                    *p = NormalParams {
                                        algorithm: p.algorithm,
                                        frame_w: p.frame_w,
                                        frame_h: p.frame_h,
                                        directx: p.directx,
                                        invert_x: p.invert_x,
                                        ..NormalParams::from_preset(preset)
                                    };
                                }
                            }
                        });
                    });
                    egui::Grid::new("normal-grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        if p.algorithm == Algorithm::Moonfell {
                            let m = &mut p.moonfell;
                            row(ui, "Shape Strength", "Scale of the estimated height slopes (%).", &mut m.shape_strength, 0.0..=200.0, 1.0);
                            row(ui, "Normal Strength", "Tilt of every final direction (%).", &mut m.normal_strength, 0.0..=300.0, 1.0);
                            let mut edge = m.edge_width as f32;
                            row(ui, "Edge Width", "Smoothing passes over the height field. Low values keep thin edges sharp.", &mut edge, 0.0..=6.0, 1.0);
                            m.edge_width = edge as u32;
                            row(ui, "Facet Splitting", "How readily large color clusters split into several facets.", &mut m.facets, 0.0..=100.0, 1.0);
                            ui.label("Merge Outlines").on_hover_text("Give dark outlines the direction of the surface beside them.");
                            ui.checkbox(&mut m.merge_outlines, "");
                            ui.end_row();
                        } else {
                        row(ui, "Normal Strength", "Overall strength of the map.", &mut p.normal_strength, 0.0..=8.0, 0.05);
                        row(ui, "Shape Strength", "Silhouette volume: how domed the sprite's outline is.", &mut p.shape_strength, 0.0..=8.0, 0.05);
                        row(ui, "Shape Radius", "Distance (px) over which the silhouette slope falls off.", &mut p.shape_radius, 0.5..=64.0, 0.1);
                        row(ui, "Edge Width", "Smoothing (px) of the silhouette. Low values keep thin edges sharp.", &mut p.shape_softness, 0.0..=8.0, 0.05);
                        row(ui, "Detail Strength", "Relief from painted shading.", &mut p.detail_strength, 0.0..=8.0, 0.1);
                        row(ui, "Detail Scale", "Shading smoothing (px).", &mut p.detail_scale, 0.6..=8.0, 0.05);
                        }
                        ui.label("Frame Cells").on_hover_text("Process each W×H cell of a sprite sheet separately (0 = whole image).");
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut p.frame_w).range(0..=4096).prefix("W "));
                            ui.add(egui::DragValue::new(&mut p.frame_h).range(0..=4096).prefix("H "));
                        });
                        ui.end_row();
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut p.directx, "DirectX (flip green)");
                        ui.checkbox(&mut p.invert_x, "Invert X");
                    });
                } else {
                    let p = &mut g.mask;
                    egui::Grid::new("mask-grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        row(ui, "Shading Strength", "How much albedo brightness drives light reception.", &mut p.shading, 0.0..=1.0, 0.01);
                        let mut floor = f32::from(p.floor);
                        row(ui, "Darkest Value", "Minimum light reception (0–255).", &mut floor, 0.0..=255.0, 1.0);
                        p.floor = floor as u8;
                        let mut ceil = f32::from(p.ceiling);
                        row(ui, "Lightest Value", "Cap on light reception (0–255).", &mut ceil, 0.0..=255.0, 1.0);
                        p.ceiling = ceil as u8;
                        row(ui, "Cavity Darkening", "Reduce reception of pixels darker than their surroundings.", &mut p.cavity, 0.0..=1.0, 0.01);
                    });
                }
                ui.separator();
                ui.checkbox(&mut g.show_texture, "Show Texture")
                    .on_hover_text("Show the map being created. Uncheck to see the main View (e.g. Final lighting).");
                if !g.status.is_empty() {
                    ui.label(egui::RichText::new(&g.status).small().color(theme::TEXT_MUTED));
                }
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        close = Some(false);
                    }
                    if ui.button("Apply").on_hover_text("Apply changes (Enter)").clicked()
                        || ui.input(|i| i.key_pressed(Key::Enter))
                    {
                        close = Some(true);
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            close = Some(false);
        }
        // Live preview: regenerate whenever parameters change.
        let current = (g.normal.clone(), g.mask.clone());
        if g.applied.as_ref() != Some(&current) {
            let started = Instant::now();
            *self.source_mut(g.slot) = Some(if g.slot == Slot::Normal {
                MapSource::Normal(g.normal.clone())
            } else {
                MapSource::Mask(g.mask.clone())
            });
            self.bump();
            self.prepare_generated();
            g.status = format!(
                "Generated in {:.0} ms",
                started.elapsed().as_secs_f32() * 1000.0
            );
            g.applied = Some(current);
        }
        match close {
            Some(true) => self.status = format!("{} created", g.slot.label()),
            Some(false) => {
                *self.source_mut(g.slot) = g.backup.take();
                self.bump();
            }
            None => self.generator = Some(g),
        }
    }

    fn mismatch_ui(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending else { return };
        let mut choice = None;
        let name = pending
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        egui::Modal::new(egui::Id::unique("mismatch")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading("New Image Detected");
            ui.label(format!(
                "{name}'s dimensions do not match the existing maps."
            ));
            ui.label("Loading this image will clear previous maps.");
            ui.horizontal(|ui| {
                if ui.button("Continue").clicked() {
                    choice = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(false);
                }
            });
        });
        if let Some(go) = choice {
            let p = self.pending.take().unwrap();
            if go {
                self.request_load(p.slot, p.path, false);
            }
        }
    }

    fn about_ui(&mut self, ctx: &egui::Context) {
        egui::Window::new("About").open(&mut self.show_about).collapsible(false).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label("A desktop lighting preview for pixel art: load an albedo, a normal map and a light mask, then move a point light over the sprite to test how it reads under dynamic light.");
            ui.add_space(4.0);
            ui.label("Normal maps are created with spritefusion-sprite-normals (silhouette distance field + Oklab-lightness relief, per connected island). Aseprite files are watched: save in Aseprite and the preview updates immediately, regenerating any created maps.");
            ui.add_space(4.0);
            ui.label("Aseprite layers (or groups) whose names contain \"normal\" or \"mask\" are used as the Normal and Light Mask maps, even while hidden.");
            ui.add_space(4.0);
            ui.label(egui::RichText::new("UI and lighting workflow modeled on Pixel Art Lighter by Red Hat Sprite (MIT).").small().color(theme::TEXT_MUTED));
        });
        egui::Window::new("Help").open(&mut self.show_help).collapsible(false).show(ctx, |ui| {
            ui.set_max_width(460.0);
            for (k, v) in [
                ("Load", "Drop files on the window or a texture card, or Browse. Names containing \"normal\"/\"_n\" or \"mask\" go to those slots."),
                ("Paste", "Ctrl+V pastes a copied file or image into the card under the mouse, or the Albedo."),
                ("Light", "Move the selected light with the mouse (Follow Mouse, F) or click/drag to place it."),
                ("L", "Light Tool: click to add a light, drag one to move it, right-click to remove it. Delete removes the selected light."),
                ("Lighting", "Falloff model: Lunatic, Inverse square (Moonfell), Linear (Godot). Hover for the formula."),
                ("Shift / Ctrl / Alt + drag", "Brightness / Falloff / Height of the selected light."),
                ("Zoom & pan", "Ctrl+wheel or pinch zooms at the cursor; wheel, Space+drag or middle drag pans."),
                ("1–4", "View: Final, Albedo, Normal, Light Mask."),
                ("7–9", "Light cursor: Simple, Advanced, Off."),
                ("P", "Play/pause animated Aseprite files."),
                ("Modify", "W wand, B pencil, M marquee; Shift adds, Alt removes; Ctrl+Z / Ctrl+Shift+Z undo/redo; Ctrl+D clears."),
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(k).strong().color(theme::ACCENT));
                    ui.label(v);
                });
            }
        });
    }

    // ---------------------------------------------------------------- editor glue

    fn open_editor(&mut self, slot: Slot) {
        let Some(map) = self.map(slot).cloned() else {
            return;
        };
        let name = self.map_name(slot).unwrap_or_default();
        let backup = self.source(slot).cloned();
        self.generator = None;
        self.editor = Some(Editor::new(slot, map, name, backup));
    }

    /// Write the editor's working image back into the slot.
    pub fn editor_commit_preview(&mut self) {
        let Some(e) = &self.editor else { return };
        let (slot, image, name) = (e.slot, e.image.clone(), e.name.clone());
        let old = self.watched_path(slot).map(Path::to_path_buf);
        let name = if name.ends_with("(edited)") {
            name
        } else {
            format!("{name} (edited)")
        };
        *self.source_mut(slot) = Some(MapSource::Edited { image, name });
        self.set_watch(old, None);
        self.bump();
    }

    fn editor_canvas_input(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        img_pos: Option<Pos2>,
        mods: egui::Modifiers,
    ) {
        let albedo = self.albedo_image().cloned();
        let hidden = self.hidden();
        let normal = self.map(Slot::Normal).cloned();
        let mask = self.map(Slot::Mask).cloned();
        let Some(editor) = &mut self.editor else {
            return;
        };
        editor.canvas_input(
            ui,
            response,
            img_pos,
            mods,
            albedo.as_ref(),
            normal.as_ref(),
            mask.as_ref(),
            &hidden,
        );
    }

    fn editor_ui(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.editor.take() else {
            return;
        };
        let outcome = editor.window(ctx, self.last_canvas);
        editor.take_merge_request(self.albedo_image());
        match outcome {
            crate::editor::Outcome::Open { changed } => {
                self.editor = Some(editor);
                if changed {
                    self.editor_commit_preview();
                }
            }
            crate::editor::Outcome::Apply => {
                self.editor = Some(editor);
                self.editor_commit_preview();
                self.editor = None;
                self.status = "Modifications applied".into();
            }
            crate::editor::Outcome::Cancel => {
                *self.source_mut(editor.slot) = editor.backup.take();
                if let Some(MapSource::File { path, .. }) = self.source(editor.slot) {
                    let p = path.clone();
                    self.watcher.watch(&p);
                }
                self.bump();
            }
        }
    }
}

/// Environment-driven hooks for scripted checks and documentation screenshots:
/// - `LUNATIC_CREATE=normal,mask` creates those maps from the albedo after loading.
/// - `LUNATIC_OPEN=create-normal|create-mask|modify-normal|modify-mask|about|help`.
/// - `LUNATIC_VIEW=final|albedo|normal|mask`, `LUNATIC_LIGHT=x,y` (image pixels).
/// - `LUNATIC_LIGHTS=x,y;x,y` adds lights, `LUNATIC_FALLOFF=lunatic|moonfell|godot`,
///   `LUNATIC_LIGHT_TOOL=1` turns the light tool on, `LUNATIC_PASTE=1` pastes the clipboard.
/// - `LUNATIC_SCREENSHOT=out.png` saves the window after `LUNATIC_SCREENSHOT_FRAMES`
///   (default 20) frames and `LUNATIC_SCREENSHOT_AFTER_LOADS` (default 0) file loads, then exits unless `LUNATIC_KEEP_OPEN` is set.
#[derive(Default)]
struct Automation {
    frames: u32,
    create: Vec<Slot>,
    screenshot: Option<PathBuf>,
    shot_after: u32,
    after_loads: u32,
    keep_open: bool,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    requested: bool,
}

impl Automation {
    fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let create = var("LUNATIC_CREATE")
            .map(|v| {
                v.split(',')
                    .filter_map(|s| match s.trim() {
                        "normal" => Some(Slot::Normal),
                        "mask" => Some(Slot::Mask),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            create,
            screenshot: var("LUNATIC_SCREENSHOT").map(PathBuf::from),
            after_loads: var("LUNATIC_SCREENSHOT_AFTER_LOADS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            shot_after: var("LUNATIC_SCREENSHOT_FRAMES")
                .and_then(|v| v.parse().ok())
                .unwrap_or(20),
            keep_open: var("LUNATIC_KEEP_OPEN").is_some(),
            ..Self::default()
        }
    }
}

impl App {
    fn run_automation(&mut self, ctx: &egui::Context) {
        let a = &mut self.automation;
        a.frames += 1;
        if a.frames == 2 {
            let var = |k: &str| std::env::var(k).ok();
            if let Some(v) = var("LUNATIC_VIEW") {
                self.view = match v.as_str() {
                    "albedo" => View::Albedo,
                    "normal" => View::Normal,
                    "mask" => View::Mask,
                    _ => View::Final,
                };
            }
            if let Some((x, y)) = var("LUNATIC_LIGHT").and_then(|v| {
                let (x, y) = v.split_once(',')?;
                Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
            }) {
                self.light_mut().pos = pos2(x, y);
                self.follow_mouse = false;
            }
            // LUNATIC_LIGHTS="x,y;x,y;…" adds more lights (copies of the first).
            if let Some(v) = var("LUNATIC_LIGHTS") {
                for pair in v.split(';') {
                    if let Some((x, y)) = pair.split_once(',')
                        && let (Ok(x), Ok(y)) = (x.trim().parse(), y.trim().parse())
                    {
                        self.add_light(pos2(x, y));
                    }
                }
                self.follow_mouse = false;
            }
            if let Some(m) = var("LUNATIC_FALLOFF").and_then(|v| Falloff::from_name(&v)) {
                self.falloff_model = m;
            }
            if var("LUNATIC_LIGHT_TOOL").is_some() {
                self.light_tool = true;
            }
            if var("LUNATIC_PASTE").is_some() {
                self.paste(ctx, None);
            }
            let algorithm = var("LUNATIC_ALGORITHM").and_then(|v| Algorithm::from_name(&v));
            let normal_params = || NormalParams {
                algorithm: algorithm.unwrap_or(Algorithm::Sobel),
                ..NormalParams::default()
            };
            match var("LUNATIC_OPEN").as_deref() {
                Some("create-normal") => {
                    self.open_generator(Slot::Normal);
                    if let Some(g) = &mut self.generator {
                        g.normal = normal_params();
                    }
                }
                Some("create-mask") => self.open_generator(Slot::Mask),
                Some("about") => self.show_about = true,
                Some("help") => self.show_help = true,
                _ => {}
            }
            for slot in std::mem::take(&mut self.automation.create) {
                *self.source_mut(slot) = Some(if slot == Slot::Normal {
                    MapSource::Normal(normal_params())
                } else {
                    MapSource::Mask(MaskParams::default())
                });
                self.bump();
            }
        }
        if self.automation.frames == 4
            && let Ok(which) = std::env::var("LUNATIC_OPEN")
            && let Some(slot) = match which.as_str() {
                "modify-normal" => Some(Slot::Normal),
                "modify-mask" => Some(Slot::Mask),
                _ => None,
            }
        {
            self.open_editor(slot);
        }
        let loads = self.loads;
        let a = &mut self.automation;
        let Some(path) = a.screenshot.clone() else {
            return;
        };
        if a.frames >= a.shot_after && loads >= a.after_loads && !a.requested {
            a.requested = true;
            let done = a.done.clone();
            let ctx2 = ctx.clone();
            ctx.request_screenshot(move |img| {
                let [w, h] = img.resolution();
                let bytes: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                if let Some(buf) = RgbaImage::from_raw(w as u32, h as u32, bytes) {
                    let _ = buf.save(&path);
                }
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                ctx2.request_repaint();
            });
        }
        if a.done.load(std::sync::atomic::Ordering::SeqCst) && !a.keep_open {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
impl App {
    /// (light count, active light).
    pub fn test_lights(&self) -> (usize, usize) {
        (self.lights.len(), self.active)
    }

    pub fn test_light_pos(&self, i: usize) -> Pos2 {
        self.lights[i].pos
    }

    /// Screen position of an image position on the canvas, as last laid out.
    pub fn test_screen_of(&self, img: Pos2) -> Pos2 {
        self.last_canvas.min + self.pan + img.to_vec2() * self.zoom
    }

    pub fn test_albedo_path(&self) -> Option<PathBuf> {
        self.albedo.as_ref()?.path.clone()
    }

    /// Pretend arboard came up empty so the next frame's Paste events are handled.
    pub fn test_expect_paste(&mut self) {
        self.paste_fallback = Some(None);
    }
}

impl eframe::App for App {
    fn on_exit(&mut self) {
        // Stop the Wayland drop listener while winit's display is still connected.
        if let Some(mut stop) = self.dnd_shutdown.take() {
            stop();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_clipboard(&ctx);
        self.handle_drops(&ctx);
        self.poll_watcher(&ctx);
        self.advance_animation(&ctx);
        self.shortcuts(&ctx);
        self.run_automation(&ctx);
        if self.status != self.logged_status {
            eprintln!("[lunatic] {}", self.status);
            self.logged_status.clone_from(&self.status);
        }
        if self.dnd_hover.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        egui::Frame::new()
            .fill(theme::BACKGROUND)
            .inner_margin(egui::Margin::symmetric(18, 14))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                self.header(ui);
                ui.add_space(8.0);
                self.texture_cards(ui);
                ui.add_space(6.0);
                self.toolbar(ui);
                ui.add_space(6.0);
                self.sliders(ui);
                ui.add_space(4.0);
                self.status_line(ui);
                ui.add_space(4.0);
                self.generator_ui(&ctx);
                self.editor_ui(&ctx);
                self.update_texture(&ctx);
                self.stage(ui);
            });
        self.mismatch_ui(&ctx);
        self.about_ui(&ctx);
    }
}

/// A labelled slider with a reset button, in a fixed-width column.
#[allow(clippy::too_many_arguments)]
fn slider(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    tip: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    step: f64,
    suffix: &str,
) {
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.horizontal(|ui| {
            ui.label(label).on_hover_text(tip);
            let at_default = (*value - default).abs() < 1e-4;
            if crate::icons::small(ui, crate::icons::Icon::Reset, !at_default)
                .on_hover_text(format!("Reset {label}"))
                .clicked()
            {
                *value = default;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Values beyond the slider range can be typed here.
                let max = *range.end() * 10.0;
                ui.add(
                    egui::DragValue::new(value)
                        .range(*range.start()..=max)
                        .speed(step)
                        .suffix(suffix)
                        .fixed_decimals(if step < 1.0 { 1 } else { 0 }),
                );
            });
        });
        ui.spacing_mut().slider_width = width;
        ui.add(
            egui::Slider::new(value, range)
                .step_by(step)
                .show_value(false)
                .clamping(egui::SliderClamping::Never),
        );
    });
}

fn row(
    ui: &mut egui::Ui,
    label: &str,
    tip: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f64,
) {
    ui.label(label).on_hover_text(tip);
    ui.add(egui::Slider::new(value, range).step_by(step));
    ui.end_row();
}

fn checkerboard(painter: &egui::Painter, rect: Rect) {
    painter.rect_filled(rect, CornerRadius::same(7), theme::CHECK_DARK);
    let size = 10.0;
    let mut shapes = Vec::new();
    let cols = (rect.width() / size).ceil() as i32;
    let rows = (rect.height() / size).ceil() as i32;
    for y in 0..rows {
        for x in 0..cols {
            if (x + y) % 2 == 0 {
                let min = rect.min + vec2(x as f32, y as f32) * size;
                let r = Rect::from_min_size(min, Vec2::splat(size)).intersect(rect);
                shapes.push(Shape::rect_filled(r, 0.0, theme::CHECK_LIGHT));
            }
        }
    }
    painter.extend(shapes);
}
