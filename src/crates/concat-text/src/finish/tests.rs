// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What each part of a finish puts on the canvas, by its pixels.

use super::*;
use crate::{Align, Fonts, RenderedFrame, TitleRun, TitleStyle, render_frame};

const WHITE: Rgba = [255, 255, 255, 255];
const RED: Rgba = [255, 0, 0, 255];
const GREEN: Rgba = [0, 255, 0, 255];
const BLUE: Rgba = [0, 0, 255, 255];

fn title(content: &str, finish: Finish) -> TitleStyle {
    TitleStyle {
        content: content.to_owned(),
        font_family: "Archivo Black".to_owned(),
        font_size: 0.4,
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
        finish: Some(finish),
    }
}

fn paint(style: &TitleStyle) -> RenderedFrame {
    render_frame(&Fonts::bundled(), style, 480, 270).expect("paints")
}

/// How many pixels are solidly `color`, and the middle of them.
fn count(frame: &RenderedFrame, [r, g, b, _]: Rgba) -> (usize, f32, f32) {
    let (mut n, mut x, mut y) = (0, 0.0, 0.0);
    for (at, px) in frame.rgba.chunks_exact(4).enumerate() {
        let near = |have: u8, want: u8| have.abs_diff(want) < 24;
        if px[3] > 200 && near(px[0], r) && near(px[1], g) && near(px[2], b) {
            n += 1;
            x += (at % frame.width as usize) as f32;
            y += (at / frame.width as usize) as f32;
        }
    }
    (n, x / n.max(1) as f32, y / n.max(1) as f32)
}

