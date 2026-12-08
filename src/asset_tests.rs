//! Smoke tests against real Aseprite documents from the tales-from-space project, when present.

use std::path::{Path, PathBuf};

use crate::generate::{self, NormalParams};
use crate::lighting::{self, Light, NormalField};
use crate::loader;

fn assets() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let dir = Path::new(&home).join("Source/tales-from-space/assets/originals/art");
    dir.is_dir().then_some(dir)
}

#[test]
fn loads_and_lights_tales_from_space_sprites() {
    let Some(dir) = assets() else {
        eprintln!("tales-from-space assets not found; skipping");
        return;
    };
    let files = [
        "items/tools/phase_lance.aseprite",
        "items/debug/soap.aseprite",
        "turf/open_floor.aseprite",
        "fx/fire/fire_campfire_embers.aseprite",
    ];
    for rel in files {
        let path = dir.join(rel);
        if !path.exists() {
            continue;
        }
        let decoded = loader::load(&path, 0).unwrap_or_else(|e| panic!("{rel}: {e:#}"));
        let (w, h) = decoded.albedo.dimensions();
        assert!(w > 0 && h > 0, "{rel}");
        assert!(
            decoded.albedo.pixels().any(|p| p[3] > 0),
            "{rel} is fully transparent"
        );
        // Every frame decodes.
        for f in 1..decoded.frames {
            loader::load(&path, f).unwrap_or_else(|e| panic!("{rel} frame {f}: {e:#}"));
        }
        let normal = generate::normal_map(&decoded.albedo, &NormalParams::default()).unwrap();
        let field = NormalField::decode(&normal);
        let hidden = vec![false; (w * h) as usize];
        let light = Light {
            x: w as f32 / 2.0,
            y: 0.0,
            height: 25.0,
            falloff: 70.0,
            brightness: 2.5,
            color: [1.0; 3],
        };
        for model in lighting::Falloff::ALL {
            let scene = lighting::Scene {
                model,
                ambient: 0.15,
                mask_strength: 1.0,
                lights: &[light],
            };
            let lit = lighting::shade(&decoded.albedo, Some(&field), None, &hidden, &scene);
            assert_eq!(lit.dimensions(), (w, h));
        }
        eprintln!("{rel}: {w}x{h}, {} frame(s)", decoded.frames);
    }
}
