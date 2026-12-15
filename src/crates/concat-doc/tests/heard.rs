// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Captions heard in a clip stay with the moments they were heard as the
//! clip is moved, trimmed, re-timed, split, rippled and taken away; one
//! moved by hand stays where it is put. Each edit is one step, and undo
//! gives back the document before it exactly.

use concat_doc::commands::{
    Applied, ClipMove, Command, Cue, Edge, ItemPatch, run, speed_from_decimal,
};
use concat_doc::file;
use concat_doc::model::{
    CaptionLook, Content, Item, ItemId, LaneId, Media, MediaId, MediaKind, Model, Size, SpeedPoint,
    TimedWord,
};
use concat_doc::{
    Budget, Document, Entry as Step, History, Origin, TICKS_PER_SECOND, Tick, TickDur, TickLen,
    TypedId,
};

type Hist = History<Model, Command, ()>;

fn secs(s: f64) -> Tick {
    Tick::new((s * TICKS_PER_SECOND as f64).round() as i64)
}

fn dur(s: f64) -> TickDur {
    TickDur::new((s * TICKS_PER_SECOND as f64).round() as i64)
}

fn len(s: f64) -> TickLen {
    TickLen::new((s * TICKS_PER_SECOND as f64).round() as i64).unwrap()
}

fn seconds(t: Tick) -> f64 {
    t.get() as f64 / TICKS_PER_SECOND as f64
}

/// Runs a command as one step, and checks that undo gives back the
/// document before it and redo the one after.
fn exec(h: &mut Hist, command: Command) -> Applied {
    let before = h.current().clone();
    let outcome = run(&before, &command, Origin(0)).unwrap_or_else(|e| panic!("refused: {e}"));
    let Some(commit) = outcome.commit else {
        return outcome.applied;
    };
    let after = commit.document().clone();
    h.record(commit, Step::new(vec![command], (), ())).unwrap();
    let undone = h.undo().unwrap();
    assert_eq!(undone.document.items, before.items, "undo gives it back");
    let redone = h.redo().unwrap();
    assert_eq!(redone.document.items, after.items, "redo makes it again");
    outcome.applied
}

fn m(h: &Hist) -> &Model {
    h.current().tables()
}

fn item(h: &Hist, id: ItemId) -> Item {
    (**m(h).items.get(id).unwrap()).clone()
}

fn created<I: TypedId>(applied: &Applied) -> I {
    applied.created.unwrap().typed().unwrap()
}

/// A project with ten seconds of video in its bin.
fn bare() -> (Hist, MediaId) {
    let mut h = History::new(Document::new(), Budget::default());
    exec(&mut h, Command::AddTimeline);
    let media = created(&exec(
        &mut h,
        Command::AddMedia {
            media: Media {
                path: "talk.mp4".into(),
                name: "talk.mp4".into(),
                kind: MediaKind::Video,
                length: Some(len(10.0)),
                size: Size::new(1920, 1080),
                has_sound: true,
                ..Media::default()
            },
        },
    ));
    (h, media)
}

fn clip_at(h: &mut Hist, media: MediaId, start: f64) -> ItemId {
    created(&exec(
        h,
        Command::AddClipAtFirstFree {
            media,
            start: secs(start),
        },
    ))
}

/// The video placed at two seconds.
fn project() -> (Hist, MediaId, ItemId) {
    let (mut h, media) = bare();
    let clip = clip_at(&mut h, media, 2.0);
    (h, media, clip)
}

/// A cue of two words, heard in `clip` or in nothing.
fn cue(start: f64, end: f64, words: &str, clip: Option<ItemId>) -> Cue {
    let half = (end - start) / 2.0;
    let gap = words.find(' ').unwrap_or(words.len()) as u32;
    Cue {
        start: secs(start),
        len: len(end - start),
        words: words.into(),
        times: vec![
            TimedWord {
                start: 0.0,
                end: half * 0.8,
                from: 0,
                to: gap,
                keyword: false,
            },
            TimedWord {
                start: half,
                end: half * 1.8,
                from: gap + 1,
                to: words.chars().count() as u32,
                keyword: false,
            },
        ],
        heard: clip,
    }
}

