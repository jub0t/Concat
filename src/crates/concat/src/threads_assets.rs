// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! Local Meme Vault (1-click meme picker) and B-roll Background Pool helpers.
//!
//! Resolves default workspace/app asset folders (`assets/memes`, `assets/backgrounds`),
//! scans supported images/videos, and caches lightweight RGBA thumbnails in memory so
//! browsing and inserting memes feels instantaneous.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

const MEME_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "mp4", "mov", "webm", "mkv",
];
const VIDEO_EXTS: &[&str] = &["mp4", "mov", "webm", "mkv"];
const BG_EXTS: &[&str] = &["mp4", "mov", "webm", "mkv", "png", "jpg", "jpeg", "webp"];

/// One discovered meme file inside the configured Meme Vault folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemeAsset {
    pub path: PathBuf,
    pub display_name: String,
    pub is_video: bool,
}

/// Resolves the best default `assets/<sub_dir>` directory:
/// prefers `<workspace_or_exe_root>/assets/<sub_dir>` (e.g. `D:\Concat\assets\memes`),
/// falling back to `<app_data_dir>/assets/<sub_dir>`.
pub fn default_asset_dir(data_dir: &Path, sub_dir: &str) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets").join(sub_dir));
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join("assets").join(sub_dir));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().take(6) {
            candidates.push(ancestor.join("assets").join(sub_dir));
        }
    }
    for dir in &candidates {
        if dir.is_dir() {
            return dir.clone();
        }
    }
    let fallback = data_dir.join("assets").join(sub_dir);
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

/// Resolves the effective Meme Vault directory from an optional user override.
pub fn resolve_meme_dir(override_path: &str, data_dir: &Path) -> PathBuf {
    let trimmed = override_path.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_dir() {
            return p;
        }
    }
    default_asset_dir(data_dir, "memes")
}

/// Resolves the effective B-roll Pool directory when configured (or default if non-empty).
pub fn resolve_bg_pool_dir(override_path: &str, data_dir: &Path) -> Option<PathBuf> {
    let trimmed = override_path.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_dir() {
            return Some(p);
        }
    }
    let def = default_asset_dir(data_dir, "backgrounds");
    if !scan_bg_pool_folder(&def).is_empty() {
        Some(def)
    } else {
        None
    }
}

fn has_ext(path: &Path, allowed: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|ext| allowed.contains(&ext.as_str()))
}

fn pretty_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Meme".to_owned());
    // Strip leading numeric ordering prefix like `01-` or `02_` for clean UI labels.
    let trimmed = stem
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(['-', '_', ' ']);
    let base = if trimmed.is_empty() { &stem } else { trimmed };
    base.replace(['-', '_'], " ")
}

/// Scans `dir` for supported meme images/videos sorted cleanly by filename.
pub fn scan_meme_folder(dir: &Path) -> Vec<MemeAsset> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && has_ext(p, MEME_EXTS))
        .collect();
    files.sort_by(|a, b| {
        let an = a
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let bn = b
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        an.cmp(&bn)
    });
    files
        .into_iter()
        .take(256)
        .map(|path| {
            let is_video = has_ext(&path, VIDEO_EXTS);
            let display_name = pretty_stem(&path);
            MemeAsset {
                path,
                display_name,
                is_video,
            }
        })
        .collect()
}

/// Scans `dir` for B-roll background videos/images sorted cleanly by filename.
pub fn scan_bg_pool_folder(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && has_ext(p, BG_EXTS))
        .collect();
    files.sort_by(|a, b| {
        let an = a
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let bn = b
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        an.cmp(&bn)
    });
    files
}

type ThumbEntry = (Option<SystemTime>, u64, u32, u32, Vec<u8>);

