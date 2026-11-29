// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! Local HTTP client for VieNeu-TTS v3 Turbo (`scripts/vieneu-server.py`).
//!
//! Communicates with the local Python bridge (default `http://127.0.0.1:8765`,
//! overridable via `VIENEU_TTS_URL`) to synthesize 48 kHz Vietnamese/English
//! speech with instant 3–5s voice cloning and emotion cues.

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use crate::edge_tts::SynthesisResult;

pub const DEFAULT_VIENEU_URL: &str = "http://127.0.0.1:8765";

/// Returns the configured local VieNeu-TTS server base URL.
pub fn base_url() -> String {
    std::env::var("VIENEU_TTS_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_VIENEU_URL.to_owned())
}

/// Synthesizes `text` using the local VieNeu-TTS v3 Turbo server.
///
/// When `ref_audio` is `Some`, the server clones the voice from that 3–5s
/// reference audio file; otherwise it uses the server's default or preset voice.
pub fn synthesize(
    text: &str,
    voice: &str,
    ref_audio: Option<&Path>,
) -> Result<SynthesisResult, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Cannot synthesize empty text.".to_owned());
    }

    let base = base_url();
    let url = format!("{base}/synthesize");
    let payload = serde_json::json!({
        "text": trimmed,
        "voice": voice,
        "ref_audio": ref_audio.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
    });

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(180))
        .build();

    let response = agent
        .post(&url)
        .set("Content-Type", "application/json")
        .send_string(&payload.to_string())
        .map_err(|error| map_error(error, &base))?;

    let header_dur = response
        .header("X-Audio-Duration")
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0);

    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(50_000_000)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Could not read VieNeu-TTS audio response: {err}"))?;

    if bytes.len() <= 44 {
        return Err("VieNeu-TTS returned empty audio.".to_owned());
    }

    let duration_seconds = if header_dur > 0.05 {
        header_dur
    } else {
        parse_wav_duration(&bytes).unwrap_or(0.0)
    };

    Ok(SynthesisResult {
        bytes,
        duration_seconds,
        word_timings: Vec::new(),
    })
}

/// Returns `"wav"` for RIFF/WAVE payloads and `"mp3"` otherwise.
pub fn audio_extension(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        "wav"
    } else {
        "mp3"
    }
}

/// Parses duration in seconds from a standard RIFF/WAVE header.
pub fn parse_wav_duration(wav: &[u8]) -> Option<f64> {
    if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut byte_rate = 0u32;
    let mut data_size = 0u32;
    while pos + 8 <= wav.len() {
        let id = &wav[pos..pos + 4];
        let size = u32::from_le_bytes([wav[pos + 4], wav[pos + 5], wav[pos + 6], wav[pos + 7]]);
        let body = pos + 8;
        if id == b"fmt " && body + 12 <= wav.len() {
            byte_rate = u32::from_le_bytes([
                wav[body + 8],
                wav[body + 9],
                wav[body + 10],
                wav[body + 11],
            ]);
        } else if id == b"data" {
            data_size = size;
            break;
        }
        let step = (size as usize).saturating_add(size as usize & 1);
        pos = body.saturating_add(step);
    }
    if byte_rate > 0 && data_size > 0 {
        Some(f64::from(data_size) / f64::from(byte_rate))
    } else {
        None
    }
}

fn map_error(error: ureq::Error, base: &str) -> String {
    match error {
        ureq::Error::Status(code, response) => {
            let detail = response.into_string().unwrap_or_default();
            format!("VieNeu-TTS error (HTTP {code}): {}", detail.trim())
        }
        ureq::Error::Transport(_) => format!(
            "Không kết nối được VieNeu-TTS v3 Turbo tại {base}. Hãy chạy Start-VieNeu.cmd trước rồi thử lại."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wav_duration_and_detects_extension() {
        let mut wav = Vec::new();
        let sample_rate = 48_000u32;
        let byte_rate = sample_rate * 2; // mono 16-bit
        let data_bytes = byte_rate * 2; // 2.0 seconds
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());

        assert_eq!(audio_extension(&wav), "wav");
        assert_eq!(audio_extension(b"ID3\x04\x00"), "mp3");
        let dur = parse_wav_duration(&wav).expect("parses wav duration");
        assert!((dur - 2.0).abs() < 1e-6);
    }
}
