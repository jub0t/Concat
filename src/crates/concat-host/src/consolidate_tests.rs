// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Merging selected clips into one rendered clip, as the host plans it:
//! which selections qualify, what the render is asked to draw, and when the
//! finished file may take the clips' place.

use std::path::Path;

use concat_doc::Origin;
use concat_doc::commands::{Command, LaneFlag};
use concat_doc::model::{
    Animated, ColorSpace, Content, CutIn, Effect, EffectId, Item, ItemId, LaneId, Media, MediaId,
    MediaKind, MediaOrigin, SequenceId, Size, TimeMap,
};

use crate::consolidate::Consolidation;
use crate::test_doc::{Doc, at, long, video};

// The sentences a refusal gives. Held here so a change of wording is one
// change.
const TWO_OR_MORE: &str = "Select two or more distinct video clips to merge.";
const GONE: &str = "A selected clip no longer exists.";
const ONE_LANE_OF_VIDEO: &str = "Select video clips on the same track to merge.";
const DETACHED: &str = "Reattach detached audio before merging its video clips.";
const INSIDE: &str = "Select every clip inside the span to merge.";
const BENEATH: &str = "Clips above other visible content cannot be merged into an opaque video.";
const EDGE: &str = "Include both sides of a transition in the merge.";
const CHANGED: &str = "The selected clips changed while merging. Please try again.";

/// A new timeline (30 frames a second), its lanes from the bottom up, and
/// a minute of footage in the bin.
struct Bench {
    doc: Doc,
    sequence: SequenceId,
    lanes: Vec<LaneId>,
    footage: MediaId,
}

fn bench() -> Bench {
    let mut doc = Doc::new();
    let sequence = doc.model().view.showing.expect("a timeline shows");
    let rate = doc
        .model()
        .sequences
        .get(sequence)
        .expect("the timeline")
        .frame
        .rate;
    assert_eq!(rate, concat_doc::Rate::FPS_30, "a new timeline runs at 30");
    let lanes: Vec<LaneId> = doc
        .model()
        .lanes
        .index()
        .of(sequence)
        .map(|(lane, _)| lane)
        .collect();
    assert!(lanes.len() >= 3, "a new timeline has lanes to spare");
    let footage = doc.media(video("/footage.mp4", 60.0));
    Bench {
        doc,
        sequence,
        lanes,
        footage,
    }
}

/// Changes one item outside any command, as a document could hold it.
fn reshape(bench: &mut Bench, id: ItemId, change: impl FnOnce(&mut Item)) {
    let mut item = bench
        .doc
        .model()
        .items
        .get(id)
        .expect("placed")
        .as_ref()
        .clone();
    change(&mut item);
    let mut draft = bench.doc.0.begin("set up", Origin(0));
    draft.items.replace(id, item).expect("replaced");
    bench.doc.0 = draft
        .commit()
        .expect("still a valid document")
        .into_document();
}

/// A clip of `media` on `lane`, from `start` for `seconds`, cut from
/// `source` seconds into its file.
fn place(
    bench: &mut Bench,
    media: MediaId,
    lane: LaneId,
    start: f64,
    seconds: f64,
    source: f64,
) -> ItemId {
    let id = bench.doc.item(Command::AddClip {
        media,
        lane,
        start: at(start),
        ripple: false,
    });
    reshape(bench, id, |item| {
        item.lane = lane;
        item.len = long(seconds);
        if let Content::Media(cut) = &mut item.content {
            cut.time = TimeMap::from_in(at(source));
        }
    });
    id
}

/// Footage on `lane` from `start` for `seconds`.
fn footage(bench: &mut Bench, lane: LaneId, start: f64, seconds: f64) -> ItemId {
    let media = bench.footage;
    place(bench, media, lane, start, seconds, 0.0)
}

/// A recording with no picture, in the bin.
fn voice(bench: &mut Bench) -> MediaId {
    bench.doc.media(Media {
        path: "/voice.wav".to_owned(),
        name: "voice.wav".to_owned(),
        kind: MediaKind::Audio,
        length: Some(long(60.0)),
        has_sound: true,
        ..Media::default()
    })
}

