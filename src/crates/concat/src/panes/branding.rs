// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! Channel Branding controller (Anti-reup Logo Watermark + 2-part Affiliate/Thank-You Outro
//! with optional TTS Subscribe voiceover) shared seamlessly between the Threads Creator dialog
//! and the in-editor Frames panel.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use concat_host::playback::ClipSpec;
use concat_project::Command;
use concat_project::commands::{ClipPatch, TrimEdge};
use concat_project::model::{Framing, KeyEase, KeyProperty, MediaKind, MediaOrigin, Project};
use concat_text::threads_branding_render::{
    IntroCardSpec, IntroEmblem, LogoPlacement, LogoWatermarkSpec, OutroCardSpec, WatermarkStyle,
    render_affiliate_cta_overlay, render_intro_card, render_logo_watermark, render_outro_card,
};
use concat_text::threads_card::{AvatarPixels, ThreadsCardTheme, render_threads_backdrop};

use crate::i18n::{t, tf};
use crate::panes::frames;
use crate::panes::start::{import_media_item, needs_fill_framing, place_still_clip};
use crate::studio::Studio;
use crate::tgs::{self, TtsEngine, VoiceoverAudio};
use crate::threads_assets::{self, MemeAsset};
use crate::threads_branding::{
    BrandingConfig, BrandingStore, IntroIcon, LogoConfig, LogoPosition, WatermarkMode,
};

pub const INTRO_CARD_PREFIX: &str = "threads-intro-card";
pub const INTRO_AUDIO_PREFIX: &str = "threads-intro-audio";
pub const LOGO_PREFIX: &str = "threads-logo-watermark";
pub const OUTRO_AFFILIATE_PREFIX: &str = "threads-outro-affiliate";
pub const OUTRO_CTA_PREFIX: &str = "threads-outro-cta";
pub const OUTRO_THANKS_PREFIX: &str = "threads-outro-thanks";
pub const OUTRO_VOICE_PREFIX: &str = "threads-outro-voice";

#[derive(Clone, Debug)]
pub struct OutroVoiceCache {
    pub fingerprint: u64,
    pub audio: VoiceoverAudio,
}

/// Session-wide Branding state loaded from `<config_dir>/threads-branding.json`.
#[derive(Default)]
pub struct BrandingState {
    pub profile_open: bool,
    pub profile_tab: i32,
    pub store: BrandingStore,
    pub preset_name_draft: String,
    pub revision: i32,
    /// Local Meme Vault directory and cached discovered memes for 1-click insertion.
    pub meme_dir: PathBuf,
    pub meme_assets: Vec<MemeAsset>,
    pub meme_revision: i32,
    /// Cached 270×480 RGBA8 live preview for `BrandingProfileDialog`.
    preview_cache: RefCell<Option<(u64, u32, u32, Vec<u8>)>>,
    /// Cached synthesized voiceover for Part 2 (Thank-You / Subscribe CTA).
    pub outro_voice: Option<OutroVoiceCache>,
    pub outro_voice_busy: bool,
    pub outro_voice_playing: bool,
    pub intro_audio_playing: bool,
    outro_voice_seq: u64,
    preview_duration: f64,
    preview_timer: slint::Timer,
}

impl BrandingState {
    pub fn load(config_dir: &Path, data_dir: &Path) -> Self {
        let store = BrandingStore::load(config_dir);
        let preset_name_draft = store.active_preset.clone();
        let meme_dir = threads_assets::resolve_meme_dir(&store.meme_folder, data_dir);
        let meme_assets = threads_assets::scan_meme_folder(&meme_dir);
        Self {
            profile_open: false,
            profile_tab: 0,
            store,
            preset_name_draft,
            revision: 0,
            meme_dir,
            meme_assets,
            meme_revision: 1,
            preview_cache: RefCell::new(None),
            outro_voice: None,
            outro_voice_busy: false,
            outro_voice_playing: false,
            intro_audio_playing: false,
            outro_voice_seq: 0,
            preview_duration: 0.0,
            preview_timer: slint::Timer::default(),
        }
    }

    pub fn reload_memes(&mut self, data_dir: &Path) {
        self.meme_dir = threads_assets::resolve_meme_dir(&self.store.meme_folder, data_dir);
        self.meme_assets = threads_assets::scan_meme_folder(&self.meme_dir);
        self.meme_revision = self.meme_revision.wrapping_add(1);
    }
}

/// Messages emitted by the shared Slint `Branding` global.
#[derive(Clone, Debug)]
pub enum BrandingMsg {
    OpenProfile(i32),
    CloseProfile,
    SelectPreset(i32),
    PresetNameEdited(String),
    SaveSettings,
    DeletePreset,
    ChooseMemeFolder,
    RefreshMemeVault,
    PickVaultMemeForThreads(String),
    PickVaultMemeForFrame(i32, String),
    SetMemeScale(f32),
    SetFrameMemeScale(i32, f32),

    SetIntroEnabled(bool),
    ChooseIntroImage,
    RemoveIntroImage,
    IntroIconChanged(i32),
    IntroTitleEdited(String),
    IntroDurationChanged(f32),
    ChooseIntroAudio,
    RemoveIntroAudio,
    IntroAudioVolumeChanged(f32),
    PreviewIntroAudio,

    SetLogoEnabled(bool),
    ChooseLogoImage,
    RemoveLogoImage,
    LogoTiktokEdited(String),
    LogoFanpageEdited(String),
    LogoYoutubeEdited(String),
    LogoPositionChanged(i32),
    LogoOpacityChanged(f32),
    LogoScaleChanged(f32),
    LogoWatermarkModeChanged(i32),

    SetAffiliateEnabled(bool),
    ChooseAffiliateVideo,
    RemoveAffiliateVideo,
    SetAffiliateKeepAudio(bool),
    AffiliateCtaEdited(String),

    SetThankYouEnabled(bool),
    ThankYouTitleEdited(String),
    ThankYouBodyEdited(String),
    ThankYouCtaEdited(String),
    ThankYouDurationChanged(f32),
    SetThankYouShowSocials(bool),
    SetThankYouVoiceEnabled(bool),
    ThankYouVoiceScriptEdited(String),
    GenerateOutroVoice,
    PreviewOutroVoice,
    OutroVoicePreviewTick,

    ApplyLogoToProject,
    ApplyOutroToProject,
    ApplyAllToProject,
}

/// Resolves which TTS engine/voice/speed/ref-audio should synthesize the Outro voice:
/// uses the Threads dialog controls when open (or no project open), otherwise the open project's saved TTS settings.
pub(crate) fn active_tts_settings(studio: &Studio) -> (TtsEngine, String, String, Option<PathBuf>) {
    if !studio.threads.open
        && let Some(session) = studio.session.as_ref()
    {
        return frames::saved_tts_settings(Path::new(session.path()));
    }
    let (voice_id, _) = tgs::voice_at(studio.threads.voice);
    let (_, voice_rate) = tgs::voice_rate_at(studio.threads.voice_rate);
    (
        studio.threads.tts_engine,
        voice_id.to_owned(),
        voice_rate.to_owned(),
        studio.threads.ref_audio_path.clone(),
    )
}

