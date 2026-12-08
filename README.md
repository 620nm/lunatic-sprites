# Lunatic Sprites · Pixel Lighter

A desktop lighting preview for pixel art (Linux Wayland/X11 and Windows). It brings the
*Pixel Art Lighter* web tool's workflow to a native Rust app. Load an albedo, a normal map
and a light mask, then move a point light over the sprite to see how it reads under dynamic
light. Normal maps are created with one of two algorithms:

- **Sobel** (default): [`spritefusion-sprite-normals`](../spritefusion-sprite-normals).
  It builds a smooth height field from the silhouette's distance transform and blurred
  shading, then differentiates it per pixel. The result is smoothly shaded.
- **Moonfell**: a port of Pixel Art Lighter's own generator (`src/moonfell.rs`, MIT,
  © 2026 Red Hat Sprite). It groups connected same-colour pixels and gives each group one
  quantised direction, with optional facet splitting and outline merging. The result stays
  faceted, like the art. Its output matches the original JavaScript byte for byte
  (`tests/fixtures/moonfell/`).

**Live editing:** drop an `.aseprite` file in and keep painting in Aseprite. Each save
reloads the preview, and any created maps are rebuilt from the new pixels.

## Run

```bash
cargo run --release -- path/to/sprite.aseprite   # files on the command line are optional
```

The `spritefusion-sprite-normals` checkout must sit next to this repository, because it is a
path dependency.

## Features

- **Textures**: Albedo, Normal and Light Mask cards with Browse, Remove, Create, Modify and
  Export. Drop files on the window or on a specific card. Files named `*normal*`/`*_n` or
  `*mask*` go to those slots.
- **Paste (Ctrl+V)**: pastes a copied file (from Explorer, Dolphin, Nautilus, or a copied
  path or `file://` URI) or a copied image (from Aseprite, a browser or a screenshot tool).
  The paste goes into the card under the mouse, otherwise to the Albedo. Images are saved
  as `pasted-*.png` under the user cache folder (`%LOCALAPPDATA%` or `~/.cache`, in
  `lunatic-sprites/pasted`), so they can be re-exported. Shift+Insert works too, and text
  fields keep normal copy, cut and paste.
- **Aseprite**: frames are flattened with Aseprite's blend modes, and animated files get a
  frame picker and playback (P). Layers or groups whose names contain `normal` or `mask`
  become the Normal and Light Mask maps, even while hidden. Everything else is the albedo.
- **Hot reload**: loaded files are watched through their parent directory, which survives
  Aseprite's save-by-rename, and reloads are debounced. Created maps regenerate on reload,
  and zoom, pan and light position are kept.
- **Lighting**: a falloff model (Lunatic, Inverse square or Linear; hover for the formula),
  light color, Brightness, Falloff, Height, Ambient and Light Mask strength, each with a
  reset button. Views are Final/Albedo/Normal/Light Mask (keys 1–4). The light
  cursor can be Simple, Advanced (falloff reach ring and readout) or Off (keys 7–9).
- **Light controls**: Follow Mouse (F), or click/drag to place the light.
  Shift/Ctrl/Alt+drag adjusts Brightness/Falloff/Height.
- **Multiple lights** (up to 32): the Lights strip selects (click), removes (right-click)
  or adds (+) lights. The selected light follows the sliders, Light Color and the mouse.
  The Light Tool (L) adds a light where you click, drags lights to move them and removes
  them on right-click. Delete removes the selected light. Every light adds to the result.
- **Background**: BG Color, Detect BG (most common border color) and Hide BG. Hidden pixels
  are also left out of created maps.
- **Canvas**: Ctrl+wheel/pinch zoom at the cursor; wheel, Space+drag or middle-drag pans.
  Fit, an integer "1:1" zoom, and Export Final lighting as PNG.
- **Create Normal Map**: an Algorithm toggle (Sobel or Moonfell), presets
  (Architecture/Character/Object/Terrain) and per-cell sheet processing, DirectX green and
  invert X for both. Shows a live preview.
  - Sobel adds normal/shape/detail strength, shape radius, edge width and detail scale.
  - Moonfell adds the original's Shape Strength, Normal Strength, Edge Width, Facet
    Splitting and Merge Outlines.
- **Create Light Mask**: shading strength, darkest/lightest value, cavity darkening.
- **Modify**: Wand (contiguous or global, sourced from any map), Pencil and Marquee, where
  Shift adds and Alt removes. Normals: 9 direction buttons with Angle Strength, a clickable
  Face Angle sphere, Average Angle and Normal Strength. Masks: Relative/Fixed brightness.
  Also Fill Holes, Merge Outlines, and undo/redo (Ctrl+Z / Ctrl+Shift+Z).

