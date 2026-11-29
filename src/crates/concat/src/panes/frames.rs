// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! In-editor "Frames" quick-control pane inside the Media sidebar.
//!
//! Lets non-technical users adjust each Threads Post & Comment frame with one
//! click (add meme image/video after a post, attach a sound effect, change card
//! entrance motion, swap the Video Background, or toggle Subtitles visibility)
//! without manually dragging or rippling clips on the timeline.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use concat_host::playback::ClipSpec;
use concat_host::session::Session;
use concat_project::Command;
use concat_project::commands::{ClipMove, ClipPatch, TrackFlag, TrimEdge};
use concat_project::model::{
    Clip, ClipKind, ClipMotion, KeyEase, KeyProperty, MediaKind, MediaOrigin, Project,
};
use serde::{Deserialize, Serialize};

use crate::i18n::t;
use crate::panes::start::{
    THREADS_MEME_DURATION, background_track_id, build_ducking_keyframes,
    ensure_background_track_id, import_media_item, place_bgm_audio, place_broll_pool_summaries,
    place_still_clip, place_threads_background_summary, place_video_clip_trimmed,
    render_backdrop_rgb, save_and_import_jpeg,
};
use crate::studio::Studio;
use crate::threads_bgm::{self, BgmPreset};
use crate::threads_karaoke::KaraokeStyle;
use crate::threads_sfx::{self, SfxPreset};
use crate::ui::FrameCardData;

fn default_true() -> bool {
    true
}

/// Lightweight per-session UI state for the in-editor Frames panel.
#[derive(Default)]
pub struct FramesState {
    /// Project path the drafts belong to (auto-clears when switching projects).
    pub project_path: String,
    /// In-memory edited spoken script per frame index (does not alter card visuals).
    pub drafts: HashMap<usize, String>,
    /// Frame index currently synthesizing a replacement voiceover, if any.
    pub regenerating: Option<usize>,
    /// Cached auto-fit toggle for `project_path` (`None` = read from `threads-frames.json`, default `true`).
    pub auto_fit_bg: Option<bool>,
    /// Re-entrancy guard while multi-step Threads edits or auto-fit sync are running.
    pub syncing_bg: bool,
    /// Whether the Frames panel's quick BGM audition playback is active.
    pub bgm_playing: bool,
    bgm_preview_duration: f64,
    bgm_preview_timer: slint::Timer,
}

