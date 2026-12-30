// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Numbers into words and shapes: timecode, curves, sizes, and the drawn
//! waveform.

use crate::i18n::{t, tf};
use crate::ui::Bezier;

/// Solve a CSS cubic-bezier for y at a given x. This is the computation
/// Slint's expression language cannot express — it has no loops — so the
/// timing function is evaluated here and read back through `Curves.ease`.
///
/// The solve itself lives in the engine, where a keyed property's easing is
/// applied on every frame. Two implementations of one curve is how a preview
/// comes to disagree with an export invisibly, so there is only the one.
pub fn bezier_y_at_x(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    concat_core::animate::bezier_y_at_x(
        f64::from(x1),
        f64::from(y1),
        f64::from(x2),
        f64::from(y2),
        f64::from(x),
    ) as f32
}

/// hh:mm:ss:ff, non-drop-frame, the way the ruler and the tray spell a
/// moment - see `Fmt.frames-timecode` in util.slint, which this mirrors so
/// the Details panel's duration reads like the readout beside it.
pub fn frames_timecode(seconds: f32, rate: f32) -> String {
    let rate = rate.round().max(1.0) as i64;
    let frames = (seconds.max(0.0) * rate as f32).floor() as i64;
    let whole = frames / rate;
    format!(
        "{:02}:{:02}:{:02}:{:02}",
        whole / 3600,
        (whole / 60) % 60,
        whole % 60,
        frames % rate
    )
}

/// "hh:mm:ss", "mm:ss" or "ss" -> seconds. Slint's string type has no split().
pub fn parse_timecode(text: &str) -> f32 {
    text.split(':')
        .rev()
        .enumerate()
        .map(|(index, part)| part.trim().parse::<f32>().unwrap_or(0.0) * 60_f32.powi(index as i32))
        .sum()
}

/// A signed frame count moves from the playhead ("+10", "-10f") or from
/// the timecode written before it ("00:00:01:00+10f").
pub fn parse_frames(text: &str, rate: f32, current: f32) -> f32 {
    let text = text.trim();
    let Some(at) = text.find(['+', '-']) else {
        return absolute_frames(text, rate);
    };
    let (base, offset) = text.split_at(at);
    let Ok(offset) = offset.strip_suffix('f').unwrap_or(offset).parse::<i32>() else {
        return current;
    };
    let from = if base.is_empty() {
        current
    } else {
        // A bad base must not silently turn into an offset from zero.
        if base.matches(':').count() > 3
            || !base
                .split(':')
                .all(|part| part.trim().parse::<u32>().is_ok())
        {
            return current;
        }
        absolute_frames(base, rate)
    };
    (from + offset as f32).max(0.0)
}

/// "hh:mm:ss:ff" -> frames. Short forms count from the right, so "12" is
/// twelve frames and "3:00" is three seconds — which is how anyone types into
/// a timecode field that is already showing them the shape.
fn absolute_frames(text: &str, rate: f32) -> f32 {
    let fps = rate.round().max(1.0);
    let parts: Vec<f32> = text
        .split(':')
        .map(|part| part.trim().parse::<f32>().unwrap_or(0.0))
        .collect();
    let frames = parts.last().copied().unwrap_or(0.0);
    let seconds: f32 = parts
        .iter()
        .rev()
        .skip(1)
        .enumerate()
        .map(|(index, part)| part * 60_f32.powi(index as i32))
        .sum();
    (seconds * fps + frames).max(0.0)
}

/// "0.42, 0, 0.58, 1" -> Bezier, falling back to the current curve when the
/// text is not four numbers.
pub fn parse_bezier(text: &str, fallback: Bezier) -> Bezier {
    let parts: Vec<f32> = text
        .split(',')
        .filter_map(|part| part.trim().parse::<f32>().ok())
        .collect();
    match parts[..] {
        [x1, y1, x2, y2] => Bezier { x1, y1, x2, y2 },
        _ => fallback,
    }
}

/// The ruler's tick spacings, in seconds, finest to coarsest.
const TICKS: [f32; 16] = [
    1.0 / 30.0,
    0.1,
    0.25,
    0.5,
    1.0,
    2.0,
    5.0,
    10.0,
    15.0,
    30.0,
    60.0,
    120.0,
    300.0,
    600.0,
    1800.0,
    3600.0,
];