/// A transition on the cut into `id`, written the older way, on the clip.
fn transition_into(bench: &mut Bench, id: ItemId) {
    let mut item = bench
        .doc
        .model()
        .items
        .get(id)
        .expect("placed")
        .as_ref()
        .clone();
    let mut draft = bench.doc.0.begin("set up", Origin(0));
    let effect: EffectId = draft.mint().expect("an id for the transition");
    item.cut_in = Some(CutIn {
        effect: Effect::new(effect, "concat.dissolve"),
        len: long(0.2),
    });
    draft.items.replace(id, item).expect("replaced");
    bench.doc.0 = draft
        .commit()
        .expect("still a valid document")
        .into_document();
}

fn set_lane(bench: &mut Bench, lane: LaneId, flag: LaneFlag, value: bool) {
    bench.doc.apply(Command::SetTrackFlag { lane, flag, value });
}

fn refusal(bench: &Bench, ids: &[ItemId]) -> String {
    match Consolidation::new(bench.doc.model(), ids) {
        Ok(_) => panic!("{ids:?} was accepted"),
        Err(why) => why,
    }
}

fn accepted(bench: &Bench, ids: &[ItemId]) -> Consolidation {
    Consolidation::new(bench.doc.model(), ids)
        .unwrap_or_else(|why| panic!("{ids:?} was refused: {why}"))
}

/// The finished render, probed, as the window hands it over.
fn rendered(seconds: f64) -> Media {
    Media {
        name: "Merged clips".to_owned(),
        origin: Some(MediaOrigin::Processed),
        ..video("/project/media/merged-1/merged.mp4", seconds)
    }
}

/// Three clips of the footage on the bottom lane at 5, 6 and 8 seconds,
/// each a second long, cut from 0, 10 and 20 seconds in, at half volume.
fn three_clips() -> (Bench, Vec<ItemId>) {
    let mut bench = bench();
    let lane = bench.lanes[0];
    let media = bench.footage;
    let mut ids = Vec::new();
    for (start, source) in [(5.0, 0.0), (6.0, 10.0), (8.0, 20.0)] {
        let id = place(&mut bench, media, lane, start, 1.0, source);
        reshape(&mut bench, id, |item| {
            item.sound.volume = Animated::fixed(0.5);
        });
        ids.push(id);
    }
    (bench, ids)
}

fn request_of(bench: &Bench, plan: &Consolidation) -> concat_export::ExportRequest {
    plan.request(
        bench.doc.model(),
        Path::new("/project"),
        Path::new("/project/media/merged-1/merged.mp4"),
    )
}

fn timeline_frame(bench: &Bench) -> concat_doc::model::Frame {
    bench
        .doc
        .model()
        .sequences
        .get(bench.sequence)
        .expect("the timeline")
        .frame
        .clone()
}

fn near(got: f64, want: f64) -> bool {
    (got - want).abs() < 1e-6
}

// ── which selections qualify ──

#[test]
fn fewer_than_two_clips_or_one_named_twice_is_no_selection() {
    let mut bench = bench();
    let lane = bench.lanes[0];
    let a = footage(&mut bench, lane, 0.0, 1.0);
    let b = footage(&mut bench, lane, 1.0, 1.0);
    assert_eq!(refusal(&bench, &[]), TWO_OR_MORE);
    assert_eq!(refusal(&bench, &[a]), TWO_OR_MORE);
    assert_eq!(refusal(&bench, &[a, a]), TWO_OR_MORE);
    assert_eq!(refusal(&bench, &[a, b, a]), TWO_OR_MORE);
    accepted(&bench, &[a, b]);
}

#[test]
fn a_clip_that_is_not_on_the_timeline_is_refused() {
    let mut bench = bench();
    let lane = bench.lanes[0];
    let a = footage(&mut bench, lane, 0.0, 1.0);
    let b = footage(&mut bench, lane, 1.0, 1.0);
    let nowhere: ItemId = "c999999".parse().expect("an id");
    assert_eq!(refusal(&bench, &[a, nowhere]), GONE);
    accepted(&bench, &[a, b]);
    // Clips of a timeline that is not the one showing are not there.
    bench.doc.apply(Command::AddTimeline);
    assert_eq!(refusal(&bench, &[a, b]), GONE);
}

