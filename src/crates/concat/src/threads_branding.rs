// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! Persistent Logo (anti-reup watermark + Fanpage/TikTok/YouTube branding)
//! and 2-part Outro (Affiliate product video + customizable Thank-you/Subscribe card)
//! settings with named saved presets.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "threads-branding.json";

/// Placement mode for the channel Logo / Anti-Reup Watermark overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogoPosition {
    #[default]
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
    CenterGhost,
    /// Smoothly repositions across corners throughout the video so re-uploaders
    /// cannot crop or blur out a single fixed corner.
    FloatingAntiReup,
}

impl LogoPosition {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::TopLeft,
            2 => Self::BottomRight,
            3 => Self::BottomLeft,
            4 => Self::CenterGhost,
            5 => Self::FloatingAntiReup,
            _ => Self::TopRight,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::TopRight => 0,
            Self::TopLeft => 1,
            Self::BottomRight => 2,
            Self::BottomLeft => 3,
            Self::CenterGhost => 4,
            Self::FloatingAntiReup => 5,
        }
    }
}

/// Optional diagonal anti-reup text watermark over the middle of the frame (default `Off`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WatermarkMode {
    /// Disabled — clean video with only the corner/channel logo badge.
    #[default]
    Off,
    /// Very faint diagonal channel watermark (~10% alpha, easy on the eyes).
    Subtle,
    /// Stronger diagonal channel watermark (~20% alpha, maximum anti-reup).
    Strong,
}

impl WatermarkMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Subtle,
            2 => Self::Strong,
            _ => Self::Off,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::Subtle => 1,
            Self::Strong => 2,
        }
    }
}

/// Configuration for the channel Logo & optional Anti-Reup Watermark overlay.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LogoConfig {
    /// Enable/disable the logo watermark layer on the video.
    pub enabled: bool,
    /// Optional PNG/JPG/WebP logo image path.
    pub image_path: String,
    /// TikTok handle or channel name (empty hides TikTok badge).
    pub tiktok: String,
    /// Facebook Fanpage name or short link (empty hides Fanpage badge).
    pub fanpage: String,
    /// YouTube channel handle/name (empty hides YouTube badge).
    pub youtube: String,
    /// Corner, center ghost, or floating anti-reup placement.
    pub position: LogoPosition,
    /// Overall overlay opacity (`0.15..=1.0`).
    pub opacity: f32,
    /// Badge size multiplier (`0.60..=1.60`).
    pub scale: f32,
    /// Optional diagonal anti-reup watermark across the middle of the frame (default `Off`).
    pub watermark_mode: WatermarkMode,
}

impl Default for LogoConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            image_path: String::new(),
            tiktok: String::new(),
            fanpage: String::new(),
            youtube: String::new(),
            position: LogoPosition::TopRight,
            opacity: 0.72,
            scale: 1.0,
            watermark_mode: WatermarkMode::Off,
        }
    }
}

impl LogoConfig {
    /// Returns true when Logo is enabled and has at least an image or one channel handle.
    pub fn has_content(&self) -> bool {
        self.enabled
            && (!self.image_path.trim().is_empty()
                || !self.tiktok.trim().is_empty()
                || !self.fanpage.trim().is_empty()
                || !self.youtube.trim().is_empty())
    }

    pub fn tidy(&mut self) {
        self.opacity = if self.opacity.is_finite() {
            self.opacity.clamp(0.15, 1.0)
        } else {
            0.72
        };
        self.scale = if self.scale.is_finite() {
            self.scale.clamp(0.60, 1.60)
        } else {
            1.0
        };
    }
}

