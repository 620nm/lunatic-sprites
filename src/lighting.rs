//! CPU point-light shading of an albedo with an optional normal map and light mask.
//!
//! Model (per pixel, in native image pixels), summed over every light `k`:
//! - `N` decoded from the normal map's RGB (OpenGL convention: +Y points up the image).
//! - `L` the direction from the pixel to a light `height` px above the surface.
//! - `attenuation` from the chosen [`Falloff`] model.
//! - `direct_k = brightness_k · attenuation_k · max(N·L_k, 0) · light_color_k`
//! - `final = albedo · (ambient + reception · Σ direct_k)`, where
//!   `reception = mix(1, mask, mask_strength)`.
//!
//! Albedo and light colour are converted into the model's working space first, and the
//! result is converted back to sRGB bytes.
//!
//! Cost is one pass over each light's area of influence plus one pass over the image.
//! Bounded models skip pixels outside a light's radius, and large jobs are split into
//! row bands across threads.

use image::RgbaImage;

/// Distance attenuation (and the colour space it is applied in).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Falloff {
    /// `(1 − min(d/r, 1))²` on the 3D distance, lit in gamma-2.0 space.
    #[default]
    Lunatic,
    /// `1 / (1 + (d/r)²)`: Pixel Art Lighter ("Moonfell"), lit in exact linear sRGB.
    InverseSquare,
    /// `max(0, 1 − d_xy/r)`: Godot's PointLight2D with a radial gradient, lit in sRGB.
    Linear,
}

impl Falloff {
    pub const ALL: [Falloff; 3] = [Falloff::Lunatic, Falloff::InverseSquare, Falloff::Linear];

    pub fn label(self) -> &'static str {
        match self {
            Falloff::Lunatic => "Lunatic",
            Falloff::InverseSquare => "Inverse square",
            Falloff::Linear => "Linear",
        }
    }

    /// Where the model comes from.
    pub fn origin(self) -> &'static str {
        match self {
            Falloff::Lunatic => "This app's default",
            Falloff::InverseSquare => "Moonfell · Pixel Art Lighter",
            Falloff::Linear => "Godot · PointLight2D",
        }
    }

    /// The exact formula, for hover text.
    pub fn formula(self) -> &'static str {
        match self {
            Falloff::Lunatic => {
                "Windowed quadratic falloff (no standard name):\n\
                 \u{20}  d     = |light − pixel centre|   (3D, includes height)\n\
                 \u{20}  atten = (1 − min(d / r, 1))²\n\
                 \u{20}  out   = √( albedo² · (ambient + mask · Σ power · atten · max(N·L, 0) · color) )\n\
                 Gamma-2.0 working space (square in, square root out).\n\
                 Reaches exactly zero at the falloff radius: a soft, bounded pool of light."
            }
            Falloff::InverseSquare => {
                "Biased inverse-square falloff (OpenGL-style quadratic attenuation, kc = 1, kq = 1/r²):\n\
                 \u{20}  d     = |light − pixel corner|   (3D, includes height)\n\
                 \u{20}  atten = 1 / (1 + (d / r)²)\n\
                 \u{20}  out   = sRGB( linear(albedo) · (ambient + mask · Σ power · atten · max(N·L, 0) · linear(color)) )\n\
                 Exact sRGB transfer curve; mask = Rec. 709 luminance.\n\
                 Matches Pixel Art Lighter (Moonfell). Long tail: never reaches zero."
            }
            Falloff::Linear => {
                "Linear radial falloff (Godot PointLight2D with a radial GradientTexture2D):\n\
                 \u{20}  d_xy  = |light − pixel centre|   (2D, in the sprite plane)\n\
                 \u{20}  atten = max(0, 1 − d_xy / r)\n\
                 \u{20}  L     = normalize(light.xy − pixel, height)\n\
                 \u{20}  out   = albedo · (ambient + mask · Σ energy · atten · max(N·L, 0) · color)\n\
                 Blended in sRGB space like Godot 2D without HDR 2D (additive light blend).\n\
                 Height only tilts the light; it does not dim it."
            }
        }
    }

    /// Case-insensitive name lookup, accepting the model names and their origins.
    pub fn from_name(name: &str) -> Option<Falloff> {
        match name.trim().to_ascii_lowercase().as_str() {
            "lunatic" | "smooth" | "windowed" => Some(Falloff::Lunatic),
            "inverse-square" | "inverse square" | "inverse_square" | "moonfell" => {
                Some(Falloff::InverseSquare)
            }
            "linear" | "godot" => Some(Falloff::Linear),
            _ => None,
        }
    }

    /// Distance in the sprite plane at which the light stops contributing (or, for the
    /// unbounded inverse-square model, falls to half strength).
    pub fn reach(self, falloff: f32, height: f32) -> f32 {
        match self {
            Falloff::Lunatic | Falloff::InverseSquare => {
                (falloff * falloff - height * height).max(0.0).sqrt()
            }
            Falloff::Linear => falloff,
        }
    }

    fn decode(self, c: u8) -> f32 {
        let v = f32::from(c) / 255.0;
        match self {
            Falloff::Lunatic => v * v,
            Falloff::InverseSquare => {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            }
            Falloff::Linear => v,
        }
    }

    fn encode(self, v: f32) -> u8 {
        let v = v.max(0.0);
        let s = match self {
            Falloff::Lunatic => v.sqrt(),
            Falloff::InverseSquare => {
                if v <= 0.003_130_8 {
                    12.92 * v
                } else {
                    1.055 * v.powf(1.0 / 2.4) - 0.055
                }
            }
            Falloff::Linear => v,
        };
        // floor(x + 0.5) mirrors JavaScript's Math.round.
        (s * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    /// Position in image pixels (may lie outside the image).
    pub x: f32,
    pub y: f32,
    pub height: f32,
    pub falloff: f32,
    pub brightness: f32,
    /// sRGB colour, 0–1 per channel.
    pub color: [f32; 3],
}

/// Everything shared by all lights in one render.
#[derive(Clone, Copy, Debug)]
pub struct Scene<'a> {
    pub model: Falloff,
    pub ambient: f32,
    pub mask_strength: f32,
    pub lights: &'a [Light],
}