/// Messages emitted by the Frames panel inside the Media sidebar.
#[derive(Clone, Debug)]
pub enum FramesMsg {
    JumpFrame(i32),
    ChooseMeme(i32),
    PickVaultMeme(i32, String),
    SetMemeScale(i32, f32),
    RemoveMeme(i32),
    SetSfxPreset(i32, i32),
    ChooseSfx(i32),
    RemoveSfx(i32),
    PreviewSfx(i32),
    SetMotion(i32, i32),
    ChooseBgVideo,
    ChooseBgPoolFolder,
    ResetBgVideo,
    ToggleAutoFitBg,
    SetBgmPreset(i32),
    ChooseBgmFile,
    SetBgmVolume(f32),
    PreviewBgm,
    BgmPreviewTick,
    ToggleSubtitles,
    EditSpokenText(i32, String),
    RegenerateVoice(i32),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedFrameMeta {
    index: usize,
    label: String,
    author: String,
    text: String,
    #[serde(default)]
    spoken_text: String,
    #[serde(default)]
    is_post: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedFramesFile {
    #[serde(default)]
    tts_engine: i32,
    #[serde(default)]
    ref_audio_path: String,
    #[serde(default)]
    voice_id: String,
    #[serde(default)]
    voice_rate: String,
    #[serde(default)]
    karaoke_style: i32,
    #[serde(default)]
    card_theme: i32,
    #[serde(default = "default_true")]
    auto_fit_bg: bool,
    #[serde(default)]
    bgm_preset: Option<i32>,
    #[serde(default)]
    bgm_name: String,
    #[serde(default)]
    bgm_volume: Option<f32>,
    #[serde(default)]
    frames: Vec<SavedFrameMeta>,
}

impl Default for SavedFramesFile {
    fn default() -> Self {
        Self {
            tts_engine: 0,
            ref_audio_path: String::new(),
            voice_id: String::new(),
            voice_rate: String::new(),
            karaoke_style: 0,
            card_theme: 0,
            auto_fit_bg: true,
            bgm_preset: None,
            bgm_name: String::new(),
            bgm_volume: None,
            frames: Vec::new(),
        }
    }
}

/// Live snapshot of one Threads Post/Comment frame resolved from the active timeline.
#[derive(Clone, Debug)]
pub struct LiveFrame {
    pub index: usize,
    pub card_clip_id: String,
    pub card_track_id: String,
    pub start: f64,
    pub duration: f64,
    /// Timeline timestamp right after the card (and any embedded Threads post video) where a meme anchors.
    pub meme_anchor: f64,
    pub label: String,
    pub author: String,
    pub snippet: String,
    pub spoken_text: String,
    pub voice_busy: bool,
    pub is_post: bool,
    pub meme_clip_id: Option<String>,
    pub meme_file: String,
    pub meme_duration: f64,
    pub meme_scale: f32,
    pub sfx_clip_id: Option<String>,
    pub sfx_track_id: Option<String>,
    pub sfx_preset: SfxPreset,
    pub sfx_file: String,
    pub sfx_media_path: Option<PathBuf>,
    pub motion: i32,
}

/// Live snapshot of the whole Frames panel derived from the active project timeline.
#[derive(Clone, Debug)]
pub struct FramesSnapshot {
    pub frames: Vec<LiveFrame>,
    pub bg_name: String,
    pub auto_fit_bg: bool,
    pub bgm_preset: i32,
    pub bgm_name: String,
    pub bgm_volume: f32,
    pub bgm_playing: bool,
    pub has_subtitles: bool,
    pub subtitles_visible: bool,
    pub subtitle_track_id: Option<String>,
}

impl Default for FramesSnapshot {
    fn default() -> Self {
        Self {
            frames: Vec::new(),
            bg_name: String::new(),
            auto_fit_bg: true,
            bgm_preset: 0,
            bgm_name: String::new(),
            bgm_volume: 0.18,
            bgm_playing: false,
            has_subtitles: false,
            subtitles_visible: false,
            subtitle_track_id: None,
        }
    }
}

/// Inspects the active timeline and optional `threads-frames.json` to build the
/// live Frames panel model.
pub fn snapshot(studio: &Studio) -> FramesSnapshot {
    let Some(session) = studio.session.as_ref() else {
        return FramesSnapshot::default();
    };
    let project = studio.project();
    let timeline = project.active();
    let project_root = Path::new(session.path());
    let meta = load_saved_meta(project_root);

    let media_name = |media_id: &str| -> String {
        project
            .media
            .iter()
            .find(|m| m.id == media_id)
            .map(|m| m.name.clone())
            .unwrap_or_default()
    };
    let media_path = |media_id: &str| -> Option<PathBuf> {
        project
            .media
            .iter()
            .find(|m| m.id == media_id)
            .map(|m| project_root.join(&m.path))
    };

    // Detect background on the bottom background track (and surface live proxy progress if encoding).
    let bg_track = background_track_id(project);
    let bg_name = bg_track
        .as_deref()
        .and_then(|bg_tid| {
            let mut first_clip: Option<&concat_project::model::Clip> = None;
            let mut distinct_media: Vec<&str> = Vec::new();
            for clip in &timeline.clips {
                if clip.track_id != bg_tid {
                    continue;
                }
                let name = media_name(&clip.media_id).to_ascii_lowercase();
                if name.is_empty() || name.starts_with("threads-backdrop") {
                    continue;
                }
                if first_clip.is_none() {
                    first_clip = Some(clip);
                }
                if !distinct_media.iter().any(|id| *id == clip.media_id) {
                    distinct_media.push(&clip.media_id);
                }
            }
            first_clip.map(|clip| (clip, distinct_media.len()))
        })
        .map(|(clip, distinct_count)| {
            let base_name = media_name(&clip.media_id);
            let name = if distinct_count > 1 {
                format!("{base_name} (+{})", distinct_count - 1)
            } else {
                base_name
            };
            let proxy_pct = project
                .media
                .iter()
                .find(|m| m.id == clip.media_id)
                .and_then(|m| concat_host::proxy::progress(&m.path))
                .map(|p| (p * 100.0).round().clamp(0.0, 100.0) as i32);
            match proxy_pct {
                Some(pct) => format!("{name} · {pct}%"),
                None => name,
            }
        })
        .unwrap_or_default();

    // Detect subtitle track (any track containing Text clips).
    let subtitle_track = timeline.tracks.iter().find(|track| {
        timeline
            .clips
            .iter()
            .any(|clip| clip.track_id == track.id && clip.kind == ClipKind::Text)
    });
    let has_subtitles = subtitle_track.is_some();
    let subtitles_visible = subtitle_track.is_some_and(|t| t.visible);
    let subtitle_track_id = subtitle_track.map(|t| t.id.clone());

    // Collect Threads card clips (filename starts with `threads-card-`).
    let mut cards: Vec<&concat_project::model::Clip> = timeline
        .clips
        .iter()
        .map(|clip| clip.as_ref())
        .filter(|clip| {
            let name = media_name(&clip.media_id).to_ascii_lowercase();
            name.starts_with("threads-card-")
                || clip.name.to_ascii_lowercase().starts_with("threads-card-")
        })
        .collect();
    cards.sort_by(|a, b| a.start.total_cmp(&b.start));

    let mut frames = Vec::with_capacity(cards.len());
    for (idx, card) in cards.iter().enumerate() {
        let card_end = card.start + card.duration;
        let saved = meta
            .frames
            .iter()
            .find(|m| m.index == idx + 1)
            .or_else(|| meta.frames.get(idx));

        let is_post = saved.map(|m| m.is_post).unwrap_or(idx == 0);
        let label = saved
            .filter(|m| !m.label.trim().is_empty())
            .map(|m| m.label.clone())
            .unwrap_or_else(|| {
                if idx == 0 {
                    "Post".to_owned()
                } else {
                    format!("Comment {idx}")
                }
            });
        let author = saved.map(|m| m.author.clone()).unwrap_or_default();
        let snippet = saved.map(|m| m.text.clone()).unwrap_or_default();
        let saved_spoken = saved
            .map(|m| {
                if !m.spoken_text.trim().is_empty() {
                    m.spoken_text.clone()
                } else {
                    m.text.clone()
                }
            })
            .unwrap_or_default();
        let spoken_text = if studio.frames_state.project_path == session.path()
            && let Some(draft) = studio.frames_state.drafts.get(&idx)
        {
            draft.clone()
        } else {
            saved_spoken
        };
        let voice_busy = studio.frames_state.project_path == session.path()
            && studio.frames_state.regenerating == Some(idx);

        // Embedded Threads post video (if present) plays right after the card on the same track.
        let post_video = timeline.clips.iter().find(|clip| {
            let mname = media_name(&clip.media_id).to_ascii_lowercase();
            let cname = clip.name.to_ascii_lowercase();
            clip.track_id == card.track_id
                && clip.id != card.id
                && (clip.start - card_end).abs() <= 0.15
                && (mname.starts_with("threads-post-video-")
                    || cname.starts_with("threads-post-video-"))
        });
        let meme_anchor = post_video
            .map(|v| v.start + v.duration)
            .unwrap_or(card_end);

        // Meme clip: immediately follows this card (or its post video) on the same track.
        let meme = timeline.clips.iter().find(|clip| {
            let mname = media_name(&clip.media_id).to_ascii_lowercase();
            let cname = clip.name.to_ascii_lowercase();
            clip.track_id == card.track_id
                && clip.id != card.id
                && (clip.start - meme_anchor).abs() <= 0.15
                && !mname.starts_with("threads-card-")
                && !mname.starts_with("threads-post-video-")
                && !cname.starts_with("threads-post-video-")
                && !mname.starts_with("threads-intro-")
                && !cname.starts_with("threads-intro-")
                && !mname.starts_with("threads-outro-")
                && !cname.starts_with("threads-outro-")
        });

        // SFX clip: audio clip near `meme_anchor` on a non-voiceover/non-BGM track or named `threads-sfx-*`.
        let sfx = timeline.clips.iter().find(|clip| {
            clip.kind == ClipKind::Audio
                && clip.track_id != "T3"
                && clip.track_id != "T4"
                && ((clip.start - meme_anchor).abs() <= 0.55 || (clip.start - card_end).abs() <= 0.55)
        });

        let (sfx_clip_id, sfx_track_id, sfx_preset, sfx_file, sfx_media_path) =
            if let Some(sfx_clip) = sfx {
                let fname = media_name(&sfx_clip.media_id);
                let preset = SfxPreset::from_filename(&fname);
                let path = media_path(&sfx_clip.media_id);
                (
                    Some(sfx_clip.id.clone()),
                    Some(sfx_clip.track_id.clone()),
                    preset,
                    fname,
                    path,
                )
            } else {
                (None, None, SfxPreset::Off, String::new(), None)
            };

        let motion = match card
            .motion
            .as_ref()
            .and_then(|m| m.enter.as_ref())
            .map(|e| e.kind.as_str())
        {
            Some("pop") => 0,
            Some("slide" | "slide-up" | "slide-left") => 1,
            Some("fade") => 2,
            _ => 3,
        };

        frames.push(LiveFrame {
            index: idx,
            card_clip_id: card.id.clone(),
            card_track_id: card.track_id.clone(),
            start: card.start,
            duration: card.duration,
            meme_anchor,
            label,
            author,
            snippet,
            spoken_text,
            voice_busy,
            is_post,
            meme_clip_id: meme.map(|m| m.id.clone()),
            meme_file: meme.map(|m| media_name(&m.media_id)).unwrap_or_default(),
            meme_duration: meme.map(|m| m.duration).unwrap_or(0.0),
            meme_scale: meme
                .map(|m| (m.scale as f32).clamp(0.25, 1.50))
                .unwrap_or_else(|| studio.branding.store.normalized_meme_scale()),
            sfx_clip_id,
            sfx_track_id,
            sfx_preset,
            sfx_file,
            sfx_media_path,
            motion,
        });
    }

    let auto_fit_bg = auto_fit_bg_enabled(studio);
    let bgm_track = find_bgm_track_id(project);
    let first_bgm_clip = bgm_track.as_deref().and_then(|tid| {
        timeline
            .clips
            .iter()
            .filter(|c| c.track_id == tid && c.kind == ClipKind::Audio)
            .min_by(|a, b| a.start.total_cmp(&b.start))
    });
    let (bgm_preset, bgm_name, bgm_volume) = if let Some(clip) = first_bgm_clip {
        let mname = media_name(&clip.media_id);
        let lower = mname.to_ascii_lowercase();
        let preset = meta
            .bgm_preset
            .filter(|&p| (1..=4).contains(&p))
            .unwrap_or_else(|| {
                if lower.contains("lofi") {
                    BgmPreset::LoFiChill.index()
                } else if lower.contains("upbeat") {
                    BgmPreset::StoryUpbeat.index()
                } else if lower.contains("dramatic") {
                    BgmPreset::DramaticTea.index()
                } else {
                    BgmPreset::Custom.index()
                }
            });
        let name = if preset == BgmPreset::Custom.index() {
            if !meta.bgm_name.trim().is_empty() {
                meta.bgm_name.clone()
            } else {
                mname
            }
        } else {
            String::new()
        };
        let vol = meta
            .bgm_volume
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or_else(|| (clip.volume as f32).clamp(0.05, 0.55))
            .clamp(0.05, 0.55);
        (preset, name, vol)
    } else {
        let vol = meta
            .bgm_volume
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.18)
            .clamp(0.05, 0.55);
        (BgmPreset::Off.index(), String::new(), vol)
    };
    let bgm_playing =
        studio.frames_state.project_path == session.path() && studio.frames_state.bgm_playing;

    FramesSnapshot {
        frames,
        bg_name,
        auto_fit_bg,
        bgm_preset,
        bgm_name,
        bgm_volume,
        bgm_playing,
        has_subtitles,
        subtitles_visible,
        subtitle_track_id,
    }
}

/// Converts a live snapshot into Slint `FrameCardData` rows.
pub fn slint_rows(snap: &FramesSnapshot) -> Vec<FrameCardData> {
    snap.frames
        .iter()
        .map(|f| FrameCardData {
            index: f.index as i32,
            label: f.label.as_str().into(),
            author: f.author.as_str().into(),
            snippet: f.snippet.as_str().into(),
            spoken_text: f.spoken_text.as_str().into(),
            voice_busy: f.voice_busy,
            duration: format!("{:.1}s", f.duration).into(),
            is_post: f.is_post,
            meme_file: f.meme_file.as_str().into(),
            meme_duration: if f.meme_duration > 0.0 {
                format!("{:.1}s", f.meme_duration).into()
            } else {
                Default::default()
            },
            meme_scale: f.meme_scale,
            sfx_preset: f.sfx_preset.index(),
            sfx_file: f.sfx_file.as_str().into(),
            motion: f.motion,
        })
        .collect()
}

/// Handles one user action from the in-editor Frames panel.
pub fn handle(msg: FramesMsg, studio: &mut Studio) {
    match msg {
        FramesMsg::JumpFrame(index) => {
            let snap = snapshot(studio);
            let Some(frame) = snap.frames.get(index.max(0) as usize) else {
                return;
            };
            studio.selection = vec![frame.card_clip_id.clone()];
            studio.seek(frame.start as f32);
        }
        FramesMsg::ChooseMeme(index) => {
            let idx = index.max(0) as usize;
            let snap = snapshot(studio);
            if idx >= snap.frames.len() {
                return;
            }
            crate::host::pick_files_then(
                t("threads.chooseMeme"),
                Some((
                    "Images & Videos".to_owned(),
                    &[
                        "png", "jpg", "jpeg", "webp", "gif", "mp4", "mov", "webm", "mkv",
                    ],
                )),
                move |studio, _, _, paths| {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    apply_frame_meme(idx, &path, studio);
                },
            );
        }
        FramesMsg::PickVaultMeme(index, path) => {
            let idx = index.max(0) as usize;
            apply_frame_meme(idx, Path::new(&path), studio);
        }
        FramesMsg::SetMemeScale(index, scale) => {
            let snap = snapshot(studio);
            let Some(frame) = snap.frames.get(index.max(0) as usize) else {
                return;
            };
            let Some(meme_clip_id) = frame.meme_clip_id.clone() else {
                return;
            };
            let clamped = scale.clamp(0.25, 1.50);
            studio.apply(Command::SetClipTransform {
                clip_id: meme_clip_id,
                scale: Some(f64::from(clamped)),
                offset_x: None,
                offset_y: None,
                rotation: None,
                stretch_x: None,
                stretch_y: None,
            });
        }
        FramesMsg::RemoveMeme(index) => {
            let idx = index.max(0) as usize;
            remove_frame_meme(idx, studio);
        }
        FramesMsg::SetSfxPreset(index, preset_idx) => {
            let idx = index.max(0) as usize;
            let preset = SfxPreset::from_index(preset_idx);
            match preset {
                SfxPreset::Off => remove_frame_sfx(idx, studio),
                SfxPreset::Custom => handle(FramesMsg::ChooseSfx(index), studio),
                built_in => {
                    match threads_sfx::ensure_preset_wav(&studio.host.dirs.data, built_in) {
                        Ok(path) => apply_frame_sfx(idx, built_in, &path, studio),
                        Err(err) => studio.notify(&err, true),
                    }
                }
            }
        }
        FramesMsg::ChooseSfx(index) => {
            let idx = index.max(0) as usize;
            let snap = snapshot(studio);
            if idx >= snap.frames.len() {
                return;
            }
            crate::host::pick_files_then(
                t("threads.chooseSfx"),
                Some((
                    "Audio".to_owned(),
                    &["mp3", "wav", "m4a", "aac", "ogg", "flac"],
                )),
                move |studio, _, _, paths| {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    apply_frame_sfx(idx, SfxPreset::Custom, &path, studio);
                },
            );
        }
        FramesMsg::RemoveSfx(index) => {
            remove_frame_sfx(index.max(0) as usize, studio);
        }
        FramesMsg::PreviewSfx(index) => {
            let snap = snapshot(studio);
            let Some(frame) = snap.frames.get(index.max(0) as usize) else {
                return;
            };
            let path = if let Some(p) = frame.sfx_media_path.clone()
                && p.exists()
            {
                p
            } else if let Some(p) = frame
                .sfx_preset
                .slug()
                .and_then(|_| threads_sfx::ensure_preset_wav(&studio.host.dirs.data, frame.sfx_preset).ok())
            {
                p
            } else {
                return;
            };
            if let Ok(summary) = concat_host::media::probe(&path.to_string_lossy())
                && summary.kind == MediaKind::Audio
            {
                let dur = summary.duration.unwrap_or(1.5).clamp(0.2, 8.0);
                let dir = studio.host.dirs.data.join("threads-preview");
                let _ = std::fs::create_dir_all(&dir);
                let spec = ClipSpec {
                    path: path.to_string_lossy().into_owned(),
                    audio_stream: None,
                    start: 0.0,
                    duration: dur,
                    source_start: 0.0,
                    volume: 0.85,
                    volume_curve: Vec::new(),
                    fade_in: 0.0,
                    fade_out: 0.0,
                    speed: 1.0,
                    tempo: Vec::new(),
                    preserve_pitch: true,
                    chain: String::new(),
                    bus: None,
                };
                studio.host.playback.pause();
                studio.host.playback.set_clips(dir, vec![spec]);
                studio.host.playback.seek(0.0);
                studio.host.playback.play(0.0);
            }
        }
        FramesMsg::SetMotion(index, motion) => {
            let snap = snapshot(studio);
            let Some(frame) = snap.frames.get(index.max(0) as usize) else {
                return;
            };
            let enter = match motion {
                0 => Some(concat_project::model::ClipMove {
                    kind: "pop".to_owned(),
                    seconds: 0.40,
                }),
                1 => Some(concat_project::model::ClipMove {
                    kind: "slide-up".to_owned(),
                    seconds: 0.42,
                }),
                2 => Some(concat_project::model::ClipMove {
                    kind: "fade".to_owned(),
                    seconds: 0.42,
                }),
                _ => None,
            };
            let motion_val = enter.map(|e| ClipMotion {
                enter: Some(e),
                exit: None,
                cycle: None,
            });
            studio.apply(Command::UpdateClip {
                clip_id: frame.card_clip_id.clone(),
                patch: ClipPatch {
                    motion: Some(motion_val),
                    ..Default::default()
                },
            });
        }
        FramesMsg::ChooseBgVideo => {
            if studio.session.is_none() {
                return;
            }
            crate::host::pick_files_then(
                t("threads.chooseBgVideo"),
                Some((
                    "Video & Images".to_owned(),
                    &["mp4", "mov", "webm", "mkv", "png", "jpg", "jpeg", "webp"],
                )),
                |studio, _, _, paths| {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    apply_bg_video(&path, studio);
                },
            );
        }
        FramesMsg::ChooseBgPoolFolder => {
            if studio.session.is_none() {
                return;
            }
            let title = t("branding.chooseBgPool");
            let current = crate::threads_assets::resolve_bg_pool_dir(
                &studio.branding.store.bg_pool_folder,
                &studio.host.dirs.data,
            )
            .unwrap_or_else(|| {
                crate::threads_assets::default_asset_dir(&studio.host.dirs.data, "backgrounds")
            })
            .to_string_lossy()
            .into_owned();
            crate::host::after_dialog(
                move || crate::platform::pick_folder(&title, &current),
                |studio, _, _, folder| {
                    apply_bg_pool_folder(&folder, studio);
                },
            );
        }
        FramesMsg::ResetBgVideo => {
            reset_bg_video(studio);
        }
        FramesMsg::ToggleAutoFitBg => {
            let Some(project_path) = studio.session.as_ref().map(|s| s.path().to_owned()) else {
                return;
            };
            let next = !auto_fit_bg_enabled(studio);
            if studio.frames_state.project_path != project_path {
                studio.frames_state.project_path = project_path.clone();
                studio.frames_state.drafts.clear();
                studio.frames_state.regenerating = None;
            }
            studio.frames_state.auto_fit_bg = Some(next);
            save_auto_fit_bg(Path::new(&project_path), next);
            if next {
                studio.sync_threads_bg_now();
            }
        }
        FramesMsg::SetBgmPreset(index) => {
            apply_frame_bgm_preset(BgmPreset::from_index(index), studio);
        }
        FramesMsg::ChooseBgmFile => {
            choose_frame_bgm_file(studio);
        }
        FramesMsg::SetBgmVolume(volume) => {
            if volume.is_finite() {
                apply_frame_bgm_volume(volume.clamp(0.05, 0.55), studio);
            }
        }
        FramesMsg::PreviewBgm => {
            toggle_frame_bgm_preview(studio);
        }
        FramesMsg::BgmPreviewTick => {
            if !studio.frames_state.bgm_playing {
                studio.frames_state.bgm_preview_timer.stop();
                return;
            }
            let pos = studio.host.playback.position_now();
            if pos + 0.03 >= studio.frames_state.bgm_preview_duration {
                stop_frame_bgm_preview(studio);
            }
        }
        FramesMsg::ToggleSubtitles => {
            let snap = snapshot(studio);
            let Some(track_id) = snap.subtitle_track_id else {
                return;
            };
            studio.apply(Command::SetTrackFlag {
                track_id,
                flag: TrackFlag::Visible,
                value: !snap.subtitles_visible,
            });
        }
        FramesMsg::EditSpokenText(index, text) => {
            let Some(project_path) = studio.session.as_ref().map(|s| s.path().to_owned()) else {
                return;
            };
            let idx = index.max(0) as usize;
            if studio.frames_state.project_path != project_path {
                studio.frames_state.project_path = project_path;
                studio.frames_state.drafts.clear();
                studio.frames_state.regenerating = None;
            }
            studio.frames_state.drafts.insert(idx, text);
        }
        FramesMsg::RegenerateVoice(index) => {
            let Some(project_path) = studio.session.as_ref().map(|s| s.path().to_owned()) else {
                return;
            };
            let idx = index.max(0) as usize;
            if studio.frames_state.project_path == project_path
                && studio.frames_state.regenerating.is_some()
            {
                return;
            }
            let snap = snapshot(studio);
            let Some(frame) = snap.frames.get(idx).cloned() else {
                return;
            };
            let spoken = frame.spoken_text.trim().to_owned();
            if spoken.is_empty() {
                studio.notify(&t("frames.voiceScriptEmpty"), true);
                return;
            }
            let meta = load_saved_meta(Path::new(&project_path));
            let engine = crate::tgs::TtsEngine::from_index(meta.tts_engine);
            let ref_audio = (!meta.ref_audio_path.trim().is_empty())
                .then(|| PathBuf::from(&meta.ref_audio_path));
            let voice_id = if !meta.voice_id.trim().is_empty() {
                meta.voice_id
            } else {
                crate::tgs::VOICES[0].0.to_owned()
            };
            let voice_rate = if !meta.voice_rate.trim().is_empty() {
                meta.voice_rate
            } else {
                crate::tgs::VOICE_RATES[1].1.to_owned()
            };

            if studio.frames_state.project_path != project_path {
                studio.frames_state.project_path = project_path.clone();
                studio.frames_state.drafts.clear();
            }
            studio.frames_state.drafts.insert(idx, spoken.clone());
            studio.frames_state.regenerating = Some(idx);

            let spoken_for_worker = spoken.clone();
            let expected_project = project_path;
            crate::host::spawn_long(
                move || {
                    crate::tgs::synthesize_voice(
                        engine,
                        &spoken_for_worker,
                        &voice_id,
                        &voice_rate,
                        ref_audio.as_deref(),
                    )
                },
                move |studio, _, _, result| {
                    finish_regenerate_voice(
                        &expected_project,
                        idx,
                        &spoken,
                        result,
                        studio,
                    );
                },
            );
        }
    }
}

fn finish_regenerate_voice(
    expected_project: &str,
    idx: usize,
    spoken_text: &str,
    result: Result<crate::edge_tts::SynthesisResult, String>,
    studio: &mut Studio,
) {
    if studio.frames_state.project_path == expected_project {
        studio.frames_state.regenerating = None;
    }
    let Some(current_path) = studio.session.as_ref().map(|s| s.path().to_owned()) else {
        return;
    };
    if current_path != expected_project {
        return;
    }
    let synth = match result {
        Ok(synth) => synth,
        Err(error) => {
            studio.notify(&error, true);
            return;
        }
    };
    let snap = snapshot(studio);
    let Some(frame) = snap.frames.get(idx).cloned() else {
        return;
    };

    let project_root = Path::new(&current_path);
    let audio_dir = project_root.join("audio");
    let _ = std::fs::create_dir_all(&audio_dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let ext = crate::vieneu_tts::audio_extension(&synth.bytes);
    let audio_path = audio_dir.join(format!("threads-frame-{}-{stamp}.{ext}", idx + 1));
    if let Err(err) = std::fs::write(&audio_path, &synth.bytes) {
        studio.notify(&format!("Could not save voiceover: {err}"), true);
        return;
    }
    let summary = match concat_host::media::probe(&audio_path.to_string_lossy()) {
        Ok(s) => s,
        Err(err) => {
            studio.notify(&format!("Could not read generated voiceover: {err}"), true);
            return;
        }
    };
    let new_audio_dur = summary
        .duration
        .unwrap_or(synth.duration_seconds)
        .max(synth.duration_seconds)
        .max(0.5);
    let stored = summary.path.clone();
    let mut new_media = summary.to_new_media();
    new_media.origin = Some(MediaOrigin::Speech);
    let Some(voice_media_id) = import_media_item(new_media, &stored, studio) else {
        return;
    };

    let old_card_end = frame.start + frame.duration;
    let new_scene_dur = new_audio_dur.max(3.5) + 0.35;
    let delta = new_scene_dur - frame.duration;

    studio.frames_state.syncing_bg = true;

    // 1. Replace the existing voiceover clip on T3 aligned with this frame.
    let old_voice_ids: Vec<String> = studio
        .project()
        .active()
        .clips
        .iter()
        .filter(|c| c.track_id == "T3" && (c.start - frame.start).abs() <= 0.25)
        .map(|c| c.id.clone())
        .collect();
    if !old_voice_ids.is_empty() {
        studio.apply(Command::RemoveClips {
            clip_ids: old_voice_ids,
            ripple: false,
        });
    }

    // 2. If a subtitle track exists, remove this frame's old subtitle clips before shifting.
    let subtitle_track_id = snap.subtitle_track_id.clone();
    if let Some(ref sub_track) = subtitle_track_id {
        let old_subs: Vec<String> = studio
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| {
                c.track_id == *sub_track
                    && c.kind == ClipKind::Text
                    && c.start >= frame.start - 0.05
                    && c.start < old_card_end - 0.05
            })
            .map(|c| c.id.clone())
            .collect();
        if !old_subs.is_empty() {
            studio.apply(Command::RemoveClips {
                clip_ids: old_subs,
                ripple: false,
            });
        }
    }

    // 3. Shift everything after the card (including this frame's meme/SFX and all later scenes)
    //    and trim the card clip on T2 — keeping the card image itself completely unchanged!
    if delta > 0.0 {
        shift_after(studio, old_card_end, delta);
        studio.apply(Command::TrimClip {
            clip_id: frame.card_clip_id.clone(),
            edge: TrimEdge::End,
            delta,
            ripple: false,
        });
    } else if delta < -1e-4 {
        studio.apply(Command::TrimClip {
            clip_id: frame.card_clip_id.clone(),
            edge: TrimEdge::End,
            delta,
            ripple: false,
        });
        shift_after(studio, old_card_end, delta);
    }

    // 4. Place the new voiceover clip on T3 at `frame.start`.
    studio.apply(Command::AddClip {
        media_id: voice_media_id,
        track_id: "T3".to_owned(),
        start: frame.start,
        ripple: false,
    });

    // 5. Re-generate karaoke subtitle clips for this frame if the project has a subtitle track.
    if let Some(sub_track) = subtitle_track_id {
        let meta = load_saved_meta(project_root);
        let style = match KaraokeStyle::from_index(meta.karaoke_style) {
            KaraokeStyle::Off => KaraokeStyle::ClassicGold,
            other => other,
        };
        let cmds = crate::threads_karaoke::build_scene_karaoke_commands(
            &sub_track,
            spoken_text,
            frame.start,
            new_audio_dur.max(1.0),
            &synth.word_timings,
            style,
        );
        if !cmds.is_empty() {
            let _ = studio.apply(Command::Batch { commands: cmds });
        }
    }

    studio.frames_state.syncing_bg = false;
    sync_bg_and_bgm_if_enabled(studio);
    save_updated_spoken_text(project_root, idx, &frame.label, spoken_text);
    studio.notify(
        &crate::i18n::tf("frames.voiceRegenDone", &[&frame.label]),
        false,
    );
}

type MetaCache = Option<(PathBuf, Option<std::time::SystemTime>, u64, SavedFramesFile)>;

fn meta_cache() -> &'static std::sync::Mutex<MetaCache> {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<MetaCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn write_saved_meta(project_path: &Path, meta: &SavedFramesFile) {
    let path = project_path.join("threads-frames.json");
    if let Ok(bytes) = serde_json::to_vec_pretty(meta)
        && std::fs::write(&path, bytes).is_ok()
    {
        let stamp = std::fs::metadata(&path)
            .ok()
            .map(|md| (md.modified().ok(), md.len()));
        if let Ok(mut guard) = meta_cache().lock() {
            *guard = stamp.map(|(m, len)| (path, m, len, meta.clone()));
        }
    }
}

