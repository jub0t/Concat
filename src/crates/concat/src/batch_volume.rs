// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! One level for several clips that carry sound but are not all of one
//! kind - sound files with videos that have sound - which share no other
//! knob: the inspector shows the first one's level, and turning it sets
//! every one of them to it.
use concat_doc::Tick;
use concat_doc::model::{Item, ItemId, LinkKind, Model};

use crate::doc_view::{self, Kind};

/// The clips a batch's level writes to, of `selection` in the order it was
/// made: none unless two or more are selected and every one is a clip with
/// sound - a sound file, a video's sound detached, or a video whose file
/// has sound - since a mixed selection is never quietly cut down to its
/// sounds. The clips on lanes `locked` says are locked are left out, and so
/// is a video whose sound was detached and which is muted for it: what is
/// heard of it is its detached clip, and a level set on the silent picture
/// would only surprise whoever turns it back on. Either still counts
/// towards the batch.
pub fn targets(doc: &Model, selection: &[String], locked: impl Fn(&str) -> bool) -> Vec<String> {
    let heard = |id: &String| {
        let item = doc_view::item_by(doc, id)?;
        let sounds = match doc_view::kind(doc, item) {
            Kind::Audio => true,
            Kind::Video => doc_view::has_sound(doc, item),
            _ => false,
        };
        sounds.then_some(item)
    };
    // One clip is no batch, and one clip without sound spoils it.
    let mut takers = Vec::with_capacity(selection.len());
    for id in selection {
        let Some(item) = heard(id) else {
            return Vec::new();
        };
        if !sound_taken_off(doc, id) && !locked(&item.lane.to_string()) {
            takers.push(id.clone());
        }
    }
    if selection.len() < 2 {
        takers.clear();
    }
    takers
}

/// Whether `id` is a video whose sound was taken off onto a clip of its
/// own and which is muted, as detaching leaves it.
fn sound_taken_off(doc: &Model, id: &str) -> bool {
    let Some(item_id) = doc_view::parse::<ItemId>(id) else {
        return false;
    };
    let Some(item) = doc_view::item(doc, item_id) else {
        return false;
    };
    doc_view::kind(doc, item) == Kind::Video
        && item.sound.muted
        && doc.items.index().tied_to(item_id).any(|other| {
            doc_view::item(doc, other).is_some_and(|other| {
                other
                    .link
                    .as_ref()
                    .is_some_and(|link| link.kind == LinkKind::SoundOf)
            })
        })
}

