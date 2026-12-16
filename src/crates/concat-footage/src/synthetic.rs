// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Footage made up for the tests: places with texture at every scale, a
//! camera moved over them, and the things that fool a cut finder - noise,
//! flashes, fades, dissolves - put in at known frames. Drawn here and
//! written through the linked encoder, so the tests need nothing on the
//! machine but the crate.

use std::path::{Path, PathBuf};

use concat_core::frame::Frame;
use concat_core::time::FrameRate;
use concat_media::{EncodeOptions, Encoder, FrameSink};

/// A small, fast, repeatable source of numbers.
pub(crate) struct Dice(u64);

impl Dice {
    pub(crate) fn new(seed: u64) -> Dice {
        Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub(crate) fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number in `0..1`.
    pub(crate) fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub(crate) fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n.max(1))) as u32
    }
}

/// A place a camera can look at: a picture larger than the frame.
pub(crate) struct Place {
    pub(crate) width: usize,
    pub(crate) height: usize,
    rgb: Vec<[u8; 3]>,
}

impl Place {
    /// A place of its own: soft colour underneath, and shapes of every
    /// size over it, so every part of it has edges to find.
    pub(crate) fn new(seed: u64, width: usize, height: usize) -> Place {
        let mut dice = Dice::new(seed);
        let base: [f64; 3] = [dice.unit(), dice.unit(), dice.unit()];
        let tilt: [f64; 3] = [dice.unit() - 0.5, dice.unit() - 0.5, dice.unit() - 0.5];
        let mut rgb = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let (u, v) = (x as f64 / width as f64, y as f64 / height as f64);
                let px = std::array::from_fn(|c| {
                    let value = base[c] * 200.0 + tilt[c] * 120.0 * (u - v) + 28.0;
                    value.clamp(0.0, 255.0) as u8
                });
                rgb.push(px);
            }
        }
        let mut place = Place { width, height, rgb };
        let shapes = (width * height / 2500).max(40);
        for index in 0..shapes {
            // Large shapes first, small ones over them.
            let size = (1.0 - index as f64 / shapes as f64).powi(2) * 0.25 + 0.01;
            let r = (size * width as f64 * (0.5 + dice.unit())) as i64 + 2;
            let (cx, cy) = (
                dice.below(width as u32) as i64,
                dice.below(height as u32) as i64,
            );
            let colour = [
                dice.below(256) as u8,
                dice.below(256) as u8,
                dice.below(256) as u8,
            ];
            let round = dice.below(2) == 0;
            let (rw, rh) = (r, (r as f64 * (0.4 + dice.unit())) as i64 + 1);
            for y in (cy - rh).max(0)..(cy + rh).min(height as i64) {
                for x in (cx - rw).max(0)..(cx + rw).min(width as i64) {
                    let inside = if round {
                        let (dx, dy) = ((x - cx) as f64 / rw as f64, (y - cy) as f64 / rh as f64);
                        dx * dx + dy * dy <= 1.0
                    } else {
                        true
                    };
                    if inside {
                        place.rgb[y as usize * width + x as usize] = colour;
                    }
                }
            }
        }
        place
    }

    /// What a `width` by `height` camera sees with its top-left at
    /// `(x, y)`, at `zoom` times: the place's edge held where it runs out.
    pub(crate) fn view(&self, x: f64, y: f64, zoom: f64, width: u32, height: u32) -> Frame {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height {
            let sy = (y + f64::from(row) / zoom).clamp(0.0, (self.height - 1) as f64) as usize;
            for column in 0..width {
                let sx =
                    (x + f64::from(column) / zoom).clamp(0.0, (self.width - 1) as f64) as usize;
                let [r, g, b] = self.rgb[sy * self.width + sx];
                pixels.extend_from_slice(&[r, g, b, 255]);
            }
        }
        Frame::from_rgba(width, height, pixels).expect("sized")
    }
}

/// A disc drawn over a frame: someone, or something, in the shot.
pub(crate) fn disc(frame: &mut Frame, cx: f64, cy: f64, radius: f64, colour: [u8; 3]) {
    let (width, height) = (frame.width() as i64, frame.height() as i64);
    let pixels = frame.pixels_mut();
    let r = radius.ceil() as i64;
    for y in (cy as i64 - r).max(0)..(cy as i64 + r + 1).min(height) {
        for x in (cx as i64 - r).max(0)..(cx as i64 + r + 1).min(width) {
            let (dx, dy) = (x as f64 - cx, y as f64 - cy);
            if dx * dx + dy * dy <= radius * radius {
                let at = (y * width + x) as usize * 4;
                pixels[at..at + 3].copy_from_slice(&colour);
            }
        }
    }
}

/// Every pixel moved `amount` of the way to white: a flash.
pub(crate) fn flash(frame: &mut Frame, amount: f64) {
    for pixel in frame.pixels_mut().chunks_exact_mut(4) {
        for value in &mut pixel[..3] {
            *value = (f64::from(*value) + (255.0 - f64::from(*value)) * amount).round() as u8;
        }
    }
}

/// Every pixel at `amount` of its brightness: a fade, or a light going
/// down.
pub(crate) fn dim(frame: &mut Frame, amount: f64) {
    for pixel in frame.pixels_mut().chunks_exact_mut(4) {
        for value in &mut pixel[..3] {
            *value = (f64::from(*value) * amount).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// `a` with `amount` of `b` through it: a dissolve.
pub(crate) fn mix(a: &Frame, b: &Frame, amount: f64) -> Frame {
    let pixels = a
        .pixels()
        .iter()
        .zip(b.pixels())
        .map(|(x, y)| (f64::from(*x) * (1.0 - amount) + f64::from(*y) * amount).round() as u8)
        .collect();
    Frame::from_rgba(a.width(), a.height(), pixels).expect("sized")
}

/// Grain: every value moved up to `amount` either way.
pub(crate) fn grain(frame: &mut Frame, amount: u32, dice: &mut Dice) {
    for pixel in frame.pixels_mut().chunks_exact_mut(4) {
        for value in &mut pixel[..3] {
            let off = dice.below(2 * amount + 1) as i32 - amount as i32;
            *value = (i32::from(*value) + off).clamp(0, 255) as u8;
        }
    }
}

/// A folder of its own for one test's files.
pub(crate) fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("footage-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a temporary folder");
    dir
}

/// Writes `count` frames from `frame` as H.264 at thirty a second, with
/// x264's `preset`: "ultrafast" makes no B-frames and puts no keyframe at
/// a cut; "veryfast" does both, as most files do.
pub(crate) fn write(
    path: &Path,
    count: usize,
    preset: &str,
    frame: &mut dyn FnMut(usize) -> Frame,
) {
    let first = frame(0);
    let mut encoder = Encoder::create(
        path,
        first.width(),
        first.height(),
        FrameRate::THIRTY,
        &EncodeOptions {
            preset: preset.to_owned(),
            crf: 20,
            hardware: false,
            software_only: true,
            ..EncodeOptions::default()
        },
    )
    .expect("the linked FFmpeg encodes H.264");
    encoder.write_frame(&first).expect("writes");
    for index in 1..count {
        encoder.write_frame(&frame(index)).expect("writes");
    }
    encoder.finish().expect("finishes");
}