/// Configuration for the 2-part Outro (Part 1: Affiliate video; Part 2: Thank-you/Subscribe card).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OutroConfig {
    // ── Part 1: Video Affiliate ──
    /// Enable/disable appending the Affiliate product/CTA video after the Threads scenes.
    pub affiliate_enabled: bool,
    /// Path to the Affiliate video (or product image).
    pub affiliate_video_path: String,
    /// Keep original audio of the Affiliate video (when true, BGM fades out right before it).
    pub affiliate_keep_audio: bool,
    /// Optional short CTA banner overlaid on the Affiliate video (blank hides banner).
    pub affiliate_cta_text: String,

    // ── Part 2: Thank-You / Follow / Subscribe Card ──
    /// Enable/disable the customizable Thank-you / Subscribe end card.
    pub thank_you_enabled: bool,
    /// Main headline shown on the Outro card.
    pub thank_you_title: String,
    /// Editable body / follow-subscribe call-to-action text.
    pub thank_you_body: String,
    /// Editable highlight pill button label.
    pub thank_you_cta: String,
    /// Display duration in seconds (`1.5..=10.0`).
    pub thank_you_duration: f32,
    /// Show configured TikTok / Fanpage / YouTube handles at the bottom of the Outro card.
    pub thank_you_show_socials: bool,
    /// Generate and attach a TTS voiceover speaking the Thank-You / Subscribe CTA.
    pub thank_you_voice_enabled: bool,
    /// Optional custom spoken script for the Outro voiceover (blank auto-reads title + body).
    pub thank_you_voice_script: String,
}

impl Default for OutroConfig {
    fn default() -> Self {
        Self {
            affiliate_enabled: false,
            affiliate_video_path: String::new(),
            affiliate_keep_audio: true,
            affiliate_cta_text: String::new(),
            thank_you_enabled: false,
            thank_you_title: "Cảm ơn bạn đã xem hết video!".to_owned(),
            thank_you_body: "Đừng quên Thả tim, Follow & Subscribe kênh để đón xem phần tiếp theo nhé!"
                .to_owned(),
            thank_you_cta: "FOLLOW • THẢ TIM • SUBSCRIBE".to_owned(),
            thank_you_duration: 3.0,
            thank_you_show_socials: true,
            thank_you_voice_enabled: true,
            thank_you_voice_script: String::new(),
        }
    }
}

impl OutroConfig {
    pub fn has_affiliate(&self) -> bool {
        self.affiliate_enabled && !self.affiliate_video_path.trim().is_empty()
    }

    pub fn has_thank_you(&self) -> bool {
        self.thank_you_enabled
            && (!self.thank_you_title.trim().is_empty()
                || !self.thank_you_body.trim().is_empty()
                || !self.thank_you_cta.trim().is_empty())
    }

    /// Spoken text for the Thank-You / Subscribe voiceover: uses the custom override if provided,
    /// otherwise joins `thank_you_title` and `thank_you_body` naturally.
    pub fn resolved_voice_script(&self) -> String {
        let custom = self.thank_you_voice_script.trim();
        if !custom.is_empty() {
            return custom.to_owned();
        }
        let mut parts = Vec::new();
        let title = self.thank_you_title.trim();
        if !title.is_empty() {
            parts.push(title);
        }
        let body = self.thank_you_body.trim();
        if !body.is_empty() {
            parts.push(body);
        }
        parts.join(". ")
    }

    pub fn wants_thank_you_voice(&self) -> bool {
        self.has_thank_you()
            && self.thank_you_voice_enabled
            && !self.resolved_voice_script().is_empty()
    }

    pub fn has_any(&self) -> bool {
        self.has_affiliate() || self.has_thank_you()
    }

    pub fn tidy(&mut self) {
        self.thank_you_duration = if self.thank_you_duration.is_finite() {
            self.thank_you_duration.clamp(1.5, 10.0)
        } else {
            3.0
        };
    }
}

/// Built-in emblem choice for the Intro opening card when no custom image is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IntroIcon {
    /// Reuse the channel Logo image (falls back to Sparkle icon when no logo image is set).
    #[default]
    ChannelLogo,
    Sparkle,
    Play,
    Flame,
    Bolt,
}

impl IntroIcon {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Sparkle,
            2 => Self::Play,
            3 => Self::Flame,
            4 => Self::Bolt,
            _ => Self::ChannelLogo,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::ChannelLogo => 0,
            Self::Sparkle => 1,
            Self::Play => 2,
            Self::Flame => 3,
            Self::Bolt => 4,
        }
    }
}

/// Configuration for the opening Intro card (Logo/Icon + optional opening audio + duration/volume).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IntroConfig {
    /// Enable/disable prepending the Intro card + sound at `t = 0.0`.
    pub enabled: bool,
    /// Optional custom PNG/JPG/WebP logo or icon image for the Intro.
    pub image_path: String,
    /// Built-in icon choice when `image_path` is empty (`ChannelLogo` reuses `logo.image_path`).
    pub icon: IntroIcon,
    /// Optional title / channel label displayed under the Intro logo/icon.
    pub title: String,
    /// Intro display duration in seconds (`0.5..=8.0`, default `2.0`).
    pub duration: f32,
    /// Optional opening sound effect / audio sting path.
    pub audio_path: String,
    /// Opening audio volume (`0.0..=1.0`, default `0.85`).
    pub audio_volume: f32,
}