/// Captions heard in the clip at 2-3, 3-4, 5-6 and 9-10 s, on a lane of
/// their own.
fn captioned() -> (Hist, ItemId, LaneId) {
    let (mut h, _, clip) = project();
    let lane = created(&exec(
        &mut h,
        Command::PlaceCaptions {
            cues: vec![
                cue(2.0, 3.0, "one two", Some(clip)),
                cue(3.0, 4.0, "three four", Some(clip)),
                cue(5.0, 6.0, "five six", Some(clip)),
                cue(9.0, 10.0, "nine ten", Some(clip)),
            ],
            look: CaptionLook::default(),
            lane: None,
        },
    ));
    (h, clip, lane)
}

/// A caption as the tests read it: where it is on the timeline, in
/// seconds rounded to a millisecond, what it says, and the clip it is
/// heard in.
#[derive(Debug, PartialEq)]
struct Seen {
    start: f64,
    end: f64,
    text: String,
    heard: Option<ItemId>,
}

fn ms(s: f64) -> f64 {
    (s * 1000.0).round() / 1000.0
}

fn captions(h: &Hist, lane: LaneId) -> Vec<Seen> {
    m(h).items
        .index()
        .on_lane(lane)
        .map(|(id, _, _)| {
            let caption = item(h, id);
            let Content::Title(title) = &caption.content else {
                panic!("a caption is a title")
            };
            Seen {
                start: ms(seconds(caption.start)),
                end: ms(seconds(caption.start + caption.len)),
                text: title.content.clone(),
                heard: caption.heard.map(|heard| heard.clip),
            }
        })
        .collect()
}

fn seen(start: f64, end: f64, text: &str, heard: Option<ItemId>) -> Seen {
    Seen {
        start,
        end,
        text: text.into(),
        heard,
    }
}

/// The caption on a lane that says `text`.
fn saying(h: &Hist, lane: LaneId, text: &str) -> (ItemId, Item) {
    m(h).items
        .index()
        .on_lane(lane)
        .map(|(id, _, _)| (id, item(h, id)))
        .find(|(_, caption)| matches!(&caption.content, Content::Title(t) if t.content == text))
        .unwrap_or_else(|| panic!("no caption says {text:?}"))
}

fn words(caption: &Item) -> Vec<(f64, f64)> {
    let Content::Title(title) = &caption.content else {
        panic!("a caption is a title")
    };
    title
        .words
        .iter()
        .map(|w| (ms(w.start), ms(w.end)))
        .collect()
}

fn move_to(h: &mut Hist, id: ItemId, start: f64) {
    exec(
        h,
        Command::MoveClips {
            moves: vec![ClipMove {
                item: id,
                start: secs(start),
                lane: None,
            }],
        },
    );
}

fn trim(h: &mut Hist, id: ItemId, edge: Edge, by: f64) {
    exec(
        h,
        Command::TrimClip {
            item: id,
            edge,
            delta: dur(by),
            ripple: false,
        },
    );
}

#[test]
fn captions_placed_from_a_clip_are_heard_in_it_and_others_in_nothing() {
    let (mut h, clip, lane) = captioned();
    assert!(captions(&h, lane).iter().all(|c| c.heard == Some(clip)));
    // From a script, and past the clip's window: heard in nothing.
    let other = created(&exec(
        &mut h,
        Command::PlaceCaptions {
            cues: vec![
                cue(2.0, 3.0, "a script", None),
                cue(11.5, 12.5, "past it", Some(clip)),
            ],
            look: CaptionLook::default(),
            lane: None,
        },
    ));
    assert_eq!(
        captions(&h, other),
        [
            seen(2.0, 3.0, "a script", None),
            seen(11.5, 12.5, "past it", None),
        ]
    );
}

#[test]
fn moving_the_clip_moves_its_captions() {
    let (mut h, clip, lane) = captioned();
    let (_, before) = saying(&h, lane, "one two");
    move_to(&mut h, clip, 4.5);
    assert_eq!(
        captions(&h, lane),
        [
            seen(4.5, 5.5, "one two", Some(clip)),
            seen(5.5, 6.5, "three four", Some(clip)),
            seen(7.5, 8.5, "five six", Some(clip)),
            seen(11.5, 12.5, "nine ten", Some(clip)),
        ]
    );
    let (_, after) = saying(&h, lane, "one two");
    assert_eq!(words(&after), words(&before), "words move with it");
}

