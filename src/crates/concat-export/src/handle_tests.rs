// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! How much footage a clip has to give a transition over its cut: past its
//! out-point, from the file's length, a frame short of it; before its
//! in-point, from where it starts in the file; both in timeline seconds at
//! the clip's speed. A side with too little holds its frame instead.

use std::collections::BTreeMap;

use super::*;

/// A clip on lane 0 placed as `clip` in the export's own tests do.
fn footage(kind: ClipKind, start: f64, source_start: f64) -> ExportClip {
    ExportClip {
        path: "footage.mp4".to_owned(),
        source_start,
        ..ExportClip::blank(kind, start, 2.0, 0)
    }
}

/// The file's length in seconds, as the flattener sets it.
fn with_length(mut clip: ExportClip, seconds: Option<f64>) -> ExportClip {
    clip.media_duration = seconds;
    clip
}

fn length_of(clip: &ExportClip) -> Option<f64> {
    clip.media_duration
}

/// Two 2-second clips meeting at 2.0 s, a 1-second push centred on the cut
/// over them, resolved at 30 fps: each side is asked for half a second.
/// Gives the outgoing and the incoming stand-in.
fn resolved(outgoing: ExportClip, incoming: ExportClip) -> (ExportClip, ExportClip) {
    let mut clips = vec![
        outgoing,
        incoming,
        ExportClip {
            transition: Some(TransitionSpec {
                kind: "concat.push".to_owned(),
                duration: 1.0,
                params: BTreeMap::new(),
            }),
            ..ExportClip::blank(ClipKind::Transition, 1.5, 1.0, 1)
        },
    ];
    let spans = resolve_transitions(&mut clips, FrameRate::THIRTY, 0.0);
    assert_eq!(spans.len(), 1, "one transition");
    let side = |incoming: bool| {
        clips
            .iter()
            .find(|clip| clip.stack_at.is_some() && clip.roles == vec![(0, incoming)])
            .cloned()
            .unwrap_or_else(|| panic!("a stand-in for the incoming={incoming} side"))
    };
    (side(false), side(true))
}

fn video(start: f64, source_start: f64, length: Option<f64>) -> ExportClip {
    with_length(footage(ClipKind::Video, start, source_start), length)
}

/// The file must reach a frame past what the transition asks for: exactly
/// enough, or a hair more, is held, since a container that rounds its
/// length up would be read past its last picture.
#[test]
fn the_outgoing_side_runs_on_only_with_a_frame_to_spare() {
    let incoming = video(2.0, 5.0, Some(10.0));
    for (length, held) in [(2.5, true), (2.51, true), (2.53, false), (3.0, false)] {
        let (after, _) = resolved(video(0.0, 0.0, Some(length)), incoming.clone());
        assert_eq!(after.hold, held, "a {length} s file");
        if !held {
            assert!(
                (after.source_start - 2.0).abs() < 1e-9,
                "runs on from its out-point: {}",
                after.source_start
            );
            assert!((after.speed - 1.0).abs() < 1e-12);
        }
    }
}

/// The handles are in timeline seconds: a clip at twice speed uses its
/// file twice as fast on both sides.
#[test]
fn a_fast_clip_needs_twice_the_footage_on_each_side() {
    let fast = |start: f64, source: f64, length: f64| ExportClip {
        speed: 2.0,
        ..video(start, source, Some(length))
    };
    // Out: 2 s at twice speed ends at 4.0 in the file; half a second on
    // needs one more second of file, and a frame of margin.
    let (after, _) = resolved(fast(0.0, 0.0, 5.0), video(2.0, 5.0, Some(10.0)));
    assert!(after.hold, "5 s of file is a frame short");
    let (after, _) = resolved(fast(0.0, 0.0, 5.1), video(2.0, 5.0, Some(10.0)));
    assert!(!after.hold, "5.1 s of file is enough");
    assert!(
        (after.source_start - 4.0).abs() < 1e-9,
        "{}",
        after.source_start
    );
    assert!((after.speed - 2.0).abs() < 1e-12, "it runs on at its speed");
    // In: half a second early at twice speed needs a second of file before
    // the in-point; no frame of margin on this side.
    let (_, before) = resolved(video(0.0, 0.0, Some(10.0)), fast(2.0, 1.0, 10.0));
    assert!(!before.hold, "a second before the in-point is enough");
    assert!(before.source_start.abs() < 1e-9, "{}", before.source_start);
    assert!((before.speed - 2.0).abs() < 1e-12);
    let (_, before) = resolved(video(0.0, 0.0, Some(10.0)), fast(2.0, 0.9, 10.0));
    assert!(before.hold, "0.9 s before the in-point is short");
}

/// The incoming side forgives half a frame, and never reads before the
/// file's start.
#[test]
fn the_incoming_side_starts_early_within_half_a_frame_from_the_files_start() {
    let outgoing = video(0.0, 0.0, Some(10.0));
    let (_, before) = resolved(outgoing.clone(), video(2.0, 0.49, None));
    assert!(!before.hold, "0.49 s is within half a frame of 0.5");
    assert!(before.source_start.abs() < 1e-12, "{}", before.source_start);
    let (_, before) = resolved(outgoing, video(2.0, 0.48, None));
    assert!(before.hold, "0.48 s is not");
}

/// A clip on a speed curve has no handle on either side, whatever its file
/// holds: the curve sets its clock, which says nothing outside the clip.
#[test]
fn a_curved_clip_holds_both_sides() {
    let curved = |start: f64, source: f64| ExportClip {
        speed_curve: vec![(0.0, 1.0), (1.0, 2.0)],
        ..video(start, source, Some(100.0))
    };
    let (after, before) = resolved(curved(0.0, 0.0), curved(2.0, 20.0));
    assert!(after.hold, "the outgoing curved clip holds its last frame");
    assert!(
        before.hold,
        "the incoming curved clip holds its first frame"
    );
}

/// A still has its one picture on both sides of any cut: never held, and
/// its source place is left as it is.
#[test]
fn a_still_is_never_held() {
    let still = |start: f64| footage(ClipKind::Image, start, 0.0);
    let (after, before) = resolved(still(0.0), still(2.0));
    assert!(!after.hold && !before.hold);
    assert!(after.source_start.abs() < 1e-12 && before.source_start.abs() < 1e-12);
}

/// Without the file's length nothing is known past the out-point, so the
/// outgoing side holds; the incoming side needs no length to start early.
#[test]
fn an_unknown_length_holds_only_the_outgoing_side() {
    let (after, before) = resolved(video(0.0, 0.0, None), video(2.0, 5.0, None));
    assert!(after.hold, "nothing known past the out-point");
    assert!(!before.hold, "five seconds before the in-point");
    assert!(
        (before.source_start - 4.5).abs() < 1e-9,
        "{}",
        before.source_start
    );
}

/// The length is read from a request as `mediaDuration`, in seconds, and
/// is optional.
#[test]
fn the_length_is_read_as_media_duration() {
    let read = |extra: &str| {
        let text = format!(
            r#"{{"path":"a.mp4","kind":"video","start":0,"duration":2,"sourceStart":0,"track":0,"hidden":false,"muted":false{extra}}}"#
        );
        length_of(&serde_json::from_str::<ExportClip>(&text).expect("a clip"))
    };
    assert_eq!(read(r#","mediaDuration":12.5"#), Some(12.5));
    assert_eq!(read(""), None);
    assert_eq!(read(r#","mediaDuration":null"#), None);
}
