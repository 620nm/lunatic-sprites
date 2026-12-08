//! The "Moonfell" faceted normal-map generator: a Rust port of `generateTexture` from
//! Pixel Art Lighter v3.6.1 (<https://moonfell-rpg.com/pixel-lighter>).
//!
//! Instead of differentiating a smooth height field per pixel, it groups connected pixels
//! of the same colour into clusters and gives each cluster one quantised direction (eight
//! compass angles, four elevations). Large clusters may split into a few facets, dark
//! outlines can take the direction of the surface next to them, and one- or two-pixel
//! specks are merged into a neighbour. The result stays faceted, like the pixel art.
//!
//! Original code:
//!
//! MIT License
//!
//! Copyright (c) 2026 Red Hat Sprite
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use std::collections::VecDeque;
use std::f64::consts::FRAC_PI_2;
use std::f64::consts::FRAC_PI_4;

use image::{Rgba, RgbaImage};

use crate::generate::Preset;

/// Controls of the original Create Normal Map dialog, in its units.
#[derive(Clone, Debug, PartialEq)]
pub struct MoonfellParams {
    /// Shape Strength, 0–200 %: scales the height-field slopes.
    pub shape_strength: f32,
    /// Normal Strength, 0–300 %: tilts every final direction.
    pub normal_strength: f32,
    /// Edge Width, 0–6: smoothing passes over the height field.
    pub edge_width: u32,
    /// Facet Splitting, 0–100: how readily large clusters split into facets.
    pub facets: f32,
    /// Merge Outlines: dark, thin clusters take the direction of the surface beside them.
    pub merge_outlines: bool,
}

impl MoonfellParams {
    /// The original's `presetDefaults`, plus its per-preset Edge Width.
    pub fn from_preset(preset: Preset) -> Self {
        let (shape_strength, facets, edge_width) = match preset {
            Preset::Architecture => (100.0, 20.0, 1),
            Preset::Character => (65.0, 15.0, 2),
            Preset::Object => (100.0, 35.0, 3),
            Preset::Terrain => (110.0, 50.0, 3),
        };
        Self {
            shape_strength,
            normal_strength: 100.0,
            edge_width,
            facets,
            merge_outlines: true,
        }
    }
}

/// Storage into a JavaScript `Float32Array`; arithmetic elsewhere is double precision.
fn f32s(v: f64) -> f64 {
    v as f32 as f64
}

fn f32s3(v: [f64; 3]) -> [f64; 3] {
    v.map(f32s)
}

