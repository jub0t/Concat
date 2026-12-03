// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! SubRip subtitles: the `.srt` files the Captions panel reads and writes.
//!
//! A file is a list of blocks parted by blank lines. Each block is a
//! counter, a timing line - `00:01:02,345 --> 00:01:04,000`, hours,
//! minutes, seconds and milliseconds - and the words, one or more lines.
//! Reading is lenient, as players are: a missing counter, a full stop for
//! the comma, a byte-order mark, Windows line ends and whatever follows
//! the end time on its line are all taken. A block with no timing line is
//! passed over.
//!
//! Times are kept in ticks; a millisecond is a whole number of them, so a
//! file read and written again keeps every time it had.

use std::collections::BTreeMap;

use concat_doc::commands::{Command, ItemPatch};
use concat_doc::model::{LaneId, Model, TextRun, Title};
use concat_doc::{TICKS_PER_SECOND, Tick};

use crate::doc_view::{self, Kind};

/// Ticks in a millisecond.
const TICKS_PER_MS: i64 = TICKS_PER_SECOND / 1000;

/// One subtitle: when it comes up and goes, and its words, a line break
/// between each of its lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: Tick,
    pub end: Tick,
    pub text: String,
}

/// Every cue in a file's text, in the file's order. Text with no timing
/// line in it has no cues.
pub fn parse(text: &str) -> Vec<Cue> {
    blocks(text)
        .filter_map(|block| cue(&block, Read::Import))
        .collect()
}