/// Unit normals decoded once per normal map.
pub struct NormalField {
    pub width: u32,
    pub height: u32,
    pub data: Vec<[f32; 3]>,
}

impl NormalField {
    pub fn decode(map: &RgbaImage) -> Self {
        let data = map
            .pixels()
            .map(|p| {
                let v = [p[0], p[1], p[2]].map(|c| f32::from(c) / 255.0 * 2.0 - 1.0);
                let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                if len < 1e-4 || p[3] == 0 {
                    [0.0, 0.0, 1.0]
                } else {
                    v.map(|c| c / len)
                }
            })
            .collect();
        Self {
            width: map.width(),
            height: map.height(),
            data,
        }
    }
}

/// Which pixels of the albedo are hidden as background.
pub fn background_mask(albedo: &RgbaImage, bg: Option<[u8; 3]>) -> Vec<bool> {
    match bg {
        None => vec![false; albedo.pixels().len()],
        Some(bg) => albedo
            .pixels()
            .map(|p| p[3] > 0 && [p[0], p[1], p[2]] == bg)
            .collect(),
    }
}

/// Most common opaque colour along the image border.
pub fn detect_background(albedo: &RgbaImage) -> Option<[u8; 3]> {
    let (w, h) = albedo.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let mut counts = std::collections::HashMap::<[u8; 3], u32>::new();
    let mut add = |x: u32, y: u32| {
        let p = albedo.get_pixel(x, y);
        if p[3] > 0 {
            *counts.entry([p[0], p[1], p[2]]).or_default() += 1;
        }
    };
    for x in 0..w {
        add(x, 0);
        add(x, h - 1);
    }
    for y in 1..h.saturating_sub(1) {
        add(0, y);
        add(w - 1, y);
    }
    counts
        .into_iter()
        .max_by_key(|&(c, n)| (n, c))
        .map(|(c, _)| c)
}