#[test]
fn a_trim_hides_what_it_cuts_away_and_cuts_what_it_cuts_through() {
    let (mut h, clip, lane) = captioned();
    let (_, whole) = saying(&h, lane, "three four");
    trim(&mut h, clip, Edge::Head, 1.5);
    assert_eq!(
        captions(&h, lane),
        [
            seen(3.5, 4.0, "three four", Some(clip)),
            seen(5.0, 6.0, "five six", Some(clip)),
            seen(9.0, 10.0, "nine ten", Some(clip)),
        ]
    );
    // The one cut through shows the rest of its words, timed as before.
    let (_, cut) = saying(&h, lane, "three four");
    assert_eq!(cut.offset, secs(0.5));
    assert_eq!(words(&cut), words(&whole));
    // The one cut away is kept in the clip.
    let held = item(&h, clip).unheard;
    assert_eq!(held.len(), 1);
    trim(&mut h, clip, Edge::Tail, -3.0);
    assert_eq!(captions(&h, lane).len(), 2);
    assert_eq!(item(&h, clip).unheard.len(), 2);
    // Trimmed back out, every caption is back as it was.
    trim(&mut h, clip, Edge::Head, -1.5);
    trim(&mut h, clip, Edge::Tail, 3.0);
    assert_eq!(
        captions(&h, lane),
        [
            seen(2.0, 3.0, "one two", Some(clip)),
            seen(3.0, 4.0, "three four", Some(clip)),
            seen(5.0, 6.0, "five six", Some(clip)),
            seen(9.0, 10.0, "nine ten", Some(clip)),
        ]
    );
    assert!(item(&h, clip).unheard.is_empty());
    let (_, back) = saying(&h, lane, "three four");
    assert_eq!(back.offset, Tick::ZERO);
}

#[test]
fn a_speed_change_times_the_captions_and_their_words_again() {
    let (mut h, clip, lane) = captioned();
    exec(
        &mut h,
        Command::SetClipSpeed {
            item: clip,
            speed: speed_from_decimal(2.0).unwrap(),
            ripple: false,
        },
    );
    assert_eq!(
        captions(&h, lane),
        [
            seen(2.0, 2.5, "one two", Some(clip)),
            seen(2.5, 3.0, "three four", Some(clip)),
            seen(3.5, 4.0, "five six", Some(clip)),
            seen(5.5, 6.0, "nine ten", Some(clip)),
        ]
    );
    let (_, fast) = saying(&h, lane, "one two");
    assert_eq!(words(&fast), [(0.0, 0.2), (0.25, 0.45)]);
}

#[test]
fn a_drawn_speed_keeps_each_caption_on_its_moments() {
    let (mut h, clip, lane) = captioned();
    let point = |at: f64, speed: f64| SpeedPoint {
        at,
        speed,
        slope: None,
    };
    exec(
        &mut h,
        Command::SetClipSpeedCurve {
            item: clip,
            curve: Some(vec![point(0.0, 0.5), point(0.5, 2.0), point(1.0, 1.0)]),
            ripple: false,
        },
    );
    let clip_now = item(&h, clip);
    let Content::Media(cut) = &clip_now.content else {
        panic!("a cut")
    };
    let mut last_end = clip_now.start;
    for (id, _, _) in m(&h).items.index().on_lane(lane) {
        let caption = item(&h, id);
        let heard = caption.heard.expect("still heard");
        // Its first moment is where the clip now plays it.
        let content = clip_now.offset + (caption.start - clip_now.start);
        let source = cut.time.source_of(content).unwrap();
        let off = (source.get() - heard.from.get()).abs();
        assert!(off < TICKS_PER_SECOND / 100, "{off} ticks off");
        assert!(caption.start >= last_end, "in order, apart");
        last_end = caption.start + caption.len;
    }
    assert!(last_end <= clip_now.start + clip_now.len);
}

