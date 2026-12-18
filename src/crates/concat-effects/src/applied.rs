// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A link to a package as the renderer runs it: the package's id, its
//! knobs' values, their keys by a share of the clip, and whether it is on.
//!
//! The document keeps its own effect (`concat_doc::model::Effect`), with
//! ids and keys at ticks; whoever hands a clip to the renderer makes one
//! of these from it, and nothing here knows of documents.

use std::borrow::Cow;
use std::collections::BTreeMap;

use concat_core::animate::{Ease, Key, value_at_over};

/// One key of one knob.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ParamKey {
    /// Where in the clip, `0..=1`.
    pub at: f64,
    /// The knob's value there.
    pub value: f64,
    /// How this key is approached from the one before.
    pub ease: Ease,
}

/// A package applied to a clip.
#[derive(Clone, PartialEq, Debug)]
pub struct AppliedFilter {
    /// The package's id.
    pub id: String,
    /// Each knob's value; a knob left out is at the package's default.
    pub params: BTreeMap<String, f64>,
    /// Whether it runs; a link switched off is kept and draws nothing.
    pub enabled: bool,
    /// Each keyed knob's keys, in order of `at`.
    pub keys: BTreeMap<String, Vec<ParamKey>>,
}

impl AppliedFilter {
    /// A link to `id`, on, every knob at its default.
    pub fn new(id: impl Into<String>) -> AppliedFilter {
        AppliedFilter {
            id: id.into(),
            params: BTreeMap::new(),
            enabled: true,
            keys: BTreeMap::new(),
        }
    }

    /// Every knob's value at `at`, a share of the clip: a keyed knob at
    /// its keys' value there, the rest as set.
    ///
    /// Borrowed while nothing rides, which is most filters on most
    /// frames: the map is only materialised when a key has to be read,
    /// and a renderer asks for this on every frame of every layer that
    /// carries a filter.
    pub fn params_at(&self, at: f64) -> Cow<'_, BTreeMap<String, f64>> {
        if self.keys.is_empty() {
            return Cow::Borrowed(&self.params);
        }
        let mut params = self.params.clone();
        for (name, keys) in &self.keys {
            if keys.is_empty() {
                continue;
            }
            // The walk reads the run where it lies, never collected and
            // sorted first, so it leans on the run's own rule: keys in
            // order of `at`. The document keeps its runs that way, and
            // every link that fills these reads them in the order it
            // finds them; this holds the promise where it is leaned on,
            // and a debug build says when a new way in breaks it.
            debug_assert!(keys.is_sorted_by(|a, b| a.at <= b.at));
            let rest = params.get(name).copied().unwrap_or(keys[0].value);
            params.insert(
                name.clone(),
                value_at_over(
                    keys.iter().map(|key| Key {
                        at: key.at,
                        value: key.value,
                        ease: key.ease,
                    }),
                    at,
                    rest,
                ),
            );
        }
        Cow::Owned(params)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use concat_core::animate::Track;

    /// A ride read straight off the run agrees with the track built from
    /// it, whatever the keys and wherever the instant: the per-frame read
    /// is the value the engine's own walk gives, and a renderer cannot
    /// tell them apart. Two hundred rides from a small deterministic
    /// generator, each probed across its whole span.
    #[test]
    fn a_ride_read_off_the_run_agrees_with_the_track() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut draw = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for ride in 0..200 {
            let mut filter = AppliedFilter::new("concat.adjust");
            let constant = draw() as f64 % 9.0;
            filter.params.insert("knob".to_owned(), constant);
            // The run's own rule, as the document keeps it: keys in
            // order of `at`, one slot to a key.
            let keys: Vec<ParamKey> = (0..=(draw() % 7))
                .map(|k| ParamKey {
                    at: (k as f64 + draw() as f64 % 97.0 / 97.0) / 8.0,
                    value: draw() as f64 % 5.0 - 2.5,
                    ease: Ease::new(
                        draw() as f64 % 100.0 / 100.0,
                        draw() as f64 % 200.0 / 100.0 - 1.0,
                        draw() as f64 % 100.0 / 100.0,
                        draw() as f64 % 200.0 / 100.0 - 1.0,
                    ),
                })
                .collect();
            let track = Track::new(
                keys.iter()
                    .map(|key| Key {
                        at: key.at,
                        value: key.value,
                        ease: key.ease,
                    })
                    .collect(),
            );
            filter.keys.insert("knob".to_owned(), keys);
            for probe in 0..40 {
                let at = probe as f64 / 39.0;
                assert_eq!(
                    filter.params_at(at).get("knob").copied(),
                    Some(track.value_at(at, constant)),
                    "ride {ride} at {at}"
                );
            }
        }
    }

    /// A still chain's parameters are borrowed, not rebuilt: nothing
    /// rides, so the document's own map is the answer. The first key is
    /// where the map has to be materialised, because the ride has to be
    /// read.
    #[test]
    fn a_still_chain_lends_its_parameters() {
        let mut filter = AppliedFilter::new("concat.adjust");
        filter.params.insert("exposure".to_owned(), 0.5);
        assert!(matches!(filter.params_at(0.25), Cow::Borrowed(_)));
        filter.keys.insert(
            "exposure".to_owned(),
            vec![ParamKey {
                at: 0.0,
                value: 0.0,
                ease: Ease::LINEAR,
            }],
        );
        assert!(matches!(filter.params_at(0.25), Cow::Owned(_)));
        assert_eq!(filter.params_at(0.25).get("exposure").copied(), Some(0.0));
    }
}
