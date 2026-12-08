//! Lunatic Sprites · Pixel Lighter — live lighting preview for pixel art.
//!
//! Drop a PNG or Aseprite file, create or load a normal map and light mask, and move a point
//! light over the sprite. Loaded files are watched and reload as soon as they are saved.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
#[cfg(test)]
mod app_tests;
#[cfg(test)]
mod asset_tests;
mod editor;
mod generate;
mod icons;
mod lighting;
mod loader;
mod moonfell;
mod paste;
mod theme;
mod watch;
#[cfg(target_os = "linux")]
mod wayland_dnd;

use std::path::PathBuf;
use std::sync::mpsc::Sender;

/// File drag-and-drop events from platform code that egui does not cover.
pub enum DropEvent {
    /// Some(position) while files hover the window (None when position is unknown);
    /// a bare `None` ends the hover.
    Hover(Option<Option<(f32, f32)>>),
    Drop(Vec<PathBuf>, (f32, f32)),
}

/// Hook up native Wayland drops (winit only provides drops on X11, Windows and macOS).
#[allow(unused_variables)]
fn start_platform_dnd(
    cc: &eframe::CreationContext<'_>,
    tx: Sender<DropEvent>,
) -> Option<Box<dyn FnMut()>> {
    #[cfg(target_os = "linux")]
    {
        use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
        let Ok(handle) = cc.display_handle() else {
            return None;
        };
        if let RawDisplayHandle::Wayland(h) = handle.as_raw() {
            let (inner_tx, inner_rx) = std::sync::mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            // SAFETY: winit's wl_display lives as long as the event loop, i.e. the process.
            let mut listener = unsafe {
                wayland_dnd::spawn(
                    h.display.as_ptr(),
                    inner_tx,
                    Box::new(move || ctx.request_repaint()),
                )
            };
            std::thread::spawn(move || {
                for event in inner_rx {
                    let mapped = match event {
                        wayland_dnd::DndEvent::Hover(pos) => DropEvent::Hover(pos.map(Some)),
                        wayland_dnd::DndEvent::Drop(paths, pos) => DropEvent::Drop(paths, pos),
                    };
                    if tx.send(mapped).is_err() {
                        break;
                    }
                }
            });
            return Some(Box::new(move || listener.shutdown()));
        }
    }
    None
}

fn main() -> eframe::Result<()> {
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Lunatic Sprites · Pixel Lighter")
            .with_app_id("lunatic-sprites")
            .with_inner_size([1240.0, 900.0])
            .with_min_inner_size([760.0, 560.0])
            .with_drag_and_drop(true),
        // Ctrl+V arrives as a key press so the app can paste files and images itself.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    eframe::run_native(
        "Lunatic Sprites · Pixel Lighter",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, files)))),
    )
}
