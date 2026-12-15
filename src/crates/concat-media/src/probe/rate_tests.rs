// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A stream's rate when its average is too heavy to keep exactly: the
//! average still says the pace, rounded onto a rate the frame arithmetic
//! counts in, and the timestamp grid beside it is not taken for it.

use super::*;

/// 25 frames over 82777 ticks of a 90 kHz clock: the average a
/// variable-rate recording states, and the rate it rounds to.
fn heavy() -> Option<Rational> {
    Some(Rational::new(2_250_000, 82_777))
}

fn kept() -> Option<Rational> {
    Some(Rational::new(27_181, 1_000))
}

#[test]
fn a_heavy_average_is_rounded_and_kept_over_a_grid_far_from_it() {
    let ntsc_grid = Some(Rational::new(60_000, 1_001));
    assert_eq!(pick_rate(heavy(), ntsc_grid), kept());
    // A clock's denominator beside it is a usable term, and far away.
    assert_eq!(pick_rate(heavy(), Some(Rational::from_int(90_000))), kept());
    // No base rate at all.
    assert_eq!(pick_rate(heavy(), None), kept());
    // A base rate that is not one a video has.
    let absurd = Some(Rational::new(1, i64::from(i32::MAX)));
    assert_eq!(pick_rate(heavy(), absurd), kept());
}

/// The two-percent rule that prefers the base rate for a constant-rate
/// stream reads the rounded average as it reads any other.
#[test]
fn a_rounded_average_near_the_base_rate_gives_way_to_it() {
    let heavy_ntsc = Some(Rational::new(5_994_001, 100_000));
    let ntsc = Some(Rational::new(60_000, 1_001));
    assert_eq!(pick_rate(heavy_ntsc, ntsc), ntsc);
    let heavy_thirty = Some(Rational::new(30_000_007, 1_000_000));
    assert_eq!(
        pick_rate(heavy_thirty, Some(Rational::from_int(30))),
        Some(Rational::from_int(30))
    );
}

/// An average that rounds to nothing is no average: the base rate is
/// taken, and with none there is no rate.
#[test]
fn an_average_that_rounds_to_nothing_leaves_the_base_rate() {
    let pal = Some(Rational::from_int(25));
    for average in [
        // Two million frames a second, give or take.
        Rational::new(4_000_000_001, 2_000),
        // Heavy and negative.
        Rational::new(-2_250_000, 82_777),
        // Heavy and next to nothing.
        Rational::new(1, 4_000_000_000),
    ] {
        assert_eq!(pick_rate(Some(average), pal), pal, "{average:?}");
        assert_eq!(pick_rate(Some(average), None), None, "{average:?}");
    }
}

/// Probed end to end: a variable-rate file whose container states that
/// heavy average beside a 59.94 grid is described at the rounded
/// average, and its frames are indexed at the grid they come on.
#[test]
fn a_variable_rate_file_with_a_heavy_average_probes_at_its_rounded_pace() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/heavy-average-vfr.mp4"
    );
    let video = probe(path).expect("probes").video.expect("a picture");
    assert_eq!(
        video.frame_rate,
        FrameRate::new(Rational::new(27_181, 1_000)),
        "the average, to the thousandth"
    );
    assert!(
        video.frame_rate.fps().numerator() <= FrameRate::MAX_TERM
            && video.frame_rate.fps().denominator() <= FrameRate::MAX_TERM
    );
    // The grid is the demuxer's estimate from frames 1511 ticks apart:
    // 60000/1001 where this was written, 60 on a build that rounds it
    // otherwise. Either is the grid, not the average.
    let cadence = video.cadence.fps().as_f64();
    assert!(
        (59.0..=60.0).contains(&cadence),
        "paced by its grid: {cadence}"
    );
}
