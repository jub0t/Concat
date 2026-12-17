// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

use super::{correction, title_cues, write};
use crate::doc_view::{self, bench::Bench};
use concat_doc::commands::{Command, Cue, RunStyle, run};
use concat_doc::model::{CaptionLook, ItemId, LaneId, MediaKind, TimedWord, WordLook, WordLooks};
use concat_doc::{Budget, Entry, History, Origin};

/// Use separated time ranges so a shifted or fabricated word can be seen.
fn cue(at: f64, text: &str, spans: &[(u32, u32)], heard: Option<ItemId>) -> Cue {
    Cue {
        start: doc_view::tick(at),
        len: doc_view::len(2.0),
        words: text.into(),
        times: spans
            .iter()
            .enumerate()
            .map(|(i, &(from, to))| TimedWord {
                start: i as f64 * 0.45 + 0.05,
                end: i as f64 * 0.45 + 0.36,
                from,
                to,
                keyword: false,
            })
            .collect(),
        heard,
    }
}

fn track(bench: &mut Bench, cues: Vec<Cue>) -> LaneId {
    let mut look = CaptionLook::default();
    look.title.word_looks = Some(Box::new(WordLooks {
        spoken: WordLook {
            scale: Some(1.2),
            ..Default::default()
        },
        ..Default::default()
    }));
    bench
        .apply(&Command::PlaceCaptions {
            lane: None,
            look,
            cues,
        })
        .created
        .unwrap()
        .typed()
        .unwrap()
}

#[test]
fn proofread_cues_keep_spoken_words_styles_and_their_source_clip() {
    let mut bench = Bench::new();
    let media = bench.add_media("voice.mp4", MediaKind::Video, 12.0);
    let clip = bench.add_clip(media, bench.main_lane(), 0.0);
    let mut english = cue(
        1.0,
        "teh staton opend",
        &[(0, 3), (4, 10), (11, 16)],
        Some(clip),
    );
    english.times[1].keyword = true;
    let chinese = cue(3.0, "早上出发", &[(0, 2), (2, 4)], Some(clip));
    let other = track(&mut bench, vec![english.clone()]);
    let lane = track(&mut bench, vec![english.clone(), chinese.clone()]);
    let ids: Vec<_> = doc_view::on_lane(bench.doc(), lane)
        .map(|(id, _)| id)
        .collect();
    bench.apply(&Command::StyleTextRange {
        item: ids[0],
        start: 4,
        end: 10,
        style: RunStyle {
            underline: Some(true),
            ..Default::default()
        },
    });
    let before = bench.document;
    let export = write(&title_cues(&before, Some(lane)));
    let proofread = export
        .replace("teh staton opend", "the station opened")
        .replace("早上出发", "早上再出发");
    let command = correction(&before, lane, &proofread).unwrap().unwrap();
    let commit = run(&before, &command, Origin(0)).unwrap().commit.unwrap();
    let mut history: History<_, _, ()> = History::new(before.clone(), Budget::default());
    history
        .record(commit, Entry::new(vec![command], (), ()))
        .unwrap();
    let doc = history.current();
    assert_eq!(doc.items.len(), before.items.len());
    assert_eq!(doc.lanes, before.lanes);
    let other_cue = doc_view::on_lane(&before, other).next().unwrap().0;
    assert_eq!(
        doc_view::item(doc, other_cue),
        doc_view::item(&before, other_cue)
    );
    assert_eq!(write(&title_cues(doc, Some(lane))), proofread);
    assert_eq!(correction(doc, lane, &proofread), Ok(None));

    for (id, times, spans) in [
        (ids[0], english.times, vec![(0, 3), (4, 11), (12, 18)]),
        (ids[1], chinese.times, vec![(0, 2), (3, 5)]),
    ] {
        let (old, new) = (
            doc_view::item(&before, id).unwrap(),
            doc_view::item(doc, id).unwrap(),
        );
        assert_eq!(new.heard.unwrap().clip, clip);
        assert_eq!(
            (new.start, new.len, new.offset, new.heard),
            (old.start, old.len, old.offset, old.heard)
        );
        let title = doc_view::title(new).unwrap();
        let wanted: Vec<_> = times
            .into_iter()
            .zip(spans)
            .map(|(w, (from, to))| TimedWord { from, to, ..w })
            .collect();
        assert_eq!(title.words, wanted);
        assert_eq!(title.word_looks, doc_view::title(old).unwrap().word_looks);
    }
    let title = doc_view::title(doc_view::item(doc, ids[0]).unwrap()).unwrap();
    assert_eq!(title.runs.len(), 1);
    let run = &title.runs[0];
    assert_eq!((run.start, run.end, run.underline), (4, 11, Some(true)));
    assert_eq!(history.undo_len(), 1);
    history.undo().unwrap();
    assert_eq!(history.current().items, before.items);
    assert_eq!(history.current().lanes, before.lanes);
}

