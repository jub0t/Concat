// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! Royalty-free procedural sound effects (SFX) for Threads scene transitions and memes.
//!
//! Synthesizes crisp, short stereo 16-bit PCM WAV files cached under the app data
//! directory so beginners can drop punchy sound effects after any Post or Comment
//! with one click and zero external asset downloads.

use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

const SAMPLE_RATE: u32 = 44_100;
const CHANNELS: u16 = 2;

/// Built-in and custom per-frame sound effect choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SfxPreset {
    #[default]
    Off,
    Pop,
    Whoosh,
    Boom,
    Ding,
    Rimshot,
    Custom,
}

impl SfxPreset {
    pub const ALL: &'static [SfxPreset] = &[
        SfxPreset::Off,
        SfxPreset::Pop,
        SfxPreset::Whoosh,
        SfxPreset::Boom,
        SfxPreset::Ding,
        SfxPreset::Rimshot,
        SfxPreset::Custom,
    ];

    pub fn from_index(index: i32) -> Self {
        Self::ALL
            .get(usize::try_from(index).unwrap_or(0))
            .copied()
            .unwrap_or(Self::Off)
    }

    pub fn index(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::Pop => 1,
            Self::Whoosh => 2,
            Self::Boom => 3,
            Self::Ding => 4,
            Self::Rimshot => 5,
            Self::Custom => 6,
        }
    }

    pub fn slug(self) -> Option<&'static str> {
        match self {
            Self::Pop => Some("pop"),
            Self::Whoosh => Some("whoosh"),
            Self::Boom => Some("boom"),
            Self::Ding => Some("ding"),
            Self::Rimshot => Some("rimshot"),
            Self::Off | Self::Custom => None,
        }
    }

    pub fn from_filename(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower.contains("threads-sfx-pop") {
            Self::Pop
        } else if lower.contains("threads-sfx-whoosh") {
            Self::Whoosh
        } else if lower.contains("threads-sfx-boom") {
            Self::Boom
        } else if lower.contains("threads-sfx-ding") {
            Self::Ding
        } else if lower.contains("threads-sfx-rimshot") {
            Self::Rimshot
        } else if !lower.is_empty() {
            Self::Custom
        } else {
            Self::Off
        }
    }
}

/// Ensures the requested built-in SFX preset WAV exists on disk and returns its path.
pub fn ensure_preset_wav(data_dir: &Path, preset: SfxPreset) -> Result<PathBuf, String> {
    let Some(slug) = preset.slug() else {
        return Err("SFX preset does not map to a built-in sound effect.".to_owned());
    };
    let dir = data_dir.join("threads-sfx");
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("Could not create threads-sfx folder: {error}"))?;
    let path = dir.join(format!("threads-sfx-{slug}-v1.wav"));
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 44 {
            return Ok(path);
        }
    }

    let wav = synthesize_preset_wav(preset)?;
    let tmp = path.with_extension("wav.tmp");
    std::fs::write(&tmp, &wav)
        .map_err(|error| format!("Could not write temporary SFX file: {error}"))?;
    std::fs::rename(&tmp, &path)
        .or_else(|_| {
            std::fs::copy(&tmp, &path)?;
            let _ = std::fs::remove_file(&tmp);
            Ok::<_, std::io::Error>(())
        })
        .map_err(|error| format!("Could not finalize SFX file: {error}"))?;
    Ok(path)
}

/// Synthesizes a stereo 16-bit PCM WAV for the given built-in SFX preset.
pub fn synthesize_preset_wav(preset: SfxPreset) -> Result<Vec<u8>, String> {
    let samples = match preset {
        SfxPreset::Pop => render_pop(),
        SfxPreset::Whoosh => render_whoosh(),
        SfxPreset::Boom => render_boom(),
        SfxPreset::Ding => render_ding(),
        SfxPreset::Rimshot => render_rimshot(),
        SfxPreset::Off | SfxPreset::Custom => {
            return Err("No built-in waveform for this SFX option.".to_owned());
        }
    };
    Ok(encode_wav_stereo(&samples, SAMPLE_RATE))
}

fn render_pop() -> Vec<[f32; 2]> {
    // Crisp 0.18s upward pitch-swept bubble pop.
    let dur = 0.18f32;
    let n = (dur * SAMPLE_RATE as f32) as usize;
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let freq = 220.0 + 980.0 * (1.0 - (-t * 26.0).exp());
        phase += TAU * freq / SAMPLE_RATE as f32;
        let env = (1.0 - (-t * 280.0).exp()) * (-t * 28.0).exp();
        let s = (phase.sin() + 0.25 * (phase * 2.0).sin()) * env * 0.78;
        out.push([s, s]);
    }
    out
}

fn render_whoosh() -> Vec<[f32; 2]> {
    // Smooth 0.42s stereo filtered noise swoosh peaking near 0.17s.
    let dur = 0.42f32;
    let n = (dur * SAMPLE_RATE as f32) as usize;
    let mut out = Vec::with_capacity(n);
    let mut lp_l = 0.0f32;
    let mut lp_r = 0.0f32;
    let mut hp_l = 0.0f32;
    let mut hp_r = 0.0f32;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let norm = t / dur;
        let bell = (norm * std::f32::consts::PI).sin().powf(1.6);
        // Sweep cutoff upward then down.
        let alpha = (0.04 + 0.34 * bell).clamp(0.02, 0.45);
        let nl = prng_noise(i as u32 * 2 + 17);
        let nr = prng_noise(i as u32 * 2 + 9973);
        lp_l += alpha * (nl - lp_l);
        lp_r += alpha * (nr - lp_r);
        hp_l += 0.02 * (lp_l - hp_l);
        hp_r += 0.02 * (lp_r - hp_r);
        let pan_l = (1.0 - norm * 0.45).clamp(0.4, 1.0);
        let pan_r = (0.55 + norm * 0.45).clamp(0.4, 1.0);
        let sl = (lp_l - hp_l) * bell * pan_l * 1.15;
        let sr = (lp_r - hp_r) * bell * pan_r * 1.15;
        out.push([sl.tanh() * 0.72, sr.tanh() * 0.72]);
    }
    out
}