#[test]
fn a_split_gives_each_caption_to_the_half_that_plays_its_middle() {
    let (mut h, clip, lane) = captioned();
    // One that the cut goes through, more of it after.
    exec(
        &mut h,
        Command::PlaceCaptions {
            cues: vec![cue(4.2, 5.0, "across it", Some(clip))],
            look: CaptionLook::default(),
            lane: Some(lane),
        },
    );
    // And one kept hidden past the tail.
    trim(&mut h, clip, Edge::Tail, -3.0);
    let tail: ItemId = created(&exec(
        &mut h,
        Command::SplitClips {
            items: vec![clip],
            at: secs(4.5),
        },
    ));
    assert_eq!(
        captions(&h, lane),
        [
            seen(2.0, 3.0, "one two", Some(clip)),
            seen(3.0, 4.0, "three four", Some(clip)),
            seen(4.2, 5.0, "across it", Some(tail)),
            seen(5.0, 6.0, "five six", Some(tail)),
        ]
    );
    assert!(item(&h, clip).unheard.is_empty());
    assert_eq!(item(&h, tail).unheard.len(), 1);
    // The tail's own captions go where it goes.
    move_to(&mut h, tail, 6.5);
    assert_eq!(
        captions(&h, lane),
        [
            seen(2.0, 3.0, "one two", Some(clip)),
            seen(3.0, 4.0, "three four", Some(clip)),
            seen(6.5, 7.0, "across it", Some(tail)),
            seen(7.0, 8.0, "five six", Some(tail)),
        ]
    );
    // And the hidden one comes back from the tail.
    trim(&mut h, tail, Edge::Tail, 3.0);
    assert_eq!(
        captions(&h, lane).last().unwrap(),
        &seen(11.0, 12.0, "nine ten", Some(tail))
    );
}

#[test]
fn taking_the_clip_away_takes_its_captions_in_the_same_step() {
    let (mut h, clip, lane) = captioned();
    trim(&mut h, clip, Edge::Head, 1.5);
    let before = h.current().clone();
    exec(
        &mut h,
        Command::RemoveClips {
            items: vec![clip],
            ripple: false,
        },
    );
    assert!(captions(&h, lane).is_empty());
    h.undo().unwrap();
    assert_eq!(h.current().items, before.items, "one undo brings all back");
}

#[test]
fn a_ripple_carries_the_captions_with_their_clip() {
    let (mut h, media) = bare();
    let first = clip_at(&mut h, media, 0.0);
    trim(&mut h, first, Edge::Tail, -8.0);
    let clip = clip_at(&mut h, media, 2.0);
    assert_eq!(item(&h, clip).lane, item(&h, first).lane);
    let lane = created(&exec(
        &mut h,
        Command::PlaceCaptions {
            cues: vec![cue(3.0, 4.0, "three four", Some(clip))],
            look: CaptionLook::default(),
            lane: None,
        },
    ));
    exec(
        &mut h,
        Command::RemoveClips {
            items: vec![first],
            ripple: true,
        },
    );
    assert_eq!(item(&h, clip).start, Tick::ZERO);
    assert_eq!(
        captions(&h, lane),
        [seen(1.0, 2.0, "three four", Some(clip))]
    );
}

#[test]
fn editing_the_words_keeps_the_caption_heard() {
    let (mut h, clip, lane) = captioned();
    let (id, caption) = saying(&h, lane, "one two");
    let Content::Title(mut title) = caption.content else {
        panic!("a title")
    };
    title.content = "one more".into();
    exec(
        &mut h,
        Command::UpdateClip {
            item: id,
            patch: ItemPatch {
                title: Some(title),
                ..ItemPatch::default()
            },
        },
    );
    assert_eq!(item(&h, id).heard.map(|h| h.clip), Some(clip));
    move_to(&mut h, clip, 3.0);
    assert_eq!(
        captions(&h, lane)[0],
        seen(3.0, 4.0, "one more", Some(clip))
    );
}

#[test]
fn a_caption_moved_or_trimmed_by_hand_is_heard_in_nothing() {
    let (mut h, clip, lane) = captioned();
    let (moved, _) = saying(&h, lane, "five six");
    move_to(&mut h, moved, 6.5);
    let (trimmed, _) = saying(&h, lane, "nine ten");
    trim(&mut h, trimmed, Edge::Tail, -0.5);
    assert_eq!(item(&h, moved).heard, None);
    assert_eq!(item(&h, trimmed).heard, None);
    // The clip moves on without them.
    move_to(&mut h, clip, 2.5);
    assert_eq!(
        captions(&h, lane),
        [
            seen(2.5, 3.5, "one two", Some(clip)),
            seen(3.5, 4.5, "three four", Some(clip)),
            seen(6.5, 7.5, "five six", None),
            seen(9.0, 9.5, "nine ten", None),
        ]
    );
}