#[test]
fn only_footage_on_one_lane_is_merged() {
    let mut bench = bench();
    let (bottom, next) = (bench.lanes[0], bench.lanes[1]);
    let still = bench.doc.media(Media {
        path: "/still.png".to_owned(),
        name: "still.png".to_owned(),
        kind: MediaKind::Image,
        size: Size::new(1920, 1080),
        ..Media::default()
    });
    let recording = voice(&mut bench);
    let a = footage(&mut bench, bottom, 0.0, 1.0);
    let picture = place(&mut bench, still, bottom, 1.0, 1.0, 0.0);
    let sound = place(&mut bench, recording, bottom, 2.0, 1.0, 0.0);
    let above = footage(&mut bench, next, 10.0, 1.0);
    assert_eq!(refusal(&bench, &[a, picture]), ONE_LANE_OF_VIDEO);
    assert_eq!(refusal(&bench, &[a, sound]), ONE_LANE_OF_VIDEO);
    assert_eq!(refusal(&bench, &[a, above]), ONE_LANE_OF_VIDEO);
}

#[test]
fn sound_detached_from_a_selected_clip_must_come_back_first() {
    let mut bench = bench();
    let lane = bench.lanes[1];
    let a = footage(&mut bench, lane, 0.0, 1.0);
    let b = footage(&mut bench, lane, 1.0, 1.0);
    accepted(&bench, &[a, b]);
    bench.doc.apply(Command::DetachAudio { item: b });
    assert_eq!(refusal(&bench, &[a, b]), DETACHED);
}

#[test]
fn every_clip_inside_the_span_must_be_selected_but_neighbours_and_gaps_need_not() {
    let mut bench = bench();
    let lane = bench.lanes[0];
    let a = footage(&mut bench, lane, 0.0, 1.0);
    let b = footage(&mut bench, lane, 1.0, 1.0);
    let c = footage(&mut bench, lane, 2.0, 1.0);
    let d = footage(&mut bench, lane, 5.0, 1.0);
    assert_eq!(refusal(&bench, &[a, c]), INSIDE);
    // Touching the span's edges is not being inside it.
    accepted(&bench, &[b, c]);
    // Nothing between them: the gap is part of the merge.
    accepted(&bench, &[c, d]);
}

#[test]
fn a_picture_beneath_the_span_refuses_unless_it_is_hidden_sound_or_elsewhere() {
    let mut bench = bench();
    let (bottom, middle, top) = (bench.lanes[0], bench.lanes[1], bench.lanes[2]);
    let a = footage(&mut bench, middle, 0.0, 1.0);
    let b = footage(&mut bench, middle, 1.0, 1.0);
    // Above the span: drawn over the merged clip afterwards, as before.
    footage(&mut bench, top, 0.5, 1.0);
    // Beneath the lane, but after the span ends.
    footage(&mut bench, bottom, 2.0, 1.0);
    accepted(&bench, &[a, b]);
    let mut before = bench.doc.0.clone();

    // A picture beneath the span, seen.
    footage(&mut bench, bottom, 0.5, 1.0);
    assert_eq!(refusal(&bench, &[a, b]), BENEATH);
    // Not seen.
    set_lane(&mut bench, bottom, LaneFlag::Visible, false);
    accepted(&bench, &[a, b]);

    // Sound beneath the span is heard, not seen.
    std::mem::swap(&mut bench.doc.0, &mut before);
    let recording = voice(&mut bench);
    place(&mut bench, recording, bottom, 0.0, 2.0, 0.0);
    accepted(&bench, &[a, b]);
}