/// A light converted into the model's working space, with its pixel bounds.
struct Prepared {
    x: f32,
    y: f32,
    z: f32,
    inv_r: f32,
    color: [f32; 3],
    /// Half-open pixel bounds of the light's influence.
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
}

/// Read-only inputs shared by every row band.
struct Inputs<'a> {
    w: usize,
    model: Falloff,
    offset: f32,
    ambient: f32,
    mask_strength: f32,
    lut: [f32; 256],
    albedo: &'a [u8],
    normals: Option<&'a [[f32; 3]]>,
    mask: Option<&'a [u8]>,
    hidden: &'a [bool],
    lights: &'a [Prepared],
}

/// Pixel-light evaluations below which threading costs more than it saves.
const PARALLEL_WORK: usize = 96 * 1024;

/// Render the lit result as straight-alpha RGBA bytes.
pub fn shade(
    albedo: &RgbaImage,
    normals: Option<&NormalField>,
    mask: Option<&RgbaImage>,
    hidden: &[bool],
    scene: &Scene,
) -> RgbaImage {
    let (w, h) = albedo.dimensions();
    let (wu, hu) = (w as usize, h as usize);
    let mut out = RgbaImage::new(w, h);
    if wu == 0 || hu == 0 {
        return out;
    }
    let normals = normals.filter(|n| n.width == w && n.height == h);
    let mask = mask.filter(|m| m.dimensions() == (w, h));
    let model = scene.model;
    let offset = if model == Falloff::InverseSquare {
        0.0
    } else {
        0.5
    };

    let lights: Vec<Prepared> = scene
        .lights
        .iter()
        .filter_map(|l| prepare(l, model, offset, wu, hu))
        .collect();
    let work: usize = lights
        .iter()
        .map(|l| (l.x1 - l.x0) * (l.y1 - l.y0))
        .sum::<usize>()
        + wu * hu;

    let inputs = Inputs {
        w: wu,
        model,
        offset,
        ambient: scene.ambient,
        mask_strength: scene.mask_strength,
        lut: std::array::from_fn(|c| model.decode(c as u8)),
        albedo: albedo.as_raw(),
        normals: normals.map(|n| n.data.as_slice()),
        mask: mask.map(|m| m.as_raw().as_slice()),
        hidden,
        lights: &lights,
    };

    let threads = if work >= PARALLEL_WORK {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(hu)
            .min(16)
    } else {
        1
    };
    let band = hu.div_ceil(threads);
    let raw: &mut [u8] = &mut out;
    if threads <= 1 {
        shade_rows(&inputs, 0, raw);
    } else {
        std::thread::scope(|s| {
            for (i, chunk) in raw.chunks_mut(band * wu * 4).enumerate() {
                let inputs = &inputs;
                s.spawn(move || shade_rows(inputs, i * band, chunk));
            }
        });
    }
    out
}

fn prepare(l: &Light, model: Falloff, offset: f32, w: usize, h: usize) -> Option<Prepared> {
    let r = l.falloff.max(1e-3);
    if l.brightness <= 0.0 {
        return None;
    }
    let color = match model {
        Falloff::InverseSquare => l.color.map(|c| model.decode((c * 255.0).round() as u8)),
        _ => l.color,
    };
    let color = color.map(|c| c * l.brightness);
    let full = (0, w, 0, h);
    let (x0, x1, y0, y1) = match model {
        Falloff::InverseSquare => full,
        Falloff::Lunatic | Falloff::Linear => {
            let reach = model.reach(r, l.height);
            if model == Falloff::Lunatic && l.height >= r {
                return None;
            }
            // Pixel p is shaded at p + offset; keep every p whose sample lies within reach.
            let lo = |c: f32, n: usize| ((c - reach - offset).floor().max(0.0) as usize).min(n);
            let hi = |c: f32, n: usize| {
                ((c + reach - offset).ceil() + 1.0).clamp(0.0, n as f32) as usize
            };
            (lo(l.x, w), hi(l.x, w), lo(l.y, h), hi(l.y, h))
        }
    };
    (x0 < x1 && y0 < y1).then_some(Prepared {
        x: l.x,
        y: l.y,
        z: l.height,
        inv_r: 1.0 / r,
        color,
        x0,
        x1,
        y0,
        y1,
    })
}