fn save_updated_spoken_text(project_path: &Path, idx: usize, label: &str, spoken_text: &str) {
    let mut meta = load_saved_meta(project_path);
    if let Some(entry) = meta.frames.iter_mut().find(|m| m.index == idx + 1) {
        entry.spoken_text = spoken_text.to_owned();
    } else {
        meta.frames.push(SavedFrameMeta {
            index: idx + 1,
            label: label.to_owned(),
            author: String::new(),
            text: String::new(),
            spoken_text: spoken_text.to_owned(),
            is_post: idx == 0,
        });
    }
    write_saved_meta(project_path, &meta);
}

fn save_auto_fit_bg(project_path: &Path, enabled: bool) {
    let mut meta = load_saved_meta(project_path);
    meta.auto_fit_bg = enabled;
    write_saved_meta(project_path, &meta);
}

fn save_bgm_meta(project_path: &Path, preset: Option<i32>, name: Option<String>, volume: Option<f32>) {
    let mut meta = load_saved_meta(project_path);
    if let Some(p) = preset {
        meta.bgm_preset = Some(p);
    }
    if let Some(n) = name {
        meta.bgm_name = n;
    }
    if let Some(v) = volume {
        meta.bgm_volume = Some(v.clamp(0.05, 0.55));
    }
    write_saved_meta(project_path, &meta);
}

fn find_bgm_track_id(project: &Project) -> Option<String> {
    if is_threads_bgm_track(project, "T4") {
        return Some("T4".to_owned());
    }
    project
        .active()
        .tracks
        .iter()
        .find(|t| is_threads_bgm_track(project, &t.id))
        .map(|t| t.id.clone())
}

fn ensure_bgm_track_id(studio: &mut Studio) -> Option<String> {
    if let Some(existing) = find_bgm_track_id(studio.project()) {
        return Some(existing);
    }
    let t4_empty = {
        let timeline = studio.project().active();
        timeline.tracks.iter().any(|t| t.id == "T4")
            && !timeline.clips.iter().any(|c| c.track_id == "T4")
    };
    if t4_empty {
        return Some("T4".to_owned());
    }
    studio.apply(Command::AddTrack { bottom: true })
}

fn collect_speech_spans(project: &Project) -> Vec<(f64, f64)> {
    let timeline = project.active();
    let mut spans: Vec<(f64, f64)> = timeline
        .clips
        .iter()
        .filter(|clip| {
            let is_speech = clip.kind == ClipKind::Audio
                && (clip.track_id == "T3"
                    || project
                        .media
                        .iter()
                        .any(|m| m.id == clip.media_id && m.origin == Some(MediaOrigin::Speech)));
            let is_post_video_audio = clip.kind == ClipKind::Video
                && clip.muted != Some(true)
                && clip.volume > 0.01
                && (clip
                    .name
                    .to_ascii_lowercase()
                    .starts_with("threads-post-video-")
                    || project.media.iter().any(|m| {
                        m.id == clip.media_id
                            && m.name.to_ascii_lowercase().starts_with("threads-post-video-")
                    }));
            is_speech || is_post_video_audio
        })
        .map(|clip| (clip.start, clip.start + clip.duration))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    spans
}