/// A finish that wears nothing paints the title as it was without one.
#[test]
fn an_empty_finish_changes_no_pixel() {
    let mut style = title("Plain", Finish::default());
    style.stroke_width = 0.01;
    style.shadow = true;
    let worn = paint(&style);
    style.finish = None;
    let bare = paint(&style);
    assert_eq!((worn.width, worn.height), (bare.width, bare.height));
    let far = worn
        .rgba
        .iter()
        .zip(&bare.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max();
    assert!(far <= Some(3), "off by {far:?}");
}

#[test]
fn a_blend_runs_down_each_line_or_the_whole_block() {
    let blend = |whole| Finish {
        blend: Some(Blend {
            stops: vec![(0.0, RED), (0.5, RED), (0.5, BLUE), (1.0, BLUE)],
            angle: 90.0,
            whole,
        }),
        ..Finish::default()
    };
    let rows = |whole| {
        let mut style = title("HH\nHH", blend(whole));
        style.font_size = 0.25;
        let frame = paint(&style);
        let column: Vec<Rgba> = frame
            .rgba
            .chunks_exact(4)
            .enumerate()
            .filter(|(_, px)| px[3] == 255)
            .map(|(at, px)| (at / frame.width as usize, [px[0], px[1], px[2], 255]))
            .fold(Vec::new(), |mut rows: Vec<(usize, Rgba)>, (y, color)| {
                if rows.last().is_none_or(|(last, _)| *last != y) {
                    rows.push((y, color));
                }
                rows
            })
            .into_iter()
            .map(|(_, color)| color)
            .collect();
        column.windows(2).filter(|pair| pair[0] != pair[1]).count()
    };
    assert_eq!(rows(true), 1, "red over blue once");
    assert_eq!(rows(false), 3, "and on each line");
}

/// Letters take the colours one after another, words when told to, and a
/// run with a colour of its own keeps it.
#[test]
fn letters_take_their_colours_in_turn() {
    let turns = |words| Finish {
        turns: vec![RED, GREEN],
        turn_words: words,
        ..Finish::default()
    };
    let frame = paint(&title("HH", turns(false)));
    let (red, red_x, _) = count(&frame, RED);
    let (green, green_x, _) = count(&frame, GREEN);
    assert!(red > 500 && green > 500 && red_x < green_x);

    let words = paint(&title("HH", turns(true)));
    assert!(count(&words, RED).0 > 1000 && count(&words, GREEN).0 == 0);

    let mut own = title("HH", turns(false));
    own.runs = vec![TitleRun {
        start: 0,
        end: 1,
        color: Some("#0000ff".to_owned()),
        ..TitleRun::default()
    }];
    let own = paint(&own);
    assert!(count(&own, BLUE).0 > 500 && count(&own, RED).0 == 0);
    assert_eq!(count(&own, GREEN).0, green, "the next keeps its turn");
}

#[test]
fn open_letters_show_what_is_behind_them() {
    let ring = |hollow| Finish {
        hollow,
        outlines: vec![Outline {
            color: RED,
            width: 0.05,
        }],
        ..Finish::default()
    };
    let open = paint(&title("H", ring(true)));
    let shut = paint(&title("H", ring(false)));
    assert!(count(&open, RED).0 > 300);
    assert_eq!(count(&open, WHITE).0, 0, "no fill");
    assert!(count(&shut, WHITE).0 > 500);
}

/// Outline beyond outline, each its own colour, the first the innermost.
#[test]
fn outlines_go_one_beyond_the_other() {
    let frame = paint(&title(
        "I",
        Finish {
            outlines: vec![
                Outline {
                    color: RED,
                    width: 0.06,
                },
                Outline {
                    color: BLUE,
                    width: 0.06,
                },
            ],
            ..Finish::default()
        },
    ));
    let row = frame.height as usize / 2 * frame.width as usize * 4;
    let mut across: Vec<&str> = Vec::new();
    for px in frame.rgba[row..row + frame.width as usize * 4].chunks_exact(4) {
        let name = match (px[0], px[1], px[2], px[3]) {
            (255, 0, 0, 255) => "red",
            (0, 0, 255, 255) => "blue",
            (255, 255, 255, 255) => "white",
            _ => continue,
        };
        if across.last() != Some(&name) {
            across.push(name);
        }
    }
    assert_eq!(across, ["blue", "red", "white", "red", "blue"]);
}

/// A shadow falls the way it is told, as far, and a glow lies all round;
/// ink past the frame grows the canvas rather than being cut.
#[test]
fn shadows_fall_and_glows_spread() {
    let shadow = |angle, distance, blur| Finish {
        shadows: vec![Shadow {
            color: RED,
            angle,
            distance,
            blur,
            spread: 0.0,
        }],
        ..Finish::default()
    };
    let (_, x, y) = count(&paint(&title("I", shadow(0.0, 0.5, 0.0))), RED);
    let (_, down_x, down_y) = count(&paint(&title("I", shadow(90.0, 0.5, 0.0))), RED);
    assert!(
        x > down_x + 20.0 && down_y > y + 15.0,
        "{x} {y} {down_x} {down_y}"
    );

    let bare = paint(&title("I", Finish::default()));
    let glow = paint(&title("I", shadow(90.0, 0.0, 0.6)));
    let lit = |frame: &RenderedFrame| frame.rgba.chunks_exact(4).filter(|px| px[3] > 0).count();
    assert!(lit(&glow) > 2 * lit(&bare));

    let far = paint(&title("I", shadow(0.0, 4.0, 0.0)));
    assert!(far.width > 480, "grown to {}", far.width);
}

#[test]
fn depth_joins_the_letters_to_where_they_run() {
    let frame = paint(&title(
        "I",
        Finish {
            depth: Some(Depth {
                color: RED,
                angle: 0.0,
                distance: 1.0,
            }),
            ..Finish::default()
        },
    ));
    let row = frame.height as usize / 2 * frame.width as usize * 4;
    let inked: Vec<usize> = frame.rgba[row..row + frame.width as usize * 4]
        .chunks_exact(4)
        .enumerate()
        .filter(|(_, px)| px[3] == 255)
        .map(|(x, _)| x)
        .collect();
    assert!(inked.len() > 100);
    assert!(
        inked.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "no gap along it"
    );
    assert!(count(&frame, WHITE).0 > 200, "the face is over it");
}

/// A plate a line is as wide as that line's words, and starts as far down
/// as it is told.
#[test]
fn a_plate_is_cut_to_each_line() {
    let plated = |cut| {
        let mut style = title("HHHH\nI", Finish::default());
        style.font_size = 0.2;
        style.background = "#0000ff".to_owned();
        style.finish = Some(Finish {
            plate: Some(cut),
            ..Finish::default()
        });
        count(&paint(&style), BLUE).0
    };
    let block = plated(PlateCut::default());
    let lines = plated(PlateCut {
        by_line: true,
        ..PlateCut::default()
    });
    let marker = plated(PlateCut {
        by_line: true,
        top: 0.6,
        ..PlateCut::default()
    });
    assert!(
        block > lines && lines > marker && marker > 0,
        "{block} {lines} {marker}"
    );
}

/// Numbers no document would hold paint something rather than failing.
#[test]
fn numbers_that_are_none_are_held() {
    let wild = f64::NAN;
    let frame = paint(&title(
        "H",
        Finish {
            blend: Some(Blend {
                stops: vec![(wild, RED), (3.0, BLUE)],
                angle: wild,
                whole: true,
            }),
            shadows: vec![Shadow {
                color: RED,
                angle: wild,
                distance: f64::INFINITY,
                blur: wild,
                spread: -3.0,
            }],
            depth: Some(Depth {
                color: GREEN,
                angle: 45.0,
                distance: wild,
            }),
            ..Finish::default()
        },
    ));
    assert!(count(&frame, BLUE).0 > 300);
}