#[test]
fn a_transition_on_an_edge_of_the_span_needs_its_other_side() {
    let mut bench = bench();
    let lane = bench.lanes[0];
    let a = footage(&mut bench, lane, 0.0, 1.0);
    let b = footage(&mut bench, lane, 1.0, 1.0);
    let c = footage(&mut bench, lane, 2.0, 1.0);
    let mut before = bench.doc.0.clone();

    // Into the first clip of the span.
    transition_into(&mut bench, b);
    assert_eq!(refusal(&bench, &[b, c]), EDGE);
    // Inside the span it is drawn into the file.
    accepted(&bench, &[a, b, c]);

    // Into the clip right after the span.
    std::mem::swap(&mut bench.doc.0, &mut before);
    transition_into(&mut bench, c);
    assert_eq!(refusal(&bench, &[a, b]), EDGE);
    accepted(&bench, &[b, c]);
}

#[test]
fn the_first_rule_broken_is_the_one_given() {
    let mut bench = bench();
    let (bottom, next) = (bench.lanes[0], bench.lanes[1]);
    let a = footage(&mut bench, bottom, 0.0, 1.0);
    footage(&mut bench, bottom, 1.0, 1.0);
    let c = footage(&mut bench, bottom, 2.0, 1.0);
    let above = footage(&mut bench, next, 0.0, 1.0);
    let nowhere: ItemId = "c999999".parse().expect("an id");
    // Named twice, on two lanes, and gone: the count comes first.
    assert_eq!(refusal(&bench, &[a, above, a, nowhere]), TWO_OR_MORE);
    // On two lanes and gone: being on the timeline comes first.
    assert_eq!(refusal(&bench, &[above, nowhere, a]), GONE);
    // On two lanes with a clip left out between: the lanes come first.
    assert_eq!(refusal(&bench, &[a, c, above]), ONE_LANE_OF_VIDEO);
}

#[test]
fn the_selection_comes_back_in_timeline_order_whatever_order_it_was_named_in() {
    let (bench, ids) = three_clips();
    let plan = accepted(&bench, &[ids[2], ids[0], ids[1]]);
    match plan.replacement(bench.doc.model(), rendered(4.0)) {
        Ok(Command::ConsolidateClips { items, .. }) => assert_eq!(items, ids),
        other => panic!("expected the merge, got {other:?}"),
    }
}

#[test]
fn the_lane_given_for_the_lock_check_is_the_selections() {
    let (bench, ids) = three_clips();
    let plan = accepted(&bench, &ids);
    assert_eq!(plan.lane(), bench.lanes[0]);
}

// ── what the render is asked to draw ──

#[test]
fn the_render_draws_the_selection_alone_moved_to_the_start() {
    let (mut bench, ids) = three_clips();
    let (bottom, next) = (bench.lanes[0], bench.lanes[1]);
    // Neither of these is in the render.
    footage(&mut bench, bottom, 20.0, 1.0);
    footage(&mut bench, next, 5.0, 1.0);
    let plan = accepted(&bench, &ids);
    let request = request_of(&bench, &plan);

    assert_eq!(request.clips.len(), 3, "the three clips and nothing else");
    let starts: Vec<f64> = request.clips.iter().map(|clip| clip.start).collect();
    assert!(
        starts
            .iter()
            .zip([0.0, 1.0, 3.0])
            .all(|(got, want)| near(*got, want)),
        "moved to zero with the gap kept: {starts:?}"
    );
    let sources: Vec<f64> = request.clips.iter().map(|clip| clip.source_start).collect();
    assert!(
        sources
            .iter()
            .zip([0.0, 10.0, 20.0])
            .all(|(got, want)| near(*got, want)),
        "each clip keeps its own place in its file: {sources:?}"
    );
    assert!(
        request
            .clips
            .iter()
            .all(|clip| near(clip.volume, 0.5) && clip.has_audio == Some(true)),
        "each clip's sound as it is set"
    );
    assert!(
        near(request.effect_time_offset, 5.0),
        "effects that move with time keep the timeline's clock"
    );
    assert_eq!(request.output, "/project/media/merged-1/merged.mp4");
    assert!(
        request.resume.is_none(),
        "a merge starts from its first frame"
    );
}