fn stop_frame_bgm_preview(studio: &mut Studio) {
    studio.frames_state.bgm_preview_timer.stop();
    let was_playing = studio.frames_state.bgm_playing;
    studio.frames_state.bgm_playing = false;
    studio.frames_state.bgm_preview_duration = 0.0;
    if !was_playing {
        return;
    }
    studio.host.playback.pause();
    if studio.session.is_some() {
        studio.sync_audio();
    } else {
        studio.host.playback.set_clips(PathBuf::new(), Vec::new());
    }
}

fn remove_existing_bgm_clips(studio: &mut Studio, bgm_tid: &str) {
    let old_ids: Vec<String> = studio
        .project()
        .active()
        .clips
        .iter()
        .filter(|c| c.track_id == bgm_tid && c.kind == ClipKind::Audio)
        .map(|c| c.id.clone())
        .collect();
    if !old_ids.is_empty() {
        studio.apply(Command::RemoveClips {
            clip_ids: old_ids,
            ripple: false,
        });
    }
}

fn apply_frame_bgm_source(
    studio: &mut Studio,
    src_path: &Path,
    preset: BgmPreset,
    display_name: &str,
    volume: f32,
) {
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    stop_frame_bgm_preview(studio);
    studio.frames_state.syncing_bg = true;
    let Some(bgm_tid) = ensure_bgm_track_id(studio) else {
        studio.frames_state.syncing_bg = false;
        return;
    };
    remove_existing_bgm_clips(studio, &bgm_tid);

    let bgm_target = unmuted_affiliate_start(studio.project())
        .unwrap_or_else(|| timeline_content_duration(studio))
        .max(1.0);
    let speech_spans = collect_speech_spans(studio.project());
    let audio_dir = project_path.join("audio");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let tag = preset.slug().unwrap_or("custom");
    let dest_stem = format!("threads-bgm-{tag}-{stamp}");
    let vol = volume.clamp(0.05, 0.55);

    let ok = place_bgm_audio(
        src_path,
        &dest_stem,
        vol,
        bgm_target,
        &speech_spans,
        &audio_dir,
        &bgm_tid,
        studio,
    );
    studio.frames_state.syncing_bg = false;
    if ok {
        save_bgm_meta(
            &project_path,
            Some(preset.index()),
            Some(display_name.to_owned()),
            Some(vol),
        );
        studio.sync_audio();
        studio.notify(&t("frames.bgmUpdated"), false);
    }
}

fn apply_frame_bgm_preset(preset: BgmPreset, studio: &mut Studio) {
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    stop_frame_bgm_preview(studio);
    match preset {
        BgmPreset::Off => {
            studio.frames_state.syncing_bg = true;
            if let Some(bgm_tid) = find_bgm_track_id(studio.project()) {
                remove_existing_bgm_clips(studio, &bgm_tid);
            }
            studio.frames_state.syncing_bg = false;
            save_bgm_meta(&project_path, Some(BgmPreset::Off.index()), Some(String::new()), None);
            studio.sync_audio();
            studio.notify(&t("frames.bgmRemoved"), false);
        }
        BgmPreset::Custom => {
            choose_frame_bgm_file(studio);
        }
        built_in => {
            let snap = snapshot(studio);
            match threads_bgm::ensure_preset_wav(&studio.host.dirs.data, built_in) {
                Ok(path) => apply_frame_bgm_source(studio, &path, built_in, "", snap.bgm_volume),
                Err(error) => studio.notify(&error, true),
            }
        }
    }
}

fn choose_frame_bgm_file(studio: &mut Studio) {
    if studio.session.is_none() {
        return;
    }
    stop_frame_bgm_preview(studio);
    crate::host::pick_files_then(
        t("threads.chooseBgm"),
        Some((
            "Audio".to_owned(),
            &["mp3", "wav", "m4a", "aac", "ogg", "flac"],
        )),
        |studio, _, _, paths| {
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let snap = snapshot(studio);
            let display = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            apply_frame_bgm_source(studio, &path, BgmPreset::Custom, &display, snap.bgm_volume);
        },
    );
}

fn apply_frame_bgm_volume(volume: f32, studio: &mut Studio) {
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    let vol = volume.clamp(0.05, 0.55);
    save_bgm_meta(&project_path, None, None, Some(vol));

    let Some(bgm_tid) = find_bgm_track_id(studio.project()) else {
        return;
    };
    let speech_spans = collect_speech_spans(studio.project());
    let bgm_clips: Vec<(String, f64, f64)> = studio
        .project()
        .active()
        .clips
        .iter()
        .filter(|c| c.track_id == bgm_tid && c.kind == ClipKind::Audio)
        .map(|c| (c.id.clone(), c.start, c.duration))
        .collect();
    if bgm_clips.is_empty() {
        return;
    }

    let base_vol = f64::from(vol).clamp(0.02, 0.55);
    let duck_vol = (base_vol * 0.38).clamp(0.015, 0.16);
    let swell_vol = (base_vol * 1.15).clamp(base_vol, 0.60);

    studio.frames_state.syncing_bg = true;
    for (clip_id, clip_start, clip_dur) in bgm_clips {
        let keys = build_ducking_keyframes(clip_start, clip_dur, &speech_spans, duck_vol, swell_vol);
        let has_variation = keys
            .first()
            .is_some_and(|&(_, first)| keys.iter().any(|&(_, v)| (v - first).abs() > 0.01));
        studio.apply(Command::ClearClipKeys {
            clip_id: clip_id.clone(),
            property: KeyProperty::Volume,
        });
        studio.apply(Command::UpdateClip {
            clip_id: clip_id.clone(),
            patch: ClipPatch {
                volume: Some(if has_variation { base_vol } else { duck_vol }),
                ..Default::default()
            },
        });
        if has_variation {
            for (frac, value) in keys {
                studio.apply(Command::SetClipKey {
                    clip_id: clip_id.clone(),
                    property: KeyProperty::Volume,
                    at: frac,
                    value,
                    ease: KeyEase::LINEAR,
                });
            }
        }
    }
    studio.frames_state.syncing_bg = false;
    studio.sync_audio();
}

fn toggle_frame_bgm_preview(studio: &mut Studio) {
    if studio.frames_state.bgm_playing {
        stop_frame_bgm_preview(studio);
        return;
    }
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    let snap = snapshot(studio);
    if snap.bgm_preset == BgmPreset::Off.index() {
        return;
    }
    let audio_path = find_bgm_track_id(studio.project())
        .and_then(|tid| {
            let project = studio.project();
            let clip = project
                .active()
                .clips
                .iter()
                .find(|c| c.track_id == tid && c.kind == ClipKind::Audio)?;
            let media = project.media.iter().find(|m| m.id == clip.media_id)?;
            let candidate = project_path.join(&media.path);
            candidate.exists().then_some(candidate)
        })
        .or_else(|| {
            let preset = BgmPreset::from_index(snap.bgm_preset);
            threads_bgm::ensure_preset_wav(&studio.host.dirs.data, preset).ok()
        });
    let Some(path) = audio_path else {
        return;
    };
    let Ok(summary) = concat_host::media::probe(&path.to_string_lossy()) else {
        return;
    };
    if summary.kind != MediaKind::Audio {
        return;
    }
    let duration = summary.duration.unwrap_or(10.0).clamp(0.5, 15.0);
    let preview_dir = studio.host.dirs.data.join("threads-preview");
    let _ = std::fs::create_dir_all(&preview_dir);
    let spec = ClipSpec {
        path: path.to_string_lossy().into_owned(),
        audio_stream: None,
        start: 0.0,
        duration,
        source_start: 0.0,
        volume: snap.bgm_volume.clamp(0.15, 0.75),
        volume_curve: Vec::new(),
        fade_in: 0.0,
        fade_out: 0.3,
        speed: 1.0,
        tempo: Vec::new(),
        preserve_pitch: true,
        chain: String::new(),
        bus: None,
    };
    studio.host.playback.pause();
    studio.host.playback.set_clips(preview_dir, vec![spec]);
    studio.host.playback.seek(0.0);
    studio.host.playback.play(0.0);

    let proj_str = project_path.to_string_lossy().into_owned();
    if studio.frames_state.project_path != proj_str {
        studio.frames_state.project_path = proj_str;
        studio.frames_state.drafts.clear();
        studio.frames_state.regenerating = None;
    }
    studio.frames_state.bgm_playing = true;
    studio.frames_state.bgm_preview_duration = duration;
    studio.frames_state.bgm_preview_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(60),
        || {
            crate::host::Shell::with(|shell, app| {
                if let Ok(mut studio) = shell.studio.try_borrow_mut() {
                    studio.handle(crate::panes::Msg::Frames(FramesMsg::BgmPreviewTick));
                }
                if let Ok(studio) = shell.studio.try_borrow() {
                    studio.publish_chrome(&app, &shell.models);
                }
            });
        },
    );
}

fn load_saved_meta(project_path: &Path) -> SavedFramesFile {
    let path = project_path.join("threads-frames.json");
    let Ok(md) = std::fs::metadata(&path) else {
        return SavedFramesFile::default();
    };
    let stamp = (md.modified().ok(), md.len());
    let cache = meta_cache();
    if let Ok(guard) = cache.lock()
        && let Some((cached_path, cached_mod, cached_len, cached_meta)) = guard.as_ref()
        && *cached_path == path
        && *cached_mod == stamp.0
        && *cached_len == stamp.1
    {
        return cached_meta.clone();
    }
    let parsed = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SavedFramesFile>(&bytes).ok())
        .unwrap_or_default();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((path, stamp.0, stamp.1, parsed.clone()));
    }
    parsed
}

/// Returns `true` when the active timeline belongs to a Threads video project
/// (contains Threads cards or the Threads backdrop).
pub(crate) fn is_threads_project(project: &Project) -> bool {
    let timeline = project.active();
    timeline.clips.iter().any(|clip| {
        let name = project
            .media
            .iter()
            .find(|m| m.id == clip.media_id)
            .map(|m| m.name.to_ascii_lowercase())
            .unwrap_or_else(|| clip.name.to_ascii_lowercase());
        name.starts_with("threads-card-")
            || name.starts_with("threads-backdrop")
            || clip.name.to_ascii_lowercase().starts_with("threads-card-")
    })
}

/// Returns `true` when `track_id` contains only Threads auto-BGM clips (`threads-bgm*`).
pub(crate) fn is_threads_bgm_track(project: &Project, track_id: &str) -> bool {
    let timeline = project.active();
    let mut found = false;
    for clip in &timeline.clips {
        if clip.track_id != track_id {
            continue;
        }
        if clip.kind != ClipKind::Audio {
            return false;
        }
        let name = project
            .media
            .iter()
            .find(|m| m.id == clip.media_id)
            .map(|m| m.name.to_ascii_lowercase())
            .unwrap_or_else(|| clip.name.to_ascii_lowercase());
        if !name.starts_with("threads-bgm") {
            return false;
        }
        found = true;
    }
    found
}

/// Returns whether auto-fit background & BGM is enabled for the currently open project.
pub(crate) fn auto_fit_bg_enabled(studio: &Studio) -> bool {
    let Some(session) = studio.session.as_ref() else {
        return true;
    };
    if studio.frames_state.project_path == session.path()
        && let Some(enabled) = studio.frames_state.auto_fit_bg
    {
        return enabled;
    }
    load_saved_meta(Path::new(session.path())).auto_fit_bg
}

/// Returns `true` when automatic background/BGM length sync should run on edits.
pub(crate) fn auto_fit_active(studio: &Studio) -> bool {
    studio.session.is_some()
        && is_threads_project(studio.project())
        && auto_fit_bg_enabled(studio)
}

