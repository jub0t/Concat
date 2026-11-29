// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::Duration;

use concat_host::playback::ClipSpec;
use concat_project::model::MediaKind;
use concat_text::threads_card::ThreadsCardTheme;

use crate::studio::Studio;
use crate::tgs::{self, CommentSort, Extraction, TtsEngine};
use crate::threads_bgm::{self, BgmPreset};
use crate::threads_branding::BrandingConfig;
use crate::threads_karaoke::KaraokeStyle;
use crate::threads_sfx::{self, SfxPreset};
use crate::ui::{ThreadsData, ThreadsFrameData};

#[derive(Clone, Debug)]
pub struct ThreadsBuildOptions {
    pub extraction: Extraction,
    pub voiceovers: Vec<tgs::VoiceoverAudio>,
    pub tts_engine: TtsEngine,
    pub ref_audio_path: Option<PathBuf>,
    pub voice_id: String,
    pub voice_rate: String,
    pub card_theme: ThreadsCardTheme,
    pub karaoke_style: KaraokeStyle,
    pub bgm_preset: BgmPreset,
    pub bgm_custom_path: Option<PathBuf>,
    pub bgm_volume: f32,
    pub bg_video_path: Option<PathBuf>,
    pub bg_pool_dir: Option<PathBuf>,
    pub branding: BrandingConfig,
    pub outro_voice: Option<tgs::VoiceoverAudio>,
    pub meme_scale: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewKind {
    Voice(usize),
    Bgm,
    Sfx(usize),
}

#[derive(Clone, Debug)]
pub enum ThreadsMsg {
    Open,
    Close,
    UrlEdited(String),
    Extract,
    SelectFrame(i32),
    FrameAuthorEdited(String),
    FrameTextEdited(String),
    FrameSpokenTextEdited(String),
    RegenerateSceneVoice(i32),
    MoveFrameUp(i32),
    MoveFrameDown(i32),
    RemoveFrame(i32),
    AddCustomFrame,
    AddNextComment,
    ResetFrames,
    SortChanged(i32),
    CardThemeChanged(i32),
    TtsEngineChanged(i32),
    ChooseRefAudio,
    RemoveRefAudio,
    VoiceChanged(i32),
    VoiceRateChanged(i32),
    KaraokeStyleChanged(i32),
    GenerateVoiceovers,
    PreviewSceneVoice(i32),
    ChooseSceneMeme(i32),
    PickVaultMeme(String),
    RemoveSceneMeme(i32),
    ApplyMemeToAll(i32),
    SceneSfxPresetChanged(i32, i32),
    ChooseSceneSfx(i32),
    RemoveSceneSfx(i32),
    PreviewSceneSfx(i32),
    ChooseBgVideo,
    ChooseBgPoolFolder,
    RemoveBgVideo,
    BgmPresetChanged(i32),
    ChooseBgmFile,
    BgmVolumeChanged(f32),
    PreviewBgm,
    StopPreview,
    PreviewTick,
    CreateProject,
}

pub struct ThreadsPane {
    pub open: bool,
    pub url: String,
    pub running: bool,
    pub stage: String,
    pub error: String,
    pub extraction: Option<Extraction>,
    pub selected: usize,
    pub sort: CommentSort,
    pub card_theme: ThreadsCardTheme,
    pub tts_engine: TtsEngine,
    pub ref_audio_path: Option<PathBuf>,
    pub voice: usize,
    pub voice_rate: usize,
    pub karaoke_style: KaraokeStyle,
    pub voiceovers: Vec<Option<tgs::VoiceoverAudio>>,
    pub generating_voiceovers: bool,
    pub bgm_preset: BgmPreset,
    pub bgm_custom_path: Option<PathBuf>,
    pub bgm_volume: f32,
    pub bg_video_path: Option<PathBuf>,
    pub bg_pool_dir: Option<PathBuf>,
    pub scene_revision: i32,
    preview_kind: Option<PreviewKind>,
    preview_duration: f64,
    preview_loading_scene: Option<usize>,
    preview_req_seq: u64,
    preview_timer: slint::Timer,
}

impl Default for ThreadsPane {
    fn default() -> Self {
        Self {
            open: false,
            url: String::new(),
            running: false,
            stage: String::new(),
            error: String::new(),
            extraction: None,
            selected: 0,
            sort: CommentSort::Likes,
            card_theme: ThreadsCardTheme::Dark,
            tts_engine: TtsEngine::EdgeTts,
            ref_audio_path: None,
            voice: 0,
            // Default to 1.15× (+15%) so TikTok narration feels brisk out of the box.
            voice_rate: 1,
            // Subtitles are opt-in (hidden by default); voiceover is always generated.
            karaoke_style: KaraokeStyle::Off,
            voiceovers: Vec::new(),
            generating_voiceovers: false,
            bgm_preset: BgmPreset::LoFiChill,
            bgm_custom_path: None,
            bgm_volume: 0.18,
            bg_video_path: None,
            bg_pool_dir: None,
            scene_revision: 0,
            preview_kind: None,
            preview_duration: 0.0,
            preview_loading_scene: None,
            preview_req_seq: 0,
            preview_timer: slint::Timer::default(),
        }
    }
}

fn should_stop_preview(msg: &ThreadsMsg) -> bool {
    matches!(
        msg,
        ThreadsMsg::Close
            | ThreadsMsg::UrlEdited(_)
            | ThreadsMsg::Extract
            | ThreadsMsg::MoveFrameUp(_)
            | ThreadsMsg::MoveFrameDown(_)
            | ThreadsMsg::RemoveFrame(_)
            | ThreadsMsg::ResetFrames
            | ThreadsMsg::SortChanged(_)
            | ThreadsMsg::TtsEngineChanged(_)
            | ThreadsMsg::ChooseRefAudio
            | ThreadsMsg::RemoveRefAudio
            | ThreadsMsg::VoiceChanged(_)
            | ThreadsMsg::VoiceRateChanged(_)
            | ThreadsMsg::GenerateVoiceovers
            | ThreadsMsg::BgmPresetChanged(_)
            | ThreadsMsg::ChooseBgmFile
            | ThreadsMsg::StopPreview
            | ThreadsMsg::CreateProject
    )
}

impl ThreadsPane {
    /// Stops any active voiceover or BGM audition playback and restores project audio if loaded.
    pub fn stop_preview(&mut self, studio: &mut Studio) {
        crate::panes::branding::stop_outro_voice_preview(studio);
        self.preview_timer.stop();
        let was_playing = self.preview_kind.take().is_some();
        self.preview_duration = 0.0;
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

    fn invalidate_voiceovers(&mut self) {
        for slot in &mut self.voiceovers {
            *slot = None;
        }
        self.preview_loading_scene = None;
        self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
    }

    /// Handles pure in-memory scene editing, theme, sorting, meme, voice, and BGM
    /// state transitions that do not touch the host or studio.
    fn apply_local(&mut self, msg: ThreadsMsg) -> Result<(), ThreadsMsg> {
        match msg {
            ThreadsMsg::Open => {
                self.open = true;
                self.error.clear();
            }
            ThreadsMsg::Close if !self.running => {
                self.open = false;
                self.preview_loading_scene = None;
                self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
            }
            ThreadsMsg::Close => {}
            ThreadsMsg::UrlEdited(url) => {
                self.url = url;
                self.error.clear();
                self.extraction = None;
                self.voiceovers.clear();
                self.selected = 0;
                self.preview_loading_scene = None;
                self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
                self.scene_revision += 1;
            }
            ThreadsMsg::SelectFrame(index) => {
                let Some(extraction) = &self.extraction else {
                    return Ok(());
                };
                if extraction.frames.is_empty() {
                    return Ok(());
                }
                let next = (index.max(0) as usize).min(extraction.frames.len() - 1);
                if next != self.selected {
                    self.selected = next;
                    self.scene_revision += 1;
                }
            }
            ThreadsMsg::FrameAuthorEdited(author) => {
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                let Some(frame) = extraction.frames.get_mut(self.selected) else {
                    return Ok(());
                };
                if frame.author != author {
                    let invalidate = frame.text.trim().is_empty();
                    frame.author = author;
                    if invalidate && let Some(slot) = self.voiceovers.get_mut(self.selected) {
                        *slot = None;
                    }
                    self.error.clear();
                }
            }
            ThreadsMsg::FrameTextEdited(text) => {
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                let Some(frame) = extraction.frames.get_mut(self.selected) else {
                    return Ok(());
                };
                if frame.text != text {
                    let changed_spoken =
                        frame.spoken_text.trim().is_empty() && frame.text.trim() != text.trim();
                    frame.text = text;
                    if changed_spoken && let Some(slot) = self.voiceovers.get_mut(self.selected) {
                        *slot = None;
                    }
                    self.error.clear();
                }
            }
            ThreadsMsg::FrameSpokenTextEdited(spoken) => {
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                let Some(frame) = extraction.frames.get_mut(self.selected) else {
                    return Ok(());
                };
                if frame.spoken_text != spoken {
                    let changed = frame.spoken_text.trim() != spoken.trim();
                    frame.spoken_text = spoken;
                    if changed && let Some(slot) = self.voiceovers.get_mut(self.selected) {
                        *slot = None;
                    }
                    self.error.clear();
                }
            }
            ThreadsMsg::MoveFrameUp(index) => {
                if self.running {
                    return Ok(());
                }
                let idx = index.max(0) as usize;
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                if idx == 0 || idx >= extraction.frames.len() {
                    return Ok(());
                }
                extraction.frames.swap(idx, idx - 1);
                if self.voiceovers.len() == extraction.frames.len() {
                    self.voiceovers.swap(idx, idx - 1);
                }
                if self.selected == idx {
                    self.selected = idx - 1;
                } else if self.selected == idx - 1 {
                    self.selected = idx;
                }
                self.preview_loading_scene = None;
                self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
                self.scene_revision += 1;
            }
            ThreadsMsg::MoveFrameDown(index) => {
                if self.running {
                    return Ok(());
                }
                let idx = index.max(0) as usize;
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                if idx + 1 >= extraction.frames.len() {
                    return Ok(());
                }
                extraction.frames.swap(idx, idx + 1);
                if self.voiceovers.len() == extraction.frames.len() {
                    self.voiceovers.swap(idx, idx + 1);
                }
                if self.selected == idx {
                    self.selected = idx + 1;
                } else if self.selected == idx + 1 {
                    self.selected = idx;
                }
                self.preview_loading_scene = None;
                self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
                self.scene_revision += 1;
            }
            ThreadsMsg::RemoveFrame(index) => {
                if self.running {
                    return Ok(());
                }
                let idx = index.max(0) as usize;
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                if extraction.frames.len() <= 1 || idx >= extraction.frames.len() {
                    return Ok(());
                }
                extraction.frames.remove(idx);
                if idx < self.voiceovers.len() {
                    self.voiceovers.remove(idx);
                }
                if self.selected >= extraction.frames.len() {
                    self.selected = extraction.frames.len() - 1;
                } else if self.selected > idx {
                    self.selected -= 1;
                }
                self.preview_loading_scene = None;
                self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
                self.scene_revision += 1;
            }
            ThreadsMsg::AddCustomFrame => {
                if self.running {
                    return Ok(());
                }
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                let custom_count = extraction
                    .frames
                    .iter()
                    .filter(|frame| frame.id.starts_with("custom-"))
                    .count()
                    + 1;
                let default_author = extraction.post_frame.author.clone();
                let default_username = extraction.post_frame.username.clone();
                let default_avatar = extraction.post_frame.avatar_bytes.clone();
                extraction.frames.push(tgs::Frame {
                    id: format!("custom-{custom_count}"),
                    label: crate::i18n::t("threads.customScene"),
                    author: default_author,
                    username: default_username,
                    avatar_bytes: default_avatar,
                    ..tgs::Frame::default()
                });
                self.voiceovers.push(None);
                self.selected = extraction.frames.len() - 1;
                self.error.clear();
                self.scene_revision += 1;
            }
            ThreadsMsg::AddNextComment => {
                if self.running {
                    return Ok(());
                }
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                let Some(next) = tgs::next_pool_comment(extraction, self.sort) else {
                    return Ok(());
                };
                extraction.frames.push(next);
                self.voiceovers.push(None);
                self.selected = extraction.frames.len() - 1;
                self.error.clear();
                self.scene_revision += 1;
            }
            ThreadsMsg::ResetFrames => {
                if self.running {
                    return Ok(());
                }
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                let pool = tgs::pool_for(extraction, self.sort);
                extraction.frames = tgs::default_frames(&extraction.post_frame, pool);
                self.voiceovers = vec![None; extraction.frames.len()];
                self.selected = 0;
                self.error.clear();
                self.preview_loading_scene = None;
                self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
                self.scene_revision += 1;
            }
            ThreadsMsg::SortChanged(index) => {
                if self.running {
                    return Ok(());
                }
                let next_sort = if index == 1 {
                    CommentSort::Replies
                } else {
                    CommentSort::Likes
                };
                if next_sort == self.sort {
                    return Ok(());
                }
                self.sort = next_sort;
                if let Some(extraction) = &mut self.extraction {
                    let pool = tgs::pool_for(extraction, self.sort);
                    extraction.frames = tgs::default_frames(&extraction.post_frame, pool);
                    self.voiceovers = vec![None; extraction.frames.len()];
                    self.selected = 0;
                    self.error.clear();
                    self.preview_loading_scene = None;
                    self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
                    self.scene_revision += 1;
                }
            }
            ThreadsMsg::CardThemeChanged(index) => {
                self.card_theme = if index == 1 {
                    ThreadsCardTheme::Light
                } else {
                    ThreadsCardTheme::Dark
                };
            }
            ThreadsMsg::TtsEngineChanged(index) => {
                if self.running {
                    return Ok(());
                }
                let next = TtsEngine::from_index(index);
                if next != self.tts_engine {
                    self.tts_engine = next;
                    self.invalidate_voiceovers();
                    self.error.clear();
                }
            }
            ThreadsMsg::RemoveRefAudio => {
                if self.running {
                    return Ok(());
                }
                if self.ref_audio_path.take().is_some() {
                    self.invalidate_voiceovers();
                    self.error.clear();
                }
            }
            ThreadsMsg::VoiceChanged(index) => {
                if self.running {
                    return Ok(());
                }
                let next = (index.max(0) as usize).min(tgs::VOICES.len() - 1);
                if next != self.voice {
                    self.voice = next;
                    self.invalidate_voiceovers();
                    self.error.clear();
                }
            }
            ThreadsMsg::VoiceRateChanged(index) => {
                if self.running {
                    return Ok(());
                }
                let next = (index.max(0) as usize).min(tgs::VOICE_RATES.len() - 1);
                if next != self.voice_rate {
                    self.voice_rate = next;
                    self.invalidate_voiceovers();
                    self.error.clear();
                }
            }
            ThreadsMsg::KaraokeStyleChanged(index) => {
                self.karaoke_style = KaraokeStyle::from_index(index);
            }
            ThreadsMsg::RemoveSceneMeme(index) => {
                if self.running {
                    return Ok(());
                }
                let idx = if index < 0 { self.selected } else { index as usize };
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                if let Some(frame) = extraction.frames.get_mut(idx) {
                    frame.meme_path = None;
                    self.error.clear();
                }
            }
            ThreadsMsg::ApplyMemeToAll(index) => {
                if self.running {
                    return Ok(());
                }
                let idx = if index < 0 { self.selected } else { index as usize };
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                let source = extraction
                    .frames
                    .get(idx)
                    .and_then(|frame| frame.meme_path.clone());
                for frame in &mut extraction.frames {
                    frame.meme_path.clone_from(&source);
                }
                self.error.clear();
            }
            ThreadsMsg::SceneSfxPresetChanged(index, preset_idx) => {
                if self.running {
                    return Ok(());
                }
                let idx = if index < 0 { self.selected } else { index as usize };
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                if let Some(frame) = extraction.frames.get_mut(idx) {
                    let next = SfxPreset::from_index(preset_idx);
                    frame.sfx_preset = next;
                    if next != SfxPreset::Custom {
                        frame.sfx_path = None;
                    }
                    self.error.clear();
                }
            }
            ThreadsMsg::RemoveSceneSfx(index) => {
                if self.running {
                    return Ok(());
                }
                let idx = if index < 0 { self.selected } else { index as usize };
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                if let Some(frame) = extraction.frames.get_mut(idx) {
                    frame.sfx_preset = SfxPreset::Off;
                    frame.sfx_path = None;
                    self.error.clear();
                }
            }
            ThreadsMsg::RemoveBgVideo => {
                if self.running {
                    return Ok(());
                }
                self.bg_video_path = None;
                self.bg_pool_dir = None;
                self.error.clear();
            }
            ThreadsMsg::PickVaultMeme(path_str) => {
                if self.running {
                    return Ok(());
                }
                let Some(extraction) = &mut self.extraction else {
                    return Ok(());
                };
                if let Some(frame) = extraction.frames.get_mut(self.selected) {
                    frame.meme_path = Some(PathBuf::from(path_str));
                    self.error.clear();
                }
            }
            ThreadsMsg::BgmPresetChanged(index) => {
                let next = BgmPreset::from_index(index);
                if next != self.bgm_preset {
                    self.bgm_preset = next;
                    self.error.clear();
                }
            }
            ThreadsMsg::BgmVolumeChanged(volume) => {
                if volume.is_finite() {
                    self.bgm_volume = volume.clamp(0.0, 0.5);
                }
            }
            other => return Err(other),
        }
        Ok(())
    }

    pub fn update(&mut self, msg: ThreadsMsg, studio: &mut Studio) {
        if should_stop_preview(&msg) {
            self.stop_preview(studio);
        }
        let Err(msg) = self.apply_local(msg) else {
            return;
        };
        match msg {
            ThreadsMsg::StopPreview => {}
            ThreadsMsg::PreviewTick => {
                if self.preview_kind.is_none() {
                    self.preview_timer.stop();
                    return;
                }
                let pos = studio.host.playback.position_now();
                if pos + 0.03 >= self.preview_duration {
                    self.stop_preview(studio);
                }
            }
            ThreadsMsg::Extract => {
                let normalized = match tgs::normalize_threads_url(&self.url) {
                    Ok(url) => url,
                    Err(error) => {
                        self.error = error;
                        return;
                    }
                };
                self.url = normalized.clone();
                self.running = true;
                self.stage = "Fetching public Threads post…".to_owned();
                self.error.clear();
                self.extraction = None;
                self.voiceovers.clear();
                self.selected = 0;
                self.generating_voiceovers = false;
                self.preview_loading_scene = None;
                self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
                self.scene_revision += 1;

                crate::host::spawn_long(
                    move || {
                        let mut last = String::new();
                        tgs::extract(&normalized, move |stage| {
                            if stage == last {
                                return;
                            }
                            last.clone_from(&stage);
                            crate::host::on_ui(move |studio, _, _| {
                                studio.threads.stage = stage;
                            });
                        })
                    },
                    |studio, _, _, result| studio.threads.finish(result),
                );
            }
            ThreadsMsg::GenerateVoiceovers => {
                let Some(extraction) = self.extraction.as_ref() else {
                    return;
                };
                if self.running {
                    return;
                }
                if self.voiceovers.len() != extraction.frames.len() {
                    self.voiceovers.resize_with(extraction.frames.len(), || None);
                }
                let pending: Vec<(usize, tgs::Frame)> = extraction
                    .frames
                    .iter()
                    .enumerate()
                    .filter(|(idx, _)| {
                        self.voiceovers
                            .get(*idx)
                            .is_none_or(Option::is_none)
                    })
                    .map(|(idx, frame)| (idx, frame.clone()))
                    .collect();
                let outro_script = if studio.branding.store.current.outro.wants_thank_you_voice()
                    && crate::panes::branding::fresh_outro_voice(studio).is_none()
                {
                    Some(studio.branding.store.current.outro.resolved_voice_script())
                } else {
                    None
                };
                if pending.is_empty() && outro_script.is_none() {
                    self.error.clear();
                    return;
                }
                if pending.iter().any(|(_, frame)| {
                    frame.text.trim().is_empty() && frame.author.trim().is_empty()
                }) {
                    self.error = crate::i18n::t("threads.emptySceneText");
                    return;
                }
                let project_id = extraction.project_id.clone();
                let engine = self.tts_engine;
                let ref_audio = self.ref_audio_path.clone();
                let (voice_id, _) = tgs::voice_at(self.voice);
                let (_, rate) = tgs::voice_rate_at(self.voice_rate);
                let outro_fp = outro_script.as_deref().map(|s| {
                    crate::panes::branding::outro_voice_fingerprint_for(
                        s,
                        engine,
                        voice_id,
                        rate,
                        ref_audio.as_deref(),
                    )
                });
                self.running = true;
                self.generating_voiceovers = true;
                self.preview_loading_scene = None;
                self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
                self.error.clear();
                self.stage = crate::i18n::t("threads.generatingVoices");

                crate::host::spawn_long(
                    move || {
                        let scene_audio = if pending.is_empty() {
                            Vec::new()
                        } else {
                            tgs::generate_voiceovers(
                                &project_id,
                                &pending,
                                engine,
                                voice_id,
                                rate,
                                ref_audio.as_deref(),
                                |stage| {
                                    crate::host::on_ui(move |studio, _, _| {
                                        studio.threads.stage = stage;
                                    });
                                },
                            )?
                        };
                        let outro_audio = if let Some(script) = outro_script {
                            crate::host::on_ui(|studio, _, _| {
                                studio.threads.stage =
                                    crate::i18n::t("branding.generatingOutroVoice");
                            });
                            let synth = tgs::synthesize_voice(
                                engine,
                                &script,
                                voice_id,
                                rate,
                                ref_audio.as_deref(),
                            )?;
                            Some(tgs::VoiceoverAudio {
                                bytes: synth.bytes,
                                duration_seconds: synth.duration_seconds,
                                word_timings: synth.word_timings,
                            })
                        } else {
                            None
                        };
                        Ok::<_, String>((scene_audio, outro_audio, outro_fp))
                    },
                    |studio, _, _, result| match result {
                        Ok((scenes, outro_audio, outro_fp)) => {
                            if let (Some(audio), Some(fp)) = (outro_audio, outro_fp) {
                                studio.branding.outro_voice =
                                    Some(crate::panes::branding::OutroVoiceCache {
                                        fingerprint: fp,
                                        audio,
                                    });
                            }
                            studio.threads.finish_voiceovers(Ok(scenes));
                        }
                        Err(err) => studio.threads.finish_voiceovers(Err(err)),
                    },
                );
            }
            ThreadsMsg::RegenerateSceneVoice(index) => {
                let Some(count) = self.extraction.as_ref().map(|ext| ext.frames.len()) else {
                    return;
                };
                if count == 0 || self.running {
                    return;
                }
                let idx = if index < 0 {
                    self.selected.min(count - 1)
                } else {
                    (index as usize).min(count - 1)
                };
                if self.voiceovers.len() != count {
                    self.voiceovers.resize_with(count, || None);
                }
                self.voiceovers[idx] = None;
                self.stop_preview(studio);
                self.update(ThreadsMsg::PreviewSceneVoice(idx as i32), studio);
            }
            ThreadsMsg::PreviewSceneVoice(index) => {
                let (idx, frame, project_id, cached) = {
                    let Some(extraction) = self.extraction.as_ref() else {
                        return;
                    };
                    if extraction.frames.is_empty() {
                        return;
                    }
                    let idx = if index < 0 {
                        self.selected.min(extraction.frames.len() - 1)
                    } else {
                        (index as usize).min(extraction.frames.len() - 1)
                    };
                    let cached = self.voiceovers.get(idx).and_then(Option::as_ref).cloned();
                    (
                        idx,
                        extraction.frames[idx].clone(),
                        extraction.project_id.clone(),
                        cached,
                    )
                };
                if self.preview_kind == Some(PreviewKind::Voice(idx)) {
                    self.stop_preview(studio);
                    return;
                }
                if self.running {
                    return;
                }
                if let Some(count) = self.extraction.as_ref().map(|ext| ext.frames.len())
                    && self.voiceovers.len() != count
                {
                    self.voiceovers.resize_with(count, || None);
                }
                if let Some(cached) = cached {
                    self.start_voice_preview(idx, &cached, studio);
                    return;
                }
                if self.preview_loading_scene.is_some() {
                    return;
                }
                if frame.text.trim().is_empty() && frame.author.trim().is_empty() {
                    self.error = crate::i18n::t("threads.emptySceneText");
                    return;
                }
                self.stop_preview(studio);
                self.error.clear();
                self.preview_loading_scene = Some(idx);
                self.preview_req_seq = self.preview_req_seq.wrapping_add(1);
                let req_seq = self.preview_req_seq;
                let engine = self.tts_engine;
                let ref_audio = self.ref_audio_path.clone();
                let (voice_id, _) = tgs::voice_at(self.voice);
                let (_, rate) = tgs::voice_rate_at(self.voice_rate);

                crate::host::spawn_long(
                    move || {
                        let mut out = tgs::generate_voiceovers(
                            &project_id,
                            &[(idx, frame)],
                            engine,
                            voice_id,
                            rate,
                            ref_audio.as_deref(),
                            |_| {},
                        )?;
                        out.pop()
                            .map(|(_, audio)| audio)
                            .ok_or_else(|| "TTS did not return preview audio.".to_owned())
                    },
                    move |studio, _, _, result| {
                        let mut pane = std::mem::take(&mut studio.threads);
                        pane.finish_single_voice_preview(req_seq, idx, result, studio);
                        studio.threads = pane;
                    },
                );
            }
            ThreadsMsg::ChooseSceneMeme(index) => {
                if self.running {
                    return;
                }
                let Some(extraction) = &self.extraction else {
                    return;
                };
                if extraction.frames.is_empty() {
                    return;
                }
                let idx = if index < 0 {
                    self.selected.min(extraction.frames.len() - 1)
                } else {
                    (index as usize).min(extraction.frames.len() - 1)
                };
                let target_id = extraction.frames[idx].id.clone();
                crate::host::pick_files_then(
                    crate::i18n::t("threads.chooseMeme"),
                    Some((
                        "Images & Videos".to_owned(),
                        &["png", "jpg", "jpeg", "webp", "gif", "mp4", "mov", "webm", "mkv"],
                    )),
                    move |studio, _, _, paths| {
                        let Some(path) = paths.into_iter().next() else {
                            return;
                        };
                        let valid_meme = match concat_host::media::probe(&path.to_string_lossy()) {
                            Ok(summary)
                                if matches!(summary.kind, MediaKind::Image | MediaKind::Video) =>
                            {
                                true
                            }
                            _ => std::fs::read(&path)
                                .ok()
                                .and_then(|bytes| image::load_from_memory(&bytes).ok())
                                .is_some(),
                        };
                        if valid_meme {
                            if let Some(ext) = &mut studio.threads.extraction {
                                if let Some(frame) =
                                    ext.frames.iter_mut().find(|frame| frame.id == target_id)
                                {
                                    frame.meme_path = Some(path);
                                } else if let Some(frame) = ext.frames.get_mut(idx) {
                                    frame.meme_path = Some(path);
                                }
                            }
                            studio.threads.error.clear();
                        } else {
                            studio.threads.error = crate::i18n::t("threads.memeUnsupported");
                        }
                    },
                );
            }
            ThreadsMsg::ChooseSceneSfx(index) => {
                if self.running {
                    return;
                }
                let Some(extraction) = &self.extraction else {
                    return;
                };
                if extraction.frames.is_empty() {
                    return;
                }
                let idx = if index < 0 {
                    self.selected.min(extraction.frames.len() - 1)
                } else {
                    (index as usize).min(extraction.frames.len() - 1)
                };
                let target_id = extraction.frames[idx].id.clone();
                crate::host::pick_files_then(
                    crate::i18n::t("threads.chooseSfx"),
                    Some((
                        "Audio".to_owned(),
                        &["mp3", "wav", "m4a", "aac", "ogg", "flac"],
                    )),
                    move |studio, _, _, paths| {
                        let Some(path) = paths.into_iter().next() else {
                            return;
                        };
                        match concat_host::media::probe(&path.to_string_lossy()) {
                            Ok(summary) if summary.kind == MediaKind::Audio => {
                                if let Some(ext) = &mut studio.threads.extraction {
                                    if let Some(frame) =
                                        ext.frames.iter_mut().find(|frame| frame.id == target_id)
                                    {
                                        frame.sfx_preset = SfxPreset::Custom;
                                        frame.sfx_path = Some(path);
                                    } else if let Some(frame) = ext.frames.get_mut(idx) {
                                        frame.sfx_preset = SfxPreset::Custom;
                                        frame.sfx_path = Some(path);
                                    }
                                }
                                studio.threads.error.clear();
                            }
                            _ => {
                                studio.threads.error = crate::i18n::t("threads.bgmUnsupported");
                            }
                        }
                    },
                );
            }
            ThreadsMsg::PreviewSceneSfx(index) => {
                let Some(extraction) = &self.extraction else {
                    return;
                };
                if extraction.frames.is_empty() {
                    return;
                }
                let idx = if index < 0 {
                    self.selected.min(extraction.frames.len() - 1)
                } else {
                    (index as usize).min(extraction.frames.len() - 1)
                };
                if self.preview_kind == Some(PreviewKind::Sfx(idx)) {
                    self.stop_preview(studio);
                    return;
                }
                let frame = &extraction.frames[idx];
                let path = match frame.sfx_preset {
                    SfxPreset::Off => return,
                    SfxPreset::Custom => {
                        let Some(custom) = frame.sfx_path.clone() else {
                            return;
                        };
                        custom
                    }
                    preset => match threads_sfx::ensure_preset_wav(&studio.host.dirs.data, preset) {
                        Ok(path) => path,
                        Err(error) => {
                            self.error = error;
                            return;
                        }
                    },
                };
                match concat_host::media::probe(&path.to_string_lossy()) {
                    Ok(summary) if summary.kind == MediaKind::Audio => {
                        let duration = summary.duration.unwrap_or(1.5).clamp(0.2, 10.0);
                        self.start_audio_preview(PreviewKind::Sfx(idx), &path, duration, 0.85, studio);
                    }
                    _ => self.error = crate::i18n::t("threads.bgmUnsupported"),
                }
            }
            ThreadsMsg::ChooseRefAudio => {
                if self.running {
                    return;
                }
                crate::host::pick_files_then(
                    crate::i18n::t("threads.chooseRefAudio"),
                    Some((
                        "Audio".to_owned(),
                        &["wav", "mp3", "m4a", "ogg", "flac"],
                    )),
                    |studio, _, _, paths| {
                        let Some(path) = paths.into_iter().next() else {
                            return;
                        };
                        match concat_host::media::probe(&path.to_string_lossy()) {
                            Ok(summary) if summary.kind == MediaKind::Audio => {
                                studio.threads.ref_audio_path = Some(path);
                                studio.threads.invalidate_voiceovers();
                                studio.threads.error.clear();
                            }
                            _ => {
                                studio.threads.error = crate::i18n::t("threads.bgmUnsupported");
                            }
                        }
                    },
                );
            }
            ThreadsMsg::ChooseBgVideo => {
                if self.running {
                    return;
                }
                crate::host::pick_files_then(
                    crate::i18n::t("threads.chooseBgVideo"),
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
                                studio.threads.bg_video_path = Some(path);
                                studio.threads.bg_pool_dir = None;
                                studio.threads.error.clear();
                            }
                            _ => {
                                studio.threads.error = crate::i18n::t("threads.bgVideoUnsupported");
                            }
                        }
                    },
                );
            }
            ThreadsMsg::ChooseBgPoolFolder => {
                if self.running {
                    return;
                }
                let title = crate::i18n::t("branding.chooseBgPool");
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
                        let clips = crate::threads_assets::scan_bg_pool_folder(&folder);
                        if clips.is_empty() {
                            studio.threads.error = crate::i18n::t("branding.bgPoolEmpty");
                            return;
                        }
                        studio.threads.bg_pool_dir = Some(folder.clone());
                        studio.threads.bg_video_path = None;
                        studio.threads.error.clear();
                        studio.branding.store.bg_pool_folder = folder.to_string_lossy().into_owned();
                        let _ = studio.branding.store.save(&studio.host.dirs.config);
                    },
                );
            }
            ThreadsMsg::ChooseBgmFile => {
                if self.running {
                    return;
                }
                crate::host::pick_files_then(
                    crate::i18n::t("threads.chooseBgm"),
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
                                let mut pane = std::mem::take(&mut studio.threads);
                                pane.stop_preview(studio);
                                pane.bgm_custom_path = Some(path);
                                pane.bgm_preset = BgmPreset::Custom;
                                pane.error.clear();
                                studio.threads = pane;
                            }
                            Ok(_) => {
                                studio.threads.error = crate::i18n::t("threads.bgmUnsupported");
                            }
                            Err(error) => {
                                studio.threads.error = format!(
                                    "{}: {error}",
                                    crate::i18n::t("threads.bgmUnsupported")
                                );
                            }
                        }
                    },
                );
            }
            ThreadsMsg::PreviewBgm => {
                if self.preview_kind == Some(PreviewKind::Bgm) {
                    self.stop_preview(studio);
                    return;
                }
                if self.bgm_preset == BgmPreset::Off {
                    return;
                }
                let path = match self.bgm_preset {
                    BgmPreset::Off => return,
                    BgmPreset::Custom => {
                        let Some(custom) = self.bgm_custom_path.clone() else {
                            self.error = crate::i18n::t("threads.bgmCustomMissing");
                            return;
                        };
                        custom
                    }
                    preset => match threads_bgm::ensure_preset_wav(&studio.host.dirs.data, preset) {
                        Ok(path) => path,
                        Err(error) => {
                            self.error = error;
                            return;
                        }
                    },
                };
                match concat_host::media::probe(&path.to_string_lossy()) {
                    Ok(summary) if summary.kind == MediaKind::Audio => {
                        let duration = summary.duration.unwrap_or(10.0).clamp(1.0, 20.0);
                        self.start_audio_preview(
                            PreviewKind::Bgm,
                            &path,
                            duration,
                            self.bgm_volume.max(0.05),
                            studio,
                        );
                    }
                    Ok(_) => self.error = crate::i18n::t("threads.bgmUnsupported"),
                    Err(error) => {
                        self.error = format!("{}: {error}", crate::i18n::t("threads.bgmUnsupported"))
                    }
                }
            }
            ThreadsMsg::CreateProject => {
                let Some(extraction) = self.extraction.clone() else {
                    return;
                };
                if extraction.frames.is_empty() {
                    return;
                }
                let ready: Vec<tgs::VoiceoverAudio> =
                    self.voiceovers.iter().flatten().cloned().collect();
                if ready.len() != extraction.frames.len() {
                    self.error = "A voiceover is missing for one or more frames.".to_owned();
                    return;
                }
                if self.bgm_preset == BgmPreset::Custom && self.bgm_custom_path.is_none() {
                    self.error = crate::i18n::t("threads.bgmCustomMissing");
                    return;
                }
                self.stop_preview(studio);
                crate::panes::branding::stop_outro_voice_preview(studio);
                let (voice_id, _) = tgs::voice_at(self.voice);
                let (_, voice_rate) = tgs::voice_rate_at(self.voice_rate);
                let branding = studio.branding.store.current.clone();
                let wants_outro_voice = branding.outro.wants_thank_you_voice();
                let cached_outro = crate::panes::branding::fresh_outro_voice(studio);
                let needs_outro_synth = wants_outro_voice && cached_outro.is_none();
                let needs_video_download = extraction
                    .frames
                    .iter()
                    .any(|frame| frame.video_url.is_some() && frame.video_bytes.is_none());

                if needs_outro_synth || needs_video_download {
                    // Hydrate any embedded post/comment video not downloaded yet (e.g. a
                    // comment added later from the pool) and/or synthesize the Subscribe
                    // Outro voice seamlessly right before opening the project sheet.
                    let script = branding.outro.resolved_voice_script();
                    let engine = self.tts_engine;
                    let ref_audio = self.ref_audio_path.clone();
                    let voice_id_owned = voice_id.to_owned();
                    let voice_rate_owned = voice_rate.to_owned();
                    let outro_fp = crate::panes::branding::outro_voice_fingerprint_for(
                        &script,
                        engine,
                        voice_id,
                        voice_rate,
                        ref_audio.as_deref(),
                    );
                    let mut options_bg = ThreadsBuildOptions {
                        extraction,
                        voiceovers: ready,
                        tts_engine: self.tts_engine,
                        ref_audio_path: self.ref_audio_path.clone(),
                        voice_id: voice_id.to_owned(),
                        voice_rate: voice_rate.to_owned(),
                        card_theme: self.card_theme,
                        karaoke_style: self.karaoke_style,
                        bgm_preset: self.bgm_preset,
                        bgm_custom_path: self.bgm_custom_path.clone(),
                        bgm_volume: self.bgm_volume,
                        bg_video_path: self.bg_video_path.clone(),
                        bg_pool_dir: self.bg_pool_dir.clone(),
                        branding,
                        outro_voice: if wants_outro_voice {
                            cached_outro
                        } else {
                            None
                        },
                        meme_scale: studio.branding.store.normalized_meme_scale(),
                    };
                    self.running = true;
                    self.generating_voiceovers = true;
                    self.error.clear();
                    self.stage = if needs_video_download && !needs_outro_synth {
                        crate::i18n::t("threads.downloadingPostVideo")
                    } else {
                        crate::i18n::t("branding.generatingOutroVoice")
                    };
                    crate::host::spawn_long(
                        move || {
                            if needs_video_download {
                                crate::threads_scraper::hydrate_frame_videos(
                                    &mut options_bg.extraction.frames,
                                );
                            }
                            let synth_outro = if needs_outro_synth {
                                let synth = tgs::synthesize_voice(
                                    engine,
                                    &script,
                                    &voice_id_owned,
                                    &voice_rate_owned,
                                    ref_audio.as_deref(),
                                )?;
                                Some(tgs::VoiceoverAudio {
                                    bytes: synth.bytes,
                                    duration_seconds: synth.duration_seconds,
                                    word_timings: synth.word_timings,
                                })
                            } else {
                                None
                            };
                            Ok::<(ThreadsBuildOptions, Option<tgs::VoiceoverAudio>), String>((
                                options_bg,
                                synth_outro,
                            ))
                        },
                        move |studio, _, _, result| {
                            studio.threads.running = false;
                            studio.threads.generating_voiceovers = false;
                            studio.threads.stage.clear();
                            match result {
                                Ok((mut opts, outro_audio)) => {
                                    if let Some(audio) = outro_audio {
                                        studio.branding.outro_voice =
                                            Some(crate::panes::branding::OutroVoiceCache {
                                                fingerprint: outro_fp,
                                                audio: audio.clone(),
                                            });
                                        opts.outro_voice = Some(audio);
                                    }
                                    if let Some(current) = studio.threads.extraction.as_mut() {
                                        for hydrated in &opts.extraction.frames {
                                            if hydrated.video_bytes.is_some()
                                                && let Some(existing) = current
                                                    .frames
                                                    .iter_mut()
                                                    .find(|f| f.id == hydrated.id)
                                            {
                                                existing.video_bytes =
                                                    hydrated.video_bytes.clone();
                                            }
                                        }
                                    }
                                    studio.threads.open = false;
                                    studio.start.begin_threads_creation(opts);
                                }
                                Err(err) => {
                                    studio.threads.error = err;
                                }
                            }
                        },
                    );
                    return;
                }

                self.open = false;
                studio.start.begin_threads_creation(ThreadsBuildOptions {
                    extraction,
                    voiceovers: ready,
                    tts_engine: self.tts_engine,
                    ref_audio_path: self.ref_audio_path.clone(),
                    voice_id: voice_id.to_owned(),
                    voice_rate: voice_rate.to_owned(),
                    card_theme: self.card_theme,
                    karaoke_style: self.karaoke_style,
                    bgm_preset: self.bgm_preset,
                    bgm_custom_path: self.bgm_custom_path.clone(),
                    bgm_volume: self.bgm_volume,
                    bg_video_path: self.bg_video_path.clone(),
                    bg_pool_dir: self.bg_pool_dir.clone(),
                    branding,
                    outro_voice: if wants_outro_voice {
                        cached_outro
                    } else {
                        None
                    },
                    meme_scale: studio.branding.store.normalized_meme_scale(),
                });
            }
            _ => {}
        }
    }

    fn start_voice_preview(
        &mut self,
        idx: usize,
        audio: &tgs::VoiceoverAudio,
        studio: &mut Studio,
    ) {
        let preview_dir = studio.host.dirs.data.join("threads-preview");
        if let Err(error) = std::fs::create_dir_all(&preview_dir) {
            self.error = format!("Could not prepare preview cache: {error}");
            return;
        }
        let mut hasher = DefaultHasher::new();
        self.tts_engine.index().hash(&mut hasher);
        tgs::voice_at(self.voice).0.hash(&mut hasher);
        tgs::voice_rate_at(self.voice_rate).1.hash(&mut hasher);
        audio.bytes.hash(&mut hasher);
        let ext = crate::vieneu_tts::audio_extension(&audio.bytes);
        let file = preview_dir.join(format!("voice-{:016x}.{ext}", hasher.finish()));
        if !file.exists() {
            if let Err(error) = std::fs::write(&file, &audio.bytes) {
                self.error = format!("Could not write preview audio: {error}");
                return;
            }
        }
        let probed_dur = concat_host::media::probe(&file.to_string_lossy())
            .ok()
            .and_then(|summary| summary.duration)
            .unwrap_or(0.0);
        let duration = audio.duration_seconds.max(probed_dur).max(0.5);
        self.start_audio_preview(PreviewKind::Voice(idx), &file, duration, 1.0, studio);
    }

    fn start_audio_preview(
        &mut self,
        kind: PreviewKind,
        path: &Path,
        duration: f64,
        volume: f32,
        studio: &mut Studio,
    ) {
        self.preview_timer.stop();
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
            fade_out: if kind == PreviewKind::Bgm {
                0.35f64.min(duration * 0.25)
            } else {
                0.0
            },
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

        self.preview_kind = Some(kind);
        self.preview_duration = duration;
        self.error.clear();

        self.preview_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(60),
            || {
                crate::host::Shell::with(|shell, app| {
                    if let Ok(mut studio) = shell.studio.try_borrow_mut() {
                        studio.handle(crate::panes::Msg::Threads(ThreadsMsg::PreviewTick));
                    }
                    if let Ok(studio) = shell.studio.try_borrow() {
                        studio.publish_chrome(&app, &shell.models);
                    }
                });
            },
        );
    }

    fn finish(&mut self, result: Result<Extraction, String>) {
        self.running = false;
        self.generating_voiceovers = false;
        self.preview_loading_scene = None;
        self.stage.clear();
        self.selected = 0;
        self.sort = CommentSort::Likes;
        match result {
            Ok(extraction) => {
                self.error.clear();
                self.voiceovers = vec![None; extraction.frames.len()];
                self.extraction = Some(extraction);
            }
            Err(error) => {
                self.error = error;
                self.extraction = None;
                self.voiceovers.clear();
            }
        }
        self.scene_revision += 1;
    }

    fn finish_single_voice_preview(
        &mut self,
        req_seq: u64,
        idx: usize,
        result: Result<tgs::VoiceoverAudio, String>,
        studio: &mut Studio,
    ) {
        self.preview_loading_scene = None;
        if self.preview_req_seq != req_seq {
            return;
        }
        match result {
            Ok(audio) => {
                let count = self.extraction.as_ref().map_or(0, |item| item.frames.len());
                if idx < count {
                    if self.voiceovers.len() != count {
                        self.voiceovers.resize_with(count, || None);
                    }
                    self.voiceovers[idx] = Some(audio.clone());
                }
                if self.open {
                    self.start_voice_preview(idx, &audio, studio);
                }
            }
            Err(error) => {
                self.error = error;
            }
        }
    }

    fn finish_voiceovers(&mut self, result: Result<Vec<(usize, tgs::VoiceoverAudio)>, String>) {
        self.running = false;
        self.generating_voiceovers = false;
        self.stage.clear();
        match result {
            Ok(generated) => {
                self.error.clear();
                let count = self.extraction.as_ref().map_or(0, |item| item.frames.len());
                if self.voiceovers.len() != count {
                    self.voiceovers.resize_with(count, || None);
                }
                for (index, audio) in generated {
                    if let Some(slot) = self.voiceovers.get_mut(index) {
                        *slot = Some(audio);
                    }
                }
            }
            Err(error) => {
                self.error = error;
            }
        }
    }

    pub fn data(&self) -> ThreadsData {
        let extraction = self.extraction.as_ref();
        let frames_slice = extraction
            .map(|item| item.frames.as_slice())
            .unwrap_or_default();
        let selected_index = if frames_slice.is_empty() {
            0
        } else {
            self.selected.min(frames_slice.len() - 1)
        };
        let selected_frame = frames_slice.get(selected_index);
        let voiceovers_ready = !frames_slice.is_empty()
            && self.voiceovers.len() == frames_slice.len()
            && self.voiceovers.iter().all(Option::is_some);
        let remaining_comments = extraction
            .map(|item| tgs::remaining_pool_count(item, self.sort) as i32)
            .unwrap_or(0);
        let meme_count = frames_slice
            .iter()
            .filter(|frame| frame.meme_path.is_some())
            .count() as i32;
        let bgm_custom_file = self
            .bgm_custom_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();

        ThreadsData {
            open: self.open,
            url: self.url.as_str().into(),
            running: self.running,
            generating_voiceovers: self.generating_voiceovers,
            voiceovers_ready,
            stage: self.stage.as_str().into(),
            error: self.error.as_str().into(),
            title: extraction
                .map(|item| item.title.as_str())
                .unwrap_or_default()
                .into(),
            source_url: extraction
                .map(|item| item.source_url.as_str())
                .unwrap_or_default()
                .into(),
            sort: match self.sort {
                CommentSort::Likes => 0,
                CommentSort::Replies => 1,
            },
            card_theme: match self.card_theme {
                ThreadsCardTheme::Dark => 0,
                ThreadsCardTheme::Light => 1,
            },
            tts_engine: self.tts_engine.index(),
            ref_audio_file: self
                .ref_audio_path
                .as_deref()
                .map(file_name_string)
                .unwrap_or_default()
                .into(),
            voice: self.voice as i32,
            voice_rate: self.voice_rate as i32,
            karaoke_style: self.karaoke_style.index(),
            bgm_preset: self.bgm_preset.index(),
            bgm_custom_file: bgm_custom_file.into(),
            bgm_volume: self.bgm_volume,
            bgm_playing: self.preview_kind == Some(PreviewKind::Bgm),
            bg_video_file: if let Some(pool) = self.bg_pool_dir.as_deref() {
                let count = crate::threads_assets::scan_bg_pool_folder(pool).len();
                let name = file_name_string(pool);
                crate::i18n::tf("branding.bgPoolLabel", &[&name, &count.to_string()]).into()
            } else {
                self.bg_video_path
                    .as_deref()
                    .map(file_name_string)
                    .unwrap_or_default()
                    .into()
            },
            preview_loading: self.preview_loading_scene.is_some(),
            meme_count,
            selected_index: selected_index as i32,
            selected_label: selected_frame
                .map(|frame| frame.label.as_str())
                .unwrap_or_default()
                .into(),
            selected_author: selected_frame
                .map(|frame| frame.author.as_str())
                .unwrap_or_default()
                .into(),
            selected_username: selected_frame
                .map(|frame| frame.username.as_str())
                .unwrap_or_default()
                .into(),
            selected_timestamp: selected_frame
                .map(|frame| frame.timestamp.as_str())
                .unwrap_or_default()
                .into(),
            selected_verified: selected_frame.is_some_and(|frame| frame.verified),
            selected_has_media: selected_frame.is_some_and(|frame| frame.media_bytes.is_some()),
            selected_has_video: selected_frame.is_some_and(|frame| {
                frame.media_is_video && (frame.video_url.is_some() || frame.video_bytes.is_some())
            }),
            selected_media_image: selected_frame
                .and_then(|frame| frame.media_bytes.as_deref())
                .and_then(decode_slint_image)
                .unwrap_or_default(),
            selected_avatar_image: selected_frame
                .and_then(|frame| frame.avatar_bytes.as_deref())
                .and_then(decode_slint_image)
                .unwrap_or_default(),
            selected_has_avatar: selected_frame.is_some_and(|frame| frame.avatar_bytes.is_some()),
            selected_text: selected_frame
                .map(|frame| frame.text.as_str())
                .unwrap_or_default()
                .into(),
            selected_spoken_text: selected_frame
                .map(|frame| frame.spoken_text.as_str())
                .unwrap_or_default()
                .into(),
            selected_likes: selected_frame
                .map(|frame| frame.likes.as_str())
                .unwrap_or_default()
                .into(),
            selected_replies: selected_frame
                .map(|frame| frame.replies.as_str())
                .unwrap_or_default()
                .into(),
            selected_reposts: selected_frame
                .map(|frame| frame.reposts.as_str())
                .unwrap_or_default()
                .into(),
            selected_is_post: selected_frame.is_some_and(|frame| frame.is_post),
            selected_meme_file: selected_frame
                .and_then(|frame| frame.meme_path.as_deref())
                .map(file_name_string)
                .unwrap_or_default()
                .into(),
            selected_sfx_preset: selected_frame
                .map(|frame| frame.sfx_preset.index())
                .unwrap_or(0),
            selected_sfx_file: selected_frame
                .and_then(|frame| frame.sfx_path.as_deref())
                .map(file_name_string)
                .unwrap_or_default()
                .into(),
            selected_sfx_playing: self.preview_kind == Some(PreviewKind::Sfx(selected_index)),
            selected_voice_ready: self
                .voiceovers
                .get(selected_index)
                .is_some_and(Option::is_some),
            selected_voice_playing: self.preview_kind == Some(PreviewKind::Voice(selected_index)),
            selected_voice_loading: self.preview_loading_scene == Some(selected_index),
            scene_revision: self.scene_revision,
            remaining_comments,
            frames: slint::ModelRc::from(std::rc::Rc::new(slint::VecModel::from(
                frames_slice
                    .iter()
                    .enumerate()
                    .map(|(idx, frame)| {
                        let voice = self.voiceovers.get(idx).and_then(Option::as_ref);
                        ThreadsFrameData {
                            label: frame.label.as_str().into(),
                            author: frame.author.as_str().into(),
                            username: frame.username.as_str().into(),
                            text: frame.text.as_str().into(),
                            likes: frame.likes.as_str().into(),
                            replies: frame.replies.as_str().into(),
                            reposts: frame.reposts.as_str().into(),
                            is_post: frame.is_post,
                            has_media: frame.media_bytes.is_some(),
                            meme_file: frame
                                .meme_path
                                .as_deref()
                                .map(file_name_string)
                                .unwrap_or_default()
                                .into(),
                            voice_ready: voice.is_some(),
                            voice_playing: self.preview_kind == Some(PreviewKind::Voice(idx)),
                            voice_loading: self.preview_loading_scene == Some(idx),
                            voice_duration: voice
                                .filter(|audio| audio.duration_seconds > 0.0)
                                .map(|audio| format!("{:.1}s", audio.duration_seconds))
                                .unwrap_or_default()
                                .into(),
                        }
                    })
                    .collect::<Vec<_>>(),
            ))),
        }
    }
}

