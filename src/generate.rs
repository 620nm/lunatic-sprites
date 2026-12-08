//! "Create" generators for the Normal and Light Mask maps.
//!
//! Normals come from one of two algorithms:
//! - [`Algorithm::Sobel`]: `spritefusion-sprite-normals`. A silhouette distance field
//!   plus Oklab-lightness relief, per connected island, Sobel-differentiated into
//!   smoothly shaded normals.
//! - [`Algorithm::Moonfell`]: the faceted generator of Pixel Art Lighter (see
//!   [`crate::moonfell`]). One quantised direction per same-colour cluster.

use image::{GenericImage, GenericImageView, Rgba, RgbaImage};
use spritefusion_sprite_normals::{NormalFormat, NormalSettings, generate_normal};

use crate::moonfell::{self, MoonfellParams};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Sobel,
    Moonfell,
}

impl Algorithm {
    pub const ALL: [Algorithm; 2] = [Algorithm::Sobel, Algorithm::Moonfell];

    pub fn label(self) -> &'static str {
        match self {
            Algorithm::Sobel => "Sobel",
            Algorithm::Moonfell => "Moonfell",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Algorithm::Sobel => {
                "Smooth shading: silhouette distance field and painted shading, \
                 differentiated per pixel (spritefusion-sprite-normals)."
            }
            Algorithm::Moonfell => {
                "Faceted: one quantised direction per same-colour cluster, \
                 as in Pixel Art Lighter. Keeps the pixel-art look."
            }
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|a| a.label().eq_ignore_ascii_case(name))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Architecture,
    Character,
    Object,
    Terrain,
}

impl Preset {
    pub const ALL: [Preset; 4] = [
        Preset::Architecture,
        Preset::Character,
        Preset::Object,
        Preset::Terrain,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Preset::Architecture => "Architecture",
            Preset::Character => "Character",
            Preset::Object => "Object",
            Preset::Terrain => "Terrain",
        }
    }
}

/// Parameters shown in the Create Normal Map dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct NormalParams {
    pub algorithm: Algorithm,
    pub preset: Preset,
    /// Controls of the Moonfell algorithm; the fields below belong to Sobel.
    pub moonfell: MoonfellParams,
    /// Silhouette volume (spritefusion `shape_strength`).
    pub shape_strength: f32,
    /// Distance over which silhouette slopes fall off, px.
    pub shape_radius: f32,
    /// Blur of the silhouette field, px ("Edge Width").
    pub shape_softness: f32,
    /// Relief from painted shading.
    pub detail_strength: f32,
    /// Shading smoothing, px.
    pub detail_scale: f32,
    /// Overall strength.
    pub normal_strength: f32,
    pub directx: bool,
    pub invert_x: bool,
    /// Treat each `frame_w × frame_h` cell as its own sprite (0 = whole image).
    pub frame_w: u32,
    pub frame_h: u32,
}

impl NormalParams {
    pub fn from_preset(preset: Preset) -> Self {
        let d = NormalSettings::default();
        let base = Self {
            algorithm: Algorithm::Sobel,
            preset,
            moonfell: MoonfellParams::from_preset(preset),
            shape_strength: d.shape_strength,
            shape_radius: d.shape_radius,
            shape_softness: d.shape_softness,
            detail_strength: d.detail_strength,
            detail_scale: d.detail_scale,
            normal_strength: d.normal_strength,
            directx: false,
            invert_x: false,
            frame_w: 0,
            frame_h: 0,
        };
        match preset {
            // The library defaults are tuned for standalone props.
            Preset::Object => base,
            // Rounded bodies: more silhouette volume, softer painted detail.
            Preset::Character => Self {
                shape_strength: 1.6,
                shape_radius: 6.0,
                shape_softness: 1.5,
                detail_strength: 4.0,
                detail_scale: 0.8,
                ..base
            },
            // Hard surfaces: thin bevels, crisp shading.
            Preset::Architecture => Self {
                shape_strength: 0.8,
                shape_radius: 2.0,
                shape_softness: 0.6,
                detail_strength: 5.0,
                detail_scale: 0.6,
                normal_strength: 1.3,
                ..base
            },
            // Tiles: no silhouette dome, relief only from shading.
            Preset::Terrain => Self {
                shape_strength: 0.0,
                detail_strength: 7.0,
                detail_scale: 0.8,
                normal_strength: 1.2,
                ..base
            },
        }
    }