/// Returns the saved Threads card theme for this project (Dark by default).
pub(crate) fn saved_card_theme(project_path: &Path) -> concat_text::threads_card::ThreadsCardTheme {
    if load_saved_meta(project_path).card_theme == 1 {
        concat_text::threads_card::ThreadsCardTheme::Light
    } else {
        concat_text::threads_card::ThreadsCardTheme::Dark
    }
}

/// Returns the saved TTS settings (engine, voice_id, voice_rate, optional ref_audio)
/// for this project so Outro voiceovers match the narrator voice seamlessly.
pub(crate) fn saved_tts_settings(
    project_path: &Path,
) -> (crate::tgs::TtsEngine, String, String, Option<PathBuf>) {
    let meta = load_saved_meta(project_path);
    let engine = crate::tgs::TtsEngine::from_index(meta.tts_engine);
    let ref_audio = (!meta.ref_audio_path.trim().is_empty())
        .then(|| PathBuf::from(&meta.ref_audio_path));
    let voice_id = if !meta.voice_id.trim().is_empty() {
        meta.voice_id
    } else {
        crate::tgs::VOICES[0].0.to_owned()
    };
    let voice_rate = if !meta.voice_rate.trim().is_empty() {
        meta.voice_rate
    } else {
        crate::tgs::VOICE_RATES[1].1.to_owned()
    };
    (engine, voice_id, voice_rate, ref_audio)
}

/// Returns the dedicated Logo Watermark track id when the track contains only
/// `threads-logo-watermark*` image overlay clip(s).
pub(crate) fn logo_track_id(project: &Project) -> Option<String> {
    let timeline = project.active();
    timeline.tracks.iter().rev().find_map(|track| {
        let mut found = false;
        for clip in &timeline.clips {
            if clip.track_id != track.id {
                continue;
            }
            if clip.kind != ClipKind::Image {
                return None;
            }
            let name = project
                .media
                .iter()
                .find(|m| m.id == clip.media_id)
                .map(|m| m.name.to_ascii_lowercase())
                .unwrap_or_else(|| clip.name.to_ascii_lowercase());
            if !name.starts_with(crate::panes::branding::LOGO_PREFIX)
                && !clip
                    .name
                    .to_ascii_lowercase()
                    .starts_with(crate::panes::branding::LOGO_PREFIX)
            {
                return None;
            }
            found = true;
        }
        found.then(|| track.id.clone())
    })
}

/// If an unmuted Affiliate Outro video exists on the timeline, returns its start time
/// so auto-BGM (`T4`) cleanly stops before the Affiliate clip's own voiceover/audio.
fn unmuted_affiliate_start(project: &Project) -> Option<f64> {
    project
        .active()
        .clips
        .iter()
        .filter(|clip| {
            clip.kind == ClipKind::Video
                && clip.muted != Some(true)
                && clip.volume > 0.01
                && clip
                    .name
                    .to_ascii_lowercase()
                    .starts_with(crate::panes::branding::OUTRO_AFFILIATE_PREFIX)
        })
        .map(|clip| clip.start)
        .reduce(f64::min)
        .filter(|&start| start >= 0.5)
}

/// Computes the latest end timestamp across all non-background, non-BGM, non-Logo content clips.
fn content_end_of(project: &Project) -> Option<f64> {
    let bg_tid = background_track_id(project);
    let logo_tid = logo_track_id(project);
    let bgm_managed = is_threads_bgm_track(project, "T4");
    let mut max_end: Option<f64> = None;
    for clip in &project.active().clips {
        if bg_tid.as_deref() == Some(clip.track_id.as_str()) {
            continue;
        }
        if logo_tid.as_deref() == Some(clip.track_id.as_str()) {
            continue;
        }
        if bgm_managed && clip.track_id == "T4" {
            continue;
        }
        let end = clip.start + clip.duration;
        max_end = Some(match max_end {
            Some(prev) => prev.max(end),
            None => end,
        });
    }
    max_end
}

fn timeline_content_duration(studio: &Studio) -> f64 {
    content_end_of(studio.project()).unwrap_or(1.0).max(1.0)
}

pub(crate) fn timeline_content_duration_pub(studio: &Studio) -> f64 {
    timeline_content_duration(studio)
}

type TrackFingerprint = Vec<(String, u64, u64)>;

fn track_fingerprint(project: &Project, track_id: &str) -> TrackFingerprint {
    let mut fp: TrackFingerprint = project
        .active()
        .clips
        .iter()
        .filter(|c| c.track_id == track_id)
        .map(|c| {
            (
                c.id.clone(),
                (c.start * 1000.0).round() as u64,
                (c.duration * 1000.0).round() as u64,
            )
        })
        .collect();
    fp.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    fp
}

/// Pre-edit snapshot of content duration and managed background/BGM/Logo tracks so
/// auto-fit only adjusts tracks the user did NOT edit directly.
#[derive(Clone, Debug)]
pub(crate) struct AutoFitStamp {
    content_end: Option<f64>,
    bg_fp: TrackFingerprint,
    bgm_fp: TrackFingerprint,
    logo_fp: TrackFingerprint,
}

impl AutoFitStamp {
    pub(crate) fn capture(project: &Project) -> Self {
        let bg_fp = background_track_id(project)
            .map(|tid| track_fingerprint(project, &tid))
            .unwrap_or_default();
        let bgm_fp = if is_threads_bgm_track(project, "T4") {
            track_fingerprint(project, "T4")
        } else {
            Vec::new()
        };
        let logo_fp = logo_track_id(project)
            .map(|tid| track_fingerprint(project, &tid))
            .unwrap_or_default();
        Self {
            content_end: content_end_of(project),
            bg_fp,
            bgm_fp,
            logo_fp,
        }
    }
}

pub(crate) trait EditSink {
    fn project(&self) -> &Project;
    fn apply_cmd(&mut self, command: Command) -> Option<String>;
}

struct SessionSink<'a> {
    session: &'a mut Session,
    gesture: Option<&'a str>,
}

impl EditSink for SessionSink<'_> {
    fn project(&self) -> &Project {
        self.session.project()
    }

    fn apply_cmd(&mut self, command: Command) -> Option<String> {
        self.session
            .apply_within(self.gesture, command)
            .ok()
            .and_then(|view| view.created_id)
    }
}

/// Runs after a committed edit in `Studio::apply` / `Studio::apply_within`,
/// folding any automatic `T1` background and `T4` BGM adjustments into `gesture`.
pub(crate) fn auto_fit_after_edit(
    session: &mut Session,
    before: &AutoFitStamp,
    gesture: Option<&str>,
) {
    let mut sink = SessionSink { session, gesture };
    let _ = auto_fit_after_edit_with(&mut sink, before);
}

/// Immediately synchronizes `T1` background, `T4` BGM, and Logo Watermark to current content length.
pub(crate) fn sync_bg_and_bgm_in_session(session: &mut Session, gesture: Option<&str>) -> bool {
    let Some(target_end) = content_end_of(session.project()).filter(|&e| e >= 0.5) else {
        return false;
    };
    let mut sink = SessionSink { session, gesture };
    sync_bg_and_bgm_with(&mut sink, target_end, true, true, true)
}

fn auto_fit_after_edit_with<S: EditSink>(sink: &mut S, before: &AutoFitStamp) -> bool {
    let after = AutoFitStamp::capture(sink.project());
    let Some(target_end) = after.content_end.filter(|&e| e >= 0.5) else {
        return false;
    };
    let changed_len = before
        .content_end
        .map_or(true, |prev| (target_end - prev).abs() > 0.02);
    if !changed_len {
        return false;
    }
    let sync_bg = !after.bg_fp.is_empty() && after.bg_fp == before.bg_fp;
    let sync_bgm = !after.bgm_fp.is_empty() && after.bgm_fp == before.bgm_fp;
    let sync_logo = !after.logo_fp.is_empty() && after.logo_fp == before.logo_fp;
    if !sync_bg && !sync_bgm && !sync_logo {
        return false;
    }
    sync_bg_and_bgm_with(sink, target_end, sync_bg, sync_bgm, sync_logo)
}

fn sync_bg_and_bgm_with<S: EditSink>(
    sink: &mut S,
    target_end: f64,
    sync_bg: bool,
    sync_bgm: bool,
    sync_logo: bool,
) -> bool {
    let mut changed = false;
    if sync_bg {
        changed |= sync_background_track_with(sink, target_end);
    }
    if sync_bgm {
        let bgm_target = unmuted_affiliate_start(sink.project())
            .map(|aff_start| target_end.min(aff_start))
            .unwrap_or(target_end);
        changed |= sync_bgm_track_with(sink, bgm_target);
    }
    if sync_logo {
        changed |= sync_logo_track_with(sink, target_end);
    }
    changed
}

/// Extends or trims the dedicated Logo Watermark clip so it always covers the full video length.
fn sync_logo_track_with<S: EditSink>(sink: &mut S, target_end: f64) -> bool {
    let Some(logo_tid) = logo_track_id(sink.project()) else {
        return false;
    };
    let clips: Vec<Clip> = sink
        .project()
        .active()
        .clips
        .iter()
        .filter(|c| c.track_id == logo_tid)
        .map(|c| (**c).clone())
        .collect();
    if clips.len() != 1 || clips[0].kind != ClipKind::Image {
        return false;
    }
    let clip = &clips[0];
    let desired = (target_end - clip.start).max(0.25);
    let delta = desired - clip.duration;
    if delta.abs() > 0.02 {
        sink.apply_cmd(Command::TrimClip {
            clip_id: clip.id.clone(),
            edge: TrimEdge::End,
            delta,
            ripple: false,
        });
        return true;
    }
    false
}

/// Smart non-destructive co-scaling for the bottom background track (`T1`):
/// - Single image: trims end directly.
/// - Video(s): extends the final clip within unused source footage first (preserving
///   `source_start`, `scale`, `offset`, `rotation`, `effects`), appends looping copies via
///   `MatchClip` only if content exceeds source duration, and shrinks cleanly by removing
///   trailing loop copies and trimming the surviving final clip.
fn sync_background_track_with<S: EditSink>(sink: &mut S, target_end: f64) -> bool {
    let Some(bg_tid) = background_track_id(sink.project()) else {
        return false;
    };
    let mut clips: Vec<Clip> = sink
        .project()
        .active()
        .clips
        .iter()
        .filter(|c| c.track_id == bg_tid)
        .map(|c| (**c).clone())
        .collect();
    if clips.is_empty() {
        return false;
    }
    clips.sort_by(|a, b| a.start.total_cmp(&b.start));

    if clips.len() == 1 && clips[0].kind == ClipKind::Image {
        let clip = &clips[0];
        let target_dur = (target_end - clip.start).max(0.25);
        let delta = target_dur - clip.duration;
        if delta.abs() > 0.02 {
            sink.apply_cmd(Command::TrimClip {
                clip_id: clip.id.clone(),
                edge: TrimEdge::End,
                delta,
                ripple: false,
            });
            return true;
        }
        return false;
    }

    if !clips.iter().all(|c| c.kind == ClipKind::Video) {
        return false;
    }

    let current_end = clips
        .iter()
        .map(|c| c.start + c.duration)
        .fold(0.0f64, f64::max);
    let mut changed = false;

    if target_end > current_end + 0.04 {
        let last = clips.last().expect("non-empty clips").clone();
        let media_dur = sink
            .project()
            .media
            .iter()
            .find(|m| m.id == last.media_id)
            .and_then(|m| m.duration)
            .unwrap_or(last.duration)
            .max(0.5);
        let speed = last.speed.max(0.05);
        let max_dur = ((media_dur - last.source_start).max(0.0) / speed).max(last.duration);
        let available = (max_dur - last.duration).max(0.0);
        let need = target_end - current_end;
        let grow = need.min(available);

        let mut at = current_end;
        if grow > 0.02 {
            sink.apply_cmd(Command::TrimClip {
                clip_id: last.id.clone(),
                edge: TrimEdge::End,
                delta: grow,
                ripple: false,
            });
            changed = true;
            at = sink
                .project()
                .active()
                .clip(&last.id)
                .map(|c| c.start + c.duration)
                .unwrap_or(current_end + grow);
        }

        if target_end - at > 0.04 {
            let mut template = last.clone();
            template.fade_in = 0.0;
            template.fade_out = 0.0;
            template.motion = None;
            template.keys.clear();

            let safe_loop = media_dur.max(0.5);
            for _ in 0..200 {
                let remaining = target_end - at;
                if remaining <= 0.04 {
                    break;
                }
                let clip_dur = remaining.min(safe_loop).max(0.25);
                let Some(clip_id) = sink.apply_cmd(Command::AddClip {
                    media_id: last.media_id.clone(),
                    track_id: bg_tid.clone(),
                    start: at,
                    ripple: false,
                }) else {
                    break;
                };
                changed = true;
                let added_dur = sink
                    .project()
                    .active()
                    .clip(&clip_id)
                    .map(|c| c.duration)
                    .unwrap_or(safe_loop);
                let trim_delta = clip_dur - added_dur;
                if trim_delta < -0.02 {
                    sink.apply_cmd(Command::TrimClip {
                        clip_id: clip_id.clone(),
                        edge: TrimEdge::End,
                        delta: trim_delta,
                        ripple: false,
                    });
                }
                sink.apply_cmd(Command::MatchClip {
                    clip_id: clip_id.clone(),
                    like: Box::new(template.clone()),
                });
                let next_at = sink
                    .project()
                    .active()
                    .clip(&clip_id)
                    .map(|c| c.start + c.duration)
                    .unwrap_or(at + clip_dur);
                if next_at <= at + 0.01 {
                    break;
                }
                at = next_at;
            }
        }
    } else if target_end < current_end - 0.04 {
        let trailing: Vec<String> = clips
            .iter()
            .enumerate()
            .filter(|(idx, c)| *idx > 0 && c.start >= target_end - 0.04)
            .map(|(_, c)| c.id.clone())
            .collect();
        if !trailing.is_empty() {
            sink.apply_cmd(Command::RemoveClips {
                clip_ids: trailing,
                ripple: false,
            });
            changed = true;
        }

        let mut remaining: Vec<Clip> = sink
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == bg_tid)
            .map(|c| (**c).clone())
            .collect();
        remaining.sort_by(|a, b| a.start.total_cmp(&b.start));
        if let Some(last) = remaining.last() {
            let desired = (target_end - last.start).max(0.25);
            let delta = desired - last.duration;
            if delta < -0.02 {
                sink.apply_cmd(Command::TrimClip {
                    clip_id: last.id.clone(),
                    edge: TrimEdge::End,
                    delta,
                    ripple: false,
                });
                changed = true;
            }
        }
    }

    changed
}