/// Sets one clip of a batch to `level` (a gain), as a batch volume
/// should: it is the clip's level that changes, not a key at the
/// playhead. A clip with no keys on its volume takes the level as it is.
/// A clip whose volume rides keeps its ride: every key moves by the same
/// number of decibels - the knob's unit - so the gain at `at` lands on
/// `level` and a fade keeps its shape, a key at silence staying silent.
/// Where the ride is silent at `at`, its loudest key is what lands on
/// `level`; a ride silent everywhere is lifted to it.
///
/// `original` is the clip as the document has it: each step of a drag is
/// read against where the drag began, so the shape is never worn down.
/// `at` is on the clip's content time.
pub fn set_level(clip: &mut Item, original: &Item, level: f64, at: Tick) {
    let level = level.max(0.0);
    let ride = &original.sound.volume;
    if !ride.is_keyed() {
        clip.sound.volume.value = level;
        return;
    }
    let loudest = ride
        .keys
        .iter()
        .map(|key| key.value)
        .fold(0.0_f64, f64::max);
    let here = doc_view::value_at(ride, at);
    let from = if here > 1e-6 { here } else { loudest };
    let values = ride.keys.iter().map(|key| {
        if from > 1e-6 {
            key.value * level / from
        } else {
            level
        }
    });
    for (key, value) in clip.sound.volume.keys.iter_mut().zip(values) {
        key.value = value.max(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_view::bench::Bench;
    use crate::doc_view::{len, tick};
    use concat_doc::commands::Command;
    use concat_doc::model::{Content, Key, MediaCut, MediaKind};

    fn ride(values: &[(f64, f64)]) -> Item {
        let mut clip = Item::new(
            doc_view::parse("t1").unwrap(),
            Tick::ZERO,
            len(10.0),
            Content::Media(MediaCut::whole(doc_view::parse("m1").unwrap())),
        );
        clip.sound.volume.keys = values
            .iter()
            .map(|&(at, value)| Key::linear(tick(at), value))
            .collect();
        clip
    }

    fn volumes(clip: &Item) -> Vec<f64> {
        clip.sound.volume.keys.iter().map(|key| key.value).collect()
    }

    #[test]
    fn an_unkeyed_clip_takes_the_level_and_gains_no_key() {
        let original = ride(&[]);
        let mut clip = original.clone();
        set_level(&mut clip, &original, 0.5, tick(3.0));
        assert_eq!(clip.sound.volume.value, 0.5);
        assert!(clip.sound.volume.keys.is_empty());
    }

    #[test]
    fn a_keyed_clip_moves_its_whole_ride_and_keeps_a_fade_to_silence() {
        // Full, then a fade to silence; the playhead at the start.
        let original = ride(&[(0.0, 1.0), (5.0, 1.0), (10.0, 0.0)]);
        let mut clip = original.clone();
        set_level(&mut clip, &original, 0.5, tick(0.0));
        assert_eq!(volumes(&clip), vec![0.5, 0.5, 0.0]);
        assert_eq!(
            clip.sound.volume.keys.len(),
            3,
            "no key is added at the playhead"
        );
        // A drag's next step is read against the document, not the last
        // step: the same answer, however many steps it took.
        set_level(&mut clip, &original, 0.5, tick(0.0));
        assert_eq!(volumes(&clip), vec![0.5, 0.5, 0.0]);
        // At the silent end, the loudest key is what lands on the level.
        let mut clip = original.clone();
        set_level(&mut clip, &original, 2.0, tick(10.0));
        assert_eq!(volumes(&clip), vec![2.0, 2.0, 0.0]);
        // Silent everywhere: lifted to the level.
        let silent = ride(&[(0.0, 0.0), (10.0, 0.0)]);
        let mut clip = silent.clone();
        set_level(&mut clip, &silent, 0.8, tick(5.0));
        assert_eq!(volumes(&clip), vec![0.8, 0.8]);
    }

    /// A bench with a clip of each kind asked for, side by side on the
    /// main lane, and their ids in order.
    fn placed(kinds: &[MediaKind], sound_alone: &[bool]) -> (Bench, Vec<String>) {
        let mut bench = Bench::new();
        let lane = bench.main_lane();
        let mut ids = Vec::new();
        for (at, kind) in kinds.iter().enumerate() {
            let media = bench.add_media(&format!("f{at}"), kind.clone(), 2.0);
            let id = bench.add_clip(media, lane, at as f64 * 3.0);
            if sound_alone.get(at).copied().unwrap_or(false) {
                bench.apply(&Command::DetachAudio { item: id });
            }
            ids.push(id.to_string());
        }
        (bench, ids)
    }

    /// The batch keeps the order the clips were selected in: the first is
    /// the one the inspector shows.
    #[test]
    fn a_batch_keeps_the_order_of_the_selection() {
        let (bench, mut ids) = placed(&[MediaKind::Audio, MediaKind::Audio], &[]);
        ids.reverse();
        assert_eq!(targets(bench.doc(), &ids, |_| false), ids);
    }

    /// Anything without sound in the selection, or an id of no clip at
    /// all, and there is no batch: it is not cut down to its sounds.
    #[test]
    fn a_selection_with_anything_silent_is_no_batch() {
        let (bench, ids) = placed(&[MediaKind::Audio, MediaKind::Image], &[]);
        assert!(targets(bench.doc(), &ids, |_| false).is_empty());
        let (bench, mut ids) = placed(&[MediaKind::Audio, MediaKind::Audio], &[]);
        ids.push("c999".into());
        assert!(targets(bench.doc(), &ids, |_| false).is_empty());
        ids.pop();
        ids.push("missing".into());
        assert!(targets(bench.doc(), &ids, |_| false).is_empty());
    }

    /// A video with sound and a sound file are a batch of two.
    #[test]
    fn video_with_sound_can_mix_with_audio_clips() {
        let (bench, ids) = placed(&[MediaKind::Audio, MediaKind::Video], &[]);
        assert_eq!(targets(bench.doc(), &ids, |_| false), ids);
    }

    /// Clips on locked lanes are left out: both locked is none, one moved
    /// to an unlocked lane is that one, every lane locked is none.
    #[test]
    fn clips_on_locked_lanes_are_left_out() {
        let (bench, ids) = placed(&[MediaKind::Audio, MediaKind::Audio], &[]);
        let main = bench.main_lane().to_string();
        assert!(targets(bench.doc(), &ids, |lane| lane == main).is_empty());
        let mut bench = bench;
        let other = bench.lane(0);
        let second: concat_doc::model::ItemId = doc_view::parse(&ids[1]).unwrap();
        let start = bench.doc().items.get(second).unwrap().start;
        bench.apply(&Command::MoveClips {
            moves: vec![concat_doc::commands::ClipMove {
                item: second,
                start,
                lane: Some(other),
            }],
        });
        assert_eq!(
            targets(bench.doc(), &ids, |lane| lane == main),
            vec![ids[1].clone()]
        );
        assert!(targets(bench.doc(), &ids, |_| true).is_empty());
    }

    /// One clip, or none, is no batch: the inspector's own panel has it.
    #[test]
    fn one_clip_or_none_is_no_batch() {
        let (bench, ids) = placed(&[MediaKind::Audio], &[]);
        assert!(targets(bench.doc(), &ids, |_| false).is_empty());
        assert!(targets(bench.doc(), &[], |_| false).is_empty());
    }

    /// A video whose sound was detached still belongs in the batch, and
    /// the level goes to the sound that is heard: its detached clip and
    /// the other sounds, not the muted picture.
    #[test]
    fn a_video_whose_sound_was_detached_is_left_to_its_sound() {
        let (bench, mut ids) = placed(&[MediaKind::Video, MediaKind::Audio], &[true]);
        let video: ItemId = doc_view::parse(&ids[0]).unwrap();
        let detached = bench
            .doc()
            .items
            .index()
            .tied_to(video)
            .next()
            .expect("the sound came off")
            .to_string();
        assert_eq!(targets(bench.doc(), &ids, |_| false), vec![ids[1].clone()]);
        ids.push(detached.clone());
        assert_eq!(
            targets(bench.doc(), &ids, |_| false),
            vec![ids[1].clone(), detached.clone()]
        );
        // The picture and its own sound alone: the sound.
        let pair = vec![ids[0].clone(), detached.clone()];
        assert_eq!(targets(bench.doc(), &pair, |_| false), vec![detached]);
        // A video muted by hand keeps its level with the rest: the mute is
        // a switch, and the level is there for when it is turned off.
        let (mut bench, ids) = placed(&[MediaKind::Video, MediaKind::Audio], &[]);
        let video: ItemId = doc_view::parse(&ids[0]).unwrap();
        bench.apply(&Command::UpdateClip {
            item: video,
            patch: concat_doc::commands::ItemPatch {
                muted: Some(true),
                ..concat_doc::commands::ItemPatch::default()
            },
        });
        assert_eq!(targets(bench.doc(), &ids, |_| false), ids);
    }
}