pub fn tick_interval(seconds_per_pixel: f32) -> f32 {
    TICKS
        .iter()
        .copied()
        .find(|interval| interval / seconds_per_pixel >= 90.0)
        .unwrap_or(3600.0)
}

// ─── the dialogs ────────────────────────────────────────────────────────────

pub fn bytes(count: f32) -> String {
    if count >= 1_000_000_000.0 {
        format!("{:.1} GB", count / 1_000_000_000.0)
    } else if count >= 1_000_000.0 {
        format!("{:.0} MB", count / 1_000_000.0)
    } else {
        format!("{:.0} KB", (count / 1_000.0).max(1.0))
    }
}

/// Seconds as a rough remaining time. Rough on purpose: a countdown to the
/// second on an estimate that is not accurate to the second is theatre.
pub fn eta(seconds: f32) -> String {
    if seconds <= 1.0 {
        t("format.almostDone")
    } else if seconds < 60.0 {
        tf("format.sLeft", &[&format!("{seconds:.0}")])
    } else {
        tf(
            "format.minutesSecondsLeft",
            &[
                &format!("{:.0}", (seconds / 60.0).floor()),
                &format!("{:02.0}", seconds % 60.0),
            ],
        )
    }
}

/// Seconds as a rough length of time, for an estimate given before the
/// work starts: "40s", "12 min", "3 h 20 min". Rounded to the unit it is
/// said in, for the reason [`eta`] is.
pub fn span(seconds: f64) -> String {
    if seconds < 59.5 {
        tf("format.seconds", &[&format!("{:.0}", seconds.max(1.0))])
    } else if seconds < 3570.0 {
        tf("format.minutes", &[&format!("{:.0}", seconds / 60.0)])
    } else {
        let minutes = (seconds / 60.0).round() as u64;
        tf("format.hoursMinutes", &[&(minutes / 60), &(minutes % 60)])
    }
}

/// A running time the way a video player's corner says it: "0:06",
/// "12:30", "1:02:03". Whole seconds, rounded down, so a 5.9 second edit
/// does not claim a sixth.
pub fn running_time(seconds: f64) -> String {
    let whole = if seconds.is_finite() {
        seconds.max(0.0) as u64
    } else {
        0
    };
    let (hours, minutes, seconds) = (whole / 3600, whole / 60 % 60, whole % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn hex_of(colour: slint::Color) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        colour.red(),
        colour.green(),
        colour.blue()
    )
}

/// A waveform as SVG path commands in a 1x1 box: one column per slot, each
/// a bar standing on the floor, as tall as the loudest sample under it.
/// A level meter laid along the clip rather than the mirrored fish of a
/// waveform: the height of a bar is a level, read from one edge.
///
/// Drawn at unity gain, always. The clip's volume is applied where the
/// path is drawn, as a scale on its height, so a drag on the volume knob
/// moves the picture without asking for a new path: at two thousand bars
/// a rebuild, a parse and a tessellation per knob tick was the lag in the
/// lane. The part of a bar over the hot line is drawn there too, as the
/// same bars again in the hot colour, clipped to the band above the line.
///
/// Built from the engine's real peaks at the level that fits the column:
/// each column takes the extremes of the buckets under it, so a trim shows
/// the material it kept and a zoom shows the buckets it reveals. `columns`
/// is how many the drawing has room for - the clip's width in pixels, held
/// to a few thousand - and the path is normalised so the Path that renders
/// it stretches the box onto the clip's current width.
///
/// `floor` is the least a bar is drawn at. A drawing scaled by a volume
/// afterwards wants none: a floor raised before the scale flattens a quiet
/// passage into one strip that the volume only makes taller. The lane draws
/// its silence line apart instead.
pub fn wave_path(
    peaks: &concat_media::Pyramid,
    source_start: f32,
    duration: f32,
    columns: usize,
    bar: f32,
    floor: f32,
) -> String {
    /// Fewest columns worth drawing, and the most: enough that a clip a
    /// screen wide reads a column a pixel, few enough that the string stays
    /// under a few hundred kilobytes.
    const COLUMNS: std::ops::RangeInclusive<usize> = 8..=4096;

    if duration.is_nan() || duration <= 0.0 || peaks.finest().is_empty() {
        return String::new();
    }
    let columns = columns.clamp(*COLUMNS.start(), *COLUMNS.end());
    let level = peaks.level_for(duration / columns as f32);
    let mut path = String::with_capacity(columns * 56);

    // Each bar is the peak of everything under its pitch, drawn on the
    // leading `bar` of it: the rest is the gap that makes it a bar and
    // not a run of columns. Bars stand on the floor, the way phone editors
    // draw a clip's sound: a beat reads as a spike up and silence as a hairline
    // along the foot. They stood about the centre line for a while (#105),
    // and the mirrored fish read as a shape, not as a level.
    let bar = bar.clamp(0.1, 1.0);
    let pitch = 1.0 / columns as f32;
    for column in 0..columns {
        let left = column as f32 * pitch;
        let (low, high) = level.extremes(
            source_start + left * duration,
            source_start + (left + pitch) * duration,
        );
        let right = left + pitch * bar;
        push_bar(&mut path, left, right, high.max(-low).max(floor));
    }
    path
}