#[test]
fn a_copy_of_a_clip_or_a_caption_is_heard_in_nothing() {
    let (mut h, clip, lane) = captioned();
    trim(&mut h, clip, Edge::Tail, -3.0);
    let (caption, _) = saying(&h, lane, "one two");
    let before: Vec<ItemId> = m(&h).items.ids().collect();
    exec(
        &mut h,
        Command::DuplicateClips {
            items: vec![clip, caption],
        },
    );
    let copies: Vec<ItemId> = m(&h)
        .items
        .ids()
        .filter(|id| !before.contains(id))
        .collect();
    assert_eq!(copies.len(), 2);
    for id in copies {
        let copy = item(&h, id);
        assert_eq!(copy.heard, None);
        assert!(copy.unheard.is_empty());
    }
    // The originals are as they were.
    assert_eq!(item(&h, caption).heard.map(|h| h.clip), Some(clip));
    assert_eq!(item(&h, clip).unheard.len(), 1);
}

#[test]
fn where_a_caption_was_heard_is_saved_with_the_project() {
    let (mut h, clip, lane) = captioned();
    trim(&mut h, clip, Edge::Head, 1.5);
    let text = file::write(h.current());
    let opened = file::read(text.as_bytes()).unwrap();
    assert_eq!(opened.notes, []);
    assert_eq!(opened.document.items, h.current().items);
    assert_eq!(item(&h, clip).unheard.len(), 1);
    assert_eq!(captions(&h, lane).len(), 3);
}

#[test]
fn a_merge_gives_the_pieces_captions_to_the_clip_it_makes() {
    let (mut h, clip, lane) = captioned();
    let tail: ItemId = created(&exec(
        &mut h,
        Command::SplitClips {
            items: vec![clip],
            at: secs(4.5),
        },
    ));
    assert_eq!(
        saying(&h, lane, "five six").1.heard.map(|h| h.clip),
        Some(tail)
    );
    exec(
        &mut h,
        Command::MergeClips {
            items: vec![clip, tail],
        },
    );
    assert!(captions(&h, lane).iter().all(|c| c.heard == Some(clip)));
    assert_eq!(captions(&h, lane).len(), 4);
}

#[test]
fn splitting_at_the_caret_keeps_word_times_and_both_halves_heard() {
    let (mut h, _, clip) = project();
    let word = |start, end, from, to, keyword| TimedWord {
        start,
        end,
        from,
        to,
        keyword,
    };
    let lane = created(&exec(
        &mut h,
        Command::PlaceCaptions {
            cues: vec![Cue {
                start: secs(3.0),
                len: len(3.0),
                words: "déjà vu   很 好".into(),
                times: vec![
                    word(0.12, 0.46, 0, 4, false),
                    word(0.55, 0.92, 5, 7, true),
                    word(1.75, 2.12, 10, 11, false),
                    word(2.35, 2.70, 12, 13, true),
                ],
                heard: Some(clip),
            }],
            look: CaptionLook::default(),
            lane: None,
        },
    ));
    let (id, _) = saying(&h, lane, "déjà vu   很 好");
    let undo_len = h.undo_len();
    let split = exec(
        &mut h,
        Command::SplitCaption {
            item: id,
            at_byte: "déjà vu ".len(),
        },
    );
    let tail: ItemId = created(&split);
    assert_eq!(split.selection, Some(vec![tail]));
    assert_eq!(h.undo_len(), undo_len + 1);
    assert_eq!(
        captions(&h, lane),
        [
            seen(3.0, 3.92, "déjà vu", Some(clip)),
            seen(4.75, 6.0, "很 好", Some(clip)),
        ]
    );
    for (id, spans, times) in [
        (
            id,
            [(0, 4, false), (5, 7, true)],
            [(0.12, 0.46), (0.55, 0.92)],
        ),
        (
            tail,
            [(0, 1, false), (2, 3, true)],
            [(0.0, 0.37), (0.60, 0.95)],
        ),
    ] {
        let caption = item(&h, id);
        let Content::Title(title) = &caption.content else {
            panic!("a caption is a title")
        };
        assert_eq!(
            title
                .words
                .iter()
                .map(|w| (w.from, w.to, w.keyword))
                .collect::<Vec<_>>(),
            spans
        );
        assert_eq!(words(&caption), times);
    }

    move_to(&mut h, clip, 4.0);
    assert_eq!(
        captions(&h, lane),
        [
            seen(5.0, 5.92, "déjà vu", Some(clip)),
            seen(6.75, 8.0, "很 好", Some(clip)),
        ]
    );
    exec(
        &mut h,
        Command::SetClipSpeed {
            item: clip,
            speed: speed_from_decimal(2.0).unwrap(),
            ripple: false,
        },
    );
    assert_eq!(
        captions(&h, lane),
        [
            seen(4.5, 4.96, "déjà vu", Some(clip)),
            seen(5.375, 6.0, "很 好", Some(clip)),
        ]
    );
    assert_eq!(words(&item(&h, tail)), [(0.0, 0.185), (0.30, 0.475)]);
}

