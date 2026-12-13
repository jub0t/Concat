// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A title's underline and strikethrough: a rule under or through each
//! line, where the face's own metrics put it and as thick as they say, or
//! from the em where the face says nothing; never thinner than a pixel; in
//! the look's own size; painted with the words, so it wears their fill,
//! outline and shadow; and never moving a word.
//!
//! Measured in the gap between two capital I's: the rule runs under the
//! spaces too, and nothing else is painted there, so a column of the gap
//! holds the rule alone. The baseline is the foot of the I's stem, a plain
//! rectangle in the bundled face.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{
    Align, BUNDLED_FAMILY, Fonts, RenderedFrame, TitleRun, TitleStyle, render, render_frame,
};

const WIDE: u32 = 1920;
const TALL: u32 = 1080;
/// A title a tenth of the frame tall: its em, in pixels.
const SIZE: f64 = 0.1;
const EM: f32 = 108.0;
/// The bundled face's capital I is a stem 697 of 1000 units tall, standing
/// on the baseline.
const STEM: f32 = 0.697;
/// How far a measured edge may be from the one drawn: the anti-aliasing
/// samples a quarter of a pixel apart, at either edge.
const SLACK: f32 = 0.35;

/// The bundled face's own rules, in its units of 1000: the underline's
/// centre 121 below the baseline, the strikeout's 296 above, both 40 thick.
const UNDER_AT: f32 = 0.121 * EM;
const STRIKE_AT: f32 = -0.296 * EM;
const RULE: f32 = 0.040 * EM;
/// The rules of a face that does not say: a tenth of the em below the
/// baseline, three tenths above, a twentieth of the em thick.
const GUESSED_UNDER_AT: f32 = 0.1 * EM;
const GUESSED_STRIKE_AT: f32 = -0.3 * EM;
const GUESSED_RULE: f32 = 0.05 * EM;

const HANKEN_REGULAR: &[u8] = include_bytes!("../fonts/HankenGrotesk-Regular.ttf");

fn title(content: &str, family: &str) -> TitleStyle {
    TitleStyle {
        content: content.to_owned(),
        font_family: family.to_owned(),
        font_size: SIZE,
        font_weight: 400.0,
        italic: false,
        underline: false,
        strikethrough: false,
        color: "#ffffff".to_owned(),
        align: Align::Center,
        stroke_width: 0.0,
        stroke_color: "#000000".to_owned(),
        shadow: false,
        background: String::new(),
        background_radius: 0.0,
        background_padding_x: 0.0,
        background_padding_y: 0.0,
        line_height: 1.2,
        tracking: 0.0,
        max_width: 0.0,
        max_height: 0.0,
        corners: None,
        runs: Vec::new(),
        finish: None,
    }
}

/// `style` with its rules as asked.
fn ruled(style: &TitleStyle, underline: bool, strikethrough: bool) -> TitleStyle {
    TitleStyle {
        underline,
        strikethrough,
        ..style.clone()
    }
}

fn paint(fonts: &Fonts, style: &TitleStyle) -> RenderedFrame {
    render_frame(fonts, style, WIDE, TALL).expect("the title paints")
}

/// Column `x`'s coverage, row by row, 0 to 1.
fn column(frame: &RenderedFrame, x: i32) -> Vec<f32> {
    assert!(
        x >= 0 && (x as u32) < frame.width,
        "column {x} is on the canvas"
    );
    (0..frame.height as usize)
        .map(|y| {
            let at = (y * frame.width as usize + x as usize) * 4;
            f32::from(frame.rgba[at + 3]) / 255.0
        })
        .collect()
}

/// The coverage in `rows`: its centre, in pixels from the canvas's top
/// (a row's centre half a pixel down it), and how much there is, which
/// for a rule is its thickness.
fn band(coverage: &[f32], rows: std::ops::Range<usize>) -> (f32, f32) {
    let (mut sum, mut moment) = (0.0_f32, 0.0_f32);
    for y in rows {
        sum += coverage[y];
        moment += coverage[y] * (y as f32 + 0.5);
    }
    assert!(sum > 0.0, "something is painted there");
    (moment / sum, sum)
}