/// One bar from `left` to `right` of the 1x1 box, standing on its floor
/// and `amplitude` of the box tall.
fn push_bar(path: &mut String, left: f32, right: f32, amplitude: f32) {
    let top = 1.0 - amplitude.clamp(0.0, 1.0);
    path.push_str(&format!(
        "M {left:.4} {top:.4} L {right:.4} {top:.4} \
         L {right:.4} 1.0000 L {left:.4} 1.0000 Z "
    ));
}

/// A lane bar's pitch on screen, in pixels: one bar, and the gap after
/// it, every three. Fewer bars than pixels by that factor, and a rebuild,
/// a parse and a tessellation a third the size: at a zoom where seconds
/// of audio sit under a pixel, a bar a pixel was work that drew nothing
/// a bar every three does not.
pub const WAVE_PITCH: f32 = 3.0;

/// How much of a lane bar's pitch the bar takes; the rest is the gap.
/// Two pixels of three: a thin candle with a pixel of air after it. The
/// bin's cards, at a few dozen bars across, keep a fuller bar of their
/// own; see `media_bin`.
pub const WAVE_BAR: f32 = 2.0 / 3.0;

/// The least a bar is drawn at where nothing scales the drawing after it:
/// silence still draws a sliver, a hairline along the floor rather than a
/// gap.
pub const WAVE_FLOOR: f32 = 0.024;

/// An envelope already reduced to one peak a bar - a library sound's,
/// read once at import - drawn the way [`wave_path`] draws a file's: bars
/// standing on the floor, each the leading `bar` of its pitch, in a 1x1
/// box.
pub fn bars_path(bars: &[f32], bar: f32) -> String {
    /// See `wave_path`: silence is a hairline, not a gap.
    const FLOOR: f32 = WAVE_FLOOR;
    if bars.is_empty() {
        return String::new();
    }
    let bar = bar.clamp(0.1, 1.0);
    let pitch = 1.0 / bars.len() as f32;
    let mut path = String::with_capacity(bars.len() * 56);
    for (column, amplitude) in bars.iter().enumerate() {
        let left = column as f32 * pitch;
        let right = left + pitch * bar;
        push_bar(&mut path, left, right, amplitude.max(FLOOR));
    }
    path
}

/// How many bars a span of `seconds` gets at `seconds_per_pixel`: one a
/// [`WAVE_PITCH`], rounded up to the next sixteen so a zoom rebuilds the
/// path at each step of that and not at every pixel, held to what
/// `wave_path` draws. The span is the window of a clip on screen (see
/// `Studio::wave`), so the cap is a screen's worth and a bar is never
/// stretched past its pitch.
pub fn wave_columns(seconds: f32, seconds_per_pixel: f32) -> usize {
    if seconds.is_nan() || seconds <= 0.0 || seconds_per_pixel.is_nan() || seconds_per_pixel <= 0.0
    {
        return 8;
    }
    let pixels = (seconds / seconds_per_pixel).ceil().max(1.0);
    let bars = (pixels / WAVE_PITCH).ceil() as usize;
    bars.div_ceil(16).max(1).saturating_mul(16).clamp(8, 4096)
}

/// A moment in the past, in the words a recents row wants: "just now",
/// "yesterday", "5 days ago".
pub fn when_phrase(opened_at_millis: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let seconds = now.saturating_sub(opened_at_millis) / 1000;
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    if minutes < 2 {
        t("format.justNow")
    } else if hours < 1 {
        tf("format.minutesAgo", &[&minutes])
    } else if hours < 2 {
        t("format.anHourAgo")
    } else if days < 1 {
        tf("format.hoursAgo", &[&hours])
    } else if days == 1 {
        t("format.yesterday")
    } else if days < 30 {
        tf("format.daysAgo", &[&days])
    } else {
        tf("format.monthsAgo", &[&(days / 30)])
    }
}