/// JavaScript `Math.round`: halves round towards +∞.
fn js_round(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// V8's `Math.hypot`: scaled by the largest magnitude, with Kahan summation.
fn js_hypot(values: &[f64]) -> f64 {
    let max = values.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if max == 0.0 {
        return 0.0;
    }
    let (mut sum, mut compensation) = (0.0f64, 0.0f64);
    for v in values {
        let n = v.abs() / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

fn unit([x, y, z]: [f64; 3]) -> [f64; 3] {
    let len = js_hypot(&[x, y, z]);
    let len = if len == 0.0 { 1.0 } else { len };
    [x / len, y / len, z / len]
}

struct Cluster {
    pixels: Vec<usize>,
    value: f64,
}

/// Generate an OpenGL-convention (+Y up) normal map. Transparent pixels are background
/// and keep their alpha; the output alpha copies the input.
pub fn normal_map(albedo: &RgbaImage, preset: Preset, params: &MoonfellParams) -> RgbaImage {
    let (w, h) = (albedo.width() as usize, albedo.height() as usize);
    let n = w * h;
    let a = albedo.as_raw();
    let fg: Vec<bool> = (0..n).map(|i| a[i * 4 + 3] > 0).collect();
    let lum: Vec<f64> = (0..n)
        .map(|i| {
            let k = i * 4;
            f32s(
                (0.2126 * f64::from(a[k])
                    + 0.7152 * f64::from(a[k + 1])
                    + 0.0722 * f64::from(a[k + 2]))
                    / 255.0,
            )
        })
        .collect();
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for i in (0..n).filter(|&i| fg[i]) {
        lo = lo.min(lum[i]);
        hi = hi.max(lum[i]);
    }

    // Left, right, up, down: the original's order, which decides propagation ties.
    let adjacent = |i: usize| {
        let (x, y) = (i % w, i / w);
        let mut out = [usize::MAX; 4];
        let mut len = 0;
        for (ok, j) in [
            (x > 0, i.wrapping_sub(1)),
            (x + 1 < w, i + 1),
            (y > 0, i.wrapping_sub(w)),
            (y + 1 < h, i + w),
        ] {
            if ok {
                out[len] = j;
                len += 1;
            }
        }
        (out, len)
    };
    let neighbours = |i: usize| {
        let (out, len) = adjacent(i);
        out.into_iter().take(len)
    };
    let same_rgb = |p: usize, q: usize| a[p * 4..p * 4 + 3] == a[q * 4..q * 4 + 3];

    // Connected clusters of one exact colour.
    let mut labels = vec![usize::MAX; n];
    let mut clusters: Vec<Cluster> = Vec::new();
    let mut queue = VecDeque::new();
    for i in 0..n {
        if !fg[i] || labels[i] != usize::MAX {
            continue;
        }
        let id = clusters.len();
        let mut pixels = Vec::new();
        labels[i] = id;
        queue.push_back(i);
        while let Some(p) = queue.pop_front() {
            pixels.push(p);
            for q in neighbours(p) {
                if fg[q] && labels[q] == usize::MAX && same_rgb(q, i) {
                    labels[q] = id;
                    queue.push_back(q);
                }
            }
        }
        clusters.push(Cluster {
            pixels,
            value: lum[i],
        });
    }

    // City-block distance to the silhouette edge (edge pixels are 1).
    let mut distance = vec![n as f64; n];
    for i in 0..n {
        let (x, y) = (i % w, i / w);
        let on_edge = x == 0 || x == w - 1 || y == 0 || y == h - 1;
        if fg[i] && (on_edge || neighbours(i).any(|q| !fg[q])) {
            distance[i] = 1.0;
            queue.push_back(i);
        }
    }
    while let Some(p) = queue.pop_front() {
        for q in neighbours(p) {
            if fg[q] && distance[q] > distance[p] + 1.0 {
                distance[q] = distance[p] + 1.0;
                queue.push_back(q);
            }
        }
    }

    let range = hi - lo;
    let normalized = |i: usize| {
        if range > 1e-5 {
            (lum[i] - lo) / range
        } else {
            0.75
        }
    };

    // Thin dark clusters (outlines) that Merge Outlines repaints.
    let mut thin = vec![false; n];
    if params.merge_outlines {
        for c in &clusters {
            if c.value > lo + range * 0.24 {
                continue;
            }
            let interior = c
                .pixels
                .iter()
                .filter(|&&p| adjacent(p).1 == 4 && neighbours(p).all(|q| labels[q] == labels[p]))
                .count();
            if (interior as f64) / (c.pixels.len() as f64) < 0.15 {
                for &p in &c.pixels {
                    thin[p] = true;
                }
            }
        }
    }

    // Estimated height: silhouette dome plus brightness, per preset.
    let scale = f64::from(params.shape_strength) / 100.0;
    let (dome_cap, dome, relief) = match preset {
        Preset::Architecture => (16.0, 0.0, 3.5),
        Preset::Terrain => (16.0, 0.12, 4.0),
        Preset::Character => (8.0, 0.65, 1.2),
        Preset::Object => (16.0, 0.65, 2.1),
    };
    let mut field: Vec<f64> = (0..n)
        .map(|i| {
            if fg[i] {
                f32s(distance[i].min(dome_cap).sqrt() * dome + normalized(i) * relief)
            } else {
                0.0
            }
        })
        .collect();
    for _ in 0..params.edge_width {
        field = (0..n)
            .map(|i| {
                if !fg[i] {
                    return 0.0;
                }
                let (mut sum, mut count) = (field[i] * 2.0, 2.0);
                for q in neighbours(i).filter(|&q| fg[q]) {
                    sum += field[q];
                    count += 1.0;
                }
                f32s(sum / count)
            })
            .collect();
    }

    // Per-pixel slope normal from central differences (edges reuse the centre value).
    let slope_normal = |i: usize| {
        let (x, y) = (i % w, i / w);
        let at = |q: usize| if fg[q] { field[q] } else { field[i] };
        let right = if x + 1 < w { at(i + 1) } else { field[i] };
        let left = if x > 0 { at(i - 1) } else { field[i] };
        let down = if y + 1 < h { at(i + w) } else { field[i] };
        let up = if y > 0 { at(i - w) } else { field[i] };
        unit([-(right - left) * scale, (down - up) * scale, 1.0])
    };
    let quantize = |v: [f64; 3]| {
        let v = unit(v);
        let tilt = js_hypot(&[v[0], v[1]]);
        if tilt < 0.12 {
            return [0.0, 0.0, 1.0];
        }
        let angle = js_round(v[1].atan2(v[0]) / FRAC_PI_4) * FRAC_PI_4;
        let elevation = if preset == Preset::Architecture {
            (0.6 * scale).min(0.9)
        } else if tilt < 0.3 {
            0.24
        } else if tilt < 0.6 {
            0.48
        } else if tilt < 0.85 {
            0.72
        } else {
            0.9
        };
        [
            angle.cos() * elevation,
            angle.sin() * elevation,
            (1.0 - elevation * elevation).sqrt(),
        ]
    };

    let mut dirs = vec![[0.0f64; 3]; n];
    for i in (0..n).filter(|&i| fg[i]) {
        dirs[i] = f32s3(slope_normal(i));
    }

    // One quantised direction per cluster, or a few facets for large varied clusters.
    let facets = f64::from(params.facets);
    let split_size = js_round(180.0 - facets * 1.1);
    for c in &clusters {
        let mut sum = [0.0f64; 3];
        for &p in &c.pixels {
            if preset == Preset::Architecture && js_hypot(&[dirs[p][0], dirs[p][1]]) < 0.06 {
                continue;
            }
            for k in 0..3 {
                sum[k] += dirs[p][k];
            }
        }
        if sum[2] == 0.0 {
            sum = [0.0, 0.0, 1.0];
        }
        let average = unit(sum);

        // Keys: quarter-turn sector of a tilted pixel, or 9 for near-flat pixels.
        let mut groups: Vec<(i32, Vec<usize>)> = Vec::new();
        if facets > 0.0 && c.pixels.len() as f64 >= split_size {
            for &p in &c.pixels {
                let [dx, dy, _] = dirs[p];
                let key = if js_hypot(&[dx, dy]) > 0.35 {
                    js_round(dy.atan2(dx) / FRAC_PI_2) as i32
                } else {
                    9
                };
                match groups.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, g)) => g.push(p),
                    None => groups.push((key, vec![p])),
                }
            }
        }
        let min_support = 16f64.max(c.pixels.len() as f64 * 0.16);
        let supported: Vec<&Vec<usize>> = groups
            .iter()
            .map(|(_, g)| g)
            .filter(|g| g.len() as f64 >= min_support)
            .collect();
        let mut allow = false;
        if supported.len() >= 2 {
            let means: Vec<[f64; 3]> = supported
                .iter()
                .map(|g| {
                    let mut s = [0.0f64; 3];
                    for &p in g.iter() {
                        for k in 0..3 {
                            s[k] += dirs[p][k];
                        }
                    }
                    unit(s)
                })
                .collect();
            let threshold = 0.8 - facets * 0.001;
            for i in 0..means.len() {
                for j in 0..i {
                    let dot: f64 = (0..3).map(|k| means[i][k] * means[j][k]).sum();
                    if dot < threshold {
                        allow = true;
                    }
                }
            }
        }
        let base = f32s3(quantize(average));
        for &p in &c.pixels {
            dirs[p] = base;
        }
        if allow {
            for g in &supported {
                let mut s = [0.0f64; 3];
                for &p in g.iter() {
                    let v = slope_normal(p);
                    for k in 0..3 {
                        s[k] += v[k];
                    }
                }
                let v = f32s3(quantize(s));
                for &p in g.iter() {
                    dirs[p] = v;
                }
            }
        }
    }

    // Outlines inherit the direction of the nearest surface, flooding outwards.
    if params.merge_outlines {
        let mut assigned = vec![false; n];
        for i in (0..n).filter(|&i| fg[i] && !thin[i]) {
            assigned[i] = true;
            queue.push_back(i);
        }
        while let Some(p) = queue.pop_front() {
            for q in neighbours(p) {
                if fg[q] && !assigned[q] {
                    assigned[q] = true;
                    dirs[q] = dirs[p];
                    queue.push_back(q);
                }
            }
        }
    }

    // Specks of one or two pixels with their own direction take a neighbour's.
    let mut seen = vec![false; n];
    for i in 0..n {
        if !fg[i] || seen[i] {
            continue;
        }
        let mut group = Vec::new();
        seen[i] = true;
        queue.push_back(i);
        while let Some(p) = queue.pop_front() {
            group.push(p);
            for q in neighbours(p) {
                if fg[q]
                    && !seen[q]
                    && (dirs[q][0] - dirs[i][0]).abs() < 0.001
                    && (dirs[q][1] - dirs[i][1]).abs() < 0.001
                {
                    seen[q] = true;
                    queue.push_back(q);
                }
            }
        }
        if group.len() <= 2
            && let Some(q) = group
                .iter()
                .flat_map(|&p| neighbours(p))
                .find(|&q| fg[q] && !group.contains(&q))
        {
            let d = dirs[q];
            for &p in &group {
                dirs[p] = d;
            }
        }
    }

    let gain = f64::from(params.normal_strength) / 100.0;
    let encode = |c: f64| js_round((c + 1.0) * 127.5).clamp(0.0, 255.0) as u8;
    RgbaImage::from_fn(w as u32, h as u32, |x, y| {
        let i = y as usize * w + x as usize;
        let v = if fg[i] {
            unit([dirs[i][0] * gain, dirs[i][1] * gain, dirs[i][2]])
        } else {
            [0.0, 0.0, 1.0]
        };
        Rgba([encode(v[0]), encode(v[1]), encode(v[2]), a[i * 4 + 3]])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 24×24 disc in two flat colours: a light body with a dark 1 px outline.
    fn outlined_disc() -> RgbaImage {
        RgbaImage::from_fn(24, 24, |x, y| {
            let d = ((x as f32 - 11.5).powi(2) + (y as f32 - 11.5).powi(2)).sqrt();
            if d < 9.0 {
                Rgba([200, 170, 120, 255])
            } else if d < 10.0 {
                Rgba([30, 20, 20, 255])
            } else {
                Rgba([0, 0, 0, 0])
            }
        })
    }

    #[test]
    fn directions_are_quantised_to_few_values() {
        let n = normal_map(
            &outlined_disc(),
            Preset::Object,
            &MoonfellParams::from_preset(Preset::Object),
        );
        let mut distinct: Vec<[u8; 3]> = n
            .pixels()
            .filter(|p| p[3] > 0)
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        distinct.sort_unstable();
        distinct.dedup();
        // Facets, not a smooth gradient: a handful of directions at most.
        assert!(distinct.len() <= 9, "{} directions", distinct.len());
    }

    #[test]
    fn merge_outlines_gives_outline_the_body_direction() {
        let img = outlined_disc();
        let params = MoonfellParams::from_preset(Preset::Object);
        let merged = normal_map(&img, Preset::Object, &params);
        // An outline pixel copies the body pixel next to it.
        assert_eq!(merged.get_pixel(2, 12), merged.get_pixel(3, 12));
        let alpha_kept = merged.pixels().zip(img.pixels()).all(|(m, s)| m[3] == s[3]);
        assert!(alpha_kept);
    }

    #[test]
    fn flat_terrain_is_neutral_without_texture() {
        let img = RgbaImage::from_pixel(8, 8, Rgba([90, 140, 60, 255]));
        let n = normal_map(
            &img,
            Preset::Terrain,
            &MoonfellParams::from_preset(Preset::Terrain),
        );
        assert!(n.pixels().all(|p| p.0 == [128, 128, 255, 255]));
    }
}

/// Byte-for-byte parity with the original JavaScript. The fixtures in
/// `tests/fixtures/moonfell/` are its output for `sprite.png` under these settings.
#[cfg(test)]
mod parity {
    use super::*;

    fn configs() -> [(Preset, MoonfellParams); 7] {
        let p =
            |shape_strength, normal_strength, edge_width, facets, merge_outlines| MoonfellParams {
                shape_strength,
                normal_strength,
                edge_width,
                facets,
                merge_outlines,
            };
        [
            (Preset::Architecture, p(100.0, 100.0, 1, 20.0, true)),
            (Preset::Character, p(65.0, 100.0, 2, 15.0, true)),
            (Preset::Object, p(100.0, 100.0, 3, 35.0, true)),
            (Preset::Terrain, p(110.0, 100.0, 3, 50.0, true)),
            (Preset::Object, p(170.0, 220.0, 0, 100.0, false)),
            (Preset::Character, p(40.0, 60.0, 6, 80.0, false)),
            (Preset::Architecture, p(180.0, 300.0, 4, 0.0, true)),
        ]
    }

    #[test]
    fn matches_pixel_art_lighter_output() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/moonfell");
        let sprite = image::open(dir.join("sprite.png")).unwrap().to_rgba8();
        for (k, (preset, params)) in configs().iter().enumerate() {
            let expected = image::open(dir.join(format!("sprite.{k}.png")))
                .unwrap()
                .to_rgba8();
            let actual = normal_map(&sprite, *preset, params);
            let differing = actual
                .pixels()
                .zip(expected.pixels())
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(
                differing, 0,
                "config {k} ({preset:?}): {differing} pixels differ"
            );
        }
    }
}
