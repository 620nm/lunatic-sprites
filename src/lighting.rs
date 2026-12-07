//! CPU point-light shading of an albedo with an optional normal map and light mask.
//!
//! Model (per pixel, in native image pixels):
//! - `N` decoded from the normal map's RGB (OpenGL convention: +Y points up the image).
//! - `L` the direction from the pixel centre to a light `height` px above the surface.
//! - `attenuation = (1 - clamp(distance / falloff))²` using the 3D distance.
//! - `direct = brightness · attenuation · max(N·L, 0) · mask · light_color`
//! - `final = albedo · (ambient + direct)`, where the mask term is
//!   `mix(1, mask.r, mask_strength)`.

use image::RgbaImage;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    /// Position in image pixels (may lie outside the image).
    pub x: f32,
    pub y: f32,
    pub height: f32,
    pub falloff: f32,
    pub brightness: f32,
    pub ambient: f32,
    pub mask_strength: f32,
    pub color: [f32; 3],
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

/// Render the lit result as straight-alpha RGBA bytes.
pub fn shade(
    albedo: &RgbaImage,
    normals: Option<&NormalField>,
    mask: Option<&RgbaImage>,
    hidden: &[bool],
    light: &Light,
) -> RgbaImage {
    let (w, h) = albedo.dimensions();
    let normals = normals.filter(|n| n.width == w && n.height == h);
    let mask = mask.filter(|m| m.dimensions() == (w, h));
    let mut out = RgbaImage::new(w, h);
    let falloff = light.falloff.max(1e-3);
    let srgb_to_lin = |c: u8| {
        let v = f32::from(c) / 255.0;
        v * v
    };
    for (i, (dst, src)) in out.pixels_mut().zip(albedo.pixels()).enumerate() {
        if src[3] == 0 || hidden.get(i).copied().unwrap_or(false) {
            continue;
        }
        let x = (i as u32 % w) as f32 + 0.5;
        let y = (i as u32 / w) as f32 + 0.5;
        // Image Y grows downward; normal-map +Y points up.
        let (lx, ly, lz) = (light.x - x, y - light.y, light.height);
        let dist = (lx * lx + ly * ly + lz * lz).sqrt().max(1e-3);
        let n = normals.map_or([0.0, 0.0, 1.0], |n| n.data[i]);
        let ndotl = ((n[0] * lx + n[1] * ly + n[2] * lz) / dist).max(0.0);
        let atten = (1.0 - (dist / falloff).min(1.0)).powi(2);
        let m = mask.map_or(1.0, |m| {
            f32::from(m.get_pixel(i as u32 % w, i as u32 / w)[0]) / 255.0
        });
        let reception = 1.0 + (m - 1.0) * light.mask_strength;
        let direct = light.brightness * atten * ndotl * reception;
        let mut rgb = [0u8; 3];
        for c in 0..3 {
            // Light in a gamma-2 approximation of linear space so highlights don't wash out.
            let a = srgb_to_lin(src[c]);
            let lit = a * (light.ambient + direct * light.color[c]);
            rgb[c] = (lit.max(0.0).sqrt().min(1.0) * 255.0).round() as u8;
        }
        *dst = image::Rgba([rgb[0], rgb[1], rgb[2], src[3]]);
    }
    out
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
            ambient: 0.15,
            mask_strength: 1.0,
            color: [1.0; 3],
        }
    }

    #[test]
    fn faces_toward_the_light_are_brighter() {
        let albedo = RgbaImage::from_pixel(2, 1, image::Rgba([128, 128, 128, 255]));
        // Left pixel faces left, right pixel faces right.
        let mut normal = RgbaImage::new(2, 1);
        normal.put_pixel(0, 0, image::Rgba([0, 128, 128, 255]));
        normal.put_pixel(1, 0, image::Rgba([255, 128, 128, 255]));
        let field = NormalField::decode(&normal);
        let lit = shade(
            &albedo,
            Some(&field),
            None,
            &[false, false],
            &light_at(-20.0, 0.5),
        );
        assert!(lit.get_pixel(0, 0)[0] > lit.get_pixel(1, 0)[0]);
    }

    #[test]
    fn up_facing_normal_is_lit_from_above() {
        let albedo = RgbaImage::from_pixel(1, 1, image::Rgba([200, 200, 200, 255]));
        let up = NormalField::decode(&RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([128, 255, 128, 255]),
        ));
        let above = shade(&albedo, Some(&up), None, &[false], &light_at(0.5, -20.0));
        let below = shade(&albedo, Some(&up), None, &[false], &light_at(0.5, 20.0));
        assert!(above.get_pixel(0, 0)[0] > below.get_pixel(0, 0)[0]);
    }

    #[test]
    fn mask_blocks_direct_light() {
        let albedo = RgbaImage::from_pixel(1, 1, image::Rgba([200, 200, 200, 255]));
        let black = RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
        let lit = shade(&albedo, None, Some(&black), &[false], &light_at(0.5, 0.5));
        let ambient_only = (((200.0f32 / 255.0).powi(2) * 0.15).sqrt() * 255.0).round() as u8;
        assert_eq!(lit.get_pixel(0, 0)[0], ambient_only);
    }

    #[test]
    fn detects_border_background() {
        let mut img = RgbaImage::from_pixel(4, 4, image::Rgba([43, 124, 167, 255]));
        img.put_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        assert_eq!(detect_background(&img), Some([43, 124, 167]));
    }
}