    /// Frame cell size, if it tiles an image of `size` exactly.
    fn frame(&self, size: (u32, u32)) -> Option<(u32, u32)> {
        (self.frame_w > 0
            && self.frame_h > 0
            && size.0.is_multiple_of(self.frame_w)
            && size.1.is_multiple_of(self.frame_h))
        .then_some((self.frame_w, self.frame_h))
    }

    fn settings(&self, size: (u32, u32)) -> NormalSettings {
        let frame = self.frame(size);
        NormalSettings {
            shape_radius: self.shape_radius.clamp(0.5, 512.0),
            shape_strength: self.shape_strength.clamp(0.0, 8.0),
            shape_softness: self.shape_softness.clamp(0.0, 8.0),
            detail_strength: self.detail_strength.clamp(0.0, 8.0),
            detail_scale: self.detail_scale.clamp(0.6, 8.0),
            normal_strength: self.normal_strength.clamp(0.0, 8.0),
            normal_format: if self.directx {
                NormalFormat::Directx
            } else {
                NormalFormat::Opengl
            },
            invert_x: self.invert_x,
            frame_size: frame,
            ..NormalSettings::default()
        }
    }
}

impl Default for NormalParams {
    fn default() -> Self {
        Self::from_preset(Preset::Object)
    }
}

/// Albedo with hidden background pixels made transparent, so the background is not
/// treated as part of the sprite's silhouette.
pub fn cutout(albedo: &RgbaImage, hidden: &[bool]) -> RgbaImage {
    let mut img = albedo.clone();
    for (p, &h) in img.pixels_mut().zip(hidden) {
        if h {
            p[3] = 0;
        }
    }
    img
}

pub fn normal_map(albedo: &RgbaImage, params: &NormalParams) -> Result<RgbaImage, String> {
    match params.algorithm {
        Algorithm::Sobel => {
            let settings = params.settings(albedo.dimensions());
            generate_normal(albedo, &settings).map_err(|e| e.to_string())
        }
        Algorithm::Moonfell => Ok(moonfell_map(albedo, params)),
    }
}

/// Moonfell per frame cell, then the output convention (it generates OpenGL, +X right).
fn moonfell_map(albedo: &RgbaImage, params: &NormalParams) -> RgbaImage {
    let (w, h) = albedo.dimensions();
    let mut out = match params.frame((w, h)) {
        None => moonfell::normal_map(albedo, params.preset, &params.moonfell),
        Some((fw, fh)) => {
            let mut out = RgbaImage::new(w, h);
            for y in (0..h).step_by(fh as usize) {
                for x in (0..w).step_by(fw as usize) {
                    let cell = albedo.view(x, y, fw, fh).to_image();
                    let cell = moonfell::normal_map(&cell, params.preset, &params.moonfell);
                    out.copy_from(&cell, x, y)
                        .expect("cell lies inside the image");
                }
            }
            out
        }
    };
    if params.directx || params.invert_x {
        for p in out.pixels_mut() {
            if params.invert_x {
                p[0] = 255 - p[0];
            }
            if params.directx {
                p[1] = 255 - p[1];
            }
        }
    }
    out
}

/// Parameters shown in the Create Light Mask dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct MaskParams {
    /// How much albedo brightness drives reception (0 = flat, 1 = fully).
    pub shading: f32,
    /// Darkest and lightest grayscale values, 0–255.
    pub floor: u8,
    pub ceiling: u8,
    /// Extra darkening of pixels darker than their surroundings, 0–1.
    pub cavity: f32,
}

impl Default for MaskParams {
    fn default() -> Self {
        Self {
            shading: 1.0,
            floor: 20,
            ceiling: 255,
            cavity: 0.35,
        }
    }
}

