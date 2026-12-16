// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Finding the faces in a picture.
//!
//! MediaPipe's full-range BlazeFace, compiled into the binary (see
//! `models/NOTICE.md`): a picture 192 pixels a side in, and for each of
//! 48 × 48 places in it, how likely a face is centred there, its box and
//! six points on it. Three milliseconds on one core, and it sees faces
//! from the side, looking down and behind a hand, down to about a
//! twentieth of the picture. It says that a face is there and never whose
//! it is.
//!
//! It runs on the CPU, one thread to a run and as many runs side by side
//! as there are callers: a network this small is done before an
//! accelerator has been handed its input.

use std::sync::Mutex;

use concat_core::frame::{BYTES_PER_PIXEL, Frame};

use crate::runtime::{Input, Model};

/// The compiled-in model.
const MODEL: &[u8] = include_bytes!("../models/faces.onnx");
/// Its input's edge, in pixels.
const SIDE: usize = 192;
/// Places across its answer.
const PLACES: usize = 48;
/// Values it gives for each place: a box, then six points.
const VALUES: usize = 16;
/// A place at least this likely is a face.
const LEAST: f32 = 0.5;
/// Boxes sharing this much are one face seen from several places.
const SAME: f32 = 0.3;
/// The largest face of a picture under this share of its shorter side:
/// the picture is looked at again closer, for those smaller still.
const SMALL: f32 = 0.12;

/// A face in a picture. Positions are shares of the picture's width and
/// height, from its top left; a face cut by an edge reaches past it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    /// Its box, brows to chin: left, top, right, bottom.
    pub bounds: [f32; 4],
    /// The middle of its mouth.
    pub mouth: (f32, f32),
    /// The tip of its nose.
    pub nose: (f32, f32),
    /// How sure the model is, 0 to 1.
    pub sure: f32,
}

/// The loaded model. `Sync`: each caller at once has a session of its own.
pub struct Faces {
    idle: Mutex<Vec<Model>>,
}

/// A square of a frame, in its pixels: the part looked at.
#[derive(Clone, Copy, Debug)]
struct Square {
    x: f32,
    y: f32,
    side: f32,
}

impl Faces {
    /// Loads the model: a few milliseconds.
    pub fn new() -> Result<Faces, String> {
        Ok(Faces {
            idle: Mutex::new(vec![load()?]),
        })
    }

    /// The faces in `frame`, surest first. A frame about 256 pixels on its
    /// longer side is enough; its pixels must be square.
    pub fn find(&self, frame: &Frame) -> Result<Vec<Face>, String> {
        let (w, h) = (frame.width() as f32, frame.height() as f32);
        if w < 1.0 || h < 1.0 {
            return Ok(Vec::new());
        }
        let taken = self.idle.lock().ok().and_then(|mut idle| idle.pop());
        let mut model = match taken {
            Some(model) => model,
            None => load()?,
        };
        let (long, short) = (w.max(h), w.min(h));
        let mut found = look(
            &mut model,
            frame,
            Square {
                x: (w - long) / 2.0,
                y: (h - long) / 2.0,
                side: long,
            },
        )?;
        let largest = found
            .iter()
            .map(|face| (face.bounds[3] - face.bounds[1]) * h / short)
            .fold(0.0f32, f32::max);
        if largest < SMALL && long > 1.2 * short {
            // Squares along the longer side, each overlapping the next.
            let count = (1.5 * long / short).ceil().max(2.0) as usize;
            for i in 0..count {
                let at = (long - short) * i as f32 / (count - 1) as f32;
                let (x, y) = if w > h { (at, 0.0) } else { (0.0, at) };
                found.extend(look(&mut model, frame, Square { x, y, side: short })?);
            }
        }
        if let Ok(mut idle) = self.idle.lock() {
            idle.push(model);
        }
        Ok(one_each(found))
    }
}

fn load() -> Result<Model, String> {
    Model::from_bytes_on_cpu(MODEL, 1)
}

