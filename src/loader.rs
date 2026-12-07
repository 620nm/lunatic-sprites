//! Decoding of dropped or browsed files into RGBA maps.
//!
//! PNG/GIF files become a single map. Aseprite files are flattened per frame; layers whose
//! name (or a parent group's name) contains "normal" or "mask" are split out as the Normal
//! and Light Mask maps, so an artist can paint all three maps in one document.

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use asefile::{AsepriteFile, LayerFlags};
use image::{Rgba, RgbaImage};

/// Which map a layer or file feeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    Albedo,
    Normal,
    Mask,
}

impl Slot {
    pub const ALL: [Slot; 3] = [Slot::Albedo, Slot::Normal, Slot::Mask];

    pub fn label(self) -> &'static str {
        match self {
            Slot::Albedo => "Albedo",
            Slot::Normal => "Normal",
            Slot::Mask => "Light Mask",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Slot::Albedo => 0,
            Slot::Normal => 1,
            Slot::Mask => 2,
        }
    }

    /// Guess the slot from a file name such as `bones_n.png` or `Bones-Light-Mask.png`.
    pub fn guess_from_name(path: &Path) -> Slot {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if stem.contains("normal") || stem.ends_with("_n") || stem.ends_with("-n") {
            Slot::Normal
        } else if stem.contains("mask") {
            Slot::Mask
        } else {
            Slot::Albedo
        }
    }

    fn from_layer_name(name: &str) -> Option<Slot> {
        let name = name.to_lowercase();
        if name.contains("normal") {
            Some(Slot::Normal)
        } else if name.contains("mask") {
            Some(Slot::Mask)
        } else {
            None
        }
    }
}

/// The decoded contents of one file.
pub struct Decoded {
    pub albedo: RgbaImage,
    /// Maps painted on dedicated Aseprite layers.
    pub normal: Option<RgbaImage>,
    pub mask: Option<RgbaImage>,
    /// Frame count and per-frame durations (ms) for animated Aseprite files.
    pub frames: u32,
    pub durations: Vec<u32>,
}

pub fn is_aseprite(path: &Path) -> bool {
    path.extension()
        .map(|e| {
            let e = e.to_string_lossy().to_lowercase();
            e == "aseprite" || e == "ase"
        })
        .unwrap_or(false)
}

/// Read and decode one frame of `path`.
pub fn load(path: &Path, frame: u32) -> Result<Decoded> {
    let mut frames = load_frames(path, Some(frame))?;
    Ok(frames.swap_remove(0))
}

/// Read and decode every frame of `path` (one entry for still images).
pub fn load_all(path: &Path) -> Result<Vec<Decoded>> {
    load_frames(path, None)
}

fn load_frames(path: &Path, only: Option<u32>) -> Result<Vec<Decoded>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.is_empty() {
        // Editors may truncate before writing; the watcher retries on the next event.
        bail!("{} is empty", path.display());
    }
    if is_aseprite(path) {
        // asefile panics on some malformed documents; never let a half-written save crash us.
        std::panic::catch_unwind(|| {
            let file = AsepriteFile::read(&bytes[..]).map_err(|e| anyhow!("aseprite: {e}"))?;
            let count = file.num_frames().max(1);
            match only {
                Some(f) => Ok(vec![aseprite_frame(&file, f.min(count - 1))]),
                None => Ok((0..count).map(|f| aseprite_frame(&file, f)).collect()),
            }
        })
        .map_err(|_| anyhow!("could not parse {}", path.display()))?
    } else {
        let image = image::load_from_memory(&bytes)
            .with_context(|| format!("decoding {}", path.display()))?
            .to_rgba8();
        Ok(vec![Decoded {
            albedo: image,
            normal: None,
            mask: None,
            frames: 1,
            durations: vec![100],
        }])
    }
}