/// Stable fingerprint for the current Outro voice script + active TTS narrator settings.
pub(crate) fn outro_voice_fingerprint_for(
    script: &str,
    engine: TtsEngine,
    voice_id: &str,
    voice_rate: &str,
    ref_audio: Option<&Path>,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    engine.index().hash(&mut hasher);
    voice_id.hash(&mut hasher);
    voice_rate.hash(&mut hasher);
    if let Some(p) = ref_audio {
        p.to_string_lossy().hash(&mut hasher);
    }
    script.trim().hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn outro_voice_fingerprint(studio: &Studio) -> u64 {
    let script = studio.branding.store.current.outro.resolved_voice_script();
    let (engine, voice_id, voice_rate, ref_audio) = active_tts_settings(studio);
    outro_voice_fingerprint_for(&script, engine, &voice_id, &voice_rate, ref_audio.as_deref())
}

/// Returns the cached Outro voiceover iff it matches the current script and active TTS narrator.
pub(crate) fn fresh_outro_voice(studio: &Studio) -> Option<VoiceoverAudio> {
    let fp = outro_voice_fingerprint(studio);
    studio
        .branding
        .outro_voice
        .as_ref()
        .filter(|cache| cache.fingerprint == fp)
        .map(|cache| cache.audio.clone())
}

/// Stops any in-flight Outro voice or Intro audio audition playback and restores timeline playback if open.
pub(crate) fn stop_outro_voice_preview(studio: &mut Studio) {
    studio.branding.preview_timer.stop();
    let was_playing = studio.branding.outro_voice_playing || studio.branding.intro_audio_playing;
    studio.branding.outro_voice_playing = false;
    studio.branding.intro_audio_playing = false;
    studio.branding.preview_duration = 0.0;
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

/// Handles one action from the shared `Branding` UI controls.
pub fn handle(msg: BrandingMsg, studio: &mut Studio) {
    match msg {
        BrandingMsg::OpenProfile(tab) => {
            studio.branding.profile_tab = tab.clamp(0, 2);
            studio.branding.profile_open = true;
        }
        BrandingMsg::CloseProfile => {
            if !studio.branding.outro_voice_busy {
                stop_outro_voice_preview(studio);
                studio.branding.profile_open = false;
            }
        }
        BrandingMsg::SelectPreset(index) => {
            stop_outro_voice_preview(studio);
            let idx = index.max(0) as usize;
            if studio.branding.store.select_preset(idx) {
                studio.branding.preset_name_draft = studio.branding.store.active_preset.clone();
                studio.branding.revision = studio.branding.revision.wrapping_add(1);
                let _ = studio.branding.store.save(&studio.host.dirs.config);
            }
        }
        BrandingMsg::PresetNameEdited(name) => {
            studio.branding.preset_name_draft = name;
        }
        BrandingMsg::SaveSettings => {
            let name = studio.branding.preset_name_draft.trim().to_owned();
            let cfg = studio.branding.store.current.clone();
            studio.branding.store.save_preset(&name, cfg);
            studio.branding.preset_name_draft = studio.branding.store.active_preset.clone();
            studio.branding.revision = studio.branding.revision.wrapping_add(1);
            match studio.branding.store.save(&studio.host.dirs.config) {
                Ok(()) => {
                    if !studio.branding.outro_voice_busy {
                        stop_outro_voice_preview(studio);
                        studio.branding.profile_open = false;
                    }
                    let notice = if name.is_empty() {
                        t("branding.savedDefault")
                    } else {
                        tf("branding.savedPreset", &[&name])
                    };
                    studio.notify(&notice, false);
                }
                Err(err) => studio.notify(&err, true),
            }
        }
        BrandingMsg::DeletePreset => {
            let old_name = studio.branding.store.active_preset.clone();
            if studio.branding.store.delete_active_preset() {
                studio.branding.preset_name_draft.clear();
                studio.branding.revision = studio.branding.revision.wrapping_add(1);
                let _ = studio.branding.store.save(&studio.host.dirs.config);
                studio.notify(&tf("branding.deletedPreset", &[&old_name]), false);
            }
        }
        BrandingMsg::ChooseMemeFolder => {
            let title = t("branding.chooseMemeFolder");
            let current = studio.branding.meme_dir.to_string_lossy().into_owned();
            crate::host::after_dialog(
                move || crate::platform::pick_folder(&title, &current),
                |studio, _, _, folder| {
                    studio.branding.store.meme_folder = folder.to_string_lossy().into_owned();
                    let data_dir = studio.host.dirs.data.clone();
                    studio.branding.reload_memes(&data_dir);
                    let _ = studio.branding.store.save(&studio.host.dirs.config);
                    let count = studio.branding.meme_assets.len().to_string();
                    studio.notify(&tf("branding.memeFolderLoaded", &[&count]), false);
                },
            );
        }
        BrandingMsg::RefreshMemeVault => {
            let data_dir = studio.host.dirs.data.clone();
            studio.branding.reload_memes(&data_dir);
        }
        BrandingMsg::PickVaultMemeForThreads(path) => {
            let mut pane = std::mem::take(&mut studio.threads);
            pane.update(crate::panes::threads::ThreadsMsg::PickVaultMeme(path), studio);
            studio.threads = pane;
        }
        BrandingMsg::PickVaultMemeForFrame(index, path) => {
            frames::handle(frames::FramesMsg::PickVaultMeme(index, path), studio);
        }
        BrandingMsg::SetMemeScale(val) => {
            if val.is_finite() {
                let clamped = val.clamp(0.25, 1.50);
                if (studio.branding.store.meme_scale - clamped).abs() > 1e-4 {
                    studio.branding.store.meme_scale = clamped;
                    let _ = studio.branding.store.save(&studio.host.dirs.config);
                }
            }
        }
        BrandingMsg::SetFrameMemeScale(index, val) => {
            if val.is_finite() {
                let clamped = val.clamp(0.25, 1.50);
                if (studio.branding.store.meme_scale - clamped).abs() > 1e-4 {
                    studio.branding.store.meme_scale = clamped;
                    let _ = studio.branding.store.save(&studio.host.dirs.config);
                }
                frames::handle(frames::FramesMsg::SetMemeScale(index, clamped), studio);
            }
        }

        // ── Opening Intro (Logo/Icon + Audio + Duration + Volume) ──
        BrandingMsg::SetIntroEnabled(on) => {
            studio.branding.store.current.intro.enabled = on;
            if !on {
                stop_outro_voice_preview(studio);
            }
        }
        BrandingMsg::ChooseIntroImage => {
            crate::host::pick_files_then(
                t("branding.introChooseImage"),
                Some(("Images".to_owned(), &["png", "jpg", "jpeg", "webp"])),
                |studio, _, _, paths| {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    if decode_image_pixels(&path).is_some() {
                        studio.branding.store.current.intro.image_path =
                            path.to_string_lossy().into_owned();
                        studio.branding.store.current.intro.enabled = true;
                        studio.branding.revision = studio.branding.revision.wrapping_add(1);
                    } else {
                        studio.notify(&t("branding.logoUnsupported"), true);
                    }
                },
            );
        }
        BrandingMsg::RemoveIntroImage => {
            studio.branding.store.current.intro.image_path.clear();
            studio.branding.revision = studio.branding.revision.wrapping_add(1);
        }
        BrandingMsg::IntroIconChanged(idx) => {
            studio.branding.store.current.intro.icon = IntroIcon::from_index(idx);
        }
        BrandingMsg::IntroTitleEdited(text) => {
            studio.branding.store.current.intro.title = text;
        }
        BrandingMsg::IntroDurationChanged(secs) => {
            if secs.is_finite() {
                studio.branding.store.current.intro.duration = secs.clamp(0.5, 8.0);
            }
        }
        BrandingMsg::ChooseIntroAudio => {
            crate::host::pick_files_then(
                t("branding.introChooseAudio"),
                Some((
                    "Audio".to_owned(),
                    &["mp3", "wav", "m4a", "aac", "ogg", "flac"],
                )),
                |studio, _, _, paths| {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    match concat_host::media::probe(&path.to_string_lossy()) {
                        Ok(summary) if summary.kind == MediaKind::Audio => {
                            stop_outro_voice_preview(studio);
                            studio.branding.store.current.intro.audio_path =
                                path.to_string_lossy().into_owned();
                            studio.branding.store.current.intro.enabled = true;
                            studio.branding.revision = studio.branding.revision.wrapping_add(1);
                        }
                        _ => studio.notify(&t("threads.bgmUnsupported"), true),
                    }
                },
            );
        }
        BrandingMsg::RemoveIntroAudio => {
            stop_outro_voice_preview(studio);
            studio.branding.store.current.intro.audio_path.clear();
            studio.branding.revision = studio.branding.revision.wrapping_add(1);
        }
        BrandingMsg::IntroAudioVolumeChanged(val) => {
            if val.is_finite() {
                studio.branding.store.current.intro.audio_volume = val.clamp(0.0, 1.0);
            }
        }
        BrandingMsg::PreviewIntroAudio => {
            if studio.branding.intro_audio_playing {
                stop_outro_voice_preview(studio);
                return;
            }
            start_intro_audio_preview(studio);
        }

        // ── Logo & Anti-Reup Watermark ──
        BrandingMsg::SetLogoEnabled(on) => {
            studio.branding.store.current.logo.enabled = on;
        }
        BrandingMsg::ChooseLogoImage => {
            crate::host::pick_files_then(
                t("branding.chooseLogo"),
                Some(("Images".to_owned(), &["png", "jpg", "jpeg", "webp"])),
                |studio, _, _, paths| {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    if decode_image_pixels(&path).is_some() {
                        studio.branding.store.current.logo.image_path =
                            path.to_string_lossy().into_owned();
                        studio.branding.store.current.logo.enabled = true;
                        studio.branding.revision = studio.branding.revision.wrapping_add(1);
                    } else {
                        studio.notify(&t("branding.logoUnsupported"), true);
                    }
                },
            );
        }
        BrandingMsg::RemoveLogoImage => {
            studio.branding.store.current.logo.image_path.clear();
            studio.branding.revision = studio.branding.revision.wrapping_add(1);
        }
        BrandingMsg::LogoTiktokEdited(text) => {
            studio.branding.store.current.logo.tiktok = text;
        }
        BrandingMsg::LogoFanpageEdited(text) => {
            studio.branding.store.current.logo.fanpage = text;
        }
        BrandingMsg::LogoYoutubeEdited(text) => {
            studio.branding.store.current.logo.youtube = text;
        }
        BrandingMsg::LogoPositionChanged(idx) => {
            studio.branding.store.current.logo.position = LogoPosition::from_index(idx);
        }
        BrandingMsg::LogoOpacityChanged(val) => {
            if val.is_finite() {
                studio.branding.store.current.logo.opacity = val.clamp(0.15, 1.0);
            }
        }
        BrandingMsg::LogoScaleChanged(val) => {
            if val.is_finite() {
                studio.branding.store.current.logo.scale = val.clamp(0.60, 1.60);
            }
        }
        BrandingMsg::LogoWatermarkModeChanged(idx) => {
            studio.branding.store.current.logo.watermark_mode = WatermarkMode::from_index(idx);
        }

        // ── Outro Part 1: Affiliate Video ──
        BrandingMsg::SetAffiliateEnabled(on) => {
            studio.branding.store.current.outro.affiliate_enabled = on;
        }
        BrandingMsg::ChooseAffiliateVideo => {
            crate::host::pick_files_then(
                t("branding.chooseAffiliate"),
                Some((
                    "Video & Images".to_owned(),
                    &["mp4", "mov", "webm", "mkv", "png", "jpg", "jpeg", "webp"],
                )),
                |studio, _, _, paths| {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    match concat_host::media::probe(&path.to_string_lossy()) {
                        Ok(summary)
                            if matches!(summary.kind, MediaKind::Video | MediaKind::Image) =>
                        {
                            studio.branding.store.current.outro.affiliate_video_path =
                                path.to_string_lossy().into_owned();
                            studio.branding.store.current.outro.affiliate_enabled = true;
                            studio.branding.revision = studio.branding.revision.wrapping_add(1);
                        }
                        _ => studio.notify(&t("threads.bgVideoUnsupported"), true),
                    }
                },
            );
        }
        BrandingMsg::RemoveAffiliateVideo => {
            studio.branding.store.current.outro.affiliate_video_path.clear();
            studio.branding.revision = studio.branding.revision.wrapping_add(1);
        }
        BrandingMsg::SetAffiliateKeepAudio(on) => {
            studio.branding.store.current.outro.affiliate_keep_audio = on;
        }
        BrandingMsg::AffiliateCtaEdited(text) => {
            studio.branding.store.current.outro.affiliate_cta_text = text;
        }

        // ── Outro Part 2: Thank-You / Subscribe Card & Voiceover ──
        BrandingMsg::SetThankYouEnabled(on) => {
            studio.branding.store.current.outro.thank_you_enabled = on;
            if !on {
                stop_outro_voice_preview(studio);
            }
        }
        BrandingMsg::ThankYouTitleEdited(text) => {
            studio.branding.store.current.outro.thank_you_title = text;
        }
        BrandingMsg::ThankYouBodyEdited(text) => {
            studio.branding.store.current.outro.thank_you_body = text;
        }
        BrandingMsg::ThankYouCtaEdited(text) => {
            studio.branding.store.current.outro.thank_you_cta = text;
        }
        BrandingMsg::ThankYouDurationChanged(secs) => {
            if secs.is_finite() {
                studio.branding.store.current.outro.thank_you_duration = secs.clamp(1.5, 10.0);
            }
        }
        BrandingMsg::SetThankYouShowSocials(on) => {
            studio.branding.store.current.outro.thank_you_show_socials = on;
        }
        BrandingMsg::SetThankYouVoiceEnabled(on) => {
            studio.branding.store.current.outro.thank_you_voice_enabled = on;
            if !on {
                stop_outro_voice_preview(studio);
            }
        }
        BrandingMsg::ThankYouVoiceScriptEdited(text) => {
            studio.branding.store.current.outro.thank_you_voice_script = text;
        }
        BrandingMsg::GenerateOutroVoice => {
            start_outro_voice_synthesis(studio, false, None);
        }
        BrandingMsg::PreviewOutroVoice => {
            if studio.branding.outro_voice_playing {
                stop_outro_voice_preview(studio);
                return;
            }
            if let Some(audio) = fresh_outro_voice(studio) {
                start_outro_voice_preview(&audio, studio);
            } else {
                start_outro_voice_synthesis(studio, true, None);
            }
        }
        BrandingMsg::OutroVoicePreviewTick => {
            if !studio.branding.outro_voice_playing && !studio.branding.intro_audio_playing {
                studio.branding.preview_timer.stop();
                return;
            }
            let pos = studio.host.playback.position_now();
            if pos + 0.03 >= studio.branding.preview_duration {
                stop_outro_voice_preview(studio);
            }
        }

        // ── Live apply to currently open project ──
        BrandingMsg::ApplyLogoToProject => {
            apply_logo_live_to_project(studio);
        }
        BrandingMsg::ApplyOutroToProject => {
            apply_outro_live_to_project(studio);
        }
        BrandingMsg::ApplyAllToProject => {
            apply_intro_live_to_project(studio);
            apply_logo_live_to_project(studio);
            apply_outro_live_to_project(studio);
        }
    }
}

/// Synthesizes the Outro Subscribe voiceover asynchronously on `spawn_long`.
/// - `auto_play`: immediately plays preview when finished.
/// - `apply_project`: if `Some(path)`, automatically applies the full Outro onto that open project when finished.
fn start_outro_voice_synthesis(
    studio: &mut Studio,
    auto_play: bool,
    apply_project: Option<String>,
) {
    if studio.branding.outro_voice_busy {
        return;
    }
    let script = studio.branding.store.current.outro.resolved_voice_script();
    if script.is_empty() {
        studio.notify(&t("branding.outroVoiceEmpty"), true);
        return;
    }

    stop_outro_voice_preview(studio);
    let mut threads = std::mem::take(&mut studio.threads);
    threads.stop_preview(studio);
    studio.threads = threads;

    let (engine, voice_id, voice_rate, ref_audio) = active_tts_settings(studio);
    let fp = outro_voice_fingerprint_for(
        &script,
        engine,
        &voice_id,
        &voice_rate,
        ref_audio.as_deref(),
    );
    studio.branding.outro_voice_busy = true;
    studio.branding.outro_voice_seq = studio.branding.outro_voice_seq.wrapping_add(1);
    let req_seq = studio.branding.outro_voice_seq;

    crate::host::spawn_long(
        move || {
            let synth =
                tgs::synthesize_voice(engine, &script, &voice_id, &voice_rate, ref_audio.as_deref())?;
            Ok::<VoiceoverAudio, String>(VoiceoverAudio {
                bytes: synth.bytes,
                duration_seconds: synth.duration_seconds,
                word_timings: synth.word_timings,
            })
        },
        move |studio, _, _, result| {
            studio.branding.outro_voice_busy = false;
            if studio.branding.outro_voice_seq != req_seq {
                return;
            }
            match result {
                Ok(audio) => {
                    let dur_label = format!("{:.1}s", audio.duration_seconds.max(0.5));
                    studio.branding.outro_voice = Some(OutroVoiceCache {
                        fingerprint: fp,
                        audio: audio.clone(),
                    });
                    if let Some(expected_path) = apply_project {
                        if studio
                            .session
                            .as_ref()
                            .is_some_and(|s| s.path() == expected_path)
                        {
                            finish_apply_outro_live(studio, Some(&audio));
                        }
                    } else if auto_play {
                        start_outro_voice_preview(&audio, studio);
                    } else {
                        studio.notify(&tf("branding.outroVoiceDone", &[&dur_label]), false);
                    }
                }
                Err(error) => {
                    studio.notify(&error, true);
                }
            }
        },
    );
}

fn start_outro_voice_preview(audio: &VoiceoverAudio, studio: &mut Studio) {
    let preview_dir = studio.host.dirs.data.join("threads-preview");
    if let Err(err) = std::fs::create_dir_all(&preview_dir) {
        studio.notify(&format!("Could not prepare preview cache: {err}"), true);
        return;
    }
    let mut hasher = DefaultHasher::new();
    audio.bytes.hash(&mut hasher);
    let ext = crate::vieneu_tts::audio_extension(&audio.bytes);
    let file = preview_dir.join(format!("outro-voice-{:016x}.{ext}", hasher.finish()));
    if !file.exists()
        && let Err(err) = std::fs::write(&file, &audio.bytes)
    {
        studio.notify(&format!("Could not write outro voice preview: {err}"), true);
        return;
    }
    let probed_dur = concat_host::media::probe(&file.to_string_lossy())
        .ok()
        .and_then(|s| s.duration)
        .unwrap_or(0.0);
    let duration = audio.duration_seconds.max(probed_dur).max(0.5);

    let spec = ClipSpec {
        path: file.to_string_lossy().into_owned(),
        audio_stream: None,
        start: 0.0,
        duration,
        source_start: 0.0,
        volume: 1.0,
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
    studio.host.playback.set_clips(preview_dir, vec![spec]);
    studio.host.playback.seek(0.0);
    studio.host.playback.play(0.0);

    studio.branding.outro_voice_playing = true;
    studio.branding.preview_duration = duration;
    studio.branding.preview_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(60),
        || {
            crate::host::Shell::with(|shell, app| {
                if let Ok(mut studio) = shell.studio.try_borrow_mut() {
                    studio.handle(crate::panes::Msg::Branding(
                        BrandingMsg::OutroVoicePreviewTick,
                    ));
                }
                if let Ok(studio) = shell.studio.try_borrow() {
                    studio.publish_chrome(&app, &shell.models);
                }
            });
        },
    );
}

fn start_intro_audio_preview(studio: &mut Studio) {
    let raw_path = studio.branding.store.current.intro.audio_path.trim().to_owned();
    if raw_path.is_empty() {
        return;
    }
    let path = PathBuf::from(&raw_path);
    let Ok(summary) = concat_host::media::probe(&path.to_string_lossy()) else {
        studio.notify(&t("threads.bgmUnsupported"), true);
        return;
    };
    if summary.kind != MediaKind::Audio {
        studio.notify(&t("threads.bgmUnsupported"), true);
        return;
    }
    stop_outro_voice_preview(studio);
    let mut threads = std::mem::take(&mut studio.threads);
    threads.stop_preview(studio);
    studio.threads = threads;

    let intro_dur = f64::from(studio.branding.store.current.intro.duration).clamp(0.5, 8.0);
    let src_dur = summary.duration.unwrap_or(intro_dur).max(0.25);
    let duration = src_dur.min(intro_dur).max(0.25);
    let volume = studio.branding.store.current.intro.audio_volume.clamp(0.0, 1.0);
    let preview_dir = studio.host.dirs.data.join("threads-preview");
    let _ = std::fs::create_dir_all(&preview_dir);

    let spec = ClipSpec {
        path: path.to_string_lossy().into_owned(),
        audio_stream: None,
        start: 0.0,
        duration,
        source_start: 0.0,
        volume,
        volume_curve: Vec::new(),
        fade_in: 0.0,
        fade_out: 0.15f64.min(duration * 0.25),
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

    studio.branding.intro_audio_playing = true;
    studio.branding.preview_duration = duration;
    studio.branding.preview_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(60),
        || {
            crate::host::Shell::with(|shell, app| {
                if let Ok(mut studio) = shell.studio.try_borrow_mut() {
                    studio.handle(crate::panes::Msg::Branding(
                        BrandingMsg::OutroVoicePreviewTick,
                    ));
                }
                if let Ok(studio) = shell.studio.try_borrow() {
                    studio.publish_chrome(&app, &shell.models);
                }
            });
        },
    );
}

fn resolve_intro_visual(cfg: &BrandingConfig) -> (Option<AvatarPixels>, IntroEmblem) {
    let custom_img = (!cfg.intro.image_path.trim().is_empty())
        .then(|| decode_image_pixels(Path::new(cfg.intro.image_path.trim())))
        .flatten();
    if custom_img.is_some() {
        return (custom_img, IntroEmblem::Sparkle);
    }
    match cfg.intro.icon {
        IntroIcon::ChannelLogo => {
            let channel_img = (!cfg.logo.image_path.trim().is_empty())
                .then(|| decode_image_pixels(Path::new(cfg.logo.image_path.trim())))
                .flatten();
            (channel_img, IntroEmblem::Sparkle)
        }
        IntroIcon::Sparkle => (None, IntroEmblem::Sparkle),
        IntroIcon::Play => (None, IntroEmblem::Play),
        IntroIcon::Flame => (None, IntroEmblem::Flame),
        IntroIcon::Bolt => (None, IntroEmblem::Bolt),
    }
}

/// Renders and places the opening Intro card on `T2` (`[0.0 .. duration]`) plus optional opening audio on `T3`.
/// Returns `(intro_duration, has_intro_audio)`.
pub(crate) fn apply_intro_sequence(
    branding: &BrandingConfig,
    theme: ThreadsCardTheme,
    project_path: &Path,
    studio: &mut Studio,
) -> (f64, bool) {
    if !branding.intro.has_content() {
        return (0.0, false);
    }
    let duration = f64::from(branding.intro.duration).clamp(0.5, 8.0);
    let video = studio.project().active().video;
    let frame_w = video.width.max(360);
    let frame_h = video.height.max(640);
    let media_dir = project_path.join("media");
    let audio_dir = project_path.join("audio");
    let fonts = concat_text::Fonts::new();

    let (logo_image, emblem) = resolve_intro_visual(branding);
    let spec = IntroCardSpec {
        logo_image,
        emblem,
        title: branding.intro.title.clone(),
        theme,
    };
    let mut placed_card = false;
    match render_intro_card(&fonts, &spec, frame_w, frame_h) {
        Ok(rendered) => {
            let filename = format!("{INTRO_CARD_PREFIX}-{}.png", now_millis());
            if let Some(media_id) = write_and_import_png(&rendered.png, &filename, &media_dir, studio)
                && let Some(clip_id) =
                    place_still_clip(studio, media_id, "T2", 0.0, duration, Some(0.35))
            {
                studio.apply(Command::UpdateClip {
                    clip_id,
                    patch: ClipPatch {
                        name: Some(INTRO_CARD_PREFIX.to_owned()),
                        ..Default::default()
                    },
                });
                placed_card = true;
            }
        }
        Err(err) => {
            studio.notify(&format!("Could not render Intro card: {err}"), true);
        }
    }

    let mut placed_audio = false;
    let audio_raw = branding.intro.audio_path.trim();
    if !audio_raw.is_empty() && std::fs::create_dir_all(&audio_dir).is_ok() {
        let src = Path::new(audio_raw);
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "wav".to_owned());
        let dest = audio_dir.join(format!("{INTRO_AUDIO_PREFIX}-{}.{ext}", now_millis()));
        if std::fs::copy(src, &dest).is_ok()
            && let Ok(summary) = concat_host::media::probe(&dest.to_string_lossy())
            && summary.kind == MediaKind::Audio
        {
            let src_dur = summary.duration.unwrap_or(duration).max(0.25);
            let stored = summary.path.clone();
            if let Some(media_id) = import_media_item(summary.to_new_media(), &stored, studio)
                && let Some(clip_id) = studio.apply(Command::AddClip {
                    media_id,
                    track_id: "T3".to_owned(),
                    start: 0.0,
                    ripple: false,
                })
            {
                if src_dur - duration > 0.02 {
                    studio.apply(Command::TrimClip {
                        clip_id: clip_id.clone(),
                        edge: TrimEdge::End,
                        delta: duration - src_dur,
                        ripple: false,
                    });
                }
                let actual_dur = src_dur.min(duration);
                let vol = f64::from(branding.intro.audio_volume).clamp(0.0, 1.0);
                studio.apply(Command::UpdateClip {
                    clip_id,
                    patch: ClipPatch {
                        name: Some(INTRO_AUDIO_PREFIX.to_owned()),
                        volume: Some(vol),
                        fade_out: Some(0.15f64.min(actual_dur * 0.25)),
                        ..Default::default()
                    },
                });
                placed_audio = vol > 0.005;
            }
        }
    }

    if placed_card || placed_audio {
        (duration, placed_audio)
    } else {
        (0.0, false)
    }
}

fn apply_intro_live_to_project(studio: &mut Studio) {
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    let branding_cfg = studio.branding.store.current.clone();
    let theme = frames::saved_card_theme(&project_path);

    studio.frames_state.syncing_bg = true;

    let (old_intro_ids, old_intro_dur): (Vec<String>, f64) = {
        let project = studio.project();
        let mut ids = Vec::new();
        let mut max_end = 0.0f64;
        for clip in &project.active().clips {
            let is_card = is_clip_with_prefix(project, clip, INTRO_CARD_PREFIX);
            let is_audio = is_clip_with_prefix(project, clip, INTRO_AUDIO_PREFIX);
            if is_card || is_audio {
                ids.push(clip.id.clone());
                if is_card {
                    max_end = max_end.max(clip.start + clip.duration);
                }
            }
        }
        (ids, max_end)
    };
    let had_old = !old_intro_ids.is_empty();
    if had_old {
        studio.apply(Command::RemoveClips {
            clip_ids: old_intro_ids,
            ripple: false,
        });
    }

    let new_intro_dur = if branding_cfg.intro.has_content() {
        f64::from(branding_cfg.intro.duration).clamp(0.5, 8.0)
    } else {
        0.0
    };
    let delta = new_intro_dur - old_intro_dur;
    if delta.abs() > 0.01 {
        frames::shift_after(studio, old_intro_dur, delta);
    }
    if branding_cfg.intro.has_content() {
        let _ = apply_intro_sequence(&branding_cfg, theme, &project_path, studio);
    }

    studio.frames_state.syncing_bg = false;
    if branding_cfg.intro.has_content() || had_old {
        studio.sync_threads_bg_now();
        studio.sync_audio();
        studio.refresh_art();
        let msg = if branding_cfg.intro.has_content() {
            t("branding.introApplied")
        } else {
            t("branding.introRemoved")
        };
        studio.notify(&msg, false);
    }
}

fn decode_image_pixels(path: &Path) -> Option<AvatarPixels> {
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(AvatarPixels {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

fn map_placement(pos: LogoPosition) -> LogoPlacement {
    match pos {
        LogoPosition::TopRight => LogoPlacement::TopRight,
        LogoPosition::TopLeft => LogoPlacement::TopLeft,
        LogoPosition::BottomRight => LogoPlacement::BottomRight,
        LogoPosition::BottomLeft => LogoPlacement::BottomLeft,
        LogoPosition::CenterGhost => LogoPlacement::CenterGhost,
        LogoPosition::FloatingAntiReup => LogoPlacement::CenterAnchorForFloat,
    }
}

fn is_clip_with_prefix(project: &Project, clip: &concat_project::model::Clip, prefix: &str) -> bool {
    if clip.name.to_ascii_lowercase().starts_with(prefix) {
        return true;
    }
    project
        .media
        .iter()
        .find(|m| m.id == clip.media_id)
        .is_some_and(|m| m.name.to_ascii_lowercase().starts_with(prefix))
}

fn write_and_import_png(
    png_bytes: &[u8],
    filename: &str,
    media_dir: &Path,
    studio: &mut Studio,
) -> Option<String> {
    let _ = std::fs::create_dir_all(media_dir);
    let path = media_dir.join(filename);
    if let Err(err) = std::fs::write(&path, png_bytes) {
        log::error!("branding: could not write {filename}: {err}");
        return None;
    }
    match concat_host::media::probe(&path.to_string_lossy()) {
        Ok(summary) if summary.kind == MediaKind::Image => {
            let stored = summary.path.clone();
            import_media_item(summary.to_new_media(), &stored, studio)
        }
        Ok(summary) => {
            log::error!(
                "branding: unexpected kind {:?} when probing {filename}",
                summary.kind
            );
            None
        }
        Err(err) => {
            log::error!("branding: could not probe {filename}: {err}");
            None
        }
    }
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Renders and places the Logo / Anti-Reup Watermark overlay on the topmost track
/// spanning `[0.0 .. total_duration]`. Removes any previous `threads-logo-watermark*` clip first.
pub(crate) fn apply_logo_overlay(
    config: &LogoConfig,
    total_duration: f64,
    project_path: &Path,
    studio: &mut Studio,
) -> bool {
    let mut reused_track: Option<String> = None;
    let old_ids: Vec<String> = {
        let project = studio.project();
        project
            .active()
            .clips
            .iter()
            .filter(|c| is_clip_with_prefix(project, c, LOGO_PREFIX))
            .map(|c| {
                if reused_track.is_none() {
                    reused_track = Some(c.track_id.clone());
                }
                c.id.clone()
            })
            .collect()
    };
    if !old_ids.is_empty() {
        studio.apply(Command::RemoveClips {
            clip_ids: old_ids,
            ripple: false,
        });
    }

    if !config.has_content() {
        return true;
    }

    let video = studio.project().active().video;
    let frame_w = video.width.max(360);
    let frame_h = video.height.max(640);
    let logo_image = (!config.image_path.trim().is_empty())
        .then(|| decode_image_pixels(Path::new(config.image_path.trim())))
        .flatten();

    let fonts = concat_text::Fonts::new();
    let spec = LogoWatermarkSpec {
        logo_image,
        tiktok: config.tiktok.clone(),
        fanpage: config.fanpage.clone(),
        youtube: config.youtube.clone(),
        placement: map_placement(config.position),
        scale: config.scale.clamp(0.60, 1.60),
        watermark_style: match config.watermark_mode {
            WatermarkMode::Off => WatermarkStyle::Off,
            WatermarkMode::Subtle => WatermarkStyle::SubtleDiagonal,
            WatermarkMode::Strong => WatermarkStyle::StrongDiagonal,
        },
    };
    let rendered = match render_logo_watermark(&fonts, &spec, frame_w, frame_h) {
        Ok(r) => r,
        Err(err) => {
            studio.notify(&format!("Could not render logo watermark: {err}"), true);
            return false;
        }
    };

    let media_dir = project_path.join("media");
    let filename = format!("{LOGO_PREFIX}-{}.png", now_millis());
    let Some(media_id) = write_and_import_png(&rendered.png, &filename, &media_dir, studio) else {
        return false;
    };

    let track_id = if let Some(tid) = reused_track
        && studio
            .project()
            .active()
            .tracks
            .iter()
            .any(|t| t.id == tid)
    {
        tid
    } else {
        let Some(tid) = studio.apply(Command::AddTrack { bottom: false }) else {
            return false;
        };
        tid
    };

    let Some(clip_id) = place_still_clip(
        studio,
        media_id,
        &track_id,
        0.0,
        total_duration.max(1.0),
        None,
    ) else {
        return false;
    };

    studio.apply(Command::UpdateClip {
        clip_id: clip_id.clone(),
        patch: ClipPatch {
            opacity: Some(f64::from(config.opacity.clamp(0.15, 1.0))),
            ..Default::default()
        },
    });

    if config.position == LogoPosition::FloatingAntiReup {
        let waypoints: &[(f64, f64, f64)] = &[
            (0.00, -0.22, -0.36),
            (0.25, 0.22, -0.36),
            (0.50, -0.22, 0.22),
            (0.75, 0.14, 0.22),
            (1.00, -0.22, -0.36),
        ];
        for &(at, ox, oy) in waypoints {
            studio.apply(Command::SetClipKey {
                clip_id: clip_id.clone(),
                property: KeyProperty::OffsetX,
                at,
                value: ox,
                ease: KeyEase::LINEAR,
            });
            studio.apply(Command::SetClipKey {
                clip_id: clip_id.clone(),
                property: KeyProperty::OffsetY,
                at,
                value: oy,
                ease: KeyEase::LINEAR,
            });
        }
    }

    true
}

/// Appends the 2-part Outro (Part 1: Affiliate video + optional CTA banner;
/// Part 2: customizable Thank-You / Follow / Subscribe card + optional TTS voiceover on `T3`)
/// starting at `start_at`.
/// Returns `(final_end_time, affiliate_kept_audio, thank_you_speech_span)`.
pub(crate) fn apply_outro_sequence(
    branding: &BrandingConfig,
    theme: ThreadsCardTheme,
    start_at: f64,
    outro_voice: Option<&VoiceoverAudio>,
    project_path: &Path,
    studio: &mut Studio,
) -> (f64, bool, Option<(f64, f64)>) {
    let mut cur_at = start_at.max(0.0);
    let mut affiliate_kept_audio = false;
    let mut thank_you_speech_span = None;
    let outro = &branding.outro;
    if !outro.has_any() {
        return (cur_at, false, None);
    }

    let video = studio.project().active().video;
    let frame_w = video.width.max(360);
    let frame_h = video.height.max(640);
    let media_dir = project_path.join("media");
    let audio_dir = project_path.join("audio");
    let fonts = concat_text::Fonts::new();

    // ── Part 1: Affiliate Video / Product Clip ──
    if outro.has_affiliate() {
        let aff_path = Path::new(outro.affiliate_video_path.trim());
        match concat_host::media::probe(&aff_path.to_string_lossy()) {
            Ok(summary) if matches!(summary.kind, MediaKind::Video | MediaKind::Image) => {
                let kind = summary.kind;
                let base_name = aff_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "affiliate".to_owned());
                let aff_dur = if kind == MediaKind::Video {
                    summary.duration.unwrap_or(5.0).max(0.5)
                } else {
                    4.0
                };
                let stored = summary.path.clone();
                if let Some(media_id) = import_media_item(summary.to_new_media(), &stored, studio) {
                    let clip_id = if kind == MediaKind::Video {
                        studio.apply(Command::AddClip {
                            media_id: media_id.clone(),
                            track_id: "T2".to_owned(),
                            start: cur_at,
                            ripple: false,
                        })
                    } else {
                        place_still_clip(studio, media_id.clone(), "T2", cur_at, aff_dur, Some(0.30))
                    };
                    if let Some(clip_id) = clip_id {
                        let keep_audio = kind == MediaKind::Video && outro.affiliate_keep_audio;
                        affiliate_kept_audio = keep_audio;
                        let mut patch = ClipPatch {
                            name: Some(format!("{OUTRO_AFFILIATE_PREFIX}: {base_name}")),
                            ..Default::default()
                        };
                        if kind == MediaKind::Video && !outro.affiliate_keep_audio {
                            patch.muted = Some(true);
                            patch.volume = Some(0.0);
                        }
                        studio.apply(Command::UpdateClip {
                            clip_id: clip_id.clone(),
                            patch,
                        });
                        if needs_fill_framing(&media_id, studio) {
                            studio.apply(Command::FrameClip {
                                clip_id: clip_id.clone(),
                                framing: Framing::Fill,
                                at: 0.0,
                            });
                        }

                        let actual_end = studio
                            .project()
                            .active()
                            .clip(&clip_id)
                            .map(|c| c.start + c.duration)
                            .unwrap_or(cur_at + aff_dur);
                        let actual_dur = (actual_end - cur_at).max(0.5);

                        if !outro.affiliate_cta_text.trim().is_empty()
                            && let Ok(rendered) = render_affiliate_cta_overlay(
                                &fonts,
                                &outro.affiliate_cta_text,
                                frame_w,
                                frame_h,
                            )
                            && let Some(cta_mid) = write_and_import_png(
                                &rendered.png,
                                &format!("{OUTRO_CTA_PREFIX}-{}.png", now_millis()),
                                &media_dir,
                                studio,
                            )
                            && let Some(cta_track) = ensure_overlay_track_above_t2(studio)
                        {
                            let _ = place_still_clip(
                                studio,
                                cta_mid,
                                &cta_track,
                                cur_at,
                                actual_dur,
                                Some(0.35),
                            );
                        }
                        cur_at = actual_end;
                    }
                }
            }
            _ => {
                studio.notify(&t("branding.affiliateMissing"), true);
            }
        }
    }

    // ── Part 2: Customizable Thank-You / Follow / Subscribe Card (+ optional TTS voiceover) ──
    if outro.has_thank_you() {
        let thanks_start = cur_at;
        let mut voice_dur = 0.0f64;

        // Place optional TTS Subscribe voiceover on T3 aligned with the Thank-You card.
        if outro.thank_you_voice_enabled
            && let Some(voice) = outro_voice
            && !voice.bytes.is_empty()
            && std::fs::create_dir_all(&audio_dir).is_ok()
        {
            let ext = crate::vieneu_tts::audio_extension(&voice.bytes);
            let voice_path = audio_dir.join(format!("{OUTRO_VOICE_PREFIX}-{}.{ext}", now_millis()));
            if std::fs::write(&voice_path, &voice.bytes).is_ok()
                && let Ok(summary) = concat_host::media::probe(&voice_path.to_string_lossy())
            {
                voice_dur = summary
                    .duration
                    .unwrap_or(voice.duration_seconds)
                    .max(voice.duration_seconds)
                    .max(0.5);
                let stored = summary.path.clone();
                let mut item = summary.to_new_media();
                item.origin = Some(MediaOrigin::Speech);
                if let Some(voice_mid) = import_media_item(item, &stored, studio)
                    && let Some(voice_cid) = studio.apply(Command::AddClip {
                        media_id: voice_mid,
                        track_id: "T3".to_owned(),
                        start: thanks_start,
                        ripple: false,
                    })
                {
                    studio.apply(Command::UpdateClip {
                        clip_id: voice_cid,
                        patch: ClipPatch {
                            name: Some(OUTRO_VOICE_PREFIX.to_owned()),
                            ..Default::default()
                        },
                    });
                    thank_you_speech_span = Some((thanks_start, thanks_start + voice_dur + 0.30));
                }
            }
        }

        let logo_image = (!branding.logo.image_path.trim().is_empty())
            .then(|| decode_image_pixels(Path::new(branding.logo.image_path.trim())))
            .flatten();
        let spec = OutroCardSpec {
            logo_image,
            title: outro.thank_you_title.clone(),
            body: outro.thank_you_body.clone(),
            cta: outro.thank_you_cta.clone(),
            show_socials: outro.thank_you_show_socials,
            tiktok: branding.logo.tiktok.clone(),
            fanpage: branding.logo.fanpage.clone(),
            youtube: branding.logo.youtube.clone(),
            theme,
        };
        match render_outro_card(&fonts, &spec, frame_w, frame_h) {
            Ok(rendered) => {
                let filename = format!("{OUTRO_THANKS_PREFIX}-{}.png", now_millis());
                if let Some(media_id) =
                    write_and_import_png(&rendered.png, &filename, &media_dir, studio)
                {
                    // Ensure card lasts at least as long as the spoken Subscribe CTA + gentle tail.
                    let base_dur = f64::from(outro.thank_you_duration).clamp(1.5, 10.0);
                    let dur = if voice_dur > 0.0 {
                        base_dur.max(voice_dur + 0.45)
                    } else {
                        base_dur
                    };
                    if let Some(clip_id) =
                        place_still_clip(studio, media_id, "T2", thanks_start, dur, Some(0.42))
                    {
                        cur_at = studio
                            .project()
                            .active()
                            .clip(&clip_id)
                            .map(|c| c.start + c.duration)
                            .unwrap_or(thanks_start + dur);
                    }
                }
            }
            Err(err) => {
                studio.notify(&format!("Could not render Outro card: {err}"), true);
            }
        }
    }

    (cur_at, affiliate_kept_audio, thank_you_speech_span)
}

fn ensure_overlay_track_above_t2(studio: &mut Studio) -> Option<String> {
    let existing = {
        let project = studio.project();
        let timeline = project.active();
        let logo_tid = frames::logo_track_id(project);
        let t2_idx = timeline.tracks.iter().position(|t| t.id == "T2").unwrap_or(0);
        timeline
            .tracks
            .iter()
            .enumerate()
            .skip(t2_idx + 1)
            .find(|(_, t)| {
                logo_tid.as_deref() != Some(t.id.as_str())
                    && !matches!(t.id.as_str(), "T3" | "T4")
                    && !timeline.clips.iter().any(|c| {
                        c.track_id == t.id
                            && matches!(
                                c.kind,
                                concat_project::model::ClipKind::Audio
                                    | concat_project::model::ClipKind::Text
                            )
                    })
            })
            .map(|(_, t)| t.id.clone())
    };
    if let Some(id) = existing {
        return Some(id);
    }
    studio.apply(Command::AddTrack { bottom: false })
}

fn apply_logo_live_to_project(studio: &mut Studio) {
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    let logo_cfg = studio.branding.store.current.logo.clone();
    studio.frames_state.syncing_bg = true;
    let total = frames::timeline_content_duration_pub(studio);
    let ok = apply_logo_overlay(&logo_cfg, total, &project_path, studio);
    studio.frames_state.syncing_bg = false;
    if ok {
        studio.refresh_art();
        let msg = if logo_cfg.has_content() {
            t("branding.logoApplied")
        } else {
            t("branding.logoRemoved")
        };
        studio.notify(&msg, false);
    }
}

fn apply_outro_live_to_project(studio: &mut Studio) {
    let Some(project_path) = studio.session.as_ref().map(|s| s.path().to_owned()) else {
        return;
    };
    if studio.branding.store.current.outro.wants_thank_you_voice() {
        if let Some(voice) = fresh_outro_voice(studio) {
            finish_apply_outro_live(studio, Some(&voice));
        } else {
            // Auto-synthesize the Subscribe voiceover first, then place card + voice together!
            start_outro_voice_synthesis(studio, false, Some(project_path));
        }
    } else {
        finish_apply_outro_live(studio, None);
    }
}

fn finish_apply_outro_live(studio: &mut Studio, outro_voice: Option<&VoiceoverAudio>) {
    let Some(project_path) = studio.session.as_ref().map(|s| PathBuf::from(s.path())) else {
        return;
    };
    let branding_cfg = studio.branding.store.current.clone();
    let theme = frames::saved_card_theme(&project_path);

    studio.frames_state.syncing_bg = true;

    // 1. Remove any previous Outro clips (Affiliate video, CTA banner, Thank-You card, Outro voice).
    let old_outro_ids: Vec<String> = {
        let project = studio.project();
        project
            .active()
            .clips
            .iter()
            .filter(|c| {
                is_clip_with_prefix(project, c, OUTRO_AFFILIATE_PREFIX)
                    || is_clip_with_prefix(project, c, OUTRO_CTA_PREFIX)
                    || is_clip_with_prefix(project, c, OUTRO_THANKS_PREFIX)
                    || is_clip_with_prefix(project, c, OUTRO_VOICE_PREFIX)
            })
            .map(|c| c.id.clone())
            .collect()
    };
    if !old_outro_ids.is_empty() {
        studio.apply(Command::RemoveClips {
            clip_ids: old_outro_ids,
            ripple: false,
        });
    }

    // 2. Append new 2-part Outro + optional Subscribe voice right after remaining content.
    let main_end = frames::timeline_content_duration_pub(studio);
    let _ = apply_outro_sequence(
        &branding_cfg,
        theme,
        main_end,
        outro_voice,
        &project_path,
        studio,
    );

    studio.frames_state.syncing_bg = false;
    // 3. Auto-fit T1 background, Logo watermark, and T4 BGM to the new length!
    studio.sync_threads_bg_now();
    studio.refresh_art();
    let msg = if branding_cfg.outro.has_any() {
        t("branding.outroApplied")
    } else {
        t("branding.outroRemoved")
    };
    studio.notify(&msg, false);
}

const PREVIEW_W: u32 = 270;
const PREVIEW_H: u32 = 480;

fn preview_backdrop_rgba() -> &'static [u8] {
    static BASE: OnceLock<Vec<u8>> = OnceLock::new();
    BASE.get_or_init(|| {
        render_threads_backdrop(ThreadsCardTheme::Dark, PREVIEW_W, PREVIEW_H)
            .ok()
            .and_then(|png| image::load_from_memory(&png).ok())
            .map(|img| img.to_rgba8().into_raw())
            .unwrap_or_else(|| vec![16, 18, 26, 255].repeat((PREVIEW_W * PREVIEW_H) as usize))
    })
}

fn alpha_blend_rgba(dst: &mut [u8], src_png: &[u8], opacity: f32) {
    let Ok(img) = image::load_from_memory(src_png) else {
        return;
    };
    let rgba = img.to_rgba8();
    let src = rgba.as_raw();
    let op = opacity.clamp(0.0, 1.0);
    for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        let sa = (f32::from(s[3]) / 255.0) * op;
        if sa <= 0.001 {
            continue;
        }
        let inv = 1.0 - sa;
        d[0] = (f32::from(s[0]) * sa + f32::from(d[0]) * inv).round().clamp(0.0, 255.0) as u8;
        d[1] = (f32::from(s[1]) * sa + f32::from(d[1]) * inv).round().clamp(0.0, 255.0) as u8;
        d[2] = (f32::from(s[2]) * sa + f32::from(d[2]) * inv).round().clamp(0.0, 255.0) as u8;
        d[3] = 255;
    }
}

fn fill_rect_alpha(
    buf: &mut [u8],
    w: u32,
    h: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    rgba: [u8; 4],
) {
    let sa = f32::from(rgba[3]) / 255.0;
    let inv = 1.0 - sa;
    let x1 = x1.min(w);
    let y1 = y1.min(h);
    for y in y0.min(h)..y1 {
        let row = (y * w) as usize;
        for x in x0.min(w)..x1 {
            let i = (row + x as usize) * 4;
            buf[i] = (f32::from(rgba[0]) * sa + f32::from(buf[i]) * inv).round() as u8;
            buf[i + 1] = (f32::from(rgba[1]) * sa + f32::from(buf[i + 1]) * inv).round() as u8;
            buf[i + 2] = (f32::from(rgba[2]) * sa + f32::from(buf[i + 2]) * inv).round() as u8;
        }
    }
}

/// Renders (with hash-based memoization) the live 9:16 phone preview shown inside
/// `BrandingProfileDialog`, reflecting Logo, Watermark, and Outro edits in real time.
pub(crate) fn render_profile_preview(studio: &Studio) -> slint::Image {
    if !studio.branding.profile_open {
        return slint::Image::default();
    }
    let cfg = &studio.branding.store.current;
    let tab = studio.branding.profile_tab;

    let mut hasher = DefaultHasher::new();
    tab.hash(&mut hasher);
    cfg.intro.enabled.hash(&mut hasher);
    cfg.intro.image_path.hash(&mut hasher);
    cfg.intro.icon.index().hash(&mut hasher);
    cfg.intro.title.hash(&mut hasher);
    cfg.logo.enabled.hash(&mut hasher);
    cfg.logo.image_path.hash(&mut hasher);
    cfg.logo.tiktok.hash(&mut hasher);
    cfg.logo.fanpage.hash(&mut hasher);
    cfg.logo.youtube.hash(&mut hasher);
    cfg.logo.position.index().hash(&mut hasher);
    cfg.logo.opacity.to_bits().hash(&mut hasher);
    cfg.logo.scale.to_bits().hash(&mut hasher);
    cfg.logo.watermark_mode.index().hash(&mut hasher);
    cfg.outro.affiliate_enabled.hash(&mut hasher);
    cfg.outro.affiliate_cta_text.hash(&mut hasher);
    cfg.outro.thank_you_enabled.hash(&mut hasher);
    cfg.outro.thank_you_title.hash(&mut hasher);
    cfg.outro.thank_you_body.hash(&mut hasher);
    cfg.outro.thank_you_cta.hash(&mut hasher);
    cfg.outro.thank_you_show_socials.hash(&mut hasher);
    let key = hasher.finish();

    if let Some((cached_key, w, h, ref bytes)) = *studio.branding.preview_cache.borrow()
        && cached_key == key
    {
        let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(bytes, w, h);
        return slint::Image::from_rgba8(buf);
    }

    let mut canvas = preview_backdrop_rgba().to_vec();
    let fonts = concat_text::Fonts::new();
    let logo_image = (!cfg.logo.image_path.trim().is_empty())
        .then(|| decode_image_pixels(Path::new(cfg.logo.image_path.trim())))
        .flatten();

    if tab == 0 {
        // Tab 0: Live Opening Intro preview (Logo/Icon + optional title).
        let (intro_img, emblem) = resolve_intro_visual(cfg);
        let spec = IntroCardSpec {
            logo_image: intro_img,
            emblem,
            title: cfg.intro.title.clone(),
            theme: ThreadsCardTheme::Dark,
        };
        if let Ok(rendered) = render_intro_card(&fonts, &spec, PREVIEW_W, PREVIEW_H) {
            alpha_blend_rgba(&mut canvas, &rendered.png, 1.0);
        }
    } else if tab == 1 {
        // Tab 1: Subtle mock Threads card silhouette in center so user sees Logo/Watermark safe zones.
        fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, 16, 152, 254, 308, [24, 24, 28, 224]);
        fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, 28, 168, 52, 192, [82, 92, 118, 210]);
        fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, 60, 174, 152, 184, [235, 240, 248, 175]);
        fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, 28, 208, 232, 218, [220, 225, 235, 130]);
        fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, 28, 228, 210, 238, [220, 225, 235, 110]);
        fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, 28, 248, 175, 258, [220, 225, 235, 95]);

        // Faint TikTok UI safe-zone guides (bottom caption bar + right button column).
        fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, 12, 396, 176, 404, [255, 255, 255, 36]);
        fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, 12, 412, 136, 419, [255, 255, 255, 26]);
        for &cy in &[286u32, 322, 358, 394] {
            fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, 238, cy, 258, cy + 20, [255, 255, 255, 34]);
        }
    } else {
        // Tab 2: Live Outro preview (Thank-You card or Affiliate CTA banner).
        if cfg.outro.has_thank_you() {
            let spec = OutroCardSpec {
                logo_image: logo_image.clone(),
                title: cfg.outro.thank_you_title.clone(),
                body: cfg.outro.thank_you_body.clone(),
                cta: cfg.outro.thank_you_cta.clone(),
                show_socials: cfg.outro.thank_you_show_socials,
                tiktok: cfg.logo.tiktok.clone(),
                fanpage: cfg.logo.fanpage.clone(),
                youtube: cfg.logo.youtube.clone(),
                theme: ThreadsCardTheme::Dark,
            };
            if let Ok(rendered) = render_outro_card(&fonts, &spec, PREVIEW_W, PREVIEW_H) {
                alpha_blend_rgba(&mut canvas, &rendered.png, 1.0);
            }
        } else if cfg.outro.has_affiliate() && !cfg.outro.affiliate_cta_text.trim().is_empty() {
            if let Ok(rendered) =
                render_affiliate_cta_overlay(&fonts, &cfg.outro.affiliate_cta_text, PREVIEW_W, PREVIEW_H)
            {
                alpha_blend_rgba(&mut canvas, &rendered.png, 1.0);
            }
        }
    }

    // Overlay live Logo / Watermark when configured (always shown on Tab 1 if any handle/image exists,
    // and on Tab 0/2 when Logo is enabled so user sees the true final composite).
    let show_logo = if tab == 1 {
        !cfg.logo.image_path.trim().is_empty()
            || !cfg.logo.tiktok.trim().is_empty()
            || !cfg.logo.fanpage.trim().is_empty()
            || !cfg.logo.youtube.trim().is_empty()
    } else {
        cfg.logo.has_content()
    };
    if show_logo {
        let preview_placement = match cfg.logo.position {
            LogoPosition::FloatingAntiReup => LogoPlacement::TopLeft,
            other => map_placement(other),
        };
        let spec = LogoWatermarkSpec {
            logo_image,
            tiktok: cfg.logo.tiktok.clone(),
            fanpage: cfg.logo.fanpage.clone(),
            youtube: cfg.logo.youtube.clone(),
            placement: preview_placement,
            scale: cfg.logo.scale.clamp(0.60, 1.60),
            watermark_style: match cfg.logo.watermark_mode {
                WatermarkMode::Off => WatermarkStyle::Off,
                WatermarkMode::Subtle => WatermarkStyle::SubtleDiagonal,
                WatermarkMode::Strong => WatermarkStyle::StrongDiagonal,
            },
        };
        if let Ok(rendered) = render_logo_watermark(&fonts, &spec, PREVIEW_W, PREVIEW_H) {
            alpha_blend_rgba(&mut canvas, &rendered.png, cfg.logo.opacity.clamp(0.15, 1.0));
        }
        // In Floating Anti-Reup mode, draw tiny glowing waypoint indicators in the other 3 corners.
        if cfg.logo.position == LogoPosition::FloatingAntiReup {
            for &(x, y) in &[(240u32, 34u32), (18, 356), (206, 356)] {
                fill_rect_alpha(&mut canvas, PREVIEW_W, PREVIEW_H, x, y, x + 8, y + 8, [37, 244, 238, 190]);
            }
        }
    }

    *studio.branding.preview_cache.borrow_mut() = Some((key, PREVIEW_W, PREVIEW_H, canvas.clone()));
    let buf =
        slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&canvas, PREVIEW_W, PREVIEW_H);
    slint::Image::from_rgba8(buf)
}
