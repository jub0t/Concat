// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! How loud a file's sound is, moment by moment, and where in it somebody
//! speaks.
//!
//! The two are heard together, over one reading of the file, since either
//! alone tells a pause wrongly: by loudness, a fan is never quiet and a
//! soft word is; by speech, the crowd's applause is dead air.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_host::dirs::AppDirs;
use concat_media::samples::{AudioDecoder, AudioOptions, SampleFormat};
use serde::{Deserialize, Serialize};

use crate::store::{Fact, Key, Store};

/// Samples a second the sound is heard at: what the voice detector takes.
const RATE: usize = 16_000;
/// Levels a second.
pub const LEVELS: usize = 100;
/// Samples one level is over.
const STEP: usize = RATE / LEVELS;
/// How much sound is heard at once, so an hour's recording is not held
/// whole in memory: two minutes is 8 MB.
const READ: usize = 120 * RATE;
/// Speech either side of where one reading ends and the next begins is
/// one stretch when it is no further apart than this: the detector begins
/// each reading afresh.
const SEAM: f64 = 0.35;
/// The quietest a level is said to be: digital silence.
pub const SILENT: i8 = -100;

/// What a file sounds like.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Sound {
    /// How long it is, in seconds.
    pub seconds: f64,
    /// Decibels under full scale, [`LEVELS`] of them a second.
    pub levels: Vec<i8>,
    /// Where somebody speaks: stretches in seconds, in order, apart.
    pub speech: Vec<(f64, f64)>,
}

impl Fact for Sound {
    const KIND: &'static str = "sound";
    const VERSION: u32 = 1;
}

/// The stretches of speech in a reading, from one second to another.
type Speech = Result<Vec<(f64, f64)>, String>;

impl Sound {
    /// What is known of a file's sound without hearing it: what the store
    /// has.
    pub fn known(dirs: &AppDirs, path: &Path, stream: Option<u32>) -> Option<Sound> {
        Store::open(dirs).get(&Key::of(path).ok()?, &stream.unwrap_or(0).to_string())
    }

    /// The sound of a file's audio stream (the first when `None`), from
    /// the store when it was heard before. `progress` hears 0..1.
    pub fn of(
        dirs: &AppDirs,
        path: &Path,
        stream: Option<u32>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Sound, Halt> {
        let store = Store::open(dirs);
        let key = Key::of(path)?;
        let which = stream.unwrap_or(0).to_string();
        if let Some(known) = store.get(&key, &which) {
            return Ok(known);
        }
        let begun = std::time::Instant::now();
        let sound = Sound::hear(path, stream, cancel, progress, &mut |samples| {
            concat_speech::transcribe::speech_in(dirs, samples)
        })?;
        log::info!(
            "footage: {} of sound heard in {}: {} stretches of speech",
            concat_log::span(std::time::Duration::from_secs_f64(sound.seconds)),
            concat_log::span(begun.elapsed()),
            sound.speech.len(),
        );
        store.put(&key, &which, &sound);
        Ok(sound)
    }

    /// Hears a file through, `voices` finding the speech in each reading.
    fn hear(
        path: &Path,
        stream: Option<u32>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
        voices: &mut dyn FnMut(&[f32]) -> Speech,
    ) -> Result<Sound, Halt> {
        let told = |error: concat_media::Error| Halt::from(error.to_string());
        let whole = concat_media::probe(path)
            .ok()
            .and_then(|info| info.duration)
            .map_or(0.0, |duration| duration.as_f64());
        let mut decoder = AudioDecoder::open(
            path,
            &AudioOptions {
                rate: RATE as u32,
                channels: 1,
                format: SampleFormat::F32,
                stream: stream.map(|index| index as usize),
                ..AudioOptions::default()
            },
        )
        .map_err(told)?;
        let mut sound = Sound::default();
        let mut heard = 0usize;
        let mut held: Vec<f32> = Vec::with_capacity(READ + RATE);
        loop {
            let more = decoder.next_f32().map_err(told)?;
            let ended = more.is_none();
            held.extend(more.into_iter().flatten());
            if cancel.load(Ordering::Relaxed) {
                return Err(Halt::Cancelled);
            }
            while held.len() >= READ || (ended && !held.is_empty()) {
                // Whole levels, so one reading's follow on from the last's.
                let take = held.len().min(READ);
                sound.take(&held[..take], heard, voices(&held[..take])?);
                held.drain(..take);
                heard += take;
                if whole > 0.0 {
                    progress((heard as f64 / RATE as f64 / whole).min(1.0) as f32);
                }
                if cancel.load(Ordering::Relaxed) {
                    return Err(Halt::Cancelled);
                }
            }
            if ended {
                break;
            }
        }
        sound.seconds = heard as f64 / RATE as f64;
        Ok(sound)
    }

    /// Adds one reading, which starts `at` samples into the file.
    fn take(&mut self, samples: &[f32], at: usize, speech: Vec<(f64, f64)>) {
        self.levels.extend(samples.chunks(STEP).map(level));
        let offset = at as f64 / RATE as f64;
        for (from, to) in speech {
            let (from, to) = (from + offset, to + offset);
            match self.speech.last_mut() {
                // Only across a seam: elsewhere the detector meant it.
                Some(last) if from - last.1 <= SEAM && last.1 <= offset => last.1 = to,
                _ => self.speech.push((from, to)),
            }
        }
    }

    /// How loud the speech is, as a rule: the middle of its levels.
    /// `None` when nobody speaks.
    pub fn speech_level(&self) -> Option<i8> {
        let mut levels: Vec<i8> = self
            .speech
            .iter()
            .flat_map(|(from, to)| self.levels_in(*from, *to).iter().copied())
            .collect();
        if levels.is_empty() {
            return None;
        }
        let middle = levels.len() / 2;
        Some(*levels.select_nth_unstable(middle).1)
    }

    /// The levels from one second to another.
    pub fn levels_in(&self, from: f64, to: f64) -> &[i8] {
        let at = |seconds: f64| {
            ((seconds.max(0.0) * LEVELS as f64).round() as usize).min(self.levels.len())
        };
        let (from, to) = (at(from), at(to));
        &self.levels[from..to.max(from)]
    }
}

/// The level of a few samples, in decibels under full scale.
fn level(samples: &[f32]) -> i8 {
    let power = samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / samples.len() as f64;
    if power <= 1e-10 {
        return SILENT;
    }
    (10.0 * power.log10()).round().clamp(f64::from(SILENT), 0.0) as i8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_is_decibels_under_full_scale() {
        assert_eq!(level(&[1.0; STEP]), 0);
        assert_eq!(level(&[0.1; STEP]), -20);
        assert_eq!(level(&[0.0; STEP]), SILENT);
    }

    #[test]
    fn speech_over_a_seam_is_one_stretch() {
        let mut sound = Sound::default();
        sound.take(&[0.0; 2 * RATE], 0, vec![(0.2, 0.4), (0.6, 1.9)]);
        sound.take(&[0.0; 2 * RATE], 2 * RATE, vec![(0.1, 0.5), (0.7, 1.0)]);
        assert_eq!(sound.levels.len(), 4 * LEVELS);
        assert_eq!(sound.speech, vec![(0.2, 0.4), (0.6, 2.5), (2.7, 3.0)]);
    }
}
