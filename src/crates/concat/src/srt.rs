// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! SubRip subtitles in the window: reading and writing are the engine's
//! (`concat_host::srt`); this finds the titles a file is written from.

mod word_times;

use std::collections::BTreeMap;

use concat_doc::commands::{Command, ItemPatch};
use concat_doc::model::{LaneId, Model, TextRun, TimedWord, Title};
pub use concat_host::srt::{Cue, parse, write};
use concat_host::srt::{is_timing_line, millis, parse_correction};

use crate::doc_view::{self, Kind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CorrectionError {
    NotCaptionLane,
    InvalidFile,
    TimingMismatch,
    WordTimingMismatch(concat_doc::Tick),
}

/// Update a caption track from its corrected export. Match the times SRT
/// can represent, keeping the item's own finer timing and its identity.
pub(crate) fn correction(
    doc: &Model,
    lane: LaneId,
    text: &str,
) -> Result<Option<Command>, CorrectionError> {
    use CorrectionError::{InvalidFile, NotCaptionLane, TimingMismatch};
    if !doc_view::lane(doc, lane).is_some_and(|track| {
        track.captions.is_some() && Some(track.sequence) == doc_view::showing(doc)
    }) {
        return Err(NotCaptionLane);
    }

    let mut words_at = BTreeMap::new();
    for cue in parse_correction(text).ok_or(InvalidFile)? {
        if cue.end < cue.start {
            return Err(InvalidFile);
        }
        if words_at
            .insert((millis(cue.start), millis(cue.end)), cue.text)
            .is_some()
        {
            return Err(TimingMismatch);
        }
    }
    if words_at.is_empty() {
        return Err(InvalidFile);
    }
    let mut commands = Vec::new();
    for (id, item) in doc_view::on_lane(doc, lane) {
        let Some(title) = doc_view::title(item) else {
            continue;
        };
        let times = (millis(item.start), millis(doc_view::end(item)));
        let words = words_at.remove(&times).ok_or(TimingMismatch)?;
        // Blank lines vanish in an export, and the reader trims line ends.
        // A round trip through that spelling leaves the original verbatim.
        if title
            .content
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .eq(words.lines())
        {
            continue;
        }
        // An existing empty title or literal timing line can round-trip.
        // Refuse a new empty cue or a timing line folded into the words
        // by a missing separator.
        if words.trim().is_empty() || words.lines().any(is_timing_line) {
            return Err(InvalidFile);
        }
        let title =
            corrected_title(title, words).ok_or(CorrectionError::WordTimingMismatch(item.start))?;
        commands.push(Command::UpdateClip {
            item: id,
            patch: ItemPatch {
                title: Some(title),
                ..Default::default()
            },
        });
    }
    if !words_at.is_empty() {
        return Err(TimingMismatch);
    }
    Ok((!commands.is_empty()).then_some(Command::Batch { commands }))
}

/// For bulk edits the inspector's single replacement may cross an intact
/// styled phrase. Keep it on the same words when their location is clear.
fn corrected_title(source: &Title, words: String) -> Option<Title> {
    let timed = word_times::corrected(source, &words);
    if timed.is_empty() && !source.words.is_empty() {
        return None;
    }
    let mut title = source.clone();
    if !title.runs.is_empty() {
        crate::studio::map_word_runs(&mut title, &words, None);
        keep_styled_words(source, &words, &timed, &mut title.runs);
        title.runs = crate::presets::tidy_runs(title.runs, &words);
    }
    title.content = words;
    title.words = timed.into_iter().map(|(_, new)| new).collect();
    Some(title)
}

fn keep_styled_words(
    source: &Title,
    words: &str,
    timed: &[(TimedWord, TimedWord)],
    mapped: &mut [TextRun],
) {
    // Bound the scans for phrases on unusually long or densely styled cues.
    let bytes = source.content.len().saturating_add(words.len());
    let scan_phrases = bytes.saturating_mul(mapped.len()) <= 1024 * 1024;
    let mut anchors = Vec::new();
    for (i, (old, run)) in source.runs.iter().zip(mapped.iter_mut()).enumerate() {
        // A look applied to whole timed words follows the survivors. If
        // they were all removed, the words replacing them have no such look.
        if source
            .words
            .binary_search_by_key(&old.start, |w| w.from)
            .is_ok()
            && source
                .words
                .binary_search_by_key(&old.end, |w| w.to)
                .is_ok()
        {
            let lo = timed.partition_point(|(before, _)| before.from < old.start);
            let hi = timed.partition_point(|(before, _)| before.to <= old.end);
            let kept = &timed[lo..hi];
            if let (Some((_, first)), Some((_, last))) = (kept.first(), kept.last()) {
                run.start = first.from;
                run.end = last.to;
                anchors.push((i, run.start, run.end));
            } else {
                run.end = run.start;
            }
            continue;
        }
        if !scan_phrases {
            continue;
        }
        let len = old.end.saturating_sub(old.start);
        if len == 0 || run.end.saturating_sub(run.start) <= len {
            continue;
        }
        let phrase: String = source
            .content
            .chars()
            .skip(old.start as usize)
            .take(len as usize)
            .collect();
        let unique = |s: &str| s.find(&phrase).filter(|&at| Some(at) == s.rfind(&phrase));
        let (Some(before), Some(after)) = (unique(&source.content), unique(words)) else {
            continue;
        };
        // A single edit on one side, such as "station" to "stations",
        // follows the editor's usual boundary affinity.
        if source.content[..before] == words[..after]
            || source.content[before + phrase.len()..] == words[after + phrase.len()..]
        {
            continue;
        }
        let start = words[..after].chars().count() as u32;
        let end = start.saturating_add(len);
        if run.start <= start && end <= run.end {
            anchors.push((i, start, end));
        }
    }
    // Reordered phrases leave no clear mapping. For ordered anchors the
    // other edits can only style the gaps between them.
    if anchors.windows(2).any(|pair| pair[0].2 > pair[1].1) {
        return;
    }
    let (mut first, mut floor) = (0, 0);
    for (i, start, end) in anchors {
        for run in &mut mapped[first..i] {
            run.start = run.start.max(floor);
            run.end = run.end.min(start);
        }
        mapped[i].start = start;
        mapped[i].end = end;
        (first, floor) = (i + 1, end);
    }
    for run in &mut mapped[first..] {
        run.start = run.start.max(floor);
    }
}

/// The titles of the sequence showing as cues, in the order they come up:
/// those on `lane`, or on every lane with none named.
pub fn title_cues(doc: &Model, lane: Option<LaneId>) -> Vec<Cue> {
    let mut cues: Vec<Cue> = doc_view::items(doc)
        .into_iter()
        .filter(|(_, item)| lane.is_none_or(|lane| item.lane == lane))
        .filter_map(|(_, item)| {
            let title = doc_view::title(item)?;
            Some(Cue {
                start: item.start,
                end: doc_view::end(item),
                text: title.content.clone(),
            })
        })
        .collect();
    cues.sort_by_key(|cue| (cue.start, cue.end));
    cues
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
        .filter(|(lane, _)| doc_view::lane(doc, *lane).is_some_and(|lane| lane.captions.is_some()))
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

    use concat_doc::{TICKS_PER_SECOND, Tick};
    const TICKS_PER_MS: i64 = TICKS_PER_SECOND / 1000;

    fn caption_track() -> (doc_view::bench::Bench, LaneId) {
        use concat_doc::commands::{Command, Cue};
        let mut bench = doc_view::bench::Bench::new();
        let added = bench.apply(&Command::PlaceCaptions {
            lane: None,
            look: Default::default(),
            cues: ["A  \n\nB", "你好🙂"]
                .into_iter()
                .enumerate()
                .map(|(i, words)| Cue {
                    start: Tick::new(i as i64 * TICKS_PER_SECOND + TICKS_PER_MS / 3),
                    len: concat_doc::TickLen::try_from(TICKS_PER_SECOND).unwrap(),
                    words: words.into(),
                    times: Vec::new(),
                    heard: None,
                })
                .collect(),
        });
        (bench, added.created.unwrap().typed().unwrap())
    }

    #[test]
    fn corrections_keep_the_original_clips_times_and_styled_words() {
        use concat_doc::commands::{Command, RunStyle};
        let (mut bench, lane) = caption_track();
        let ids: Vec<_> = doc_view::on_lane(bench.doc(), lane)
            .map(|(id, _)| id)
            .collect();
        bench.apply(&Command::StyleTextRange {
            item: ids[1],
            start: 2,
            end: 3,
            style: RunStyle {
                underline: Some(true),
                ..Default::default()
            },
        });
        let before = bench.document.clone();
        let exported = write(&title_cues(&before, Some(lane)));
        assert_eq!(correction(&before, lane, &exported), Ok(None));
        let corrected = exported.replace("你好🙂", "你好世界🙂");
        bench.apply(&correction(&before, lane, &corrected).unwrap().unwrap());
        assert_eq!(before.lanes.len(), bench.doc().lanes.len());
        assert_eq!(before.items.len(), bench.doc().items.len());
        assert_eq!(
            doc_view::item(&before, ids[0]),
            doc_view::item(bench.doc(), ids[0])
        );
        let original = doc_view::item(&before, ids[1]).unwrap();
        let edited = doc_view::item(bench.doc(), ids[1]).unwrap();
        assert_eq!(
            (edited.lane, edited.start, edited.len),
            (lane, original.start, original.len)
        );
        let title = doc_view::title(edited).unwrap();
        assert_eq!(title.content, "你好世界🙂");
        assert_eq!(
            (
                title.runs[0].start,
                title.runs[0].end,
                title.runs[0].underline
            ),
            (4, 5, Some(true))
        );
        assert_eq!(write(&title_cues(bench.doc(), Some(lane))), corrected);
    }

    #[test]
    fn a_correction_requires_every_interval_once_on_the_selected_caption_lane() {
        let (bench, lane) = caption_track();
        let doc = bench.doc();
        let original = write(&title_cues(doc, Some(lane)));
        let (a, b) = original.trim_end().split_once("\n\n").unwrap();
        assert_eq!(correction(doc, lane, &format!("{b}\n\n{a}")), Ok(None));
        let edited = format!("{b}\n\n{a}")
            .replace("你好🙂", "🙂")
            .replace("A  ", "Edited");
        assert!(
            matches!(correction(doc, lane, &edited), Ok(Some(Command::Batch { commands })) if commands.len() == 2)
        );
        for mismatch in [
            a.to_owned(),
            original.replace("00:00:02,000", "00:00:02,001"),
            format!("{a}\n\n{a}"),
        ] {
            assert_eq!(
                correction(doc, lane, &mismatch),
                Err(CorrectionError::TimingMismatch)
            );
        }
        for invalid in [
            "".into(),
            format!("{original}bad block"),
            original.replace("你好🙂", ""),
            original.replace("00:00:02,000", "00:00:02,000garbage"),
            original.replace("00:00:02,000", "00:00:62,000"),
            original.replace("00:00:02,000", "00:60:02,000"),
            original.replace("\n\n2\n", "\n2\n"),
        ] {
            assert_eq!(
                correction(doc, lane, &invalid),
                Err(CorrectionError::InvalidFile)
            );
        }
        assert_eq!(
            correction(doc, bench.main_lane(), &original),
            Err(CorrectionError::NotCaptionLane)
        );
    }

    #[test]
    fn an_exported_empty_title_and_a_literal_timing_line_round_trip() {
        let (mut bench, lane) = caption_track();
        let updates: Vec<_> = doc_view::on_lane(bench.doc(), lane)
            .zip(["", "00:00:04,000 --> 00:00:05,000"])
            .map(|((item, clip), text)| {
                let mut title = doc_view::title(clip).unwrap().clone();
                title.content = text.into();
                Command::UpdateClip {
                    item,
                    patch: ItemPatch {
                        title: Some(title),
                        ..Default::default()
                    },
                }
            })
            .collect();
        bench.apply(&Command::Batch { commands: updates });
        let file = write(&title_cues(bench.doc(), Some(lane)));
        assert_eq!(correction(bench.doc(), lane, &file), Ok(None));
    }

    #[test]
    fn two_corrections_around_styled_words_keep_the_style_on_those_words() {
        use concat_doc::model::{TextRun, Title};
        let (mut bench, lane) = caption_track();
        let item = doc_view::on_lane(bench.doc(), lane).next().unwrap().0;
        let words = "Th 中🙂文 railwy staion";
        let title = Title {
            content: words.into(),
            runs: vec![TextRun {
                start: 3,
                end: 6,
                underline: Some(true),
                ..Default::default()
            }],
            ..Default::default()
        };
        bench.apply(&Command::UpdateClip {
            item,
            patch: ItemPatch {
                title: Some(title),
                ..Default::default()
            },
        });
        let file = write(&title_cues(bench.doc(), Some(lane)))
            .replace(words, "The 中🙂文 railway station");
        bench.apply(&correction(bench.doc(), lane, &file).unwrap().unwrap());
        let title = doc_view::title(doc_view::item(bench.doc(), item).unwrap()).unwrap();
        assert_eq!(title.runs.len(), 1);
        assert_eq!((title.runs[0].start, title.runs[0].end), (4, 7));
        assert_eq!(title.runs[0].underline, Some(true));
    }

    #[test]
    fn corrected_or_ambiguous_styled_words_follow_the_regular_text_edit() {
        use concat_doc::model::TextRun;
        let source = Title {
            content: "a station".into(),
            runs: vec![TextRun {
                start: 2,
                end: 9,
                italic: Some(true),
                ..Default::default()
            }],
            ..Default::default()
        };
        for (words, expected) in [
            ("a stations", (2, 10)),
            ("a stazione", (2, 10)),
            ("A station station!", (0, 18)),
        ] {
            let result = corrected_title(&source, words.into()).unwrap();
            assert_eq!(
                (result.runs[0].start, result.runs[0].end),
                expected,
                "{words}"
            );
        }
    }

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
}

#[cfg(test)]
mod timed_tests;