/// What a person types into a colour field: `#rgb`, `#rgba`, `#rrggbb` or
/// `#rrggbbaa`, the hash optional, case ignored. `None` for anything else,
/// so the field can keep what it had rather than go black.
pub fn parse_colour(text: &str) -> Option<slint::Color> {
    let digits = text.trim().trim_start_matches('#');
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let nibble = |at: usize| u8::from_str_radix(digits.get(at..at + 1)?, 16).ok();
    let byte = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    match digits.len() {
        3 | 4 => {
            let wide = |at: usize| nibble(at).map(|n| n * 17);
            let alpha = if digits.len() == 4 { wide(3)? } else { 255 };
            Some(slint::Color::from_argb_u8(
                alpha,
                wide(0)?,
                wide(1)?,
                wide(2)?,
            ))
        }
        6 | 8 => {
            let alpha = if digits.len() == 8 { byte(6)? } else { 255 };
            Some(slint::Color::from_argb_u8(
                alpha,
                byte(0)?,
                byte(2)?,
                byte(4)?,
            ))
        }
        _ => None,
    }
}

/// "#rrggbb" when opaque, else "#rrggbbaa" - at zero too. For a colour
/// whose alpha is a dial of its own, like a stroke's: an opacity turned
/// down to nothing must not take the colour with it, or turning it back
/// up brings back black.
pub fn hex_rgba(colour: slint::Color) -> String {
    match colour.alpha() {
        255 => hex_of(colour),
        alpha => format!("{}{alpha:02x}", hex_of(colour)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_frame_counts_move_from_the_playhead() {
        for (text, frame) in [("+10", 70.0), ("+10f", 70.0), ("-10", 50.0), ("-10f", 50.0)] {
            assert_eq!(parse_frames(text, 30.0, 60.0), frame, "{text}");
        }
        assert_eq!(parse_frames("-10", 30.0, 3.0), 0.0);
        assert_eq!(parse_frames("+10", 29.97, 1795.0), 1805.0);
    }

    #[test]
    fn a_typed_timecode_supplies_its_own_starting_frame() {
        assert_eq!(parse_frames("00:00:01:00+10f", 30.0, 60.0), 40.0);
        assert_eq!(parse_frames("00:00:01:00-10", 30.0, 60.0), 20.0);
        assert_eq!(parse_frames("00:00:59:29+1", 29.97, 60.0), 1800.0);
        assert_eq!(parse_frames("1:00-1f", 23.976, 60.0), 23.0);
        assert_eq!(parse_frames("12", 30.0, 60.0), 12.0);
        assert_eq!(parse_frames("3:00", 30.0, 60.0), 90.0);
        assert_eq!(parse_frames("01:02:03:04", 29.97, 60.0), 111694.0);
    }

    #[test]
    fn an_invalid_frame_offset_leaves_the_playhead_in_place() {
        for text in [
            "+",
            "-f",
            "+1.5",
            "+10ff",
            "--2",
            "1:00+2-3",
            "bad+10",
            "1::00-1",
            "+99999999999",
        ] {
            assert_eq!(parse_frames(text, 30.0, 60.0), 60.0, "{text}");
        }
    }

    #[test]
    fn a_typed_colour_is_read_in_every_length_and_refused_otherwise() {
        let lime = slint::Color::from_rgb_u8(0xcb, 0xf5, 0x3f);
        assert_eq!(parse_colour("#cbf53f"), Some(lime));
        assert_eq!(parse_colour("CBF53F"), Some(lime));
        assert_eq!(parse_colour("  #cbf53f  "), Some(lime));
        assert_eq!(
            parse_colour("#fff"),
            Some(slint::Color::from_rgb_u8(255, 255, 255))
        );
        assert_eq!(
            parse_colour("#f008"),
            Some(slint::Color::from_argb_u8(0x88, 255, 0, 0))
        );
        assert_eq!(
            parse_colour("#00000000"),
            Some(slint::Color::from_argb_u8(0, 0, 0, 0))
        );
        for junk in [
            "", "#", "#12", "#12345", "#1234567", "#ggg", "red", "#cbf53f9",
        ] {
            assert_eq!(parse_colour(junk), None, "{junk:?}");
        }
        // A stroke at zero opacity keeps its colour spelled.
        assert_eq!(
            hex_rgba(slint::Color::from_argb_u8(0, 0xcb, 0xf5, 0x3f)),
            "#cbf53f00"
        );
        assert_eq!(hex_rgba(lime), "#cbf53f");
    }

    #[test]
    fn a_waveform_has_one_floored_bar_per_column() {
        let peaks = concat_media::Pyramid::of(concat_media::Peaks {
            min: vec![-0.5; 2000],
            max: vec![0.5; 2000],
            buckets_per_second: 1000.0,
        });
        let wave = wave_path(&peaks, 0.0, 2.0, 128, WAVE_BAR, WAVE_FLOOR);
        assert_eq!(wave.matches('M').count(), 128);
        // A bar stands on the floor: its top is one less its height.
        assert!(
            wave.contains(" 0.5000 L") && wave.contains(" 1.0000 Z"),
            "half amplitude, floored: {wave}"
        );
        assert!(wave_path(&peaks, 0.0, 0.0, 128, WAVE_BAR, WAVE_FLOOR).is_empty());
        assert!(wave_path(&peaks, 0.0, f32::NAN, 128, WAVE_BAR, WAVE_FLOOR).is_empty());
        // The column count is held to what is worth drawing, either way.
        assert_eq!(
            wave_path(&peaks, 0.0, 2.0, 0, WAVE_BAR, WAVE_FLOOR)
                .matches('M')
                .count(),
            8
        );
        assert_eq!(
            wave_path(&peaks, 0.0, 2.0, 1_000_000, WAVE_BAR, WAVE_FLOOR)
                .matches('M')
                .count(),
            4096
        );
        // A bar takes `bar` of its pitch; the rest is the gap.
        let eight = wave_path(&peaks, 0.0, 2.0, 8, 0.75, WAVE_FLOOR);
        assert!(eight.contains("M 0.0000 0.5000 L 0.0938 0.5000"), "{eight}");
        assert!(eight.contains("M 0.1250 0.5000 L 0.2188 0.5000"), "{eight}");
        let thin = wave_path(&peaks, 0.0, 2.0, 8, 0.5, WAVE_FLOOR);
        assert!(thin.contains("M 0.0000 0.5000 L 0.0625 0.5000"), "{thin}");
        // Held to a sliver at the least, and never over the pitch.
        let hair = wave_path(&peaks, 0.0, 2.0, 8, 0.0, WAVE_FLOOR);
        assert!(hair.contains("M 0.0000 0.5000 L 0.0125 0.5000"), "{hair}");
        let solid = wave_path(&peaks, 0.0, 2.0, 8, 7.0, WAVE_FLOOR);
        assert!(solid.contains("M 0.0000 0.5000 L 0.1250 0.5000"), "{solid}");
        // Silence is a sliver on the floor, never a gap.
        let silence = concat_media::Pyramid::of(concat_media::Peaks {
            min: vec![0.0; 100],
            max: vec![0.0; 100],
            buckets_per_second: 100.0,
        });
        let flat = wave_path(&silence, 0.0, 1.0, 10, WAVE_BAR, WAVE_FLOOR);
        assert_eq!(flat.matches('M').count(), 10);
        assert!(flat.contains(" 0.9760 L"), "{flat}");
    }

    /// With no floor a quiet passage keeps its shape - the lane scales it
    /// by the clip's volume afterwards, and a floor raised first would have
    /// made every bar one height - and silence is no height at all.
    #[test]
    fn a_quiet_passage_keeps_its_shape_with_no_floor() {
        let level = |bucket: usize| {
            if (bucket / 10).is_multiple_of(2) {
                0.01
            } else {
                0.005
            }
        };
        let quiet = concat_media::Pyramid::of(concat_media::Peaks {
            min: (0..100).map(|bucket| -level(bucket)).collect(),
            max: (0..100).map(level).collect(),
            buckets_per_second: 100.0,
        });
        let wave = wave_path(&quiet, 0.0, 1.0, 10, WAVE_BAR, 0.0);
        let bars: Vec<&str> = wave.split('Z').filter(|bar| bar.contains('M')).collect();
        assert_eq!(bars.len(), 10);
        assert!(
            bars[0].contains(" 0.9900 L") && bars[0].contains(" 1.0000 "),
            "{wave}"
        );
        assert!(
            bars[1].contains(" 0.9950 L") && bars[1].contains(" 1.0000 "),
            "{wave}"
        );
        let floored = wave_path(&quiet, 0.0, 1.0, 10, WAVE_BAR, WAVE_FLOOR);
        assert!(
            !floored.contains(" 0.9900 L"),
            "the floor flattens it: {floored}"
        );

        let silence = concat_media::Pyramid::of(concat_media::Peaks {
            min: vec![0.0; 100],
            max: vec![0.0; 100],
            buckets_per_second: 100.0,
        });
        let none = wave_path(&silence, 0.0, 1.0, 10, WAVE_BAR, 0.0);
        assert!(!none.contains(" 0.9760 L"), "{none}");
        assert!(none.contains(" 1.0000 L"), "{none}");
    }

    /// A zoomed-in clip reads the fine buckets: a single loud millisecond
    /// shows in one column at a column a millisecond, and is folded into
    /// its neighbours' column, still at full height, when a column is a
    /// tenth of a second.
    #[test]
    fn zooming_in_reveals_the_fine_buckets_and_never_loses_a_peak() {
        let mut min = vec![0.0; 1000];
        let mut max = vec![0.0; 1000];
        min[500] = -1.0;
        max[500] = 1.0;
        let peaks = concat_media::Pyramid::of(concat_media::Peaks {
            min,
            max,
            buckets_per_second: 1000.0,
        });
        // A full-scale spike is a column whose bar reaches the top: a
        // closed shape with a corner at the top.
        let spikes = |path: &str| {
            path.split('Z')
                .filter(|bar| bar.contains(" 0.0000 L"))
                .count()
        };
        let fine = wave_path(&peaks, 0.0, 1.0, 1000, WAVE_BAR, WAVE_FLOOR);
        assert_eq!(spikes(&fine), 1, "one column carries the spike: {fine}");
        let coarse = wave_path(&peaks, 0.0, 1.0, 10, WAVE_BAR, WAVE_FLOOR);
        assert_eq!(
            spikes(&coarse),
            1,
            "the spike survives the fold, in one column"
        );
        let trimmed = wave_path(&peaks, 0.6, 0.4, 10, WAVE_BAR, WAVE_FLOOR);
        assert!(
            !trimmed.contains(" 0.0000 L"),
            "a trim past the spike does not show it"
        );
    }

    #[test]
    fn bars_follow_the_zoom_in_steps_of_sixteen() {
        assert_eq!(
            wave_columns(10.0, 0.05),
            80,
            "200 px is 67 bars, rounds up to 80"
        );
        assert_eq!(wave_columns(10.0, 0.01), 336, "1000 px is 334 bars");
        assert_eq!(
            wave_columns(600.0, 0.01),
            4096,
            "held to the most worth drawing"
        );
        assert_eq!(wave_columns(0.1, 0.05), 16, "never under a step");
        assert_eq!(wave_columns(0.0, 0.05), 8);
        assert_eq!(wave_columns(f32::NAN, 0.05), 8);
        assert_eq!(wave_columns(10.0, 0.0), 8);
    }

    #[test]
    fn phrases_are_coarse() {
        let _english = crate::i18n::language_lock();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0);
        assert_eq!(when_phrase(now), "just now");
        assert_eq!(when_phrase(now - 86_400_000 - 1000), "yesterday");
        assert_eq!(when_phrase(now - 3 * 86_400_000), "3 days ago");
    }

    #[test]
    fn a_running_time_reads_as_a_player_says_it() {
        assert_eq!(running_time(0.0), "0:00");
        assert_eq!(running_time(5.9), "0:05");
        assert_eq!(running_time(754.0), "12:34");
        assert_eq!(running_time(3725.0), "1:02:05");
        assert_eq!(running_time(f64::NAN), "0:00");
    }

    #[test]
    fn an_estimate_is_said_in_the_unit_that_fits_it() {
        let _english = crate::i18n::language_lock();
        assert_eq!(span(0.2), "1s");
        assert_eq!(span(42.4), "42s");
        assert_eq!(span(59.6), "1 min");
        assert_eq!(span(12.0 * 60.0 + 10.0), "12 min");
        assert_eq!(span(3600.0), "1 h 0 min");
        assert_eq!(span(3.0 * 3600.0 + 20.0 * 60.0), "3 h 20 min");
    }
}
