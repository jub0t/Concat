// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! SubRip subtitles in the window: reading and writing are the engine's
//! (`concat_host::srt`); this finds the titles a file is written from.

use concat_doc::model::{LaneId, Model};

use crate::doc_view::{self, Kind};

pub use concat_host::srt::{Cue, decode, parse, write};

/// The titles of the sequence showing as cues, in the order they come up:
/// those on `lane`, or on every lane with none named. Each says its words
/// as the screen shows them, in the title's case: a style in capitals is
/// read in capitals. A title with no words is left out: as a cue it would
/// be an empty subtitle, which reads back as nothing. A lane with captions
/// on it gives those alone: a title of its own beside them is not said.
pub fn title_cues(doc: &Model, lane: Option<LaneId>) -> Vec<Cue> {
    let mut cues: Vec<Cue> = doc_view::items(doc)
        .into_iter()
        .filter(|(_, item)| lane.is_none_or(|lane| item.lane == lane))
        .filter(|(_, item)| doc.is_caption(item) || !holds_captions(doc, item.lane))
        .filter_map(|(_, item)| {
            let title = doc_view::title(item).filter(|title| !title.content.trim().is_empty())?;
            Some(Cue {
                start: item.start,
                end: doc_view::end(item),
                text: title.display().0,
            })
        })
        .collect();
    cues.sort_by_key(|cue| (cue.start, cue.end));
    cues
}

/// Whether any title on a lane is a caption.
fn holds_captions(doc: &Model, lane: LaneId) -> bool {
    doc_view::on_lane(doc, lane).any(|(_, item)| doc.is_caption(item))
}

/// How many titles each lane of the sequence showing holds, bottom first,
/// leaving out the lanes with none.
fn title_counts(doc: &Model) -> Vec<(LaneId, usize)> {
    doc_view::lanes(doc)
        .into_iter()
        .map(|lane| {
            let titles = doc_view::on_lane(doc, lane)
                .filter(|(_, item)| doc_view::kind(doc, item) == Kind::Text)
                .count();
            (lane, titles)
        })
        .filter(|(_, titles)| *titles > 0)
        .collect()
}

/// How many lanes of the sequence showing hold a title.
pub fn title_lanes(doc: &Model) -> usize {
    title_counts(doc).len()
}

/// The lane whose titles are most likely the captions: a caption lane,
/// when one holds titles, else any lane; of those the one with the most
/// titles, and of lanes with as many the highest, where captions are
/// placed. None when no lane holds a title.
pub fn busiest_title_lane(doc: &Model) -> Option<LaneId> {
    let counts = title_counts(doc);
    let captions: Vec<(LaneId, usize)> = counts
        .iter()
        .copied()
        .filter(|(lane, _)| holds_captions(doc, *lane))
        .collect();
    let pool = if captions.is_empty() {
        counts
    } else {
        captions
    };
    // Bottom first, so the last of the busiest is the highest.
    let most = pool.iter().map(|(_, titles)| *titles).max()?;
    pool.into_iter()
        .filter(|(_, titles)| *titles == most)
        .map(|(lane, _)| lane)
        .next_back()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_busiest_lane_is_the_captions() {
        use concat_doc::commands::Command;
        let mut bench = doc_view::bench::Bench::new();
        assert_eq!(busiest_title_lane(bench.doc()), None);
        let (low, high) = (bench.main_lane(), bench.lane(0));
        let title = |bench: &mut doc_view::bench::Bench, lane, at: f64| {
            bench.apply(&Command::AddTextClip {
                start: doc_view::tick(at),
                len: None,
                lane: Some(lane),
                above: false,
                offset_y: None,
                title: None,
            });
        };
        title(&mut bench, low, 0.0);
        title(&mut bench, high, 0.0);
        assert_eq!(title_lanes(bench.doc()), 2);
        // As many on each: the higher.
        assert_eq!(busiest_title_lane(bench.doc()), Some(high));
        title(&mut bench, low, 10.0);
        assert_eq!(busiest_title_lane(bench.doc()), Some(low));
        assert_eq!(title_cues(bench.doc(), Some(low)).len(), 2);
        assert_eq!(title_cues(bench.doc(), None).len(), 3);
    }

    /// A title is written as the screen shows it, in its case, and one
    /// with no words is not written at all.
    #[test]
    fn titles_are_written_as_shown_and_empty_ones_not_at_all() {
        use concat_doc::commands::Command;
        use concat_doc::model::{TextCase, Title};
        let mut bench = doc_view::bench::Bench::new();
        let lane = bench.main_lane();
        for (at, content) in [(0.0, "Hello there"), (5.0, "  ")] {
            bench.apply(&Command::AddTextClip {
                start: doc_view::tick(at),
                len: None,
                lane: Some(lane),
                above: false,
                offset_y: None,
                title: Some(Title {
                    content: content.to_owned(),
                    case: TextCase::Upper,
                    ..Title::default()
                }),
            });
        }
        let cues = title_cues(bench.doc(), Some(lane));
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "HELLO THERE");
    }
}