fn file_name_string(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn decode_slint_image(bytes: &[u8]) -> Option<slint::Image> {
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        rgba.as_raw(),
        w,
        h,
    );
    Some(slint::Image::from_rgba8(buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tgs::{Extraction, Frame, VoiceoverAudio};

    fn sample_extraction() -> Extraction {
        let post_frame = Frame {
            id: "post".into(),
            label: "Post".into(),
            author: "OP".into(),
            username: "op.official".into(),
            text: "Bài gốc".into(),
            likes: "100".into(),
            replies: "10".into(),
            reposts: "5".into(),
            is_post: true,
            ..Frame::default()
        };
        let c1 = Frame {
            id: "c1".into(),
            label: "Comment 1".into(),
            author: "A".into(),
            text: "Bình luận 1".into(),
            likes: "50".into(),
            replies: "2".into(),
            ..Frame::default()
        };
        let c2 = Frame {
            id: "c2".into(),
            label: "Comment 2".into(),
            author: "B".into(),
            text: "Bình luận 2".into(),
            likes: "40".into(),
            replies: "25".into(),
            ..Frame::default()
        };
        let c3 = Frame {
            id: "c3".into(),
            label: "Comment 3".into(),
            author: "C".into(),
            text: "Bình luận 3".into(),
            likes: "30".into(),
            replies: "1".into(),
            ..Frame::default()
        };
        Extraction {
            title: "Test".into(),
            source_url: "https://www.threads.com/@op/post/1".into(),
            project_id: "proj-1".into(),
            post_frame,
            pool_by_likes: vec![c1.clone(), c2.clone(), c3.clone()],
            pool_by_replies: vec![c2.clone(), c1.clone(), c3],
            frames: vec![
                Frame {
                    id: "post".into(),
                    label: "Post".into(),
                    author: "OP".into(),
                    username: "op.official".into(),
                    text: "Bài gốc".into(),
                    likes: "100".into(),
                    replies: "10".into(),
                    reposts: "5".into(),
                    is_post: true,
                    ..Frame::default()
                },
                c1,
                c2,
            ],
        }
    }

    fn audio(duration_seconds: f64) -> VoiceoverAudio {
        VoiceoverAudio {
            bytes: vec![1, 2, 3],
            duration_seconds,
            word_timings: Vec::new(),
        }
    }

    #[test]
    fn edit_invalidates_only_changed_scene_while_voice_or_speed_invalidates_all() {
        let mut pane = ThreadsPane::default();
        pane.finish(Ok(sample_extraction()));

        pane.finish_voiceovers(Ok(vec![
            (0, audio(2.0)),
            (1, audio(3.0)),
            (2, audio(4.0)),
        ]));
        assert!(pane.voiceovers.iter().all(Option::is_some));

        // Moving scene 2 up to index 1 keeps its voiceover attached.
        let _ = pane.apply_local(ThreadsMsg::SelectFrame(2));
        let _ = pane.apply_local(ThreadsMsg::MoveFrameUp(2));
        assert_eq!(pane.selected, 1);
        assert_eq!(pane.extraction.as_ref().unwrap().frames[1].id, "c2");
        assert_eq!(pane.voiceovers[1].as_ref().unwrap().duration_seconds, 4.0);
        assert_eq!(pane.voiceovers[2].as_ref().unwrap().duration_seconds, 3.0);

        // Editing text invalidates only the edited scene.
        let _ = pane.apply_local(ThreadsMsg::FrameTextEdited("Đã sửa".into()));
        assert!(pane.voiceovers[1].is_none());
        assert!(pane.voiceovers[0].is_some());
        assert!(pane.voiceovers[2].is_some());

        // Editing spoken_text overrides TTS wording without changing the displayed card text.
        pane.finish_voiceovers(Ok(vec![(1, audio(3.5))]));
        let _ = pane.apply_local(ThreadsMsg::FrameSpokenTextEdited("Không biết nữa mọi người ơi".into()));
        assert!(pane.voiceovers[1].is_none());
        let frame1 = &pane.extraction.as_ref().unwrap().frames[1];
        assert_eq!(frame1.text, "Đã sửa");
        assert_eq!(tgs::spoken_text_for(frame1), "Không biết nữa mọi người ơi");

        // Changing voice speed invalidates all generated voiceovers.
        let _ = pane.apply_local(ThreadsMsg::VoiceRateChanged(2));
        assert!(pane.voiceovers.iter().all(Option::is_none));

        // Re-populate and verify switching voice speaker also invalidates all.
        pane.finish_voiceovers(Ok(vec![
            (0, audio(2.0)),
            (1, audio(3.0)),
            (2, audio(4.0)),
        ]));
        let _ = pane.apply_local(ThreadsMsg::VoiceChanged(1));
        assert_eq!(pane.voice, 1);
        assert!(pane.voiceovers.iter().all(Option::is_none));
    }

    #[test]
    fn pool_add_custom_remove_and_sort_work_consistently() {
        let mut pane = ThreadsPane::default();
        pane.finish(Ok(sample_extraction()));

        // Pool still has c3.
        assert_eq!(
            tgs::remaining_pool_count(pane.extraction.as_ref().unwrap(), pane.sort),
            1
        );
        let _ = pane.apply_local(ThreadsMsg::AddNextComment);
        assert_eq!(pane.extraction.as_ref().unwrap().frames.len(), 4);
        assert_eq!(pane.extraction.as_ref().unwrap().frames[3].id, "c3");

        // Adding a custom frame inherits author identity and updates selection.
        let _ = pane.apply_local(ThreadsMsg::AddCustomFrame);
        assert_eq!(pane.extraction.as_ref().unwrap().frames.len(), 5);
        assert_eq!(pane.selected, 4);
        assert_eq!(
            pane.extraction.as_ref().unwrap().frames[4].username,
            "op.official"
        );

        let _ = pane.apply_local(ThreadsMsg::RemoveFrame(1));
        assert_eq!(pane.extraction.as_ref().unwrap().frames.len(), 4);
        assert_eq!(pane.selected, 3);

        // Switching sort order to Replies re-ranks comments from the cached pool.
        let _ = pane.apply_local(ThreadsMsg::SortChanged(1));
        let frames = &pane.extraction.as_ref().unwrap().frames;
        assert_eq!(frames[1].id, "c2");
        assert_eq!(frames[2].id, "c1");
    }

    #[test]
    fn per_scene_meme_theme_and_bgm_controls_update_state() {
        let mut pane = ThreadsPane::default();
        assert_eq!(pane.bgm_preset, BgmPreset::LoFiChill);
        assert_eq!(pane.card_theme, ThreadsCardTheme::Dark);

        pane.finish(Ok(sample_extraction()));
        let meme = PathBuf::from("reaction.png");
        pane.extraction.as_mut().unwrap().frames[1].meme_path = Some(meme.clone());

        // Move scene 1 up -> meme stays attached to scene c1 (now index 0).
        let _ = pane.apply_local(ThreadsMsg::MoveFrameUp(1));
        assert_eq!(
            pane.extraction.as_ref().unwrap().frames[0].meme_path.as_ref(),
            Some(&meme)
        );
        assert!(pane.extraction.as_ref().unwrap().frames[1].meme_path.is_none());

        // Apply to all scenes replicates scene 0's meme to every scene.
        let _ = pane.apply_local(ThreadsMsg::ApplyMemeToAll(0));
        assert!(
            pane.extraction
                .as_ref()
                .unwrap()
                .frames
                .iter()
                .all(|frame| frame.meme_path.as_ref() == Some(&meme))
        );

        // Removing meme on one scene clears only that scene.
        let _ = pane.apply_local(ThreadsMsg::RemoveSceneMeme(1));
        assert!(pane.extraction.as_ref().unwrap().frames[1].meme_path.is_none());
        assert_eq!(
            pane.extraction.as_ref().unwrap().frames[0].meme_path.as_ref(),
            Some(&meme)
        );

        // Theme, karaoke and BGM controls.
        let _ = pane.apply_local(ThreadsMsg::CardThemeChanged(1));
        assert_eq!(pane.card_theme, ThreadsCardTheme::Light);
        let _ = pane.apply_local(ThreadsMsg::KaraokeStyleChanged(2));
        assert_eq!(pane.karaoke_style, KaraokeStyle::NeonCyan);
        let _ = pane.apply_local(ThreadsMsg::BgmPresetChanged(2));
        assert_eq!(pane.bgm_preset, BgmPreset::StoryUpbeat);
        let _ = pane.apply_local(ThreadsMsg::BgmVolumeChanged(0.25));
        assert!((pane.bgm_volume - 0.25).abs() < 1e-6);
    }
}
