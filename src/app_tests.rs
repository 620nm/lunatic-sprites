//! Headless frames of the full app: file drops arriving the way winit delivers them on
//! Windows and X11 (`RawInput::dropped_files`), then routed into texture slots.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::App as _;
use eframe::egui;

use crate::app::App;
use crate::loader::Slot;

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn scratch(name: &str) -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = home
        .join(".cache/lunatic-sprites-tests")
        .join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn frame(ctx: &egui::Context, app: &mut App, input: egui::RawInput) {
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = ctx.run_ui(input, |ui| app.ui(ui, &mut frame));
    // No GPU here: discard the texture uploads instead of applying them.
    output.textures_delta.clear();
}

fn input(files: &[&Path]) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1240.0, 900.0),
        )),
        dropped_files: files
            .iter()
            .map(|p| Arc::new(Dropped(p.to_path_buf())) as egui::DroppedFileHandle)
            .collect(),
        ..Default::default()
    }
}

#[test]
fn dropped_files_load_into_the_right_slots() {
    let dir = scratch("slots");
    let albedo = dir.join("crate.png");
    let normal = dir.join("crate_n.png");
    let mask = dir.join("crate-Light-Mask.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([180, 120, 90, 255]))
        .save(&albedo)
        .unwrap();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([128, 128, 255, 255]))
        .save(&normal)
        .unwrap();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([90, 90, 90, 255]))
        .save(&mask)
        .unwrap();

    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = App::new(&cc, Vec::new());
    frame(&ctx, &mut app, input(&[]));
    assert!(app.map(Slot::Albedo).is_none());

    // One drop carrying all three maps, as Explorer or a file manager sends it.
    frame(&ctx, &mut app, input(&[&albedo, &normal, &mask]));
    frame(&ctx, &mut app, input(&[]));
    assert_eq!(app.map(Slot::Albedo).unwrap().get_pixel(0, 0)[0], 180);
    assert_eq!(app.map(Slot::Normal).unwrap().get_pixel(0, 0)[2], 255);
    assert_eq!(app.map(Slot::Mask).unwrap().get_pixel(0, 0)[0], 90);

    // A dropped file is watched: rewriting it on disk reloads the slot.
    image::RgbaImage::from_pixel(16, 16, image::Rgba([20, 200, 40, 255]))
        .save(&albedo)
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.map(Slot::Albedo).unwrap().get_pixel(0, 0)[0] != 20 {
        assert!(
            std::time::Instant::now() < deadline,
            "dropped file did not hot-reload"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
        frame(&ctx, &mut app, input(&[]));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropped_aseprite_goes_to_albedo_with_its_map_layers() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let src = Path::new(&home)
        .join("Source/tales-from-space/assets/originals/art/items/debug/soap.aseprite");
    if !src.exists() {
        eprintln!("tales-from-space assets not found; skipping");
        return;
    }
    let dir = scratch("aseprite");
    // Named like a normal map on purpose: Aseprite documents always feed the albedo slot.
    let path = dir.join("soap_normal_test.aseprite");
    std::fs::copy(&src, &path).unwrap();

    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = App::new(&cc, Vec::new());
    frame(&ctx, &mut app, input(&[]));
    frame(&ctx, &mut app, input(&[&path]));
    frame(&ctx, &mut app, input(&[]));
    assert_eq!(app.map(Slot::Albedo).unwrap().dimensions(), (32, 32));
    assert!(app.map(Slot::Normal).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

fn events(events: Vec<egui::Event>) -> egui::RawInput {
    egui::RawInput {
        events,
        ..input(&[])
    }
}

fn click(ctx: &egui::Context, app: &mut App, at: egui::Pos2, button: egui::PointerButton) {
    let button_event = |pressed| egui::Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(ctx, app, events(vec![egui::Event::PointerMoved(at)]));
    frame(ctx, app, events(vec![button_event(true)]));
    frame(ctx, app, events(vec![button_event(false)]));
    frame(ctx, app, input(&[]));
}

fn key(k: egui::Key) -> Vec<egui::Event> {
    vec![egui::Event::Key {
        key: k,
        physical_key: Some(k),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]
}

#[test]
fn light_tool_adds_selects_moves_and_removes_lights() {
    let dir = scratch("lights");
    let albedo = dir.join("tile.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([180, 120, 90, 255]))
        .save(&albedo)
        .unwrap();
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = App::new(&cc, Vec::new());
    frame(&ctx, &mut app, input(&[]));
    frame(&ctx, &mut app, input(&[&albedo]));
    frame(&ctx, &mut app, input(&[]));
    frame(&ctx, &mut app, events(key(egui::Key::L)));
    assert_eq!(app.test_lights(), (1, 0));

    // Click empty canvas: a new light there, selected.
    let at = app.test_screen_of(egui::pos2(3.5, 12.5));
    click(&ctx, &mut app, at, egui::PointerButton::Primary);
    assert_eq!(app.test_lights(), (2, 1));
    assert!(app.test_light_pos(1).distance(egui::pos2(3.5, 12.5)) < 0.01);

    // Click the first light's marker: it is selected, nothing is added.
    let first = app.test_screen_of(app.test_light_pos(0));
    click(&ctx, &mut app, first, egui::PointerButton::Primary);
    assert_eq!(app.test_lights(), (2, 0));

    // Right-click the first light: removed; the selection follows the remaining light.
    click(&ctx, &mut app, first, egui::PointerButton::Secondary);
    assert_eq!(app.test_lights(), (1, 0));
    assert!(app.test_light_pos(0).distance(egui::pos2(3.5, 12.5)) < 0.01);

    // The last light cannot be removed.
    frame(&ctx, &mut app, events(key(egui::Key::Delete)));
    assert_eq!(app.test_lights(), (1, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pasted_path_and_image_load_into_the_albedo() {
    let dir = scratch("paste");
    let file = dir.join("pasted source.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255]))
        .save(&file)
        .unwrap();
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = App::new(&cc, Vec::new());
    frame(&ctx, &mut app, input(&[]));

    // A file manager's text/uri-list, as eframe's backend hands it over.
    let uri = format!("file://{}", file.display()).replace(' ', "%20");
    app.test_expect_paste();
    frame(&ctx, &mut app, events(vec![egui::Event::Paste(uri)]));
    frame(&ctx, &mut app, input(&[]));
    assert_eq!(app.map(Slot::Albedo).unwrap().get_pixel(0, 0)[2], 30);

    // An image (e.g. copied from Aseprite): saved to the cache and loaded.
    let img = egui::ColorImage::new([8, 8], vec![egui::Color32::from_rgb(200, 100, 50); 64]);
    app.test_expect_paste();
    frame(
        &ctx,
        &mut app,
        events(vec![egui::Event::PasteImage(Arc::new(img))]),
    );
    frame(&ctx, &mut app, input(&[]));
    assert_eq!(app.map(Slot::Albedo).unwrap().get_pixel(0, 0)[0], 200);
    let saved = app.test_albedo_path().unwrap();
    assert!(
        saved
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("pasted-")
    );
    std::fs::remove_file(saved).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