fn aseprite_frame(file: &AsepriteFile, frame: u32) -> Decoded {
    let frames = file.num_frames().max(1);
    let durations = (0..frames)
        .map(|f| file.frame(f).duration().max(1))
        .collect();

    // Classify every layer by its own name or the nearest named ancestor group.
    let classify = |id: u32| -> Option<Slot> {
        let mut layer = Some(id);
        while let Some(current) = layer {
            let l = file.layer(current);
            if let Some(slot) = Slot::from_layer_name(l.name()) {
                return Some(slot);
            }
            layer = l.parent().map(|p| p.id());
        }
        None
    };
    let classes: Vec<Option<Slot>> = (0..file.num_layers()).map(classify).collect();

    if classes.iter().all(Option::is_none) {
        return Decoded {
            albedo: file.frame(frame).image(),
            normal: None,
            mask: None,
            frames,
            durations,
        };
    }

    let (w, h) = (file.width() as u32, file.height() as u32);
    let mut albedo = RgbaImage::new(w, h);
    let mut normal: Option<RgbaImage> = None;
    let mut mask: Option<RgbaImage> = None;
    // Layers are stored bottom to top.
    for layer in file.layers() {
        if layer.layer_type() != asefile::LayerType::Image
            || layer.flags().contains(LayerFlags::REFERENCE)
        {
            continue;
        }
        let cel = layer.frame(frame);
        if cel.is_empty() {
            continue;
        }
        let opacity = layer.opacity();
        match classes[layer.id() as usize] {
            None => {
                // Albedo follows Aseprite's visibility; map layers are often hidden while
                // painting the color, so they are read regardless.
                if layer.is_visible() {
                    blend_over(&mut albedo, &cel.image(), opacity);
                }
            }
            Some(Slot::Normal) => {
                blend_over(
                    normal.get_or_insert_with(|| RgbaImage::new(w, h)),
                    &cel.image(),
                    opacity,
                );
            }
            Some(Slot::Mask) => {
                blend_over(
                    mask.get_or_insert_with(|| RgbaImage::new(w, h)),
                    &cel.image(),
                    opacity,
                );
            }
            Some(Slot::Albedo) => unreachable!(),
        }
    }
    Decoded {
        albedo,
        normal,
        mask,
        frames,
        durations,
    }
}

/// Straight-alpha "normal" blending of `src` over `dst`, scaled by layer opacity.
fn blend_over(dst: &mut RgbaImage, src: &RgbaImage, opacity: u8) {
    let layer_alpha = f32::from(opacity) / 255.0;
    for (d, s) in dst.pixels_mut().zip(src.pixels()) {
        let sa = f32::from(s[3]) / 255.0 * layer_alpha;
        if sa <= 0.0 {
            continue;
        }
        let da = f32::from(d[3]) / 255.0;
        let oa = sa + da * (1.0 - sa);
        let mix = |sc: u8, dc: u8| {
            let v = (f32::from(sc) * sa + f32::from(dc) * da * (1.0 - sa)) / oa;
            v.round().clamp(0.0, 255.0) as u8
        };
        *d = Rgba([
            mix(s[0], d[0]),
            mix(s[1], d[1]),
            mix(s[2], d[2]),
            (oa * 255.0).round() as u8,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guesses_slots_from_names() {
        assert_eq!(
            Slot::guess_from_name(Path::new("Bones-Normal.png")),
            Slot::Normal
        );
        assert_eq!(Slot::guess_from_name(Path::new("walk_n.png")), Slot::Normal);
        assert_eq!(
            Slot::guess_from_name(Path::new("Bones-Light-Mask.png")),
            Slot::Mask
        );
        assert_eq!(
            Slot::guess_from_name(Path::new("Bones.aseprite")),
            Slot::Albedo
        );
    }

    #[test]
    fn blend_over_respects_alpha() {
        let mut dst = RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 255]));
        let src = RgbaImage::from_pixel(1, 1, Rgba([255, 255, 255, 255]));
        blend_over(&mut dst, &src, 128);
        let p = dst.get_pixel(0, 0);
        assert!((127..=129).contains(&p[0]) && p[3] == 255);
    }
}