/// Where two I's apart are measured: the baseline, from the first I's
/// stem in `plain`, and a column in the middle of the gap, empty in
/// `plain`.
struct Gap {
    baseline: f32,
    x: i32,
}

fn gap_of(plain: &RenderedFrame, em: f32) -> Gap {
    assert_eq!(plain.words.len(), 2, "two words: {:?}", plain.words);
    let (first, second) = (plain.words[0], plain.words[1]);
    // The stem runs from 79 to 167 thousandths of the em into the word.
    let stem_x = first.x + (0.123 * em).round() as i32;
    let (centre, height) = band(&column(plain, stem_x), 0..plain.height as usize);
    assert!(
        (height - STEM * em).abs() < SLACK,
        "the stem is {height} tall, not {}",
        STEM * em
    );
    let x = (first.x + first.width as i32 + second.x) / 2;
    let empty: f32 = column(plain, x).iter().sum();
    assert!(empty == 0.0, "nothing in the gap of a plain title: {empty}");
    Gap {
        baseline: centre + height / 2.0,
        x,
    }
}

fn near(got: f32, want: f32, what: &str) {
    assert!(
        (got - want).abs() < SLACK,
        "{what}: got {got}, expected {want}"
    );
}

/// A rule's place from the baseline (down is positive) and thickness, in
/// the gap of `frame`, in the rows above the baseline or below it.
fn rule(frame: &RenderedFrame, gap: &Gap, above: bool) -> (f32, f32) {
    let split = gap.baseline.round() as usize;
    let rows = if above {
        0..split
    } else {
        split..frame.height as usize
    };
    let (centre, thickness) = band(&column(frame, gap.x), rows);
    (centre - gap.baseline, thickness)
}

// -- assembled faces: the bundled one with its rule metrics taken out --

fn push16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn tables_of(font: &[u8]) -> BTreeMap<[u8; 4], Vec<u8>> {
    let long = |at: usize| {
        u32::from_be_bytes([font[at], font[at + 1], font[at + 2], font[at + 3]]) as usize
    };
    let count = usize::from(u16::from_be_bytes([font[4], font[5]]));
    (0..count)
        .map(|index| {
            let record = 12 + 16 * index;
            let tag = [
                font[record],
                font[record + 1],
                font[record + 2],
                font[record + 3],
            ];
            let (offset, length) = (long(record + 8), long(record + 12));
            (tag, font[offset..offset + length].to_vec())
        })
        .collect()
}