/// The faces in one square of `frame`, each perhaps several times.
fn look(model: &mut Model, frame: &Frame, square: Square) -> Result<Vec<Face>, String> {
    let answer = model.run(
        vec![Input {
            name: "input",
            dims: vec![1, 3, SIDE, SIDE],
            data: planes(frame, square).into(),
        }],
        &["boxes", "scores"],
    )?;
    let (boxes, scores) = (&answer[0].data, &answer[1].data);
    if boxes.len() < PLACES * PLACES * VALUES || scores.len() < PLACES * PLACES {
        return Err("faces: the model's answer is the wrong size".to_owned());
    }
    let (w, h) = (frame.width() as f32, frame.height() as f32);
    let mut found = Vec::new();
    for (place, score) in scores.iter().take(PLACES * PLACES).enumerate() {
        let sure = 1.0 / (1.0 + (-score).exp());
        if sure < LEAST {
            continue;
        }
        let values = &boxes[place * VALUES..][..VALUES];
        // Each position is counted in input pixels from its place's middle.
        let middle = (
            ((place % PLACES) as f32 + 0.5) / PLACES as f32,
            ((place / PLACES) as f32 + 0.5) / PLACES as f32,
        );
        let at = |x: f32, y: f32| {
            (
                (square.x + (middle.0 + x / SIDE as f32) * square.side) / w,
                (square.y + (middle.1 + y / SIDE as f32) * square.side) / h,
            )
        };
        let (x, y, across, down) = (values[0], values[1], values[2], values[3]);
        let (left, top) = at(x - across / 2.0, y - down / 2.0);
        let (right, bottom) = at(x + across / 2.0, y + down / 2.0);
        found.push(Face {
            bounds: [left, top, right, bottom],
            nose: at(values[8], values[9]),
            mouth: at(values[10], values[11]),
            sure,
        });
    }
    Ok(found)
}

/// `square` of `frame` as the model reads it: three planes of `-1..=1`,
/// black where the square lies outside the frame.
fn planes(frame: &Frame, square: Square) -> Vec<f32> {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let pixels = frame.pixels();
    let mut data = vec![-1.0f32; 3 * SIDE * SIDE];
    let step = square.side / SIDE as f32;
    // Where each column reads from: two pixels and the share of the
    // second, or nothing outside the frame.
    let along = |start: f32, size: usize| -> Vec<Option<(usize, usize, f32)>> {
        (0..SIDE)
            .map(|i| {
                let at = start + (i as f32 + 0.5) * step;
                if at < 0.0 || at >= size as f32 {
                    return None;
                }
                let at = (at - 0.5).clamp(0.0, (size - 1) as f32);
                let first = at as usize;
                Some((first, (first + 1).min(size - 1), at - first as f32))
            })
            .collect()
    };
    let (columns, rows) = (along(square.x, w), along(square.y, h));
    for (y, row) in rows.iter().enumerate() {
        let Some((above, below, down)) = *row else {
            continue;
        };
        for (x, column) in columns.iter().enumerate() {
            let Some((left, right, across)) = *column else {
                continue;
            };
            for c in 0..3 {
                let value =
                    |x: usize, y: usize| f32::from(pixels[(y * w + x) * BYTES_PER_PIXEL + c]);
                let top = value(left, above) * (1.0 - across) + value(right, above) * across;
                let bottom = value(left, below) * (1.0 - across) + value(right, below) * across;
                data[(c * SIDE + y) * SIDE + x] =
                    (top * (1.0 - down) + bottom * down) / 127.5 - 1.0;
            }
        }
    }
    data
}

/// Each face once: those overlapping the surest are it seen again, and
/// where it is is the middle of them all, the surer counting for more.
fn one_each(mut found: Vec<Face>) -> Vec<Face> {
    found.sort_by(|a, b| b.sure.total_cmp(&a.sure));
    let mut out = Vec::new();
    while let Some(first) = found.first().copied() {
        let (same, others): (Vec<Face>, Vec<Face>) = found
            .into_iter()
            .partition(|face| shared(&first.bounds, &face.bounds) >= SAME);
        found = others;
        let total: f32 = same.iter().map(|face| face.sure).sum();
        let mean = |value: &dyn Fn(&Face) -> f32| {
            same.iter().map(|f| value(f) * f.sure).sum::<f32>() / total
        };
        out.push(Face {
            bounds: std::array::from_fn(|i| mean(&|face| face.bounds[i])),
            mouth: (mean(&|f| f.mouth.0), mean(&|f| f.mouth.1)),
            nose: (mean(&|f| f.nose.0), mean(&|f| f.nose.1)),
            sure: first.sure,
        });
        // A box shares all of itself with itself, unless it has no size.
        if same.is_empty() {
            break;
        }
    }
    out
}