#[test]
fn inserted_words_have_no_time_and_deleted_words_lose_theirs() {
    let mut bench = Bench::new();
    let original = cue(
        0.0,
        "we really go home",
        &[(0, 2), (3, 9), (10, 12), (13, 17)],
        None,
    );
    let lane = track(&mut bench, vec![original.clone()]);
    let id = doc_view::on_lane(bench.doc(), lane).next().unwrap().0;
    bench.apply(&Command::StyleTextRange {
        item: id,
        start: 3,
        end: 9,
        style: RunStyle {
            underline: Some(true),
            ..Default::default()
        },
    });
    let before = bench.document;
    let export = write(&title_cues(&before, Some(lane)));
    // The number of words can stay the same even as one is deleted and another inserted.
    for (replacement, home) in [("go straight back", 20), ("go back", 11)] {
        let mut bench = Bench {
            document: before.clone(),
        };
        let corrected = export.replace("really go", replacement);
        bench.apply(&correction(bench.doc(), lane, &corrected).unwrap().unwrap());
        let title = doc_view::title(doc_view::item(bench.doc(), id).unwrap()).unwrap();
        let expected = [(0, 0, 2), (2, 3, 5), (3, home, home + 4)].map(|(i, from, to)| TimedWord {
            from,
            to,
            ..original.times[i]
        });
        assert_eq!(title.words, expected);
        assert!(
            title.runs.is_empty(),
            "only the deleted word was underlined"
        );
    }
}

#[test]
fn one_unrecognisable_timed_cue_refuses_the_whole_correction() {
    let mut bench = Bench::new();
    let correctable = cue(0.0, "teh river", &[(0, 3), (4, 9)], None);
    let unrelated = cue(2.0, "turn here", &[(0, 4), (5, 9)], None);
    let start = unrelated.start;
    let lane = track(&mut bench, vec![correctable, unrelated]);
    let export = write(&title_cues(bench.doc(), Some(lane)));
    let proofread = export.replace("teh", "the");
    assert!(correction(bench.doc(), lane, &proofread).unwrap().is_some());
    let changed = proofread.replace("turn here", "an entirely different sentence");
    assert_eq!(
        correction(bench.doc(), lane, &changed),
        Err(super::CorrectionError::WordTimingMismatch(start))
    );
    assert_eq!(write(&title_cues(bench.doc(), Some(lane))), export);
}

#[test]
fn repeated_words_and_asr_ranges_that_exclude_punctuation_keep_only_identifiable_times() {
    for (old, old_spans, new, retained) in [
        (
            "go go home",
            vec![(0, 2), (3, 5), (6, 10)],
            "please go go home",
            vec![(0, 7, 9), (1, 10, 12), (2, 13, 17)],
        ),
        (
            "go go",
            vec![(0, 2), (3, 5)],
            "please go go",
            vec![(0, 7, 9), (1, 10, 12)],
        ),
        (
            "go go home",
            vec![(0, 2), (3, 5), (6, 10)],
            "go home",
            vec![(2, 3, 7)],
        ),
        (
            "staton now.",
            vec![(0, 6), (7, 10)],
            "station now.",
            vec![(0, 0, 7), (1, 8, 11)],
        ),
    ] {
        let mut bench = Bench::new();
        let cue = cue(0.0, old, &old_spans, None);
        let expected: Vec<_> = retained
            .into_iter()
            .map(|(i, from, to)| TimedWord {
                from,
                to,
                ..cue.times[i]
            })
            .collect();
        let lane = track(&mut bench, vec![cue]);
        let id = doc_view::on_lane(bench.doc(), lane).next().unwrap().0;
        let corrected = write(&title_cues(bench.doc(), Some(lane))).replace(old, new);
        bench.apply(&correction(bench.doc(), lane, &corrected).unwrap().unwrap());
        let title = doc_view::title(doc_view::item(bench.doc(), id).unwrap()).unwrap();
        assert_eq!(title.words, expected, "{old} -> {new}");
    }
}