#[test]
fn the_render_is_made_at_the_timelines_frame_and_the_quality_kept_copies_use() {
    let (bench, ids) = three_clips();
    let plan = accepted(&bench, &ids);
    let request = request_of(&bench, &plan);
    let frame = timeline_frame(&bench);

    assert_eq!(request.width, frame.width.get());
    assert_eq!(request.height, frame.height.get());
    assert_eq!(request.rate_num, i64::from(frame.rate.num()));
    assert_eq!(request.rate_den, i64::from(frame.rate.den()));
    assert_eq!(
        request.canvas,
        [
            frame.canvas.r,
            frame.canvas.g,
            frame.canvas.b,
            frame.canvas.a
        ]
    );
    assert_eq!(request.crf, concat_media::KEEP_CRF);
    assert_eq!(request.preset, "fast");
    assert_eq!(request.codec, crate::export::VideoCodec::H264);
    assert!(!request.ten_bit);
    assert!(!request.hdr);
    assert!(request.color_space == concat_export::ColorSpace::Sdr);
    assert_eq!(request.rate_mode, crate::export::RateMode::default());
    assert_eq!(request.bitrate_kbps, 0);
    assert_eq!(request.color_range, crate::export::ColorRange::default());
}

#[test]
fn an_hdr_timeline_renders_ten_bit_hevc_written_as_hdr() {
    let (mut bench, ids) = three_clips();
    let sequence = bench.sequence;
    let mut frame = timeline_frame(&bench);
    frame.color = ColorSpace::Hlg;
    bench
        .doc
        .apply(Command::SetTimelineVideo { sequence, frame });
    let plan = accepted(&bench, &ids);
    let request = request_of(&bench, &plan);
    assert_eq!(request.codec, crate::export::VideoCodec::Hevc);
    assert!(request.ten_bit);
    assert!(request.hdr);
    assert!(request.color_space == concat_export::ColorSpace::of(&ColorSpace::Hlg));
    assert!(request.color_space != concat_export::ColorSpace::Sdr);
}

#[test]
fn a_hidden_muted_lane_is_drawn_and_heard_but_a_clip_muted_on_its_own_stays_silent() {
    let mut bench = bench();
    let lane = bench.lanes[0];
    let a = footage(&mut bench, lane, 0.0, 1.0);
    let b = footage(&mut bench, lane, 1.0, 1.0);
    reshape(&mut bench, b, |item| item.sound.muted = true);
    set_lane(&mut bench, lane, LaneFlag::Visible, false);
    set_lane(&mut bench, lane, LaneFlag::Muted, true);
    let plan = accepted(&bench, &[a, b]);
    let request = request_of(&bench, &plan);
    assert!(
        request.clips.iter().all(|clip| !clip.hidden),
        "the lane's hide stays the lane's, not the file's"
    );
    assert!(!request.clips[0].muted, "the lane's mute stays the lane's");
    assert!(
        request.clips[1].muted,
        "a clip's own mute is drawn into the file"
    );
}

#[test]
fn a_span_that_ends_inside_a_frame_is_drawn_to_the_next_frame_by_a_silent_marker() {
    let mut bench = bench();
    let lane = bench.lanes[0];
    // 0.54 + 0.54 seconds at 30 a second: 32.4 frames.
    let a = footage(&mut bench, lane, 0.0, 0.54);
    let b = footage(&mut bench, lane, 0.54, 0.54);
    let plan = accepted(&bench, &[a, b]);
    let request = request_of(&bench, &plan);
    assert_eq!(request.clips.len(), 3, "the two clips and a marker");
    let marker = request
        .clips
        .iter()
        .find(|clip| clip.kind == concat_export::ClipKind::Layer)
        .expect("a marker");
    assert!(
        marker.hidden && marker.muted,
        "the marker is neither seen nor heard"
    );
    assert_eq!(marker.has_audio, Some(false));
    assert!(near(marker.start, 0.0));
    assert!(near(marker.duration, 33.0 / 30.0), "{}", marker.duration);
    let clips: Vec<&concat_export::ExportClip> = request
        .clips
        .iter()
        .filter(|clip| clip.kind != concat_export::ClipKind::Layer)
        .collect();
    assert!(
        clips.iter().all(|clip| clip.track < marker.track),
        "on a lane above every clip"
    );
    let lengths: f64 = clips.iter().map(|clip| clip.duration).sum();
    assert!(near(lengths, 1.08), "no clip is stretched for it");

    // Whole frames need none.
    let mut whole = self::bench();
    let lane = whole.lanes[0];
    let a = footage(&mut whole, lane, 0.0, 1.0);
    let b = footage(&mut whole, lane, 1.0, 1.0);
    let plan = accepted(&whole, &[a, b]);
    let request = request_of(&whole, &plan);
    assert!(
        request
            .clips
            .iter()
            .all(|clip| clip.kind != concat_export::ClipKind::Layer),
        "no marker when the span is whole frames"
    );
}