/// Non-empty blocks, including any that do not form a cue. An import
/// skips such blocks; a correction must account for the whole file.
fn blocks(text: &str) -> impl Iterator<Item = Vec<&str>> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    std::iter::from_fn(move || {
        let mut block = vec![lines.find(|line| !line.trim().is_empty())?];
        block.extend(lines.by_ref().take_while(|line| !line.trim().is_empty()));
        Some(block)
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Read {
    Import,
    Correction,
}

fn cue(block: &[&str], mode: Read) -> Option<Cue> {
    let mut lines = block.iter().copied();
    let (start, end) = match mode {
        Read::Import => lines.find_map(|line| timing(line, mode))?,
        Read::Correction => {
            let first = lines.next()?;
            let counter = first.trim().bytes().all(|b| b.is_ascii_digit());
            timing(if counter { lines.next()? } else { first }, mode)?
        }
    };
    let text = lines.map(str::trim_end).collect::<Vec<_>>().join("\n");
    Some(Cue { start, end, text })
}

/// The two times of a timing line, if it is one.
fn timing(line: &str, mode: Read) -> Option<(Tick, Tick)> {
    let (from, rest) = line.split_once("-->")?;
    let to = rest.split_whitespace().next()?;
    Some((time(from.trim(), mode)?, time(to, mode)?))
}

/// `HH:MM:SS,mmm` - or with a full stop - as a tick. The hours may be
/// any number of digits, and the fraction fewer than three.
fn time(text: &str, mode: Read) -> Option<Tick> {
    let (clock, fraction) = text.split_once([',', '.']).unwrap_or((text, "0"));
    let mut parts = clock.split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let number = |digits: &str| -> Option<i64> {
        (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
            .then(|| digits.parse().ok())
            .flatten()
    };
    let (hours, minutes, seconds) = (number(hours)?, number(minutes)?, number(seconds)?);
    if mode == Read::Correction && (minutes >= 60 || seconds >= 60 || fraction.len() > 3) {
        return None;
    }
    let fraction = fraction.get(..fraction.len().min(3))?;
    let millis = number(fraction)? * 10_i64.pow(3 - fraction.len() as u32);
    let seconds = hours
        .checked_mul(60)?
        .checked_add(minutes)?
        .checked_mul(60)?
        .checked_add(seconds)?;
    let total = seconds.checked_mul(1000)?.checked_add(millis)?;
    Some(Tick::new(total.checked_mul(TICKS_PER_MS)?))
}

fn millis(t: Tick) -> i64 {
    let ticks = t.get().max(0);
    ticks / TICKS_PER_MS + i64::from(ticks % TICKS_PER_MS >= TICKS_PER_MS / 2)
}

/// A tick as `HH:MM:SS,mmm`, to the nearest millisecond; before zero is
/// zero.
fn clock(t: Tick) -> String {
    let millis = millis(t);
    let (seconds, millis) = (millis / 1000, millis % 1000);
    format!(
        "{:02}:{:02}:{:02},{millis:03}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Cues as a SubRip file, numbered from one. A blank line inside a cue's
/// words would end it early in any reader, so it is left out.
pub fn write(cues: &[Cue]) -> String {
    let mut out = String::new();
    for (index, cue) in cues.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n",
            index + 1,
            clock(cue.start),
            clock(cue.end)
        ));
        for line in cue.text.lines().filter(|line| !line.trim().is_empty()) {
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CorrectionError {
    NotCaptionLane,
    InvalidFile,
    TimingMismatch,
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
    for block in blocks(text) {
        let cue = cue(&block, Read::Correction).ok_or(InvalidFile)?;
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
        if words.trim().is_empty()
            || words
                .lines()
                .any(|line| timing(line, Read::Import).is_some())
        {
            return Err(InvalidFile);
        }
        let title = corrected_title(title, words);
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
fn corrected_title(source: &Title, words: String) -> Title {
    let mut title = source.clone();
    if !title.runs.is_empty() {
        crate::studio::map_word_runs(&mut title, &words, None);
        keep_intact_runs(source, &words, &mut title.runs);
        title.runs = crate::presets::tidy_runs(title.runs, &words);
    }
    title.content = words;
    title
}

fn keep_intact_runs(source: &Title, words: &str, mapped: &mut [TextRun]) {
    // Bound the scans for phrases on unusually long or densely styled cues.
    let bytes = source.content.len().saturating_add(words.len());
    if bytes.saturating_mul(mapped.len()) > 1024 * 1024 {
        return;
    }
    let mut anchors = Vec::new();
    for (i, (old, run)) in source.runs.iter().zip(mapped.iter()).enumerate() {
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

    fn ms(millis: i64) -> Tick {
        Tick::new(millis * TICKS_PER_MS)
    }

    #[test]
    fn a_file_reads_as_its_cues() {
        let cues = parse(
            "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\nthere\r\n\r\n\
             2\r\n00:01:02.05 --> 00:01:03,000 X1:10 X2:20\r\nAgain\r\n",
        );
        assert_eq!(
            cues,
            vec![
                Cue {
                    start: ms(1000),
                    end: ms(2500),
                    text: "Hello\nthere".into(),
                },
                Cue {
                    start: ms(62_050),
                    end: ms(63_000),
                    text: "Again".into(),
                },
            ]
        );
    }

    #[test]
    fn what_is_written_reads_back_the_same() {
        let cues = vec![
            Cue {
                start: ms(1000),
                end: ms(1100),
                text: "Olá\nAção".into(),
            },
            Cue {
                start: ms(3_725_000),
                end: ms(3_726_001),
                text: "Fim".into(),
            },
        ];
        let text = write(&cues);
        assert!(text.starts_with("1\n00:00:01,000 --> 00:00:01,100\nOlá\nAção\n\n2\n01:02:05,000"));
        assert_eq!(parse(&text), cues);
    }

    #[test]
    fn a_blank_line_inside_words_is_not_written_and_junk_has_no_cues() {
        let cue = Cue {
            start: ms(0),
            end: ms(1000),
            text: "One\n\nTwo".into(),
        };
        assert_eq!(parse(&write(&[cue]))[0].text, "One\nTwo");
        assert!(parse("not subtitles at all\n\nreally").is_empty());
        assert!(parse("").is_empty());
        assert!(parse("1\n00:00:xx,000 --> 00:00:01,000\nNo\n").is_empty());
    }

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
            let result = corrected_title(&source, words.into());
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