fn thumb_cache() -> &'static Mutex<HashMap<PathBuf, ThumbEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ThumbEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Loads & caches a crisp square RGBA8 thumbnail (`<= 96×96`) for an image meme.
pub fn load_meme_thumbnail(path: &Path) -> Option<slint::Image> {
    if has_ext(path, VIDEO_EXTS) {
        return None;
    }
    let md = std::fs::metadata(path).ok()?;
    let stamp = (md.modified().ok(), md.len());

    if let Ok(guard) = thumb_cache().lock()
        && let Some((cached_mod, cached_len, w, h, rgba)) = guard.get(path)
        && *cached_mod == stamp.0
        && *cached_len == stamp.1
    {
        let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(rgba, *w, *h);
        return Some(slint::Image::from_rgba8(buf));
    }

    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let thumb = img.thumbnail(96, 96).to_rgba8();
    let (w, h) = thumb.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let raw = thumb.into_raw();
    if let Ok(mut guard) = thumb_cache().lock() {
        if guard.len() > 256 {
            guard.clear();
        }
        guard.insert(path.to_path_buf(), (stamp.0, stamp.1, w, h, raw.clone()));
    }
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&raw, w, h);
    Some(slint::Image::from_rgba8(buf))
}

/// Computes varied, non-repeating B-roll segment slices `(start, duration, pool_index)`
/// across `[0.0 .. total_duration]` so background visuals change naturally every ~5s
/// (or at provided scene boundaries) without ever repeating the same clip back-to-back.
pub fn plan_broll_segments(
    pool_len: usize,
    scene_cuts: &[f64],
    total_duration: f64,
) -> Vec<(f64, f64, usize)> {
    if pool_len == 0 || total_duration <= 0.05 {
        return Vec::new();
    }

    // Build clean sorted cut points in (0.0 .. total_duration), subdividing any span > 6.5s
    // into brisk ~5.0s B-roll cuts so retention stays high even during longer scenes.
    let mut raw_points: Vec<f64> = Vec::new();
    raw_points.push(0.0);
    for &t in scene_cuts {
        if t > 1.2 && t < total_duration - 1.0 {
            raw_points.push(t);
        }
    }
    raw_points.push(total_duration);
    raw_points.sort_by(|a, b| a.total_cmp(b));

    let mut clean: Vec<f64> = Vec::with_capacity(raw_points.len());
    for pt in raw_points {
        if let Some(&last) = clean.last() {
            if pt - last < 1.2 {
                continue;
            }
        }
        clean.push(pt);
    }
    if clean.last().is_none_or(|&end| (total_duration - end).abs() > 0.05) {
        if let Some(last) = clean.last_mut() {
            *last = total_duration;
        }
    }

    let mut segments: Vec<(f64, f64, usize)> = Vec::new();
    let mut clip_cursor = 0usize;
    for pair in clean.windows(2) {
        let mut s = pair[0];
        let end = pair[1];
        let span = end - s;
        if span <= 0.05 {
            continue;
        }
        let chunks = if span > 7.0 {
            ((span / 5.0).round() as usize).max(2)
        } else {
            1
        };
        let chunk_dur = span / chunks as f64;
        for _ in 0..chunks {
            let dur = (end - s).min(chunk_dur).max(0.25);
            segments.push((s, dur, clip_cursor % pool_len));
            clip_cursor += 1;
            s += dur;
            if end - s <= 0.05 {
                break;
            }
        }
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_memes_and_broll_folders_cleanly() {
        let dir = std::env::temp_dir().join(format!("concat-assets-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("01-soc-nang.png"), b"fake").unwrap();
        std::fs::write(dir.join("02_cuoi_xiu.mp4"), b"fake").unwrap();
        std::fs::write(dir.join("notes.txt"), b"ignore").unwrap();

        let memes = scan_meme_folder(&dir);
        assert_eq!(memes.len(), 2);
        assert_eq!(memes[0].display_name, "soc nang");
        assert!(!memes[0].is_video);
        assert_eq!(memes[1].display_name, "cuoi xiu");
        assert!(memes[1].is_video);

        let bg = scan_bg_pool_folder(&dir);
        assert_eq!(bg.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plans_non_repeating_broll_segments_across_scenes() {
        let segs = plan_broll_segments(3, &[4.0, 9.0, 21.0], 25.0);
        assert!(segs.len() >= 5, "long 12s scene should subdivide cleanly");
        // Verify contiguous coverage from 0.0 to 25.0 with no consecutive duplicate indices.
        assert!((segs.first().unwrap().0 - 0.0).abs() < 1e-6);
        let total_end = segs.last().map(|s| s.0 + s.1).unwrap();
        assert!((total_end - 25.0).abs() < 0.05);
        for w in segs.windows(2) {
            assert_ne!(w[0].2, w[1].2, "adjacent B-roll cuts should differ");
        }
    }
}