/// Light reception from albedo brightness, with cavity darkening of enclosed dark pixels.
pub fn light_mask(albedo: &RgbaImage, params: &MaskParams) -> RgbaImage {
    let (w, h) = albedo.dimensions();
    let lum: Vec<f32> = albedo
        .pixels()
        .map(|p| {
            let [r, g, b] = [p[0], p[1], p[2]].map(|c| (f32::from(c) / 255.0).powf(2.2));
            (0.2126 * r + 0.7152 * g + 0.0722 * b).powf(1.0 / 2.2)
        })
        .collect();
    let (lo, hi) = albedo
        .pixels()
        .zip(&lum)
        .filter(|(p, _)| p[3] > 0)
        .fold((1.0f32, 0.0f32), |(lo, hi), (_, &l)| (lo.min(l), hi.max(l)));
    let span = (hi - lo).max(1e-3);
    let floor = f32::from(params.floor) / 255.0;
    let ceiling = (f32::from(params.ceiling) / 255.0).max(floor);
    let radius = 2i32;
    RgbaImage::from_fn(w, h, |x, y| {
        let i = (y * w + x) as usize;
        let a = albedo.get_pixel(x, y)[3];
        if a == 0 {
            return Rgba([0, 0, 0, 0]);
        }
        let norm = (lum[i] - lo) / span;
        let mut v = 1.0 + (norm - 1.0) * params.shading;
        // Cavity: how much darker this pixel is than its opaque neighbourhood.
        let (mut sum, mut n) = (0.0, 0.0);
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                    continue;
                }
                let j = (ny as u32 * w + nx as u32) as usize;
                if albedo.get_pixel(nx as u32, ny as u32)[3] > 0 {
                    sum += (lum[j] - lo) / span;
                    n += 1.0;
                }
            }
        }
        let cavity = (sum / n - norm).max(0.0);
        v -= params.cavity * cavity * 2.0;
        let g = (floor + v.clamp(0.0, 1.0) * (ceiling - floor)).clamp(0.0, 1.0);
        let g = (g * 255.0).round() as u8;
        Rgba([g, g, g, a])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disc() -> RgbaImage {
        RgbaImage::from_fn(16, 16, |x, y| {
            let (dx, dy) = (x as f32 - 7.5, y as f32 - 7.5);
            if dx * dx + dy * dy < 36.0 {
                Rgba([180, 120, 90, 255])
            } else {
                Rgba([0, 0, 0, 0])
            }
        })
    }

    #[test]
    fn presets_generate_valid_maps() {
        for preset in Preset::ALL {
            let n = normal_map(&disc(), &NormalParams::from_preset(preset)).unwrap();
            assert_eq!(n.dimensions(), (16, 16));
        }
    }

    #[test]
    fn both_algorithms_generate_every_preset() {
        for algorithm in Algorithm::ALL {
            for preset in Preset::ALL {
                let params = NormalParams {
                    algorithm,
                    ..NormalParams::from_preset(preset)
                };
                assert_eq!(normal_map(&disc(), &params).unwrap().dimensions(), (16, 16));
            }
        }
    }

    #[test]
    fn moonfell_frame_cells_and_directx() {
        let sheet = RgbaImage::from_fn(32, 16, |x, y| *disc().get_pixel(x % 16, y));
        let base = NormalParams {
            algorithm: Algorithm::Moonfell,
            frame_w: 16,
            frame_h: 16,
            ..NormalParams::default()
        };
        let gl = normal_map(&sheet, &base).unwrap();
        // Both cells match the single-sprite result.
        let single = normal_map(
            &disc(),
            &NormalParams {
                frame_w: 0,
                frame_h: 0,
                ..base.clone()
            },
        )
        .unwrap();
        for (x, y, p) in single.enumerate_pixels() {
            assert_eq!(gl.get_pixel(x, y), p);
            assert_eq!(gl.get_pixel(x + 16, y), p);
        }
        let dx = normal_map(
            &sheet,
            &NormalParams {
                directx: true,
                ..base
            },
        )
        .unwrap();
        for (a, b) in gl.pixels().zip(dx.pixels()) {
            assert_eq!(b[1], 255 - a[1]);
        }
    }

    #[test]
    fn disc_normals_point_outward() {
        let n = normal_map(&disc(), &NormalParams::default()).unwrap();
        // Left edge faces left (R < 128), right edge faces right (R > 128).
        assert!(n.get_pixel(3, 8)[0] < 128);
        assert!(n.get_pixel(12, 8)[0] > 128);
        // Top edge faces up (G > 128 in OpenGL convention).
        assert!(n.get_pixel(8, 3)[1] > 128);
    }

    #[test]
    fn mask_respects_floor_and_ceiling() {
        let m = light_mask(
            &disc(),
            &MaskParams {
                floor: 40,
                ceiling: 200,
                ..MaskParams::default()
            },
        );
        for p in m.pixels().filter(|p| p[3] > 0) {
            assert!((40..=200).contains(&p[0]));
        }
    }
}
