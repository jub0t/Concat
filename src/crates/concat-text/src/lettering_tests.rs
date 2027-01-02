// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah
//! A caret, a click and a selection against the letters as painted.

use crate::tests::style;
use crate::{Align, Fonts, Lettering, TitleRun, TitleStyle, lettering, render_frame, word_at};

const FRAME: (u32, u32) = (640, 360);

fn letters(style: &TitleStyle) -> Lettering {
    lettering(&Fonts::bundled(), style, FRAME.0, FRAME.1).expect("laid out")
}

#[test]
fn a_click_on_a_projected_caret_finds_its_letter() {
    let mut title = style("tilted text");
    title.corners = Some([[0.0, 0.25], [1.1, -0.1], [0.9, 1.1], [0.1, 0.8]]);
    let letters = letters(&title);
    let (x, top, bottom) = letters.caret(3);
    let at = (f64::from(x), f64::from(top + bottom) / 2.0);
    let painted = letters.project(at);
    assert_ne!(at, painted);
    let (x, y) = letters.unproject(painted);
    assert!((x - at.0).abs() < 1e-6 && (y - at.1).abs() < 1e-6);
    assert_eq!(letters.hit(x as f32, y as f32), 3);
}

/// The words' boxes the painter reports are the boxes of a selection of
/// each word, in every alignment, wrapped, and with a bigger word among them.
#[test]
fn a_selected_word_is_boxed_where_it_is_painted() {
    let content = "one two three\nfour five";
    for align in [Align::Left, Align::Center, Align::Right] {
        for max_width in [0.0, 0.3] {
            let mut style = style(content);
            style.align = align;
            style.max_width = max_width;
            style.runs = vec![TitleRun {
                start: 4,
                end: 7,
                font_scale: Some(1.6),
                ..TitleRun::default()
            }];
            let painted = render_frame(&Fonts::bundled(), &style, FRAME.0, FRAME.1).unwrap();
            let letters = letters(&style);
            let spans = [(0, 3), (4, 7), (8, 13), (14, 18), (19, 23)];
            assert_eq!(painted.words.len(), spans.len());
            for (word, (from, to)) in painted.words.iter().zip(spans) {
                let boxes = letters.boxes(from, to);
                assert_eq!(boxes.len(), 1, "{from}..{to}");
                let (left, top, right, bottom) = boxes[0];
                let (cx, cy) = (painted.width as f32 / 2.0, painted.height as f32 / 2.0);
                for (told, seen) in [
                    (left + cx, word.x as f32),
                    (top + cy, word.y as f32),
                    (right - left, word.width as f32),
                    (bottom - top, word.height as f32),
                ] {
                    assert!((told - seen).abs() <= 1.0, "{from}..{to}: {told} {seen}");
                }
            }
        }
    }
}

#[test]
fn a_click_on_a_caret_is_that_caret() {
    let mut style = style("Typed title here");
    style.max_width = 0.25;
    let letters = letters(&style);
    assert!(letters.lines.len() > 1, "it wraps");
    for at in 0..=style.content.len() {
        let (x, top, bottom) = letters.caret(at);
        assert_eq!(letters.hit(x, (top + bottom) / 2.0), at);
    }
    // Far off either side is the line's own end, not the next line's start.
    let first = &letters.lines[0];
    let middle = (first.top + first.bottom) / 2.0;
    assert_eq!(letters.hit(-1e6, middle), 0);
    let end = letters.hit(1e6, middle);
    assert_eq!(&style.content[end..=end], " ");
    assert_eq!(letters.line_ends(2), (0, end));
}

#[test]
fn up_and_down_keep_their_column() {
    let mut style = style("wide words\nwide words\nw");
    style.align = Align::Left;
    let letters = letters(&style);
    let (column, _, _) = letters.caret(6);
    assert_eq!(letters.moved(6, 1, column), 17);
    assert_eq!(letters.moved(17, 1, column), 23, "a shorter line's end");
    assert_eq!(letters.moved(23, -1, column), 17, "and back to the column");
    assert_eq!(letters.moved(6, -1, column), 0, "off the top");
    assert_eq!(letters.moved(23, 1, column), 23, "off the bottom");
}

/// Space at the end, a line just broken and no words at all are not
/// painted, and the caret still shows what was typed.
#[test]
fn the_caret_has_a_place_where_nothing_is_painted() {
    let ended = letters(&style("ab "));
    assert!(ended.caret(3).0 > ended.caret(2).0, "a space moves it on");
    let broken = letters(&style("ab\n"));
    assert_eq!(broken.lines.len(), 2);
    assert!(broken.caret(3).1 > broken.caret(2).1, "a line down");
    assert_eq!(broken.caret(2), letters(&style("ab")).caret(2));
    let bare = letters(&style(""));
    let (x, top, bottom) = bare.caret(0);
    assert!(x.abs() < 1.0 && top < 0.0 && bottom > 0.0, "in the middle");
    assert_eq!(bare.boxes(0, 0), Vec::new());
}

/// A character of several code points is stepped over whole.
#[test]
fn a_letter_and_its_marks_are_one_cell() {
    let content = "ae\u{301}b";
    let letters = letters(&style(content));
    let cells: Vec<_> = letters.lines[0]
        .cells
        .iter()
        .map(|cell| &content[cell.start..cell.end])
        .collect();
    assert_eq!(cells, ["a", "e\u{301}", "b"]);
}

/// Right to left, the first letter is the rightmost and a caret moves left
/// as it is read on.
#[test]
fn right_to_left_words_are_walked_from_the_right() {
    let content = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} ";
    let letters = letters(&style(content));
    let xs: Vec<f32> = [0, 2, 4, 6, 8]
        .iter()
        .map(|&at| letters.caret(at).0)
        .collect();
    assert!(xs.windows(2).all(|pair| pair[1] < pair[0]), "{xs:?}");
    assert_eq!(letters.boxes(0, 8).len(), 1);
}

/// Words painted in capitals are counted as they were typed.
#[test]
fn offsets_can_be_told_in_the_typed_words() {
    // "aßb" painted "ASSB": the sharp s is bytes 1..3 as typed.
    let letters = letters(&style("ASSB")).told_in(|at| [0, 1, 1, 3, 4][at]);
    let cells: Vec<_> = letters.lines[0]
        .cells
        .iter()
        .map(|cell| (cell.start, cell.end))
        .collect();
    assert_eq!(cells, [(0, 1), (1, 3), (3, 4)]);
}

#[test]
fn a_word_is_taken_whole() {
    assert_eq!(word_at("big cat's", 5), 4..9);
    assert_eq!(word_at("big cat", 3), 3..4);
    assert_eq!(word_at("big cat", 7), 4..7);
    assert_eq!(word_at("", 0), 0..0);
}