/// A font file of `tables`, in tag order, each on a four-byte boundary.
fn font_from(tables: &BTreeMap<[u8; 4], Vec<u8>>) -> Vec<u8> {
    let count = tables.len();
    let power = 1usize << (usize::BITS - 1 - count.leading_zeros());
    let mut out = Vec::new();
    push32(&mut out, 0x0001_0000);
    push16(&mut out, count as u16);
    push16(&mut out, (power * 16) as u16);
    push16(&mut out, power.trailing_zeros() as u16);
    push16(&mut out, ((count - power) * 16) as u16);
    let mut offset = 12 + 16 * count;
    for (tag, data) in tables {
        let check = data.chunks(4).fold(0u32, |sum, piece| {
            let mut word = [0u8; 4];
            word[..piece.len()].copy_from_slice(piece);
            sum.wrapping_add(u32::from_be_bytes(word))
        });
        out.extend_from_slice(tag);
        push32(&mut out, check);
        push32(&mut out, offset as u32);
        push32(&mut out, data.len() as u32);
        offset += data.len().next_multiple_of(4);
    }
    for data in tables.values() {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

/// A naming table that calls the face `family`, Regular, in Windows
/// Unicode English.
fn names(family: &str) -> Vec<u8> {
    let records = [
        (1u16, family.to_owned()),
        (2, "Regular".to_owned()),
        (4, format!("{family} Regular")),
        (6, format!("{}-Regular", family.replace(' ', ""))),
    ];
    let texts: Vec<Vec<u8>> = records
        .iter()
        .map(|(_, text)| text.encode_utf16().flat_map(u16::to_be_bytes).collect())
        .collect();
    let mut out = Vec::new();
    push16(&mut out, 0);
    push16(&mut out, records.len() as u16);
    push16(&mut out, (6 + 12 * records.len()) as u16);
    let mut offset = 0;
    for ((id, _), text) in records.iter().zip(&texts) {
        for value in [3, 1, 0x0409, *id, text.len() as u16, offset as u16] {
            push16(&mut out, value);
        }
        offset += text.len();
    }
    for text in &texts {
        out.extend_from_slice(text);
    }
    out
}

/// The bundled face, renamed `family`, without the tables in `without`.
fn face_without(family: &str, without: &[[u8; 4]]) -> Vec<u8> {
    let mut tables = tables_of(HANKEN_REGULAR);
    for tag in without {
        assert!(tables.remove(tag).is_some(), "the face had {tag:?}");
    }
    tables.insert(*b"name", names(family));
    font_from(&tables)
}

/// The bundled faces and the assembled ones, installed from files as a
/// project's fonts are; the files go when this does.
struct Installed {
    fonts: Fonts,
    files: Vec<PathBuf>,
}

impl Drop for Installed {
    fn drop(&mut self) {
        for file in &self.files {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn install(faces: &[(&str, Vec<u8>)]) -> Installed {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let mut installed = Installed {
        fonts: Fonts::bundled(),
        files: Vec::new(),
    };
    for (family, face) in faces {
        let file = std::env::temp_dir().join(format!(
            "concat-text-rules-{}-{}.ttf",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&file, face).expect("the face is written");
        installed.files.push(file.clone());
        assert!(installed.fonts.add_file(&file), "{family} loads");
        assert!(
            installed
                .fonts
                .families()
                .iter()
                .any(|known| known.as_str() == *family),
            "{family} is known"
        );
        assert!(
            installed.fonts.missing(family, 400, "I").is_empty(),
            "{family} draws the I"
        );
    }
    installed
}

// -- the tests --

/// A rule changes the picture and nothing else: the words' boxes, the
/// block's size and the canvas stay, on every line, and the file a title
/// is exported as carries the same words as the live picture.
#[test]
fn rules_change_pixels_but_never_move_a_word() {
    let fonts = Fonts::bundled();
    let plain = title("First line\nSecond line", BUNDLED_FAMILY);
    let base = render_frame(&fonts, &plain, 640, 360).expect("paints");
    for (underline, strikethrough) in [(true, false), (false, true), (true, true)] {
        let style = ruled(&plain, underline, strikethrough);
        let painted = render_frame(&fonts, &style, 640, 360).expect("paints");
        let what = format!("underline {underline}, strikethrough {strikethrough}");
        assert_ne!(painted.rgba, base.rgba, "{what}: a rule is painted");
        assert_eq!(painted.words, base.words, "{what}");
        assert_eq!(
            (painted.width, painted.height),
            (base.width, base.height),
            "{what}"
        );
        assert_eq!(
            (painted.block_width, painted.block_height),
            (base.block_width, base.block_height),
            "{what}"
        );
        let exported = render(&fonts, &style, 640, 360).expect("paints");
        assert_eq!(
            exported.words, painted.words,
            "{what}: export and live agree"
        );
    }
}

/// With a face that gives its rules, they sit where it says and are as
/// thick as it says: the underline below the baseline, the strikeout
/// above, both drawn together where both are asked for.
#[test]
fn rules_sit_where_the_face_puts_them() {
    let fonts = Fonts::bundled();
    let plain = title("I   I", BUNDLED_FAMILY);
    let gap = gap_of(&paint(&fonts, &plain), EM);
    let under = paint(&fonts, &ruled(&plain, true, false));
    let (at, thick) = rule(&under, &gap, false);
    near(at, UNDER_AT, "underline's place");
    near(thick, RULE, "underline's thickness");
    let empty: f32 = column(&under, gap.x)[..gap.baseline.round() as usize]
        .iter()
        .sum();
    assert!(empty == 0.0, "an underline alone is all below the baseline");
    let struck = paint(&fonts, &ruled(&plain, false, true));
    let (at, thick) = rule(&struck, &gap, true);
    near(at, STRIKE_AT, "strikeout's place");
    near(thick, RULE, "strikeout's thickness");
    let both = paint(&fonts, &ruled(&plain, true, true));
    let (at, thick) = rule(&both, &gap, false);
    near(at, UNDER_AT, "underline's place, with both");
    near(thick, RULE, "underline's thickness, with both");
    let (at, thick) = rule(&both, &gap, true);
    near(at, STRIKE_AT, "strikeout's place, with both");
    near(thick, RULE, "strikeout's thickness, with both");
}

/// A face with no underline metrics, or no strikeout metrics either, has
/// its rules placed and sized from the em; the one it does give is still
/// its own.
#[test]
fn a_face_that_does_not_say_has_its_rules_from_the_em() {
    let (no_under, neither) = ("Concat Rule Probe A", "Concat Rule Probe B");
    let a = face_without(no_under, &[*b"post"]);
    let b = face_without(neither, &[*b"post", *b"OS/2"]);
    let parsed = ttf_parser::Face::parse(&a, 0).expect("A parses");
    assert!(parsed.underline_metrics().is_none() && parsed.strikeout_metrics().is_some());
    let parsed = ttf_parser::Face::parse(&b, 0).expect("B parses");
    assert!(parsed.underline_metrics().is_none() && parsed.strikeout_metrics().is_none());
    let installed = install(&[(no_under, a), (neither, b)]);
    let fonts = &installed.fonts;

    let plain = title("I   I", no_under);
    let gap = gap_of(&paint(fonts, &plain), EM);
    let both = paint(fonts, &ruled(&plain, true, true));
    let (at, thick) = rule(&both, &gap, false);
    near(at, GUESSED_UNDER_AT, "guessed underline's place");
    near(thick, GUESSED_RULE, "guessed underline's thickness");
    let (at, thick) = rule(&both, &gap, true);
    near(at, STRIKE_AT, "the face's own strikeout's place");
    near(thick, RULE, "the face's own strikeout's thickness");

    let plain = title("I   I", neither);
    let gap = gap_of(&paint(fonts, &plain), EM);
    let both = paint(fonts, &ruled(&plain, true, true));
    let (at, thick) = rule(&both, &gap, false);
    near(at, GUESSED_UNDER_AT, "guessed underline's place");
    near(thick, GUESSED_RULE, "guessed underline's thickness");
    let (at, thick) = rule(&both, &gap, true);
    near(at, GUESSED_STRIKE_AT, "guessed strikeout's place");
    near(thick, GUESSED_RULE, "guessed strikeout's thickness");
}

/// At the smallest size a title has, the face's rules are a fifth of a
/// pixel: drawn a pixel thick instead, so they show.
#[test]
fn a_rule_is_never_thinner_than_a_pixel() {
    let fonts = Fonts::bundled();
    let plain = TitleStyle {
        font_size: 0.005,
        ..title(&format!("I{}I", " ".repeat(20)), BUNDLED_FAMILY)
    };
    let x = {
        let frame = paint(&fonts, &plain);
        assert_eq!(frame.words.len(), 2, "two words");
        let (first, second) = (frame.words[0], frame.words[1]);
        let x = (first.x + first.width as i32 + second.x) / 2;
        let empty: f32 = column(&frame, x).iter().sum();
        assert!(empty == 0.0, "nothing in the gap of a plain title");
        x
    };
    for (underline, strikethrough) in [(true, false), (false, true)] {
        let frame = paint(&fonts, &ruled(&plain, underline, strikethrough));
        let thickness: f32 = column(&frame, x).iter().sum();
        assert!(
            (0.7..=1.3).contains(&thickness),
            "underline {underline}: a pixel thick, not {thickness}"
        );
    }
}

/// Some words in a look of their own at twice the title's size have their
/// rule at their size: twice as far from the baseline, twice as thick.
#[test]
fn a_looks_rule_is_drawn_at_the_looks_size() {
    let fonts = Fonts::bundled();
    let run = |underline: Option<bool>| TitleRun {
        start: 1,
        end: 5,
        font_scale: Some(2.0),
        underline,
        ..TitleRun::default()
    };
    let plain = TitleStyle {
        runs: vec![run(None)],
        ..title("I   I", BUNDLED_FAMILY)
    };
    let gap = gap_of(&paint(&fonts, &plain), EM);
    let ruled_run = TitleStyle {
        runs: vec![run(Some(true))],
        ..plain.clone()
    };
    let frame = paint(&fonts, &ruled_run);
    let (at, thick) = rule(&frame, &gap, false);
    near(at, 2.0 * UNDER_AT, "the bigger look's underline place");
    near(thick, 2.0 * RULE, "the bigger look's underline thickness");
}

/// A rule is painted with its words: in their fill, inside their outline,
/// over their shadow.
#[test]
fn a_rule_wears_the_fill_the_outline_and_the_shadow() {
    let fonts = Fonts::bundled();
    let base = title("I   I", BUNDLED_FAMILY);
    let gap = gap_of(&paint(&fonts, &base), EM);
    let pixels = |frame: &RenderedFrame| -> Vec<[u8; 4]> {
        (0..frame.height as usize)
            .map(|y| {
                let at = (y * frame.width as usize + gap.x as usize) * 4;
                [
                    frame.rgba[at],
                    frame.rgba[at + 1],
                    frame.rgba[at + 2],
                    frame.rgba[at + 3],
                ]
            })
            .collect()
    };

    // The fill.
    let red = TitleStyle {
        color: "#ff0000".to_owned(),
        ..base.clone()
    };
    let solid_red = pixels(&paint(&fonts, &ruled(&red, true, false)))
        .iter()
        .filter(|[r, g, b, a]| *a > 200 && *r > 180 && *g < 80 && *b < 80)
        .count();
    assert!(
        solid_red >= 3,
        "a red title's rule is red: {solid_red} rows"
    );

    // The outline: blue around the white rule, and nothing in the gap
    // without one.
    let outlined = TitleStyle {
        stroke_width: 0.004,
        stroke_color: "#0000ff".to_owned(),
        ..base.clone()
    };
    let blue = |frame: &RenderedFrame| {
        pixels(frame)
            .iter()
            .filter(|[r, g, b, a]| *a > 100 && *b > 180 && *r < 80 && *g < 80)
            .count()
    };
    let with_rule = paint(&fonts, &ruled(&outlined, true, false));
    assert!(blue(&with_rule) >= 2, "the rule is outlined");
    let without = paint(&fonts, &outlined);
    let empty: f32 = column(&without, gap.x).iter().sum();
    assert!(empty == 0.0, "no rule, nothing in the gap: {empty}");

    // The shadow: something dark below the rule, only with both.
    let shadowed = TitleStyle {
        shadow: true,
        ..base.clone()
    };
    let below_the_rule = |frame: &RenderedFrame| {
        let start = (gap.baseline + UNDER_AT + RULE / 2.0 + 1.5).ceil() as usize;
        pixels(frame)[start..start + 25]
            .iter()
            .filter(|[r, g, b, a]| *a > 0 && *r < 100 && *g < 100 && *b < 100)
            .count()
    };
    assert!(
        below_the_rule(&paint(&fonts, &ruled(&shadowed, true, false))) > 0,
        "the rule casts the words' shadow"
    );
    assert_eq!(
        below_the_rule(&paint(&fonts, &ruled(&base, true, false))),
        0,
        "no shadow asked, none cast"
    );
    let unruled: f32 = column(&paint(&fonts, &shadowed), gap.x).iter().sum();
    assert!(unruled == 0.0, "no rule, no shadow in the gap: {unruled}");
}