fn render_boom() -> Vec<[f32; 2]> {
    // Punchy 0.85s cinematic Vine-style sub bass drop + transient hit.
    let dur = 0.85f32;
    let n = (dur * SAMPLE_RATE as f32) as usize;
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let freq = 38.0 + 110.0 * (-t * 14.0).exp();
        phase += TAU * freq / SAMPLE_RATE as f32;
        let sub_env = (1.0 - (-t * 180.0).exp()) * (-t * 3.8).exp();
        let punch = (phase.sin() * 1.45).tanh() * sub_env * 0.85;
        let click_env = (-t * 65.0).exp();
        let click = prng_noise(i as u32 + 53) * click_env * 0.28;
        let s = (punch + click).clamp(-0.95, 0.95);
        out.push([s, s]);
    }
    out
}

fn render_ding() -> Vec<[f32; 2]> {
    // Bright 0.65s notification chime (two-tone harmonic bell).
    let dur = 0.65f32;
    let n = (dur * SAMPLE_RATE as f32) as usize;
    let mut out = Vec::with_capacity(n);
    let f1 = 1046.50f32; // C6
    let f2 = 1567.98f32; // G6
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let e1 = (1.0 - (-t * 320.0).exp()) * (-t * 6.5).exp();
        let tone1 = ((TAU * f1 * t).sin() + 0.35 * (TAU * f1 * 2.0 * t).sin()) * e1 * 0.45;
        let t2 = (t - 0.075).max(0.0);
        let tone2 = if t >= 0.075 {
            let e2 = (1.0 - (-t2 * 320.0).exp()) * (-t2 * 5.2).exp();
            ((TAU * f2 * t2).sin() + 0.30 * (TAU * f2 * 2.0 * t2).sin()) * e2 * 0.48
        } else {
            0.0
        };
        let s = (tone1 + tone2).tanh() * 0.78;
        out.push([s * 0.96, s * 1.0]);
    }
    out
}

fn render_rimshot() -> Vec<[f32; 2]> {
    // Classic 0.75s comedic "ba-dum-tss" hit.
    let dur = 0.75f32;
    let n = (dur * SAMPLE_RATE as f32) as usize;
    let mut out = Vec::with_capacity(n);
    let mut hp = 0.0f32;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let mut s = 0.0f32;
        // "Ba" snare at 0.00s
        if t < 0.18 {
            let env = (-t * 34.0).exp();
            s += ((TAU * 195.0 * t).sin() * 0.45 + prng_noise(i as u32 + 11) * 0.55) * env * 0.72;
        }
        // "Dum" tom at 0.14s
        if t >= 0.14 && t < 0.36 {
            let td = t - 0.14;
            let env = (-td * 22.0).exp();
            let f = 115.0 + 45.0 * (-td * 18.0).exp();
            s += (TAU * f * td).sin() * env * 0.80;
        }
        // "Tss" cymbal splash at 0.30s
        if t >= 0.30 {
            let tc = t - 0.30;
            let env = (1.0 - (-tc * 220.0).exp()) * (-tc * 7.2).exp();
            let raw = prng_noise(i as u32 + 7919);
            hp += 0.35 * (raw - hp);
            let bright = raw - hp;
            s += bright * env * 0.65;
        }
        let clipped = s.tanh() * 0.78;
        out.push([clipped, clipped]);
    }
    out
}

fn prng_noise(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    x = ((x >> ((x >> 28).wrapping_add(4))) ^ x).wrapping_mul(277_803_737);
    x = (x >> 22) ^ x;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

fn encode_wav_stereo(frames: &[[f32; 2]], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (frames.len() * CHANNELS as usize * 2) as u32;
    let byte_rate = sample_rate * u32::from(CHANNELS) * 2;
    let block_align = CHANNELS * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&CHANNELS.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for [l, r] in frames {
        let li = (l.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        let ri = (r.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&li.to_le_bytes());
        out.extend_from_slice(&ri.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_valid_stereo_wavs_for_all_sfx_presets() {
        for preset in [
            SfxPreset::Pop,
            SfxPreset::Whoosh,
            SfxPreset::Boom,
            SfxPreset::Ding,
            SfxPreset::Rimshot,
        ] {
            let wav = synthesize_preset_wav(preset).expect("preset synthesizes");
            assert!(wav.starts_with(b"RIFF"));
            assert_eq!(&wav[8..12], b"WAVE");
            assert!(wav.len() > 44 + 44_100 / 10);

            let peak = wav[44..]
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
                .max()
                .unwrap_or(0);
            assert!(peak > 1_000 && peak <= i16::MAX as u16);
        }
    }

    #[test]
    fn ensure_sfx_preset_wav_caches_to_disk() {
        let tmp = std::env::temp_dir().join(format!("concat_sfx_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let first = ensure_preset_wav(&tmp, SfxPreset::Pop).expect("writes sfx");
        assert!(first.exists());
        let second = ensure_preset_wav(&tmp, SfxPreset::Pop).expect("reuses sfx");
        assert_eq!(first, second);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