/// What two boxes share over what they cover; 1 for a box and itself.
fn shared(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    if a == b {
        return 1.0;
    }
    let across = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let down = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let size = |r: &[f32; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
    let both = across * down;
    let covered = size(a) + size(b) - both;
    if covered > 0.0 { both / covered } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(left: f32, top: f32, side: f32, sure: f32) -> Face {
        Face {
            bounds: [left, top, left + side, top + side],
            mouth: (left + side / 2.0, top + 0.8 * side),
            nose: (left + side / 2.0, top + 0.5 * side),
            sure,
        }
    }

    /// A face drawn plainly: skin, hair, two eyes, a nose's shadow and a
    /// mouth, `r` from its middle to its side.
    fn draw(frame: &mut Frame, (cx, cy): (f32, f32), r: f32) {
        let w = frame.width() as usize;
        for (i, pixel) in frame.pixels_mut().chunks_exact_mut(4).enumerate() {
            let x = ((i % w) as f32 - cx) / r;
            let y = ((i / w) as f32 - cy) / r;
            let within = |px: f32, py: f32, a: f32, b: f32| {
                ((x - px) / a).powi(2) + ((y - py) / b).powi(2) <= 1.0
            };
            let colour = if within(-0.38, -0.2, 0.13, 0.08) || within(0.38, -0.2, 0.13, 0.08) {
                [35, 25, 25]
            } else if within(-0.38, -0.42, 0.22, 0.05) || within(0.38, -0.42, 0.22, 0.05) {
                [70, 45, 35]
            } else if within(0.0, 0.62, 0.32, 0.09) {
                [165, 70, 70]
            } else if within(0.0, 0.25, 0.14, 0.07) {
                [185, 130, 105]
            } else if within(0.0, 0.0, 1.0, 1.3) && y > -0.75 {
                [225, 175, 145]
            } else if within(0.0, -0.25, 1.15, 1.35) && y < 0.2 {
                [60, 40, 30]
            } else if y > 1.2 && x.abs() < 1.0 + (y - 1.2) * 1.5 {
                [60, 80, 130]
            } else {
                continue;
            };
            pixel[..3].copy_from_slice(&colour);
        }
    }

    fn plain(w: u32, h: u32) -> Frame {
        let mut frame = Frame::black(w, h);
        for pixel in frame.pixels_mut().chunks_exact_mut(4) {
            pixel[..3].copy_from_slice(&[150, 155, 160]);
        }
        frame
    }

    #[test]
    fn a_face_is_found_where_it_is_and_an_empty_wall_has_none() {
        let faces = Faces::new().expect("the model is compiled in");
        assert_eq!(faces.find(&plain(256, 144)), Ok(Vec::new()));
        // Wide, tall and square, off the middle: the square around the
        // picture is undone on the way out.
        for ((w, h), (x, y)) in [
            ((256, 144), (70.0, 62.0)),
            ((144, 256), (80.0, 170.0)),
            ((200, 200), (120.0, 90.0)),
        ] {
            let mut frame = plain(w, h);
            draw(&mut frame, (x, y), 24.0);
            let found = faces.find(&frame).expect("runs");
            assert_eq!(found.len(), 1, "{w}x{h}: {found:?}");
            let [left, top, right, bottom] = found[0].bounds;
            let middle = (
                (left + right) / 2.0 * w as f32,
                (top + bottom) / 2.0 * h as f32,
            );
            assert!((middle.0 - x).abs() < 6.0, "{w}x{h}: {middle:?}");
            assert!((middle.1 - y).abs() < 12.0, "{w}x{h}: {middle:?}");
            assert!(found[0].mouth.1 > found[0].nose.1, "{found:?}");
        }
    }

    #[test]
    fn one_face_seen_twice_is_one_and_two_beside_are_two() {
        let found = one_each(vec![
            face(0.1, 0.1, 0.2, 0.6),
            face(0.11, 0.1, 0.2, 0.9),
            face(0.6, 0.1, 0.2, 0.7),
        ]);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].sure, 0.9);
        assert!(found[0].bounds[0] > 0.1 && found[0].bounds[0] < 0.11);
        // One without a size is still taken off the list.
        assert_eq!(one_each(vec![face(0.3, 0.3, 0.0, 0.8)]).len(), 1);
    }
}