/// Smart co-scaling for Threads auto-BGM on `"T4"` (`threads-bgm*`):
/// extends/loops or trims seamlessly and keeps the smooth fade-out on the final segment.
fn sync_bgm_track_with<S: EditSink>(sink: &mut S, target_end: f64) -> bool {
    if !is_threads_bgm_track(sink.project(), "T4") {
        return false;
    }
    let mut clips: Vec<Clip> = sink
        .project()
        .active()
        .clips
        .iter()
        .filter(|c| c.track_id == "T4")
        .map(|c| (**c).clone())
        .collect();
    if clips.is_empty() {
        return false;
    }
    clips.sort_by(|a, b| a.start.total_cmp(&b.start));

    let last = clips.last().expect("non-empty BGM clips").clone();
    let had_fade_out = last.fade_out > 0.01;
    let current_end = clips
        .iter()
        .map(|c| c.start + c.duration)
        .fold(0.0f64, f64::max);
    let mut changed = false;

    if target_end > current_end + 0.04 {
        let media_dur = sink
            .project()
            .media
            .iter()
            .find(|m| m.id == last.media_id)
            .and_then(|m| m.duration)
            .unwrap_or(last.duration)
            .max(0.5);
        let speed = last.speed.max(0.05);
        let max_dur = ((media_dur - last.source_start).max(0.0) / speed).max(last.duration);
        let available = (max_dur - last.duration).max(0.0);
        let grow = (target_end - current_end).min(available);

        let mut at = current_end;
        if grow > 0.02 {
            sink.apply_cmd(Command::TrimClip {
                clip_id: last.id.clone(),
                edge: TrimEdge::End,
                delta: grow,
                ripple: false,
            });
            changed = true;
            at = sink
                .project()
                .active()
                .clip(&last.id)
                .map(|c| c.start + c.duration)
                .unwrap_or(current_end + grow);
        }

        if target_end - at > 0.04 {
            if had_fade_out {
                sink.apply_cmd(Command::UpdateClip {
                    clip_id: last.id.clone(),
                    patch: ClipPatch {
                        fade_out: Some(0.0),
                        ..Default::default()
                    },
                });
            }
            let safe_loop = media_dur.max(0.5);
            for _ in 0..200 {
                let remaining = target_end - at;
                if remaining <= 0.04 {
                    break;
                }
                let clip_dur = remaining.min(safe_loop).max(0.25);
                let is_final = (target_end - (at + clip_dur)) <= 0.04;
                let Some(clip_id) = sink.apply_cmd(Command::AddClip {
                    media_id: last.media_id.clone(),
                    track_id: "T4".to_owned(),
                    start: at,
                    ripple: false,
                }) else {
                    break;
                };
                changed = true;
                let added_dur = sink
                    .project()
                    .active()
                    .clip(&clip_id)
                    .map(|c| c.duration)
                    .unwrap_or(safe_loop);
                let trim_delta = clip_dur - added_dur;
                if trim_delta < -0.02 {
                    sink.apply_cmd(Command::TrimClip {
                        clip_id: clip_id.clone(),
                        edge: TrimEdge::End,
                        delta: trim_delta,
                        ripple: false,
                    });
                }
                let actual_dur = sink
                    .project()
                    .active()
                    .clip(&clip_id)
                    .map(|c| c.duration)
                    .unwrap_or(clip_dur);
                sink.apply_cmd(Command::UpdateClip {
                    clip_id: clip_id.clone(),
                    patch: ClipPatch {
                        volume: Some(last.volume),
                        muted: last.muted,
                        fade_in: Some(0.0),
                        fade_out: Some(if is_final && had_fade_out {
                            1.4_f64.min(actual_dur * 0.35)
                        } else {
                            0.0
                        }),
                        ..Default::default()
                    },
                });
                let next_at = sink
                    .project()
                    .active()
                    .clip(&clip_id)
                    .map(|c| c.start + c.duration)
                    .unwrap_or(at + actual_dur);
                if next_at <= at + 0.01 {
                    break;
                }
                at = next_at;
            }
        } else if changed && had_fade_out {
            let new_dur = sink
                .project()
                .active()
                .clip(&last.id)
                .map(|c| c.duration)
                .unwrap_or(last.duration);
            sink.apply_cmd(Command::UpdateClip {
                clip_id: last.id.clone(),
                patch: ClipPatch {
                    fade_out: Some(1.4_f64.min(new_dur * 0.35)),
                    ..Default::default()
                },
            });
        }
    } else if target_end < current_end - 0.04 {
        let trailing: Vec<String> = clips
            .iter()
            .enumerate()
            .filter(|(idx, c)| *idx > 0 && c.start >= target_end - 0.04)
            .map(|(_, c)| c.id.clone())
            .collect();
        if !trailing.is_empty() {
            sink.apply_cmd(Command::RemoveClips {
                clip_ids: trailing,
                ripple: false,
            });
            changed = true;
        }

        let mut remaining: Vec<Clip> = sink
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == "T4")
            .map(|c| (**c).clone())
            .collect();
        remaining.sort_by(|a, b| a.start.total_cmp(&b.start));
        if let Some(surviving) = remaining.last() {
            let desired = (target_end - surviving.start).max(0.25);
            let delta = desired - surviving.duration;
            if delta < -0.02 {
                sink.apply_cmd(Command::TrimClip {
                    clip_id: surviving.id.clone(),
                    edge: TrimEdge::End,
                    delta,
                    ripple: false,
                });
                changed = true;
            }
            if changed && had_fade_out {
                let final_dur = sink
                    .project()
                    .active()
                    .clip(&surviving.id)
                    .map(|c| c.duration)
                    .unwrap_or(desired);
                sink.apply_cmd(Command::UpdateClip {
                    clip_id: surviving.id.clone(),
                    patch: ClipPatch {
                        fade_out: Some(1.4_f64.min(final_dur * 0.35)),
                        ..Default::default()
                    },
                });
            }
        }
    }

    changed
}

fn sync_bg_and_bgm_if_enabled(studio: &mut Studio) {
    if auto_fit_bg_enabled(studio) {
        studio.sync_threads_bg_now();
    }
}

pub(crate) fn shift_after(studio: &mut Studio, threshold: f64, delta: f64) {
    if delta.abs() <= 1e-4 {
        return;
    }
    let bg_tid = background_track_id(studio.project());
    let logo_tid = logo_track_id(studio.project());
    let bgm_managed = is_threads_bgm_track(studio.project(), "T4");
    let mut moves: Vec<(f64, ClipMove)> = studio
        .project()
        .active()
        .clips
        .iter()
        .filter(|clip| {
            bg_tid.as_deref() != Some(clip.track_id.as_str())
                && logo_tid.as_deref() != Some(clip.track_id.as_str())
                && !(bgm_managed && clip.track_id == "T4")
                && clip.start >= threshold - 0.05
        })
        .map(|clip| {
            (
                clip.start,
                ClipMove {
                    clip_id: clip.id.clone(),
                    start: (clip.start + delta).max(0.0),
                    track_id: clip.track_id.clone(),
                },
            )
        })
        .collect();
    if moves.is_empty() {
        return;
    }
    if delta > 0.0 {
        moves.sort_by(|a, b| b.0.total_cmp(&a.0));
    } else {
        moves.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    let batch: Vec<ClipMove> = moves.into_iter().map(|(_, m)| m).collect();
    studio.apply(Command::MoveClips { moves: batch });
}

fn apply_frame_meme(idx: usize, source: &Path, studio: &mut Studio) {
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    let snap = snapshot(studio);
    let Some(frame) = snap.frames.get(idx).cloned() else {
        return;
    };

    let media_dir = project_path.join("media");
    let _ = std::fs::create_dir_all(&media_dir);
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "jpg".to_owned());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dest = media_dir.join(format!("threads-meme-f{}-{stamp}.{ext}", idx + 1));
    if let Err(err) = std::fs::copy(source, &dest) {
        studio.notify(&format!("Could not copy meme: {err}"), true);
        return;
    }

    let (media_id, new_dur, is_image) = match concat_host::media::probe(&dest.to_string_lossy()) {
        Ok(summary) if summary.kind == MediaKind::Image => {
            let stored = summary.path.clone();
            let Some(id) = import_media_item(summary.to_new_media(), &stored, studio) else {
                return;
            };
            (id, THREADS_MEME_DURATION, true)
        }
        Ok(summary) if summary.kind == MediaKind::Video => {
            let dur = summary
                .duration
                .unwrap_or(THREADS_MEME_DURATION)
                .clamp(0.5, 5.0);
            let stored = summary.path.clone();
            let Some(id) = import_media_item(summary.to_new_media(), &stored, studio) else {
                return;
            };
            (id, dur, false)
        }
        _ => {
            let Ok(bytes) = std::fs::read(&dest) else {
                studio.notify(&t("threads.memeUnsupported"), true);
                return;
            };
            let Ok(img) = image::load_from_memory(&bytes) else {
                studio.notify(&t("threads.memeUnsupported"), true);
                return;
            };
            let _ = std::fs::remove_file(&dest);
            let Some(id) = save_and_import_jpeg(
                &img.to_rgb8(),
                &format!("threads-meme-f{}-{stamp}.jpg", idx + 1),
                &media_dir,
                studio,
            ) else {
                return;
            };
            (id, THREADS_MEME_DURATION, true)
        }
    };

    studio.frames_state.syncing_bg = true;
    let anchor = frame.meme_anchor;
    let old_dur = frame.meme_duration;
    if let Some(old_id) = frame.meme_clip_id {
        studio.apply(Command::RemoveClips {
            clip_ids: vec![old_id],
            ripple: false,
        });
    }
    let delta = new_dur - old_dur;
    shift_after(studio, anchor + old_dur, delta);

    let placed_id = if is_image {
        place_still_clip(
            studio,
            media_id,
            &frame.card_track_id,
            anchor,
            new_dur,
            Some(0.30),
        )
    } else {
        place_video_clip_trimmed(
            studio,
            media_id,
            &frame.card_track_id,
            anchor,
            new_dur,
            false,
        )
    };
    if let Some(clip_id) = placed_id {
        let meme_scale = studio.branding.store.normalized_meme_scale();
        if (meme_scale - 1.0).abs() > 1e-4 {
            studio.apply(Command::SetClipTransform {
                clip_id,
                scale: Some(f64::from(meme_scale)),
                offset_x: None,
                offset_y: None,
                rotation: None,
                stretch_x: None,
                stretch_y: None,
            });
        }
    }
    studio.frames_state.syncing_bg = false;
    sync_bg_and_bgm_if_enabled(studio);
    studio.notify(&t("threads.memeAdded"), false);
}

