// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A pile of clips laid over a song so that every change falls on a beat.
//!
//! The clips stay in their order, which is the story, and each gets screen
//! time by its length. A clip that gets several beats is shown in pieces
//! from all along it, so it moves on at each. Nothing is thrown away: a
//! clip the song has no room for is left whole after the rest.

use concat_doc::commands::Piece;
use concat_doc::model::ItemId;
use concat_doc::{Rate, Snap, Tick, TickDur, TickLen};

use crate::edits::seconds;

/// The shortest time, about, a picture is up when nobody says how often to
/// change it: long enough to see what it is of.
const PACE: f64 = 0.8;

/// A beat of the song as the timeline plays it, and whether a bar starts
/// on it.
pub type Beat = (Tick, bool);

/// The beats to change on when nobody picked: every one of a slow song,
/// every second or fourth of a quick one, but as many as there are clips
/// when the beats allow it.
pub fn paced(beats: &[Beat], clips: usize) -> Vec<Tick> {
    let gap = middle(beats.windows(2).map(|two| seconds(two[1].0 - two[0].0)));
    let every = |step: usize| -> Vec<Tick> {
        let mut since = 0;
        beats
            .iter()
            .filter(|(_, bar)| {
                since = if *bar { 0 } else { since + 1 };
                since % step == 0
            })
            .map(|(at, _)| *at)
            .collect()
    };
    let calm = [1, 2, 4]
        .into_iter()
        .find(|step| gap * *step as f64 >= PACE)
        .unwrap_or(4);
    [4, 2, 1]
        .into_iter()
        .filter(|step| *step <= calm)
        .map(every)
        .find(|marks| marks.len() >= clips)
        .unwrap_or_else(|| beats.iter().map(|(at, _)| *at).collect())
}

/// Lays `clips`, each with its length, from `from` on: a change on each of
/// `marks` until `to`. `beats` are all of them, for a clip too short to
/// last from one mark to the next. Empty when not one change would be on a
/// beat.
pub fn lay(
    clips: &[(ItemId, TickLen)],
    beats: &[Beat],
    marks: &[Tick],
    (from, to): (Tick, Tick),
    rate: Rate,
) -> Vec<Piece> {
    let on_frame = |at: Tick| rate.snap(at, Snap::Nearest).unwrap_or(at);
    let inside = |at: &Tick| *at > from && *at < to;
    let mut marks: Vec<Tick> = marks
        .iter()
        .map(|at| on_frame(*at))
        .filter(inside)
        .collect();
    marks.dedup();
    let beats: Vec<Tick> = beats
        .iter()
        .map(|(at, _)| on_frame(*at))
        .filter(inside)
        .collect();
    if marks.is_empty() || clips.is_empty() {
        return Vec::new();
    }
    // A flash before the first change or after the last is a mistake to
    // look at.
    let gap = middle(marks.windows(2).map(|two| seconds(two[1] - two[0])));
    if marks.len() > 1 && seconds(marks[0] - from) < gap / 2.0 {
        marks.remove(0);
    }
    while marks.len() > 1 && marks.last().is_some_and(|at| seconds(to - *at) < gap / 2.0) {
        marks.pop();
    }
    marks.push(to);

    let mut out = Vec::new();
    let mut over = Vec::new();
    let mut at = from;
    let mut next = 0;
    let mut left: f64 = clips.iter().map(|(_, len)| seconds(len.dur())).sum();
    for (index, (id, len)) in clips.iter().enumerate() {
        let long = seconds(len.dur());
        let slots = marks.len() - next;
        if slots == 0 {
            over.push((*id, *len));
            continue;
        }
        // Its share of the changes left, with one kept for each after it.
        let after = clips.len() - index - 1;
        let share = (slots as f64 * long / left.max(1e-9)).round() as usize;
        let share = share.min(slots.saturating_sub(after)).max(1);
        left -= long;
        let mut ends = Vec::new();
        while ends.len() < share && next < marks.len() && marks[next] - at <= len.dur() {
            ends.push(marks[next]);
            next += 1;
        }
        if ends.is_empty() {
            // Too short to last to the next change: to the last beat it
            // reaches.
            match beats.iter().rfind(|b| **b > at && **b - at <= len.dur()) {
                Some(beat) => ends.push(*beat),
                None => {
                    over.push((*id, *len));
                    continue;
                }
            }
        }
        let Some(last) = ends.last().copied() else {
            continue;
        };
        // What is not shown is left out in even parts round the pieces.
        let spare = (len.dur() - (last - at)).get();
        let parts = ends.len() as i64 + 1;
        let begun = at;
        for (piece, end) in ends.into_iter().enumerate() {
            let Some(long) = (end - at).to_len() else {
                continue;
            };
            let skipped = TickDur::new(spare * (piece as i64 + 1) / parts);
            let within = on_frame(Tick::ZERO + (at - begun) + skipped) - Tick::ZERO;
            out.push(Piece {
                item: *id,
                from: within.min(len.dur() - long.dur()),
                start: at,
                len: long,
            });
            at = end;
        }
    }
    if out.is_empty() {
        return out;
    }
    for (item, len) in over {
        out.push(Piece {
            item,
            from: TickDur::ZERO,
            start: at,
            len,
        });
        at += len;
    }
    out
}