impl Default for IntroConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            image_path: String::new(),
            icon: IntroIcon::ChannelLogo,
            title: String::new(),
            duration: 2.0,
            audio_path: String::new(),
            audio_volume: 0.85,
        }
    }
}

impl IntroConfig {
    pub fn has_content(&self) -> bool {
        self.enabled
    }

    pub fn has_audio(&self) -> bool {
        self.enabled && !self.audio_path.trim().is_empty() && self.audio_volume > 0.005
    }

    pub fn tidy(&mut self) {
        self.duration = if self.duration.is_finite() {
            self.duration.clamp(0.5, 8.0)
        } else {
            2.0
        };
        self.audio_volume = if self.audio_volume.is_finite() {
            self.audio_volume.clamp(0.0, 1.0)
        } else {
            0.85
        };
    }
}

/// Complete reusable Threads branding setup (Intro + Logo + 2-part Outro).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrandingConfig {
    pub intro: IntroConfig,
    pub logo: LogoConfig,
    pub outro: OutroConfig,
}

impl BrandingConfig {
    pub fn tidy(&mut self) {
        self.intro.tidy();
        self.logo.tidy();
        self.outro.tidy();
    }
}

/// One named saved branding preset (e.g. "Kênh Gia Dụng", "Kênh Review").
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrandingPreset {
    pub name: String,
    pub config: BrandingConfig,
}

fn default_meme_scale() -> f32 {
    1.0
}

/// On-disk store persisted in `<config_dir>/threads-branding.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrandingStore {
    pub active_preset: String,
    pub current: BrandingConfig,
    pub presets: Vec<BrandingPreset>,
    /// Optional custom Meme Vault folder path (empty = auto-use `assets/memes`).
    pub meme_folder: String,
    /// Optional custom B-roll Background Pool folder path (empty = auto-use `assets/backgrounds`).
    pub bg_pool_folder: String,
    /// Scale multiplier applied to inserted meme image/video clips (`0.25..=1.50`, default `1.0` = 100%).
    #[serde(default = "default_meme_scale")]
    pub meme_scale: f32,
}

impl Default for BrandingStore {
    fn default() -> Self {
        Self {
            active_preset: String::new(),
            current: BrandingConfig::default(),
            presets: Vec::new(),
            meme_folder: String::new(),
            bg_pool_folder: String::new(),
            meme_scale: 1.0,
        }
    }
}

impl BrandingStore {
    pub fn normalized_meme_scale(&self) -> f32 {
        if self.meme_scale.is_finite() && self.meme_scale > 0.0 {
            self.meme_scale.clamp(0.25, 1.50)
        } else {
            1.0
        }
    }

    pub fn path(config_dir: &Path) -> PathBuf {
        config_dir.join(FILE_NAME)
    }

    /// Loads saved branding settings from disk, falling back to defaults if absent/corrupt.
    pub fn load(config_dir: &Path) -> Self {
        let path = Self::path(config_dir);
        let Ok(bytes) = std::fs::read(&path) else {
            return Self::default();
        };
        let mut store = serde_json::from_slice::<Self>(&bytes).unwrap_or_default();
        store.current.tidy();
        store.meme_scale = store.normalized_meme_scale();
        for preset in &mut store.presets {
            preset.config.tidy();
        }
        store
    }