#[test]
fn a_clock_offset_that_is_not_a_time_is_refused_before_anything_is_drawn() {
    let (bench, ids) = three_clips();
    let plan = accepted(&bench, &ids);
    let limit = (concat_doc::model::TICK_LIMIT / concat_doc::TICKS_PER_SECOND) as f64;
    for offset in [
        f64::NAN,
        f64::INFINITY,
        -f64::INFINITY,
        limit * 2.0,
        -limit * 2.0,
    ] {
        let mut request = request_of(&bench, &plan);
        request.effect_time_offset = offset;
        let stop = std::sync::atomic::AtomicBool::new(false);
        match crate::export::run(&request, &stop, |_| {}) {
            Err(concat_core::Halt::Failed(why)) => assert!(
                why.contains("the effect timeline offset is not a valid time"),
                "{offset}: {why}"
            ),
            other => panic!("{offset}: {other:?}"),
        }
    }
}

// ── when the finished file may replace the clips ──

#[test]
fn the_finished_file_replaces_the_clips_when_nothing_rendered_has_changed() {
    let (mut bench, ids) = three_clips();
    let plan = accepted(&bench, &ids);
    // Edits elsewhere leave the render good.
    bench.doc.apply(Command::AddTrack { bottom: false });
    let next = bench.lanes[1];
    footage(&mut bench, next, 30.0, 1.0);
    let file = rendered(4.0);
    match plan.replacement(bench.doc.model(), file.clone()) {
        Ok(Command::ConsolidateClips { items, file: given }) => {
            assert_eq!(items, ids, "the clips, in timeline order");
            assert!(given == file, "the file as it was handed over");
        }
        other => panic!("expected the merge, got {other:?}"),
    }
}

/// Renders three clips, makes `change`, and expects the finished file to
/// be turned away.
fn refused_after(change: impl FnOnce(&mut Bench, &[ItemId])) {
    let (mut bench, ids) = three_clips();
    let plan = accepted(&bench, &ids);
    change(&mut bench, &ids);
    match plan.replacement(bench.doc.model(), rendered(4.0)) {
        Err(why) => assert_eq!(why, CHANGED),
        Ok(command) => panic!("the stale render was taken: {command:?}"),
    }
}

#[test]
fn any_change_to_what_was_rendered_refuses_the_file() {
    // A selected clip edited, if only its volume.
    refused_after(|bench, ids| {
        reshape(bench, ids[1], |item| {
            item.sound.volume = Animated::fixed(0.75);
        })
    });
    // One of them deleted.
    refused_after(|bench, ids| {
        bench.doc.apply(Command::RemoveClips {
            items: vec![ids[2]],
            ripple: false,
        });
    });
    // Its file relinked.
    refused_after(|bench, _| {
        let media = bench.footage;
        bench.doc.apply(Command::UpdateMediaPath {
            media,
            path: "/elsewhere/footage.mp4".to_owned(),
        });
    });
    // The timeline's frame rate changed.
    refused_after(|bench, _| {
        let sequence = bench.sequence;
        let mut frame = timeline_frame(bench);
        frame.rate = concat_doc::Rate::new(25, 1).expect("a rate");
        bench
            .doc
            .apply(Command::SetTimelineVideo { sequence, frame });
    });
    // Another timeline brought to the front.
    refused_after(|bench, _| {
        bench.doc.apply(Command::AddTimeline);
    });
}
