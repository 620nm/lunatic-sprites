//! Ctrl+V: read files or an image from the system clipboard.
//!
//! The clipboard is read with `arboard`, which covers Windows (CF_HDROP file lists and
//! DIB/PNG images), X11, and Wayland through the data-control protocol. Copied files arrive
//! as a file list (Explorer, Dolphin, Nautilus), as `file://` URIs, or as plain or quoted
//! paths ("Copy as path"). A copied image (from Aseprite, a browser or a screenshot tool)
//! is saved as a PNG in the app's cache folder and loaded from there.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use image::RgbaImage;

/// What the clipboard holds that the app can load.
pub enum Clip {
    Files(Vec<PathBuf>),
    Image(RgbaImage),
}

/// Read the system clipboard. `None` when it holds nothing loadable or cannot be read.
pub fn read() -> Option<Clip> {
    let mut clipboard = match arboard::Clipboard::new() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[lunatic] clipboard unavailable: {e}");
            return None;
        }
    };
    if let Ok(files) = clipboard.get().file_list() {
        let files: Vec<PathBuf> = files.into_iter().filter(|p| p.is_file()).collect();
        if !files.is_empty() {
            return Some(Clip::Files(files));
        }
    }
    if let Ok(text) = clipboard.get_text() {
        let files = parse_paths(&text);
        if !files.is_empty() {
            return Some(Clip::Files(files));
        }
    }
    if let Ok(img) = clipboard.get_image() {
        return from_rgba(img.width, img.height, img.bytes.into_owned()).map(Clip::Image);
    }
    None
}

pub fn from_rgba(width: usize, height: usize, bytes: Vec<u8>) -> Option<RgbaImage> {
    RgbaImage::from_raw(
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
        bytes,
    )
    .filter(|i| i.width() > 0 && i.height() > 0)
}

/// Existing files named in pasted text: one per line, as paths or `file://` URIs.
pub fn parse_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|line| {
            let line = line.trim_matches('"').trim_matches('\'');
            let path = match line.strip_prefix("file://") {
                // file:///home/a.png, file://localhost/home/a.png, file:///C:/a.png
                Some(rest) => {
                    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
                    let decoded = percent_decode(rest)?;
                    let windows_drive = decoded.len() > 2
                        && decoded.starts_with('/')
                        && decoded.as_bytes()[2] == b':';
                    PathBuf::from(if windows_drive {
                        &decoded[1..]
                    } else {
                        &decoded[..]
                    })
                }
                None => PathBuf::from(line),
            };
            path.is_file().then_some(path)
        })
        .collect()
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%' && i + 2 < bytes.len())
            .then(|| std::str::from_utf8(&bytes[i + 1..i + 3]).ok())
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(b) = escaped {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Folder for pasted images: the user cache directory, never the system temp folder.
fn cache_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join("lunatic-sprites")
        .join("pasted")
}

/// Save a pasted image so it can be loaded (and re-exported) like any other file.
pub fn save_image(img: &RgbaImage) -> Result<PathBuf> {
    let dir = cache_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let path = dir.join(format!("pasted-{stamp}.png"));
    img.save(&path)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_uris_quoted_and_plain_paths() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("tests/fixtures/moonfell");
        let file = dir.join("sprite.png");
        let spaced_dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("paste test dir");
        std::fs::create_dir_all(&spaced_dir).unwrap();
        let spaced = spaced_dir.join("a b.png");
        std::fs::write(&spaced, b"x").unwrap();

        let uri = format!("file://{}", spaced.display()).replace(' ', "%20");
        let text = format!(
            "{}\r\n\"{}\"\n{uri}\n# comment\n/definitely/not/here.png\n",
            file.display(),
            file.display()
        );
        let got = parse_paths(&text);
        assert_eq!(got, vec![file.clone(), file, spaced.clone()]);
        assert!(parse_paths("hello world").is_empty());
        std::fs::remove_dir_all(&spaced_dir).unwrap();
    }

    #[test]
    fn decodes_percent_escapes() {
        assert_eq!(percent_decode("/a%20b/%C3%A9.png").unwrap(), "/a b/é.png");
        assert_eq!(percent_decode("/100%").unwrap(), "/100%");
    }
}