fn remove_frame_meme(idx: usize, studio: &mut Studio) {
    let snap = snapshot(studio);
    let Some(frame) = snap.frames.get(idx).cloned() else {
        return;
    };
    let Some(old_id) = frame.meme_clip_id else {
        return;
    };
    studio.frames_state.syncing_bg = true;
    let anchor = frame.meme_anchor;
    let old_dur = frame.meme_duration;
    studio.apply(Command::RemoveClips {
        clip_ids: vec![old_id],
        ripple: false,
    });
    shift_after(studio, anchor + old_dur, -old_dur);
    studio.frames_state.syncing_bg = false;
    sync_bg_and_bgm_if_enabled(studio);
}

fn ensure_sfx_track(studio: &mut Studio) -> Option<String> {
    // Reuse an existing audio track other than T3 (voice) and T4 (BGM) that has audio clips.
    let existing = {
        let timeline = studio.project().active();
        timeline.tracks.iter().find_map(|track| {
            if matches!(track.id.as_str(), "T1" | "T2" | "T3" | "T4") {
                return None;
            }
            let has_audio = timeline
                .clips
                .iter()
                .any(|c| c.track_id == track.id && c.kind == ClipKind::Audio);
            let has_non_audio = timeline
                .clips
                .iter()
                .any(|c| c.track_id == track.id && c.kind != ClipKind::Audio);
            if has_audio && !has_non_audio {
                Some(track.id.clone())
            } else {
                None
            }
        })
    };
    if let Some(id) = existing {
        return Some(id);
    }
    studio.apply(Command::AddTrack { bottom: true })
}

fn apply_frame_sfx(idx: usize, preset: SfxPreset, source: &Path, studio: &mut Studio) {
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    let snap = snapshot(studio);
    let Some(frame) = snap.frames.get(idx).cloned() else {
        return;
    };

    let audio_dir = project_path.join("audio");
    let _ = std::fs::create_dir_all(&audio_dir);
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "wav".to_owned());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let stem = preset.slug().unwrap_or("custom");
    let dest = audio_dir.join(format!("threads-sfx-{stem}-f{}-{stamp}.{ext}", idx + 1));
    if let Err(err) = std::fs::copy(source, &dest) {
        studio.notify(&format!("Could not copy sound effect: {err}"), true);
        return;
    }

    let summary = match concat_host::media::probe(&dest.to_string_lossy()) {
        Ok(s) if s.kind == MediaKind::Audio => s,
        _ => {
            studio.notify(&t("threads.bgmUnsupported"), true);
            return;
        }
    };
    let stored = summary.path.clone();
    let Some(media_id) = import_media_item(summary.to_new_media(), &stored, studio) else {
        return;
    };

    studio.frames_state.syncing_bg = true;
    if let Some(old_sfx) = frame.sfx_clip_id {
        studio.apply(Command::RemoveClips {
            clip_ids: vec![old_sfx],
            ripple: false,
        });
    }

    let track_id = frame
        .sfx_track_id
        .or_else(|| ensure_sfx_track(studio));
    if let Some(track_id) = track_id {
        let at = (frame.start + frame.duration).max(0.0);
        if let Some(clip_id) = studio.apply(Command::AddClip {
            media_id,
            track_id,
            start: at,
            ripple: false,
        }) {
            studio.apply(Command::UpdateClip {
                clip_id,
                patch: ClipPatch {
                    volume: Some(0.8),
                    ..Default::default()
                },
            });
        }
    }
    studio.frames_state.syncing_bg = false;
    sync_bg_and_bgm_if_enabled(studio);
}

fn remove_frame_sfx(idx: usize, studio: &mut Studio) {
    let snap = snapshot(studio);
    let Some(frame) = snap.frames.get(idx) else {
        return;
    };
    let Some(sfx_id) = frame.sfx_clip_id.clone() else {
        return;
    };
    studio.apply(Command::RemoveClips {
        clip_ids: vec![sfx_id],
        ripple: false,
    });
}

fn apply_bg_video(source: &Path, studio: &mut Studio) {
    if studio.session.is_none() {
        return;
    }
    let path = source.to_path_buf();
    // Probe on a background worker thread (exact same path as manual Media Bin import)
    // so picking a large video file never stalls the UI thread or duplicates the file on disk.
    crate::host::spawn_in_project(
        move || concat_host::media::probe(&path.to_string_lossy()),
        |studio, _, _, result| match result {
            Ok(summary) if matches!(summary.kind, MediaKind::Video | MediaKind::Image) => {
                studio.frames_state.syncing_bg = true;
                let total = timeline_content_duration(studio);
                if let Some(bg_tid) = background_track_id(studio.project()) {
                    let old_bg: Vec<String> = studio
                        .project()
                        .active()
                        .clips
                        .iter()
                        .filter(|c| c.track_id == bg_tid)
                        .map(|c| c.id.clone())
                        .collect();
                    if !old_bg.is_empty() {
                        studio.apply(Command::RemoveClips {
                            clip_ids: old_bg,
                            ripple: false,
                        });
                    }
                }
                let placed = place_threads_background_summary(summary, total, studio);
                studio.frames_state.syncing_bg = false;
                if placed {
                    studio.refresh_art();
                    studio.notify(&t("frames.bgUpdated"), false);
                }
            }
            _ => studio.notify(&t("threads.bgVideoUnsupported"), true),
        },
    );
}

fn apply_bg_pool_folder(folder: &Path, studio: &mut Studio) {
    if studio.session.is_none() {
        return;
    }
    let paths = crate::threads_assets::scan_bg_pool_folder(folder);
    if paths.is_empty() {
        studio.notify(&t("branding.bgPoolEmpty"), true);
        return;
    }
    studio.branding.store.bg_pool_folder = folder.to_string_lossy().into_owned();
    let _ = studio.branding.store.save(&studio.host.dirs.config);

    // Probe every B-roll video off the UI thread (zero freeze, zero file copy).
    crate::host::spawn_in_project(
        move || {
            paths
                .into_iter()
                .filter_map(|p| concat_host::media::probe(&p.to_string_lossy()).ok())
                .filter(|s| matches!(s.kind, MediaKind::Video | MediaKind::Image))
                .collect::<Vec<_>>()
        },
        |studio, _, _, summaries| {
            if summaries.is_empty() {
                studio.notify(&t("branding.bgPoolEmpty"), true);
                return;
            }
            let count = summaries.len().to_string();
            studio.frames_state.syncing_bg = true;
            let total = timeline_content_duration(studio);
            let snap = snapshot(studio);
            let scene_cuts: Vec<f64> = snap.frames.iter().map(|f| f.start).collect();
            if let Some(bg_tid) = background_track_id(studio.project()) {
                let old_bg: Vec<String> = studio
                    .project()
                    .active()
                    .clips
                    .iter()
                    .filter(|c| c.track_id == bg_tid)
                    .map(|c| c.id.clone())
                    .collect();
                if !old_bg.is_empty() {
                    studio.apply(Command::RemoveClips {
                        clip_ids: old_bg,
                        ripple: false,
                    });
                }
            }
            let placed = place_broll_pool_summaries(summaries, &scene_cuts, total, studio);
            studio.frames_state.syncing_bg = false;
            if placed {
                studio.refresh_art();
                studio.notify(&crate::i18n::tf("branding.bgPoolApplied", &[&count]), false);
            }
        },
    );
}