## Lighting model

Per pixel: `N` is decoded from the normal map (OpenGL convention, +Y up), and `L` points from
the pixel to a light `height` px above the surface. Summed over all lights:
`final = albedo · (ambient + mix(1, mask, strength) · Σ brightness · attenuation · max(N·L, 0) · color)`.

| Model | Attenuation | Working space | Matches |
|---|---|---|---|
| Lunatic (default) | `(1 − min(d/r, 1))²`, 3D distance; zero at the radius | gamma 2.0 | This app's original look |
| Inverse square | `1 / (1 + (d/r)²)`, 3D distance to the pixel corner; never reaches zero | exact sRGB; mask is Rec. 709 luminance | Pixel Art Lighter (Moonfell) `renderPixels` |
| Linear | `max(0, 1 − d_xy/r)`, distance in the sprite plane; height only tilts `L` | sRGB (no linearisation) | Godot PointLight2D with a radial gradient texture, additive blend, no HDR 2D |

Rendering stays interactive with many lights. Lunatic and Linear only visit pixels within
each light's radius, the image is shaded in row bands across threads, and the canvas
re-renders only when a light, map or setting changes. A 512×512 sprite with 16 lights takes
about 1–3 ms in a release build (the `many_lights_stay_interactive` test).

## Platform notes

- **Wayland drops:** winit 0.30 has no file drop on Wayland, so `src/wayland_dnd.rs` listens
  for `wl_data_device` drops on winit's own `wl_display`. The listener is stopped in
  `on_exit`, before winit disconnects.
- **Windows and X11 drops:** these use winit's drop events, which arrive as egui
  `dropped_files`.
- **Icons:** icons are painted (`src/icons.rs`) and eframe's `system_fonts` feature is off,
  because egui's bundled fonts have no emoji and system fonts differ per OS.
- **Windows build from Linux:** `tools/build-windows.sh` uses `zig` as the mingw-w64 linker
  and produces `target/x86_64-pc-windows-gnu/release/lunatic-sprites.exe`. Release builds
  use the GUI subsystem, so no console window opens.

## Verification

- **Wayland drag-and-drop:** run `tools/test-wayland-dnd.sh out.png file...`. It starts a
  headless nested `kwin_wayland --virtual` with a private D-Bus. The `examples/dnd_probe.rs`
  client then begins a real drag of the files and drops them on the app, and the app saves a
  screenshot once they have loaded.
- **Drops on Windows and X11:** `src/app_tests.rs` runs full app frames headlessly, with
  `RawInput::dropped_files` set the way winit delivers drops on those platforms. It checks
  slot routing and that dropped files hot-reload.
- **Clipboard:** `src/app_tests.rs` covers egui's paste events (a `file://` URI and an
  image). A nested-KWin run with `wl-copy` (`text/uri-list`, then `image/png`) and
  `LUNATIC_PASTE=1` loaded both through arboard's Wayland data-control backend. The
  Windows build compiles the same arboard path (CF_HDROP file lists, DIB/PNG images), but
  has not been run on Windows.
- **Windows runtime:** the `.exe` was run under Wine. It loaded an Aseprite file and
  hot-reloaded it after Aseprite saved over it.

## Scripted checks

These environment variables drive the app for screenshots and regression checks:
`LUNATIC_CREATE=normal,mask`, `LUNATIC_VIEW=final|albedo|normal|mask`, `LUNATIC_LIGHT=x,y`,
`LUNATIC_OPEN=create-normal|create-mask|modify-normal|modify-mask|about|help`,
`LUNATIC_ALGORITHM=sobel|moonfell` (for created normals),
`LUNATIC_LIGHTS=x,y;x,y` (extra lights), `LUNATIC_FALLOFF=lunatic|moonfell|godot`,
`LUNATIC_LIGHT_TOOL=1`, `LUNATIC_PASTE=1` (paste the clipboard at start),
`LUNATIC_SCREENSHOT=out.png` (with `LUNATIC_SCREENSHOT_FRAMES`, default 20, and
`LUNATIC_SCREENSHOT_AFTER_LOADS`, default 0), and
`LUNATIC_KEEP_OPEN`. Example:

```bash
LUNATIC_CREATE=normal LUNATIC_LIGHT=6,4 LUNATIC_SCREENSHOT=shot.png \
  cargo run -- ~/Source/tales-from-space/assets/originals/art/items/tools/phase_lance.aseprite
```

`cargo test` runs unit tests and a smoke test over tales-from-space Aseprite files, if that
checkout exists.