/// The middle of some numbers; zero for none.
fn middle(numbers: impl Iterator<Item = f64>) -> f64 {
    let mut all: Vec<f64> = numbers.collect();
    all.sort_by(f64::total_cmp);
    all.get(all.len() / 2).copied().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_doc::{RawId, TICKS_PER_SECOND, TypedId};

    fn at(s: f64) -> Tick {
        Tick::new((s * TICKS_PER_SECOND as f64).round() as i64)
    }

    fn clips(lengths: &[f64]) -> Vec<(ItemId, TickLen)> {
        lengths
            .iter()
            .enumerate()
            .map(|(n, s)| {
                let id = ItemId::from_raw(RawId::from_bits(n as u64 + 1).unwrap());
                (id, (at(*s) - Tick::ZERO).to_len().unwrap())
            })
            .collect()
    }

    /// Half a second apart, a bar every four.
    fn song(seconds: usize) -> Vec<Beat> {
        (0..seconds * 2)
            .map(|n| (at(n as f64 * 0.5), n % 4 == 0))
            .collect()
    }

    fn laid(lengths: &[f64], beats: &[Beat], marks: &[Tick], to: f64) -> Vec<Piece> {
        let pieces = lay(
            &clips(lengths),
            beats,
            marks,
            (at(0.0), at(to)),
            Rate::FPS_30,
        );
        for two in pieces.windows(2) {
            assert_eq!(two[0].start + two[0].len, two[1].start, "back to back");
        }
        for piece in &pieces {
            let long = clips(lengths)
                .into_iter()
                .find(|(id, _)| *id == piece.item)
                .unwrap()
                .1;
            assert!(piece.from >= TickDur::ZERO);
            assert!(piece.from + piece.len.dur() <= long.dur(), "{piece:?}");
        }
        pieces
    }

    #[test]
    fn every_change_is_on_a_mark_and_the_order_holds() {
        let beats = song(12);
        let marks = paced(&beats, 3);
        assert_eq!(marks.len(), 12, "every second beat of a quick song");
        let pieces = laid(&[10.0, 5.0, 5.0], &beats, &marks, 12.0);
        assert!(pieces[1..].iter().all(|p| marks.contains(&p.start)));
        assert!(pieces.windows(2).all(|two| two[0].item <= two[1].item));
        let of = |n: usize| {
            let id = clips(&[1.0; 3])[n].0;
            pieces.iter().filter(|p| p.item == id).count()
        };
        assert_eq!((of(0), of(1), of(2)), (6, 3, 3), "time by length");
        assert!(pieces[0].from > TickDur::ZERO, "from inside the clip");
    }

    #[test]
    fn many_clips_change_on_more_beats_and_what_is_over_is_kept() {
        let beats = song(4);
        assert_eq!(paced(&beats, 7).len(), 8, "all of them");
        let pieces = laid(&[2.0; 10], &beats, &paced(&beats, 10), 4.0);
        let used: std::collections::BTreeSet<_> = pieces.iter().map(|p| p.item).collect();
        assert_eq!(used.len(), 10, "none is lost");
        assert_eq!(pieces.last().unwrap().len, clips(&[2.0])[0].1, "left whole");
    }

    #[test]
    fn a_clip_too_short_for_its_mark_ends_on_a_beat_before_it() {
        let beats = song(12);
        let bars: Vec<Tick> = beats.iter().filter(|b| b.1).map(|b| b.0).collect();
        let pieces = laid(&[1.2, 8.0], &beats, &bars, 12.0);
        assert_eq!(pieces[1].start, at(1.0));
        assert_eq!(pieces[2].start, at(2.0), "and then on the bars again");
    }

    #[test]
    fn nothing_flashes_by_at_either_end() {
        let beats: Vec<Beat> = (0..6).map(|n| (at(0.5 + n as f64 * 2.0), true)).collect();
        let marks: Vec<Tick> = beats.iter().map(|b| b.0).collect();
        let pieces = laid(&[20.0, 20.0], &beats, &marks, 11.0);
        assert!(pieces.iter().all(|p| seconds(p.len.dur()) >= 1.0));
    }

    #[test]
    fn no_beat_lays_nothing() {
        assert!(laid(&[3.0], &[], &[], 10.0).is_empty());
        assert!(paced(&[], 3).is_empty());
    }
}
