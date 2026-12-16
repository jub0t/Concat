// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The pauses in somebody's talking: where nobody speaks and nothing else
//! is heard that a viewer would miss.
//!
//! Loudness alone is how this is usually done, and it asks the person for
//! a number of decibels they cannot know. Here the voice detector says
//! where the speech is and the recording says how loud its own speech is,
//! so "quiet" is measured against the speaker: the same settings cut a
//! whisper and a shout.

use crate::sound::{LEVELS, Sound};

/// What counts as a pause, and how much of one is left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pauses {
    /// The shortest pause that is cut, in seconds.
    pub shortest: f64,
    /// Seconds of it left beside the speech on each side, so words are
    /// not clipped and the talking still breathes.
    pub keep: f64,
}

impl Default for Pauses {
    /// What a tight talking video is cut to.
    fn default() -> Self {
        Pauses {
            shortest: 0.6,
            keep: 0.12,
        }
    }
}

/// How far under the speech's own level a sound is part of a pause: a
/// breath, a fan, a room.
pub(crate) const UNDER: i32 = 12;
/// A sound that is not speech is heard when it goes on this long: a laugh,
/// a door, applause. A click or a lip smack does not.
const HEARD: f64 = 0.2;
/// A sound this close to speech is part of it: the detector's edges are
/// tight, and a word may begin or end softer than it is.
const TOUCHES: f64 = 0.08;
/// Not worth a cut.
const LEAST: f64 = 0.08;

impl Pauses {
    /// What to cut of `sound` between the seconds `from` and `to`:
    /// stretches in order, apart. None when nobody speaks in all of it -
    /// a song has no pauses.
    pub fn find(&self, sound: &Sound, from: f64, to: f64) -> Vec<(f64, f64)> {
        let Some(level) = sound.speech_level() else {
            return Vec::new();
        };
        let to = to.min(sound.seconds);
        let mut kept = heard(sound, i32::from(level) - UNDER);
        kept.extend(&sound.speech);
        kept.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut out = Vec::new();
        let mut cut = |quiet_from: f64, quiet_to: f64, after: bool, before: bool| {
            let (start, end) = (quiet_from.max(from), quiet_to.min(to));
            // Its whole length says whether it is a pause, not what the
            // clip shows of it.
            if quiet_to - quiet_from < self.shortest {
                return;
            }
            let start = if after {
                start.max(quiet_from + self.keep)
            } else {
                start
            };
            let end = if before {
                end.min(quiet_to - self.keep)
            } else {
                end
            };
            if end - start >= LEAST {
                out.push((start, end));
            }
        };
        let mut at = 0.0;
        let mut spoken = false;
        for (start, end) in kept {
            if start > at {
                cut(at, start, spoken, true);
            }
            at = end.max(at);
            spoken = true;
        }
        if sound.seconds > at {
            cut(at, sound.seconds, spoken, false);
        }
        out
    }
}

/// Where something is heard that is not quiet: louder than `over` for
/// [`HEARD`], or touching speech.
fn heard(sound: &Sound, over: i32) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let second = |index: usize| index as f64 / LEVELS as f64;
    let mut from = None;
    for index in 0..=sound.levels.len() {
        let loud = sound
            .levels
            .get(index)
            .is_some_and(|level| i32::from(*level) > over);
        match (loud, from) {
            (true, None) => from = Some(index),
            (false, Some(start)) => {
                from = None;
                let (start, end) = (second(start), second(index));
                let near = sound.speech.partition_point(|s| s.1 + TOUCHES < start);
                let touches = sound.speech.get(near).is_some_and(|s| s.0 - TOUCHES <= end);
                if end - start >= HEARD || touches {
                    out.push((start, end));
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten seconds at -60 dB, with stretches at other levels.
    fn sound(speech: &[(f64, f64)], loud: &[(f64, f64, i8)]) -> Sound {
        let mut levels = vec![-60i8; 10 * LEVELS];
        let spoken = speech.iter().map(|(a, b)| (*a, *b, -20));
        for (from, to, level) in spoken.chain(loud.iter().copied()) {
            let at = |s: f64| (s * LEVELS as f64).round() as usize;
            levels[at(from)..at(to)].fill(level);
        }
        Sound {
            seconds: 10.0,
            levels,
            speech: speech.to_vec(),
        }
    }

    fn near(found: Vec<(f64, f64)>, want: &[(f64, f64)]) {
        let same = found.len() == want.len()
            && found
                .iter()
                .zip(want)
                .all(|(a, b)| (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6);
        assert!(same, "{found:?} is not {want:?}");
    }

    const SETTINGS: Pauses = Pauses {
        shortest: 0.5,
        keep: 0.1,
    };

    #[test]
    fn pauses_are_cut_to_a_breath_beside_the_words() {
        let sound = sound(&[(1.0, 3.0), (3.4, 5.0), (7.0, 9.0)], &[]);
        near(
            SETTINGS.find(&sound, 0.0, 10.0),
            &[(0.0, 0.9), (5.1, 6.9), (9.1, 10.0)],
        );
    }

    #[test]
    fn a_clips_window_shows_some_of_a_pause() {
        let sound = sound(&[(1.0, 3.0), (7.0, 9.0)], &[]);
        near(SETTINGS.find(&sound, 6.7, 8.0), &[(6.7, 6.9)]);
        near(SETTINGS.find(&sound, 1.5, 3.05), &[]);
    }

    #[test]
    fn applause_is_kept_and_a_click_is_not() {
        let talk = [(1.0, 3.0), (8.0, 10.0)];
        near(
            SETTINGS.find(&sound(&talk, &[(4.0, 6.0, -25)]), 1.0, 10.0),
            &[(3.1, 3.9), (6.1, 7.9)],
        );
        near(
            SETTINGS.find(&sound(&talk, &[(5.0, 5.05, -10)]), 1.0, 10.0),
            &[(3.1, 7.9)],
        );
    }

    #[test]
    fn a_words_soft_end_is_kept_and_a_loud_room_is_not() {
        let talk = [(0.0, 3.0), (8.0, 10.0)];
        // The word's tail goes on past the detector's edge.
        near(
            SETTINGS.find(&sound(&talk, &[(3.0, 3.15, -30)]), 0.0, 10.0),
            &[(3.25, 7.9)],
        );
        // A fan, 15 dB under the voice, all through.
        near(
            SETTINGS.find(&sound(&talk, &[(3.0, 8.0, -35)]), 0.0, 10.0),
            &[(3.1, 7.9)],
        );
    }

    #[test]
    fn a_song_has_no_pauses() {
        near(
            SETTINGS.find(&sound(&[], &[(2.0, 4.0, -10)]), 0.0, 10.0),
            &[],
        );
    }
}
