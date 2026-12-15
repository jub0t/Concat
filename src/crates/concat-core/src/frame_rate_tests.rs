// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Two seams where numbers from a file become exact time: a decimal frame
//! rate brought onto a fraction the frame arithmetic can count in, and
//! text read as a fraction or a decimal. Neither may panic or wrap,
//! whatever the file says.

use crate::time::{FrameRate, Rational};

/// The rate a decimal rounds to, or none.
fn rounded(fps: f64) -> Option<FrameRate> {
    FrameRate::approximated(fps)
}

fn rate(num: i64, den: i64) -> Option<FrameRate> {
    Some(FrameRate::new(Rational::new(num, den)))
}

/// A variable-rate recording's average whose terms are past the frame
/// arithmetic's comes back on the thousandths grid, in lowest terms.
#[test]
fn a_heavy_average_is_kept_to_the_thousandth() {
    // 25 frames over 82777 ticks of a 90 kHz clock.
    let average = Rational::new(2_250_000, 82_777);
    assert!(
        FrameRate::checked(average.numerator(), average.denominator()).is_none(),
        "the exact average is not a rate the arithmetic takes"
    );
    assert_eq!(rounded(average.as_f64()), rate(27_181, 1_000));
    assert_eq!(rounded(61.219_258), rate(61_219, 1_000));
    // Plain rates land on themselves, reduced.
    assert_eq!(rounded(30.0), Some(FrameRate::THIRTY));
    assert_eq!(rounded(48.0), rate(48, 1));
    assert_eq!(rounded(12.5), rate(25, 2));
    assert_eq!(rounded(7.125), rate(57, 8));
}

/// Thousandths first; hundredths, tenths and whole frames only where the
/// finer step's reduced terms are past the limit. Reducing first means a
/// fine value that reduces small is kept exactly.
#[test]
fn a_coarser_step_is_taken_only_where_a_finer_one_does_not_fit() {
    assert_eq!(rounded(1_234.567_1), rate(123_457, 100), "hundredths");
    assert_eq!(rounded(12_345.671_3), rate(123_457, 10), "tenths");
    assert_eq!(rounded(123_456.713), rate(123_457, 1), "whole frames");
    assert_eq!(rounded(2_500.5), rate(5_001, 2), "reduces, so kept exactly");
    assert_eq!(rounded(1_500.0), rate(1_500, 1));
    // The limit itself is a term the arithmetic takes.
    assert_eq!(rounded(999_999.6), rate(1_000_000, 1));
    // Halves round away from zero.
    assert_eq!(rounded(999_999.5), rate(1_000_000, 1));
    // The smallest rate the grid has: a thousandth of a frame a second.
    assert_eq!(rounded(0.000_6), rate(1, 1_000));
}

/// Nothing for a value no video has, and no panic or wrap on the way.
#[test]
fn nothing_comes_back_for_a_rate_no_video_has() {
    for fps in [
        0.0,
        -0.0,
        -30.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        // Rounds to nothing at every step.
        0.000_4,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        // Past the limit at every step, the whole frames included.
        1_000_000.5,
        2_000_000.4,
        // Past what a 64-bit count can hold: saturates, then is refused.
        1e300,
        f64::MAX,
    ] {
        assert_eq!(rounded(fps), None, "{fps}");
    }
}

/// Swept across the range a container can state: whatever comes back is
/// a rate the arithmetic takes, within half a step of the value asked
/// for, and on the thousandths grid wherever that grid fits.
#[test]
fn every_rounded_rate_is_a_checked_rate_close_to_the_value() {
    let mut fps = 0.001_f64;
    while fps < 900_000.0 {
        let got = rounded(fps).unwrap_or_else(|| panic!("{fps} has a rate"));
        let (num, den) = (got.fps().numerator(), got.fps().denominator());
        assert_eq!(
            FrameRate::checked(num, den),
            Some(got),
            "{fps}: {num}/{den} is a checked rate"
        );
        let off = (got.fps().as_f64() - fps).abs();
        let step = if fps < 999.0 {
            0.001
        } else if fps < 9_999.0 {
            0.01
        } else if fps < 99_999.0 {
            0.1
        } else {
            1.0
        };
        assert!(off <= step / 2.0 + 1e-9, "{fps} came back {num}/{den}");
        fps *= 1.000_73;
    }
}

/// A fraction is reduced before it is judged: one whose reduced terms
/// fit is taken however large the terms it was written with, and one
/// whose reduced terms do not is refused, never a panic.
#[test]
fn a_fraction_is_refused_only_when_its_reduced_value_does_not_fit() {
    let min = "-9223372036854775808";
    // Reduced, the denominator is 2^63, one past what fits.
    assert_eq!(Rational::parse("3/-9223372036854775808"), None);
    assert_eq!(Rational::parse(&format!("{min}/-3")), None);
    // Reduced, they fit.
    assert_eq!(
        Rational::parse("4/-9223372036854775808"),
        Some(Rational::new(-1, 2_305_843_009_213_693_952))
    );
    assert_eq!(
        Rational::parse(&format!("{min}/-2")),
        Some(Rational::new(4_611_686_018_427_387_904, 1))
    );
    assert_eq!(
        Rational::parse("0/-9223372036854775808"),
        Some(Rational::ZERO)
    );
    assert_eq!(
        Rational::parse(&format!("{min}/1")),
        Some(Rational::new(i64::MIN, 1))
    );
    assert_eq!(
        Rational::parse("9223372036854775807/-1"),
        Some(Rational::new(-i64::MAX, 1))
    );
    assert_eq!(Rational::parse(" 120 / -36 "), Some(Rational::new(-10, 3)));
    assert_eq!(Rational::parse("7/0"), None);
}

/// A decimal whose numerator overflows on the way - by its whole part or
/// only once its digits are added - is refused, in either direction;
/// the last values that fit still parse.
#[test]
fn a_decimal_is_refused_only_when_its_value_does_not_fit() {
    assert_eq!(
        Rational::parse("92233720368547758.07"),
        Some(Rational::new(i64::MAX, 100))
    );
    assert_eq!(Rational::parse("92233720368547758.08"), None);
    assert_eq!(
        Rational::parse("-92233720368547758.08"),
        Some(Rational::new(i64::MIN, 100))
    );
    assert_eq!(Rational::parse("-92233720368547758.09"), None);
    // The whole part alone overflows once scaled.
    assert_eq!(Rational::parse("9223372036854775807.5"), None);
    assert_eq!(Rational::parse("-9223372036854775808.0"), None);
    // A negative value with no whole number keeps its sign.
    assert_eq!(Rational::parse("-0.5"), Some(Rational::new(-1, 2)));
    assert_eq!(Rational::parse("-0.04"), Some(Rational::new(-1, 25)));
    // Eighteen places is the finest a 64-bit denominator holds.
    assert_eq!(
        Rational::parse("0.000000000000000003"),
        Some(Rational::new(3, 1_000_000_000_000_000_000))
    );
}
