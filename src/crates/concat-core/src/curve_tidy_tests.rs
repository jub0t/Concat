// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A smooth speed curve's slopes after tidying: each kept point keeps the
//! slope given for it, a step between two stretches is left alone by the
//! limit that keeps the curve between the speeds it joins, a level
//! stretch has level ends, and outside the clip the curve does not change.

use crate::SpeedCurve;

const TIGHT: f64 = 1e-9;

/// A smooth curve through `points` with a slope for each.
fn smooth(points: &[(f64, f64)], slopes: &[f64]) -> SpeedCurve {
    SpeedCurve::with_tangents(points, Some(slopes)).expect("a curve")
}

/// The slopes as tidied.
fn slopes(curve: &SpeedCurve) -> Vec<f64> {
    curve.tangents().expect("a smooth curve").to_vec()
}

fn close_all(got: &[f64], want: &[f64], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: {got:?}");
    for (got_one, want_one) in got.iter().zip(want) {
        assert!(
            (got_one - want_one).abs() < TIGHT,
            "{what}: got {got:?}, expected {want:?}"
        );
    }
}

/// Slopes are matched to points as given, before a point that is not a
/// number is dropped: dropping one does not hand its slope to the next.
#[test]
fn a_dropped_point_takes_its_slope_with_it() {
    let curve = smooth(
        &[(0.0, 1.0), (f64::NAN, 5.0), (0.5, 2.0), (1.0, 3.0)],
        &[0.0, 99.0, 0.5, 0.0],
    );
    assert_eq!(curve.points(), &[(0.0, 1.0), (0.5, 2.0), (1.0, 3.0)]);
    close_all(
        &slopes(&curve),
        &[0.0, 0.5, 0.0],
        "the kept points' own slopes",
    );
    // An infinite speed drops its point the same way.
    let curve = smooth(
        &[(0.0, 1.0), (0.25, f64::INFINITY), (0.5, 2.0), (1.0, 3.0)],
        &[0.0, 99.0, 0.5, 0.0],
    );
    close_all(&slopes(&curve), &[0.0, 0.5, 0.0], "infinite speed dropped");
}

/// A step is a stretch of no width: the limit passes over it, so the
/// slopes either side of it stay as the stretches beside it leave them,
/// and every slope is a number.
#[test]
fn the_limit_passes_over_a_step() {
    let curve = smooth(
        &[(0.0, 1.0), (0.5, 3.0), (0.5, 1.0), (1.0, 2.0)],
        &[4.0, 4.0, 2.0, 2.0],
    );
    let got = slopes(&curve);
    assert!(got.iter().all(|slope| slope.is_finite()), "{got:?}");
    close_all(&got, &[4.0, 4.0, 2.0, 2.0], "within the limit, untouched");
    assert!(
        (curve.speed_at(0.5) - 3.0).abs() < TIGHT,
        "arriving at the step"
    );
    assert!((curve.speed_leaving(0.5) - 1.0).abs() < TIGHT, "leaving it");
    // A step between equal speeds is passed over too.
    let curve = smooth(
        &[(0.0, 1.0), (0.5, 2.0), (0.5, 2.0), (1.0, 3.0)],
        &[1.0, 1.0, 1.0, 1.0],
    );
    let got = slopes(&curve);
    assert!(got.iter().all(|slope| slope.is_finite()), "{got:?}");
    close_all(&got, &[1.0, 1.0, 1.0, 1.0], "equal speeds either side");
}

/// A level stretch has level ends whatever slopes it was given, so the
/// speed along it is its speed; the next stretch starts from that level
/// end.
#[test]
fn a_level_stretch_has_level_ends() {
    let curve = smooth(&[(0.0, 2.0), (0.5, 2.0), (1.0, 3.0)], &[5.0, 5.0, 1.0]);
    close_all(&slopes(&curve), &[0.0, 0.0, 1.0], "level, then rising");
    for x in [0.1, 0.25, 0.4] {
        assert!((curve.speed_at(x) - 2.0).abs() < TIGHT, "level at {x}");
    }
}

/// A smooth curve's slope is zero outside the clip, and at a place that
/// is not a number, even where its ends are sloped.
#[test]
fn outside_the_clip_a_sloped_curve_has_no_slope() {
    let curve = smooth(&[(0.0, 1.0), (1.0, 2.0)], &[1.0, 1.0]);
    assert!(
        (curve.tangent_at(0.0) - 1.0).abs() < TIGHT,
        "sloped at the start"
    );
    assert!(
        (curve.tangent_at(1.0) - 1.0).abs() < TIGHT,
        "sloped at the end"
    );
    for x in [-0.5, -1e-9, 1.0 + 1e-9, 1.5, f64::NAN, f64::INFINITY] {
        assert_eq!(curve.tangent_at(x), 0.0, "at {x}");
    }
}