/// Shade rows `first_row..` into `out` (whole rows of RGBA bytes).
fn shade_rows(inp: &Inputs, first_row: usize, out: &mut [u8]) {
    let w = inp.w;
    let rows = out.len() / (w * 4);
    let mut acc = vec![[0.0f32; 3]; w];
    for r in 0..rows {
        let y = first_row + r;
        acc.fill([0.0; 3]);
        let py = y as f32 + inp.offset;
        for l in inp.lights {
            if y < l.y0 || y >= l.y1 {
                continue;
            }
            let ly = py - l.y;
            let lz = l.z;
            for (x, a) in (l.x0..l.x1).zip(&mut acc[l.x0..l.x1]) {
                let i = y * w + x;
                if inp.albedo[i * 4 + 3] == 0 || inp.hidden.get(i).copied().unwrap_or(false) {
                    continue;
                }
                let lx = l.x - (x as f32 + inp.offset);
                let d2 = lx * lx + ly * ly;
                let d = (d2 + lz * lz).sqrt();
                let atten = match inp.model {
                    Falloff::Lunatic => {
                        let t = 1.0 - (d * l.inv_r).min(1.0);
                        t * t
                    }
                    Falloff::InverseSquare => {
                        let q = d.max(1e-6) * l.inv_r;
                        1.0 / (1.0 + q * q)
                    }
                    Falloff::Linear => (1.0 - d2.sqrt() * l.inv_r).max(0.0),
                };
                if atten <= 0.0 {
                    continue;
                }
                let n = inp.normals.map_or([0.0, 0.0, 1.0], |n| n[i]);
                let ndotl = (n[0] * lx + n[1] * ly + n[2] * lz) / d.max(1e-3);
                if ndotl <= 0.0 {
                    continue;
                }
                let k = atten * ndotl;
                a[0] += k * l.color[0];
                a[1] += k * l.color[1];
                a[2] += k * l.color[2];
            }
        }
        for x in 0..w {
            let i = y * w + x;
            let src = &inp.albedo[i * 4..i * 4 + 4];
            let dst = &mut out[(r * w + x) * 4..(r * w + x) * 4 + 4];
            if src[3] == 0 || inp.hidden.get(i).copied().unwrap_or(false) {
                dst.copy_from_slice(&[0; 4]);
                continue;
            }
            let m = inp.mask.map_or(1.0, |m| {
                let p = &m[i * 4..i * 4 + 3];
                if inp.model == Falloff::InverseSquare {
                    (0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2]))
                        / 255.0
                } else {
                    f32::from(p[0]) / 255.0
                }
            });
            let reception = 1.0 + (m - 1.0) * inp.mask_strength;
            for c in 0..3 {
                let lit = inp.lut[src[c] as usize] * (inp.ambient + reception * acc[x][c]);
                dst[c] = inp.model.encode(lit);
            }
            dst[3] = src[3];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light_at(x: f32, y: f32) -> Light {
        Light {
            x,
            y,
            height: 25.0,
            falloff: 70.0,
            brightness: 2.5,
            color: [1.0; 3],
        }
    }

    fn scene(model: Falloff, lights: &[Light]) -> Scene<'_> {
        Scene {
            model,
            ambient: 0.15,
            mask_strength: 1.0,
            lights,
        }
    }

    fn one(
        albedo: &RgbaImage,
        normals: Option<&NormalField>,
        mask: Option<&RgbaImage>,
        model: Falloff,
        light: Light,
    ) -> RgbaImage {
        let hidden = vec![false; albedo.pixels().len()];
        shade(albedo, normals, mask, &hidden, &scene(model, &[light]))
    }

    #[test]
    fn faces_toward_the_light_are_brighter() {
        let albedo = RgbaImage::from_pixel(2, 1, image::Rgba([128, 128, 128, 255]));
        // Left pixel faces left, right pixel faces right.
        let mut normal = RgbaImage::new(2, 1);
        normal.put_pixel(0, 0, image::Rgba([0, 128, 128, 255]));
        normal.put_pixel(1, 0, image::Rgba([255, 128, 128, 255]));
        let field = NormalField::decode(&normal);
        for model in Falloff::ALL {
            let lit = one(&albedo, Some(&field), None, model, light_at(-20.0, 0.5));
            assert!(lit.get_pixel(0, 0)[0] > lit.get_pixel(1, 0)[0], "{model:?}");
        }
    }

    #[test]
    fn up_facing_normal_is_lit_from_above() {
        let albedo = RgbaImage::from_pixel(1, 1, image::Rgba([200, 200, 200, 255]));
        let up = NormalField::decode(&RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([128, 255, 128, 255]),
        ));
        for model in Falloff::ALL {
            let above = one(&albedo, Some(&up), None, model, light_at(0.5, -20.0));
            let below = one(&albedo, Some(&up), None, model, light_at(0.5, 20.0));
            assert!(
                above.get_pixel(0, 0)[0] > below.get_pixel(0, 0)[0],
                "{model:?}"
            );
        }
    }

    #[test]
    fn mask_blocks_direct_light() {
        let albedo = RgbaImage::from_pixel(1, 1, image::Rgba([200, 200, 200, 255]));
        let black = RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
        let lit = one(
            &albedo,
            None,
            Some(&black),
            Falloff::Lunatic,
            light_at(0.5, 0.5),
        );
        let ambient_only = (((200.0f32 / 255.0).powi(2) * 0.15).sqrt() * 255.0).round() as u8;
        assert_eq!(lit.get_pixel(0, 0)[0], ambient_only);
    }

    #[test]
    fn inverse_square_matches_pixel_art_lighter_formula() {
        // renderPixels: x = 0, light at (10, 0), z = 25, radius 70, power 2.5, ambient 0.15.
        let albedo = RgbaImage::from_pixel(1, 1, image::Rgba([180, 120, 60, 255]));
        let lit = one(
            &albedo,
            None,
            None,
            Falloff::InverseSquare,
            light_at(10.0, 0.0),
        );
        let lin = |v: f64| {
            let v = v / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let srgb = |v: f64| {
            let s = if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            };
            (255.0 * s + 0.5).floor().clamp(0.0, 255.0) as u8
        };
        let d = (10.0f64 * 10.0 + 25.0 * 25.0).sqrt();
        let direct = 2.5 * (25.0 / d) / (1.0 + (d / 70.0).powi(2));
        for (c, v) in [180.0, 120.0, 60.0].into_iter().enumerate() {
            assert_eq!(
                lit.get_pixel(0, 0)[c],
                srgb(lin(v) * (0.15 + direct)),
                "channel {c}"
            );
        }
    }

    #[test]
    fn linear_ignores_height_for_distance() {
        // Directly under the light, Godot's texture falloff is 1 whatever the height.
        let albedo = RgbaImage::from_pixel(1, 1, image::Rgba([100, 100, 100, 255]));
        let mut low = light_at(0.5, 0.5);
        low.height = 10.0;
        let mut high = low;
        high.height = 60.0;
        let a = one(&albedo, None, None, Falloff::Linear, low);
        let b = one(&albedo, None, None, Falloff::Linear, high);
        assert_eq!(a.get_pixel(0, 0), b.get_pixel(0, 0));
        // sRGB-space blend: 100 · (0.15 + 2.5) clamps to white.
        assert_eq!(a.get_pixel(0, 0)[0], 255);
    }

    #[test]
    fn lights_add_up_and_bounded_ones_skip_far_pixels() {
        let albedo = RgbaImage::from_pixel(200, 1, image::Rgba([60, 60, 60, 255]));
        let left = light_at(5.0, 0.5);
        let right = light_at(195.0, 0.5);
        let hidden = vec![false; 200];
        for model in Falloff::ALL {
            let both = shade(&albedo, None, None, &hidden, &scene(model, &[left, right]));
            let only_left = shade(&albedo, None, None, &hidden, &scene(model, &[left]));
            assert!(
                both.get_pixel(195, 0)[0] > only_left.get_pixel(195, 0)[0],
                "{model:?}"
            );
            if model != Falloff::InverseSquare {
                // Bounded models: the far light cannot touch the left edge.
                assert_eq!(both.get_pixel(5, 0), only_left.get_pixel(5, 0), "{model:?}");
            }
        }
    }

    #[test]
    fn threaded_render_matches_single_band() {
        let (w, h) = (300u32, 300u32);
        let albedo = RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
        });
        let normal = RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x * 7 % 256) as u8, (y * 5 % 256) as u8, 200, 255])
        });
        let field = NormalField::decode(&normal);
        let lights: Vec<Light> = (0..6)
            .map(|k| light_at(40.0 + k as f32 * 45.0, 30.0 + k as f32 * 40.0))
            .collect();
        let hidden = vec![false; (w * h) as usize];
        for model in Falloff::ALL {
            let threaded = shade(&albedo, Some(&field), None, &hidden, &scene(model, &lights));
            let single = {
                // The same job as one band on this thread.
                let s = scene(model, &lights);
                let offset = if model == Falloff::InverseSquare {
                    0.0
                } else {
                    0.5
                };
                let prepared: Vec<Prepared> = s
                    .lights
                    .iter()
                    .filter_map(|l| prepare(l, model, offset, w as usize, h as usize))
                    .collect();
                let inputs = Inputs {
                    w: w as usize,
                    model,
                    offset,
                    ambient: s.ambient,
                    mask_strength: s.mask_strength,
                    lut: std::array::from_fn(|c| model.decode(c as u8)),
                    albedo: albedo.as_raw(),
                    normals: Some(&field.data),
                    mask: None,
                    hidden: &hidden,
                    lights: &prepared,
                };
                let mut out = RgbaImage::new(w, h);
                shade_rows(&inputs, 0, &mut out);
                out
            };
            assert!(threaded == single, "{model:?}");
        }
    }

    #[test]
    fn many_lights_stay_interactive() {
        // 512² sprite, 16 lights, every model: well under a frame budget in optimised builds.
        let (w, h) = (512u32, 512u32);
        let albedo = RgbaImage::from_pixel(w, h, image::Rgba([120, 110, 100, 255]));
        let field = NormalField::decode(&RgbaImage::from_pixel(
            w,
            h,
            image::Rgba([128, 128, 255, 255]),
        ));
        let lights: Vec<Light> = (0..16)
            .map(|k| light_at((k % 4) as f32 * 128.0 + 64.0, (k / 4) as f32 * 128.0 + 64.0))
            .collect();
        let hidden = vec![false; (w * h) as usize];
        for model in Falloff::ALL {
            let start = std::time::Instant::now();
            let _ = shade(&albedo, Some(&field), None, &hidden, &scene(model, &lights));
            let took = start.elapsed();
            eprintln!("{model:?}: 512² × 16 lights in {took:?}");
            assert!(
                took < std::time::Duration::from_millis(250),
                "{model:?} took {took:?}"
            );
        }
    }

    #[test]
    fn detects_border_background() {
        let mut img = RgbaImage::from_pixel(4, 4, image::Rgba([43, 124, 167, 255]));
        img.put_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        assert_eq!(detect_background(&img), Some([43, 124, 167]));
    }
}