    /// Persists the branding store atomically into `config_dir/threads-branding.json`.
    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(config_dir)
            .map_err(|err| format!("Could not create config directory: {err}"))?;
        let path = Self::path(config_dir);
        let tmp = config_dir.join(format!("{FILE_NAME}.tmp"));
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|err| format!("Could not serialize branding settings: {err}"))?;
        std::fs::write(&tmp, bytes)
            .map_err(|err| format!("Could not write branding settings: {err}"))?;
        if let Err(err) = std::fs::rename(&tmp, &path) {
            // Fallback on Windows when destination exists and rename refuses.
            let _ = std::fs::remove_file(&path);
            std::fs::rename(&tmp, &path)
                .map_err(|_| format!("Could not save branding settings: {err}"))?;
        }
        Ok(())
    }

    /// Saves `config` as the active default and optionally creates/updates a named preset.
    pub fn save_preset(&mut self, name: &str, mut config: BrandingConfig) {
        config.tidy();
        let trimmed = name.trim();
        self.current = config.clone();
        if trimmed.is_empty() {
            return;
        }
        if let Some(existing) = self
            .presets
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(trimmed))
        {
            existing.name = trimmed.to_owned();
            existing.config = config;
        } else {
            self.presets.push(BrandingPreset {
                name: trimmed.to_owned(),
                config,
            });
        }
        self.active_preset = trimmed.to_owned();
    }

    /// Selects a saved preset by index (`0` = custom/current, `1..=len` = `presets[idx - 1]`).
    pub fn select_preset(&mut self, index: usize) -> bool {
        if index == 0 {
            self.active_preset.clear();
            return true;
        }
        let Some(preset) = self.presets.get(index - 1).cloned() else {
            return false;
        };
        self.active_preset = preset.name;
        self.current = preset.config;
        true
    }

    /// Deletes the currently active named preset, keeping `current` values intact.
    pub fn delete_active_preset(&mut self) -> bool {
        if self.active_preset.trim().is_empty() {
            return false;
        }
        let before = self.presets.len();
        let target = self.active_preset.clone();
        self.presets
            .retain(|p| !p.name.eq_ignore_ascii_case(&target));
        self.active_preset.clear();
        self.presets.len() != before
    }

    /// Index of `active_preset` in the dropdown (`0` = none/custom, `1..=len` = preset row).
    pub fn active_preset_index(&self) -> usize {
        if self.active_preset.trim().is_empty() {
            return 0;
        }
        self.presets
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(&self.active_preset))
            .map_or(0, |idx| idx + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branding_store_round_trips_presets_and_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "concat-branding-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let mut store = BrandingStore::load(&dir);
        assert!(!store.current.logo.enabled);
        assert_eq!(store.current.logo.watermark_mode, WatermarkMode::Off);
        assert!((store.current.outro.thank_you_duration - 3.0).abs() < 1e-6);

        let mut cfg = BrandingConfig::default();
        cfg.logo.enabled = true;
        cfg.logo.tiktok = "@review.hay".to_owned();
        cfg.logo.fanpage = "fb.com/reviewhay".to_owned();
        cfg.logo.youtube = "YouTube: Review Hay".to_owned();
        cfg.logo.position = LogoPosition::FloatingAntiReup;
        cfg.logo.opacity = 0.65;
        cfg.logo.watermark_mode = WatermarkMode::Subtle;
        cfg.outro.affiliate_enabled = true;
        cfg.outro.affiliate_video_path = "D:/Videos/sp-1.mp4".to_owned();
        cfg.outro.affiliate_cta_text = "Bấm giỏ hàng góc trái!".to_owned();
        cfg.outro.thank_you_enabled = true;
        cfg.outro.thank_you_title = "Cảm ơn cả nhà!".to_owned();
        cfg.outro.thank_you_duration = 4.5;

        store.save_preset("Kênh Review", cfg.clone());
        store.save(&dir).expect("save branding json");

        let mut reloaded = BrandingStore::load(&dir);
        assert_eq!(reloaded.active_preset, "Kênh Review");
        assert_eq!(reloaded.active_preset_index(), 1);
        assert_eq!(reloaded.presets.len(), 1);
        assert_eq!(reloaded.current, cfg);
        assert!(reloaded.current.logo.has_content());
        assert!(reloaded.current.outro.has_affiliate());
        assert!(reloaded.current.outro.has_thank_you());
        assert!(reloaded.current.outro.wants_thank_you_voice());
        assert!(
            reloaded
                .current
                .outro
                .resolved_voice_script()
                .contains("Cảm ơn cả nhà!")
        );

        let mut custom_script_outro = reloaded.current.outro.clone();
        custom_script_outro.thank_you_voice_script = "Nhớ bấm đăng ký kênh ủng hộ mình nha!".to_owned();
        assert_eq!(
            custom_script_outro.resolved_voice_script(),
            "Nhớ bấm đăng ký kênh ủng hộ mình nha!"
        );

        assert!(reloaded.delete_active_preset());
        assert_eq!(reloaded.presets.len(), 0);
        assert_eq!(reloaded.active_preset_index(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