fn reset_bg_video(studio: &mut Studio) {
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    studio.frames_state.syncing_bg = true;
    let total = timeline_content_duration(studio);
    let Some(bg_tid) = ensure_background_track_id(studio) else {
        studio.frames_state.syncing_bg = false;
        return;
    };
    let old_t1: Vec<String> = studio
        .project()
        .active()
        .clips
        .iter()
        .filter(|c| c.track_id == bg_tid)
        .map(|c| c.id.clone())
        .collect();
    if !old_t1.is_empty() {
        studio.apply(Command::RemoveClips {
            clip_ids: old_t1,
            ripple: false,
        });
    }
    let existing = studio
        .project()
        .media
        .iter()
        .find(|m| m.name.to_ascii_lowercase().starts_with("threads-backdrop"))
        .map(|m| m.id.clone());
    let media_id = existing.or_else(|| {
        let video = studio.project().active().video;
        let media_dir = project_path.join("media");
        let _ = std::fs::create_dir_all(&media_dir);
        render_backdrop_rgb(
            concat_text::threads_card::ThreadsCardTheme::Dark,
            video.width.max(360),
            video.height.max(640),
        )
        .and_then(|rgb| save_and_import_jpeg(&rgb, "threads-backdrop.jpg", &media_dir, studio))
    });
    if let Some(id) = media_id {
        let _ = place_still_clip(studio, id, &bg_tid, 0.0, total, None);
    }
    studio.frames_state.syncing_bg = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_project::Editor;
    use concat_project::commands::NewMedia;
    use concat_project::model::{ColorSpace, VideoSettings};

    struct EditorSink<'a> {
        editor: &'a mut Editor,
        gesture: Option<&'a str>,
    }

    impl EditSink for EditorSink<'_> {
        fn project(&self) -> &Project {
            self.editor.project()
        }

        fn apply_cmd(&mut self, command: Command) -> Option<String> {
            self.editor
                .apply_within(self.gesture, command)
                .ok()
                .and_then(|o| o.created_id)
        }
    }

    fn make_media(name: &str, kind: MediaKind, duration: Option<f64>) -> NewMedia {
        NewMedia {
            path: format!("D:/fake/{name}"),
            name: name.to_owned(),
            duration,
            kind,
            width: matches!(kind, MediaKind::Video | MediaKind::Image).then_some(1080),
            height: matches!(kind, MediaKind::Video | MediaKind::Image).then_some(1920),
            frame_rate: (kind == MediaKind::Video).then_some(30.0),
            frame_rate_fraction: (kind == MediaKind::Video).then(|| "30/1".to_owned()),
            video_codec: (kind == MediaKind::Video).then(|| "h264".to_owned()),
            audio_codec: (kind == MediaKind::Audio).then(|| "aac".to_owned()),
            has_audio: kind == MediaKind::Audio,
            audio_tracks: Vec::new(),
            origin: None,
            color_space: ColorSpace::Sdr,
        }
    }

    fn apply_with_autofit(editor: &mut Editor, command: Command) -> Option<String> {
        let before = AutoFitStamp::capture(editor.project());
        editor.end_gesture();
        let created = editor
            .apply_within(Some("__threads_autofit__"), command)
            .ok()?
            .created_id;
        let mut sink = EditorSink {
            editor,
            gesture: Some("__threads_autofit__"),
        };
        let _ = auto_fit_after_edit_with(&mut sink, &before);
        editor.end_gesture();
        created
    }

    fn setup_threads_editor(bg_dur: f64, initial_content_dur: f64, bgm_dur: Option<f64>) -> (Editor, String, String) {
        let mut editor = Editor::with_video(VideoSettings {
            width: 1080,
            height: 1920,
            rate_num: 30,
            rate_den: 1,
            ..VideoSettings::default()
        });
        let card_mid = editor
            .apply(Command::AddMedia {
                item: make_media("threads-card-1.png", MediaKind::Image, None),
            })
            .unwrap()
            .created_id
            .unwrap();
        let bg_mid = editor
            .apply(Command::AddMedia {
                item: make_media("bg.mp4", MediaKind::Video, Some(bg_dur)),
            })
            .unwrap()
            .created_id
            .unwrap();
        let meme_mid = editor
            .apply(Command::AddMedia {
                item: make_media("meme.mp4", MediaKind::Video, Some(10.0)),
            })
            .unwrap()
            .created_id
            .unwrap();

        // Card on T2 covering [0, initial_content_dur]
        let card_cid = editor
            .apply(Command::AddClip {
                media_id: card_mid,
                track_id: "T2".to_owned(),
                start: 0.0,
                ripple: false,
            })
            .unwrap()
            .created_id
            .unwrap();
        let card_delta = initial_content_dur - 5.0;
        if card_delta.abs() > 1e-4 {
            editor
                .apply(Command::TrimClip {
                    clip_id: card_cid,
                    edge: TrimEdge::End,
                    delta: card_delta,
                    ripple: false,
                })
                .unwrap();
        }

        // Background clip on T1 trimmed to initial_content_dur, muted, custom scale 1.35
        let bg_cid = editor
            .apply(Command::AddClip {
                media_id: bg_mid,
                track_id: "T1".to_owned(),
                start: 0.0,
                ripple: false,
            })
            .unwrap()
            .created_id
            .unwrap();
        let trim_bg = initial_content_dur.min(bg_dur) - bg_dur;
        if trim_bg < -0.02 {
            editor
                .apply(Command::TrimClip {
                    clip_id: bg_cid.clone(),
                    edge: TrimEdge::End,
                    delta: trim_bg,
                    ripple: false,
                })
                .unwrap();
        }
        editor
            .apply(Command::UpdateClip {
                clip_id: bg_cid.clone(),
                patch: ClipPatch {
                    muted: Some(true),
                    volume: Some(0.0),
                    ..Default::default()
                },
            })
            .unwrap();
        editor
            .apply(Command::SetClipTransform {
                clip_id: bg_cid.clone(),
                scale: Some(1.35),
                offset_x: Some(0.1),
                offset_y: None,
                rotation: None,
                stretch_x: None,
                stretch_y: None,
            })
            .unwrap();

        if let Some(bd) = bgm_dur {
            let bgm_mid = editor
                .apply(Command::AddMedia {
                    item: make_media("threads-bgm.wav", MediaKind::Audio, Some(bd)),
                })
                .unwrap()
                .created_id
                .unwrap();
            let bgm_cid = editor
                .apply(Command::AddClip {
                    media_id: bgm_mid,
                    track_id: "T4".to_owned(),
                    start: 0.0,
                    ripple: false,
                })
                .unwrap()
                .created_id
                .unwrap();
            let trim_bgm = initial_content_dur.min(bd) - bd;
            if trim_bgm < -0.02 {
                editor
                    .apply(Command::TrimClip {
                        clip_id: bgm_cid.clone(),
                        edge: TrimEdge::End,
                        delta: trim_bgm,
                        ripple: false,
                    })
                    .unwrap();
            }
            editor
                .apply(Command::UpdateClip {
                    clip_id: bgm_cid,
                    patch: ClipPatch {
                        volume: Some(0.12),
                        fade_in: Some(0.5),
                        fade_out: Some(1.4),
                        ..Default::default()
                    },
                })
                .unwrap();
        }

        (editor, bg_cid, meme_mid)
    }

    #[test]
    fn autofit_extends_video_within_source_preserving_transform_and_single_undo() {
        let (mut editor, bg_cid, meme_mid) = setup_threads_editor(60.0, 20.0, None);
        assert!(is_threads_project(editor.project()));

        // Manually drop a 10s meme on T2 at t=20s -> total content becomes 30s.
        apply_with_autofit(
            &mut editor,
            Command::AddClip {
                media_id: meme_mid,
                track_id: "T2".to_owned(),
                start: 20.0,
                ripple: false,
            },
        );

        let t1: Vec<&Clip> = editor
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == "T1")
            .map(|c| c.as_ref())
            .collect();
        assert_eq!(t1.len(), 1, "should extend existing T1 clip without cutting");
        assert_eq!(t1[0].id, bg_cid);
        assert!((t1[0].duration - 30.0).abs() < 0.05);
        assert!((t1[0].scale - 1.35).abs() < 1e-6);
        assert!((t1[0].offset_x - 0.1).abs() < 1e-6);
        assert_eq!(t1[0].muted, Some(true));

        // One single Undo reverts BOTH the meme addition AND the T1 extension!
        editor.undo();
        let t1_after_undo: Vec<&Clip> = editor
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == "T1")
            .map(|c| c.as_ref())
            .collect();
        assert_eq!(t1_after_undo.len(), 1);
        assert!((t1_after_undo[0].duration - 20.0).abs() < 0.05);
        assert_eq!(
            editor
                .project()
                .active()
                .clips
                .iter()
                .filter(|c| c.track_id == "T2")
                .count(),
            1
        );
    }

    #[test]
    fn autofit_loops_short_background_video_preserving_mute_and_scale() {
        // 15s background video, initial content 10s -> add 10s meme at 10s (total 20s)
        // Expected: first clip extends 10->15s, then 1 loop clip appends [15..20s] with same scale & mute.
        let (mut editor, _, meme_mid) = setup_threads_editor(15.0, 10.0, None);
        apply_with_autofit(
            &mut editor,
            Command::AddClip {
                media_id: meme_mid,
                track_id: "T2".to_owned(),
                start: 10.0,
                ripple: false,
            },
        );

        let mut t1: Vec<&Clip> = editor
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == "T1")
            .map(|c| c.as_ref())
            .collect();
        t1.sort_by(|a, b| a.start.total_cmp(&b.start));
        assert_eq!(t1.len(), 2);
        assert!((t1[0].start - 0.0).abs() < 0.02);
        assert!((t1[0].duration - 15.0).abs() < 0.05);
        assert!((t1[1].start - 15.0).abs() < 0.05);
        assert!((t1[1].duration - 5.0).abs() < 0.05);
        assert!((t1[1].scale - 1.35).abs() < 1e-6);
        assert!((t1[1].offset_x - 0.1).abs() < 1e-6);
        assert_eq!(t1[1].muted, Some(true));
    }

    #[test]
    fn autofit_shrinks_background_and_bgm_removing_trailing_loops() {
        let (mut editor, _, meme_mid) = setup_threads_editor(15.0, 10.0, Some(15.0));
        // Grow to 20s first (creates loop segment on both T1 and T4).
        let meme_cid = apply_with_autofit(
            &mut editor,
            Command::AddClip {
                media_id: meme_mid,
                track_id: "T2".to_owned(),
                start: 10.0,
                ripple: false,
            },
        )
        .unwrap();
        assert_eq!(
            editor.project().active().clips.iter().filter(|c| c.track_id == "T1").count(),
            2
        );
        assert_eq!(
            editor.project().active().clips.iter().filter(|c| c.track_id == "T4").count(),
            2
        );

        // Delete the meme -> content returns to 10s; trailing loop copies disappear and T1/T4 trim to 10s.
        apply_with_autofit(
            &mut editor,
            Command::RemoveClips {
                clip_ids: vec![meme_cid],
                ripple: false,
            },
        );
        let t1: Vec<&Clip> = editor
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == "T1")
            .map(|c| c.as_ref())
            .collect();
        let t4: Vec<&Clip> = editor
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == "T4")
            .map(|c| c.as_ref())
            .collect();
        assert_eq!(t1.len(), 1);
        assert!((t1[0].duration - 10.0).abs() < 0.05);
        assert_eq!(t4.len(), 1);
        assert!((t4[0].duration - 10.0).abs() < 0.05);
        assert!(t4[0].fade_out > 0.5, "fade_out preserved on surviving BGM clip");
    }

    #[test]
    fn autofit_respects_direct_manual_edit_to_background_track() {
        let (mut editor, bg_cid, _) = setup_threads_editor(60.0, 20.0, None);
        // User manually shortens T1 clip to 12s -> auto-fit must NOT fight or revert it.
        apply_with_autofit(
            &mut editor,
            Command::TrimClip {
                clip_id: bg_cid.clone(),
                edge: TrimEdge::End,
                delta: -8.0,
                ripple: false,
            },
        );
        let bg = editor.project().active().clip(&bg_cid).unwrap();
        assert!((bg.duration - 12.0).abs() < 0.05);
    }

    #[test]
    fn autofit_extends_and_loops_threads_bgm_moving_fade_out_to_tail() {
        let (mut editor, _, meme_mid) = setup_threads_editor(60.0, 10.0, Some(15.0));
        apply_with_autofit(
            &mut editor,
            Command::AddClip {
                media_id: meme_mid,
                track_id: "T2".to_owned(),
                start: 10.0,
                ripple: false,
            },
        );
        let mut t4: Vec<&Clip> = editor
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == "T4")
            .map(|c| c.as_ref())
            .collect();
        t4.sort_by(|a, b| a.start.total_cmp(&b.start));
        assert_eq!(t4.len(), 2);
        assert!((t4[0].duration - 15.0).abs() < 0.05);
        assert!(t4[0].fade_out < 0.01, "middle BGM segment must not fade out");
        assert!((t4[1].start - 15.0).abs() < 0.05);
        assert!((t4[1].duration - 5.0).abs() < 0.05);
        assert!((t4[1].volume - 0.12).abs() < 1e-6);
        assert!(t4[1].fade_out > 0.5, "new tail BGM segment should fade out smoothly");
    }

    #[test]
    fn autofit_syncs_logo_watermark_and_caps_bgm_before_unmuted_affiliate() {
        let (mut editor, _, meme_mid) = setup_threads_editor(60.0, 10.0, Some(30.0));
        // Add a dedicated top Logo Watermark track covering [0..10s].
        let logo_tid = editor
            .apply(Command::AddTrack { bottom: false })
            .unwrap()
            .created_id
            .unwrap();
        let logo_mid = editor
            .apply(Command::AddMedia {
                item: make_media("threads-logo-watermark-1.png", MediaKind::Image, None),
            })
            .unwrap()
            .created_id
            .unwrap();
        let logo_cid = editor
            .apply(Command::AddClip {
                media_id: logo_mid,
                track_id: logo_tid.clone(),
                start: 0.0,
                ripple: false,
            })
            .unwrap()
            .created_id
            .unwrap();
        editor
            .apply(Command::TrimClip {
                clip_id: logo_cid.clone(),
                edge: TrimEdge::End,
                delta: 5.0,
                ripple: false,
            })
            .unwrap();

        // Append an unmuted Affiliate Outro video at t=10s (10s long -> total 20s).
        let aff_cid = apply_with_autofit(
            &mut editor,
            Command::Batch {
                commands: vec![],
            },
        );
        let _ = aff_cid;
        // Add the affiliate clip and tag its name before testing a further meme/outro extension:
        let aff_mid = editor
            .apply(Command::AddMedia {
                item: make_media("shop.mp4", MediaKind::Video, Some(8.0)),
            })
            .unwrap()
            .created_id
            .unwrap();
        let aff_clip_id = editor
            .apply(Command::AddClip {
                media_id: aff_mid,
                track_id: "T2".to_owned(),
                start: 10.0,
                ripple: false,
            })
            .unwrap()
            .created_id
            .unwrap();
        editor
            .apply(Command::UpdateClip {
                clip_id: aff_clip_id,
                patch: ClipPatch {
                    name: Some("threads-outro-affiliate: shop.mp4".to_owned()),
                    ..Default::default()
                },
            })
            .unwrap();

        // Now add a Thank-You card (or meme) extending timeline to 28s:
        apply_with_autofit(
            &mut editor,
            Command::AddClip {
                media_id: meme_mid,
                track_id: "T2".to_owned(),
                start: 18.0,
                ripple: false,
            },
        );

        // Logo watermark and T1 background must BOTH extend to 28s!
        let logo = editor.project().active().clip(&logo_cid).unwrap();
        assert!((logo.duration - 28.0).abs() < 0.05);
        let t1_end = editor
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == "T1")
            .map(|c| c.start + c.duration)
            .fold(0.0f64, f64::max);
        assert!((t1_end - 28.0).abs() < 0.05);

        // Meanwhile, T4 BGM stays capped at 10.0s right before the unmuted Affiliate video!
        let t4_end = editor
            .project()
            .active()
            .clips
            .iter()
            .filter(|c| c.track_id == "T4")
            .map(|c| c.start + c.duration)
            .fold(0.0f64, f64::max);
        assert!((t4_end - 10.0).abs() < 0.05);
    }
}