#[test]
fn a_caret_inside_a_timed_word_leaves_the_entire_word_in_the_tail() {
    let (mut h, clip, lane) = captioned();
    let (id, _) = saying(&h, lane, "one two");
    exec(
        &mut h,
        Command::SplitCaption {
            item: id,
            at_byte: "one t".len(),
        },
    );
    assert_eq!(
        captions(&h, lane)[..2],
        [
            seen(2.0, 2.4, "one", Some(clip)),
            seen(2.5, 3.0, "two", Some(clip)),
        ]
    );
}

#[test]
fn splitting_an_unlinked_caption_again_uses_the_tails_content_clock() {
    let (mut h, _) = bare();
    let mut row = cue(3.0, 6.0, "one two", None);
    row.words.push_str(" three");
    row.times.push(TimedWord {
        start: 2.8,
        end: 3.0,
        from: 8,
        to: 13,
        keyword: false,
    });
    let lane = created(&exec(
        &mut h,
        Command::PlaceCaptions {
            cues: vec![row],
            look: CaptionLook::default(),
            lane: None,
        },
    ));
    let (one, _) = saying(&h, lane, "one two three");
    let split = |h: &mut Hist, item| created(&exec(h, Command::SplitCaption { item, at_byte: 4 }));
    let two = split(&mut h, one);
    assert_eq!(item(&h, two).offset, secs(1.5));
    let three = split(&mut h, two);
    assert_eq!(
        captions(&h, lane),
        [
            seen(3.0, 4.2, "one", None),
            seen(4.5, 5.7, "two", None),
            seen(5.8, 6.0, "three", None),
        ]
    );
    assert_eq!(item(&h, three).offset, secs(2.8));
}

#[test]
fn a_partly_timed_caption_requires_word_times_on_both_sides_of_the_caret() {
    let (mut h, _, clip) = project();
    let mut incomplete = cue(2.0, 4.0, "one two", Some(clip));
    incomplete.times.truncate(1);
    let lane = created(&exec(
        &mut h,
        Command::PlaceCaptions {
            cues: vec![incomplete],
            look: CaptionLook::default(),
            lane: None,
        },
    ));
    let (id, _) = saying(&h, lane, "one two");
    let revision = h.current().revision();
    for at_byte in ["on".len(), "one ".len()] {
        let split = exec(&mut h, Command::SplitCaption { item: id, at_byte });
        assert!(split.created.is_none());
        assert_eq!(h.current().revision(), revision);
    }
}

#[test]
fn a_caption_split_or_joined_in_the_list_stays_with_its_clip() {
    use concat_doc::commands::CaptionEdit;
    let (mut h, clip, lane) = captioned();
    let (id, _) = saying(&h, lane, "one two");
    exec(
        &mut h,
        Command::EditCaptions {
            edits: vec![CaptionEdit::Split {
                item: id,
                at_word: 1,
            }],
        },
    );
    assert_eq!(
        captions(&h, lane)[..2],
        [
            seen(2.0, 2.5, "one", Some(clip)),
            seen(2.5, 3.0, "two", Some(clip)),
        ]
    );
    let (_, two) = saying(&h, lane, "two");
    assert_eq!(words(&two), [(0.0, 0.4)], "timed from where it starts");
    move_to(&mut h, clip, 3.0);
    assert_eq!(captions(&h, lane)[1], seen(3.5, 4.0, "two", Some(clip)));
    exec(
        &mut h,
        Command::EditCaptions {
            edits: vec![CaptionEdit::Merge { item: id }],
        },
    );
    assert_eq!(captions(&h, lane)[0], seen(3.0, 4.0, "one two", Some(clip)));
    move_to(&mut h, clip, 2.0);
    assert_eq!(captions(&h, lane)[0], seen(2.0, 3.0, "one two", Some(clip)));
}
