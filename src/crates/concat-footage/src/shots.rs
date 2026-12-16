// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Where the picture cuts in a file, and what each shot is like.
//!
//! Found from the frames alone, a hundred and twenty-eight pixels across,
//! by plain arithmetic: no model. Each frame is compared with the one
//! before it, and a cut is where the two have nothing to do with each
//! other. The work is in what else makes two frames differ:
//!
//! - **light**: a flash, a fade, a camera finding its exposure. Each
//!   frame is measured against its own brightness and contrast before it
//!   is compared, so a picture made brighter or darker all over compares
//!   the same; one made so dark it has no contrast left is not compared
//!   at all, and a stretch of those is a fade, or black, between shots;
//! - **movement**: a pan, a person walking past. The camera's movement is
//!   found first, coarse to fine, and then every small block of the frame
//!   looks for itself near where the camera put it. What found itself is
//!   the same shot; it is the middle block's answer that counts, so a
//!   passer-by covering a third of the frame does not make a cut;
//! - **a moment**: a flash, a hand across the lens, a single bright frame.
//!   A change is a cut only when it stands out from the frames around it
//!   and stays: if a frame soon after looks like the one before it again,
//!   nothing was cut;
//! - **a blend**: in a dissolve each frame is part one shot, part the
//!   next, so no two neighbours differ much. Across a window either side
//!   the middle frame is then the average of the ends, which a pan or a
//!   person moving never is, and the ends are of different shots.
//!
//! Beside the cuts, each shot keeps a few measures read in the same pass,
//! for choosing the moments worth keeping without reading the file again:
//! how much the camera moves, how much moves in front of it, how bright
//! and how sharp it is.
//!
//! The reading itself is [`crate::picture`]'s: one pass, on the cores and
//! the decoder chip together.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use concat_core::Halt;
use concat_core::frame::{BYTES_PER_PIXEL, Frame};
use concat_host::dirs::AppDirs;
use serde::{Deserialize, Serialize};

use crate::picture::{self, Reading, Stretch, Watch};
use crate::store::{Fact, Key, Store};

/// The longer side frames are looked at, in pixels.
pub const SIDE: u32 = 128;

/// What a file's picture is made of.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Shots {
    /// How long the picture runs, in seconds.
    pub seconds: f64,
    /// Where one shot gives way to the next, in order.
    pub cuts: Vec<Cut>,
    /// The shots, in order, from the file's start to its end: one more
    /// than there are cuts.
    pub shots: Vec<Shot>,
}

impl Fact for Shots {
    const KIND: &'static str = "shots";
    const VERSION: u32 = 1;
}

/// Where the picture changes from one shot to the next.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    /// Where the new shot starts, in the file's seconds: its first frame,
    /// or the middle of a fade or a dissolve.
    pub at: f64,
    /// How it changes.
    pub kind: Change,
    /// Where a fade or a dissolve begins and ends; `at` both, for a cut.
    pub span: (f64, f64),
}

/// How the picture goes from one shot to the next.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// From one frame to the next.
    Cut,
    /// Through black, or near it.
    Fade,
    /// One shot through the other.
    Dissolve,
}

/// One shot, and what it is like.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Shot {
    /// Where it starts, in the file's seconds.
    pub from: f64,
    /// Where the next starts, or the file ends.
    pub to: f64,
    /// How much moves in it, the camera's movement taken out: the
    /// average change from frame to frame, in the picture's own contrast.
    /// Under 0.05 is still; a person talking is about 0.1; a crowd, a
    /// dance or a fight is past 0.3.
    pub motion: f32,
    /// How fast the camera moves, in picture widths a second.
    pub camera: f32,
    /// How bright it is, black 0 to white 1.
    pub brightness: f32,
    /// How sharp it is, in contrast a pixel at the size it was looked at:
    /// a focused picture is past 0.25, a blurred one under 0.1.
    pub sharpness: f32,
}

impl Shots {
    /// The shots of a file's picture, from the store when they were
    /// found before. `threads` is the cores the job was given; `progress`
    /// hears 0..1.
    pub fn of(
        dirs: &AppDirs,
        path: &Path,
        threads: usize,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Shots, Halt> {
        let store = Store::open(dirs);
        let key = Key::of(path)?;
        if let Some(known) = store.get(&key, "0") {
            return Ok(known);
        }
        let begun = std::time::Instant::now();
        let shots = Shots::find(path, threads, cancel, progress)?;
        log::info!(
            "footage: {} of picture looked at in {}: {} shots",
            concat_log::span(std::time::Duration::from_secs_f64(shots.seconds)),
            concat_log::span(begun.elapsed()),
            shots.shots.len(),
        );
        store.put(&key, "0", &shots);
        Ok(shots)
    }

    /// Looks at a file through, without the store.
    pub fn find(
        path: &Path,
        threads: usize,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Shots, Halt> {
        let (reading, seconds) = Reading::of(path, SIDE, threads)?;
        let keyframes = concat_media::probe(path)
            .ok()
            .and_then(|info| info.video.map(|video| video.keyframes))
            .unwrap_or_default();
        Shots::read(path, reading, &keyframes, seconds, cancel, progress)
    }

    /// Looks at a file as `reading` says.
    pub fn read(
        path: &Path,
        reading: Reading,
        keyframes: &[concat_core::time::Rational],
        seconds: f64,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Shots, Halt> {
        let stretches = picture::stretches(seconds, keyframes, reading.chip.is_some());
        let parts = picture::read(
            path,
            reading,
            &stretches,
            seconds,
            &Spotter::new,
            cancel,
            progress,
        )?;
        let glimpses: Vec<Glimpse> = parts.into_iter().flatten().collect();
        Ok(Shots::from_seen(&glimpses, seconds))
    }

    /// The shots in what a reading saw of a file said to be `seconds`
    /// long: as long as its frames run, when they were read.
    pub(crate) fn from_seen(glimpses: &[Glimpse], seconds: f64) -> Shots {
        let seconds = glimpses
            .last()
            .map_or(seconds, |last| last.at + step(glimpses))
            .max(0.0);
        Shots::from_glimpses(glimpses, seconds)
    }

    /// The cuts and shots in what was seen, a file of `seconds`.
    fn from_glimpses(glimpses: &[Glimpse], seconds: f64) -> Shots {
        let cuts = decide(glimpses);
        let shots = measure(glimpses, &cuts, seconds);
        Shots {
            seconds,
            cuts,
            shots,
        }
    }

    /// The shot playing at `at`, in the file's seconds.
    pub fn shot_at(&self, at: f64) -> Option<&Shot> {
        let index = self.shots.partition_point(|shot| shot.to <= at);
        self.shots.get(index).filter(|shot| shot.from <= at)
    }
}

/// The usual time between frames seen.
fn step(glimpses: &[Glimpse]) -> f64 {
    let mut gaps: Vec<f64> = glimpses
        .windows(2)
        .map(|pair| pair[1].at - pair[0].at)
        .filter(|gap| *gap > 0.0)
        .take(512)
        .collect();
    if gaps.is_empty() {
        return 1.0 / 30.0;
    }
    let middle = gaps.len() / 2;
    *gaps.select_nth_unstable_by(middle, f64::total_cmp).1
}

// ----- Looking at one frame -----

/// Contrast under this, in levels of 255, is no picture to compare: black,
/// or a card of one colour.
const FLAT: f32 = 3.0;
/// The least contrast a frame is measured against, so a nearly flat one's
/// noise is not taken for its picture.
const CONTRAST_FLOOR: f32 = 4.0;
/// Levels a unit of contrast is stored as, around the middle of a byte:
/// four units either side of the frame's mean fit.
const UNIT: f32 = 32.0;
/// The blocks each frame is matched in, pixels a side.
const BLOCK: usize = 8;
/// How far the camera is looked for, in pixels at a quarter of the size:
/// a fifth of the picture's width between two frames, a fast whip.
const CAMERA_REACH: i32 = 6;
/// How far each block looks for itself beyond where the camera put it.
const BLOCK_REACH: i32 = 2;

/// One channel of a small picture.
#[derive(Clone, Debug, Default)]
struct Plane {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl Plane {
    fn row(&self, y: usize) -> &[u8] {
        &self.data[y * self.width..(y + 1) * self.width]
    }

    /// Half the size each way, each pixel the mean of four.
    fn halve_into(&self, out: &mut Plane) {
        out.width = (self.width / 2).max(1);
        out.height = (self.height / 2).max(1);
        out.data.clear();
        for y in 0..out.height {
            let (top, bottom) = (self.row(2 * y), self.row((2 * y + 1).min(self.height - 1)));
            for x in 0..out.width {
                let x2 = (2 * x + 1).min(self.width - 1);
                let sum = u16::from(top[2 * x])
                    + u16::from(top[x2])
                    + u16::from(bottom[2 * x])
                    + u16::from(bottom[x2]);
                out.data.push(((sum + 2) / 4) as u8);
            }
        }
    }
}

/// A frame as it is compared: its brightness, and its picture measured
/// against its own contrast, at three sizes.
#[derive(Clone, Debug, Default)]
struct Look {
    at: f64,
    luma: Plane,
    /// The picture in its own contrast, full size then halves.
    shape: [Plane; 3],
    /// Pixels by brightness and colour, four steps of each.
    colours: Vec<u16>,
    /// How much detail each block of the full-size picture holds: the
    /// spread of its values, in its own contrast's levels.
    detail: Vec<u8>,
    mean: f32,
    contrast: f32,
    sharpness: f32,
    flat: bool,
}

impl Look {
    /// Fills this look from `frame`, reusing its buffers.
    fn fill(&mut self, at: f64, frame: &Frame) {
        let (width, height) = (frame.width() as usize, frame.height() as usize);
        self.at = at;
        self.luma.width = width;
        self.luma.height = height;
        self.luma.data.clear();
        self.colours.clear();
        self.colours.resize(64, 0);
        let (mut sum, mut squares) = (0u64, 0u64);
        for pixel in frame.pixels().chunks_exact(BYTES_PER_PIXEL) {
            let (r, g, b) = (
                i32::from(pixel[0]),
                i32::from(pixel[1]),
                i32::from(pixel[2]),
            );
            let y = ((77 * r + 150 * g + 29 * b + 128) >> 8) as u8;
            let u = (((-43 * r - 85 * g + 128 * b) >> 8) + 128).clamp(0, 255);
            let v = (((128 * r - 107 * g - 21 * b) >> 8) + 128).clamp(0, 255);
            self.colours[usize::from(y >> 6) * 16 + (u as usize >> 6) * 4 + (v as usize >> 6)] += 1;
            sum += u64::from(y);
            squares += u64::from(y) * u64::from(y);
            self.luma.data.push(y);
        }
        let count = (width * height).max(1) as f64;
        let mean = sum as f64 / count;
        let contrast = (squares as f64 / count - mean * mean).max(0.0).sqrt();
        self.mean = mean as f32;
        self.contrast = contrast as f32;
        self.flat = self.contrast < FLAT;

        let scale = UNIT / self.contrast.max(CONTRAST_FLOOR);
        let offset = 128.0 - self.mean * scale + 0.5;
        let [full, half, quarter] = &mut self.shape;
        full.width = width;
        full.height = height;
        full.data.clear();
        full.data.extend(
            self.luma
                .data
                .iter()
                .map(|y| (f32::from(*y) * scale + offset).clamp(0.0, 255.0) as u8),
        );
        full.halve_into(half);
        half.halve_into(quarter);

        self.detail.clear();
        for by in 0..height / BLOCK {
            for bx in 0..width / BLOCK {
                let (mut sum, mut squares) = (0u32, 0u32);
                for row in 0..BLOCK {
                    let values = &full.row(by * BLOCK + row)[bx * BLOCK..(bx + 1) * BLOCK];
                    for value in values {
                        sum += u32::from(*value);
                        squares += u32::from(*value) * u32::from(*value);
                    }
                }
                let n = (BLOCK * BLOCK) as f32;
                let mean = sum as f32 / n;
                let spread = (squares as f32 / n - mean * mean).max(0.0).sqrt();
                self.detail.push(spread.min(255.0) as u8);
            }
        }

        // Sharpness: the mean step between neighbours, in contrast.
        let mut steps = 0u64;
        for y in 0..height.saturating_sub(1) {
            let (row, below) = (full.row(y), full.row(y + 1));
            for x in 0..width.saturating_sub(1) {
                steps +=
                    u64::from(row[x].abs_diff(row[x + 1])) + u64::from(row[x].abs_diff(below[x]));
            }
        }
        let pairs = (2 * width.saturating_sub(1) * height.saturating_sub(1)).max(1);
        self.sharpness = steps as f32 / pairs as f32 / UNIT;
    }

    /// How unlike in colour two frames are: 0 the same, 1 nothing shared.
    fn colour_distance(&self, other: &Look) -> f32 {
        let shared: u32 = self
            .colours
            .iter()
            .zip(&other.colours)
            .map(|(a, b)| u32::from(*a.min(b)))
            .sum();
        let total = (self.luma.data.len().max(1)) as f32;
        1.0 - shared as f32 / total
    }
}

/// What a comparison of two frames found.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Compared {
    /// How unlike the frames are, wherever each block found itself: the
    /// middle block's mean difference, in contrast. Under 0.2 is the same
    /// shot; two shots are past 0.5.
    change: f32,
    /// The mean difference where the camera's movement says each block
    /// should be: what moved in front of it.
    motion: f32,
    /// The camera's movement, in pixels at full size: where the first
    /// frame's content is in the second.
    shift: (i32, i32),
    /// Whether enough of the blocks had detail to say: when not, the
    /// change is read from smooth colour alone.
    detailed: bool,
}

/// The mean difference of `a` against `b` moved by `(dx, dy)`, over
/// where they overlap; `None` when that is under half the picture.
fn shifted(a: &Plane, b: &Plane, (dx, dy): (i32, i32)) -> Option<f32> {
    let (w, h) = (a.width as i32, a.height as i32);
    let (x0, x1) = (0.max(-dx), w.min(w - dx));
    let (y0, y1) = (0.max(-dy), h.min(h - dy));
    if x1 <= x0 || y1 <= y0 || 2 * (x1 - x0) * (y1 - y0) < w * h {
        return None;
    }
    let mut sum = 0u32;
    for y in y0..y1 {
        let ar = &a.row(y as usize)[x0 as usize..x1 as usize];
        let br = &b.row((y + dy) as usize)[(x0 + dx) as usize..(x1 + dx) as usize];
        sum += sad(ar, br);
    }
    Some(sum as f32 / ((x1 - x0) * (y1 - y0)) as f32)
}

/// The sum of absolute differences.
#[inline]
fn sad(a: &[u8], b: &[u8]) -> u32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| u32::from(x.abs_diff(*y)))
        .sum()
}

/// The move of `a` onto `b` within `reach` of `around` that leaves the
/// least difference.
fn best_shift(a: &Plane, b: &Plane, around: (i32, i32), reach: i32) -> (i32, i32) {
    let mut best = (around, f32::INFINITY);
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let shift = (around.0 + dx, around.1 + dy);
            if let Some(cost) = shifted(a, b, shift)
                && cost < best.1 - 1e-3
            {
                best = (shift, cost);
            }
        }
    }
    best.0
}

/// A block with less detail than this in both frames, in levels of the
/// picture's own contrast, says nothing: a white wall matches a white
/// wall in any two shots.
const DETAIL: u8 = (0.15 * UNIT) as u8;

/// What a comparison works in, kept between comparisons.
#[derive(Default)]
struct Scratch {
    /// The difference left at each block with detail in either frame.
    detailed: Vec<f32>,
    /// And at each block without.
    plain: Vec<f32>,
}

/// Compares two frames: where the camera went from `a` to `b`, and how
/// unlike they are once it is followed.
///
/// How unlike is the middle of the blocks' differences, over the blocks
/// with detail in either frame: two shots against plain backgrounds -
/// a product on white, a title on blue - share most of their blocks and
/// differ only where something is. Over every block when too few have
/// detail to say.
fn compare(a: &Look, b: &Look, scratch: &mut Scratch) -> Compared {
    let [af, ah, aq] = &a.shape;
    let [bf, bh, bq] = &b.shape;
    if af.width != bf.width || af.height != bf.height {
        return Compared {
            change: f32::INFINITY,
            ..Compared::default()
        };
    }
    let coarse = best_shift(aq, bq, (0, 0), CAMERA_REACH);
    let middle = best_shift(ah, bh, (coarse.0 * 2, coarse.1 * 2), 1);
    let shift = best_shift(af, bf, (middle.0 * 2, middle.1 * 2), 1);

    let (w, h) = (af.width as i32, af.height as i32);
    let block = BLOCK as i32;
    scratch.detailed.clear();
    scratch.plain.clear();
    let mut moved = (0.0f32, 0u32);
    let area = (BLOCK * BLOCK) as f32 * UNIT;
    for by in 0..h / block {
        for bx in 0..w / block {
            let (x, y) = (bx * block, by * block);
            let at = |dx: i32, dy: i32| -> Option<u32> {
                let (sx, sy) = (x - dx, y - dy);
                if sx < 0 || sy < 0 || sx + block > w || sy + block > h {
                    return None;
                }
                let mut sum = 0u32;
                for row in 0..BLOCK {
                    let ar = &af.row(sy as usize + row)[sx as usize..sx as usize + BLOCK];
                    let br = &bf.row(y as usize + row)[x as usize..x as usize + BLOCK];
                    sum += sad(ar, br);
                }
                Some(sum)
            };
            if let Some(still) = at(shift.0, shift.1) {
                moved.0 += still as f32 / area;
                moved.1 += 1;
            }
            let mut least = u32::MAX;
            for dy in -BLOCK_REACH..=BLOCK_REACH {
                for dx in -BLOCK_REACH..=BLOCK_REACH {
                    if let Some(sum) = at(shift.0 + dx, shift.1 + dy) {
                        least = least.min(sum);
                    }
                }
            }
            if least != u32::MAX {
                let index = (by * (w / block) + bx) as usize;
                let detailed = a.detail.get(index).is_some_and(|d| *d >= DETAIL)
                    || b.detail.get(index).is_some_and(|d| *d >= DETAIL);
                if detailed {
                    scratch.detailed.push(least as f32 / area);
                } else {
                    scratch.plain.push(least as f32 / area);
                }
            }
        }
    }
    let total = scratch.detailed.len() + scratch.plain.len();
    if total == 0 {
        return Compared {
            change: f32::INFINITY,
            motion: 0.0,
            shift,
            detailed: false,
        };
    }
    let detailed = scratch.detailed.len() >= (total / 20).max(6);
    if !detailed {
        let plain = std::mem::take(&mut scratch.plain);
        scratch.detailed.extend_from_slice(&plain);
        scratch.plain = plain;
    }
    let blocks = &mut scratch.detailed;
    let middle = blocks.len() / 2;
    let change = *blocks.select_nth_unstable_by(middle, f32::total_cmp).1;
    Compared {
        change,
        motion: if moved.1 > 0 {
            moved.0 / moved.1 as f32
        } else {
            change
        },
        shift,
        detailed,
    }
}

/// How far `centre` is from the average of `left` and `right`, against
/// how far apart those two are: about 0 when it is a blend of them, 0.5
/// when it is one or the other. With how far apart the two are, 0 to 1.
fn blend_fit(left: &Plane, centre: &Plane, right: &Plane) -> (f32, f32) {
    let (mut apart, mut off) = (0u32, 0u32);
    for ((l, c), r) in left.data.iter().zip(&centre.data).zip(&right.data) {
        let (l, c, r) = (i32::from(*l), i32::from(*c), i32::from(*r));
        apart += (l - r).unsigned_abs();
        off += (2 * c - l - r).unsigned_abs();
    }
    let count = left.data.len().max(1) as f32;
    let apart = apart as f32 / count / 255.0;
    let off = off as f32 / 2.0 / count / 255.0;
    (apart, if apart > 0.0 { off / apart } else { 1.0 })
}

// ----- Looking along a stretch -----

/// A change this large is looked at again once the frames after it are
/// seen.
const CANDIDATE: f32 = 0.3;
/// A cut stands out from both its neighbours by this much.
const ISOLATED: f32 = 1.6;
/// Frames this close to the ones before a change are the same shot again.
const SAME: f32 = 0.25;
/// How long after a change the picture may come back, in seconds: a
/// flash, a hand across the lens, a frame or two of something else.
const BACK_WITHIN: f64 = 0.35;
/// The half-widths a dissolve is looked for over, in seconds.
const BLENDS: [f64; 2] = [0.2, 0.6];
/// The ends of a blend must differ this much in brightness, 0 to 1,
/// before it is worth asking whether they are different shots.
const BLEND_APART: f32 = 0.04;
/// How close the middle of a blend is to the average of its ends.
const BLEND_LINEAR: f32 = 0.25;
/// How close the frame nearest it is, somewhere in a dissolve: where
/// the window is the dissolve's own, its middle is the average.
const BLEND_EXACT: f32 = 0.15;
/// The least contrast, in levels of 255, each frame of a blend has: a
/// frame nearly black is mostly noise, and a fade through it is a blend
/// with black, which is found as a fade.
const BLEND_CONTRAST: f32 = 12.0;
/// How long frames are kept, in seconds: the widest blend either side.
const KEEP: f64 = 2.0 * BLENDS[1] + 0.2;

/// What one frame showed, against the frames around it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Glimpse {
    at: f64,
    /// How unlike the frame before; 0 where either is flat.
    change: f32,
    /// How unlike in colour the frame before is.
    colour: f32,
    /// What moved in front of the camera since the frame before.
    motion: f32,
    /// How fast the camera moved, in widths a second.
    camera: f32,
    brightness: f32,
    contrast: f32,
    sharpness: f32,
    flat: bool,
    /// For a change that might be a cut: how like the frame before it
    /// the nearest of the frames soon after it is.
    back: Option<f32>,
    /// For the first frame after a flat stretch: how unlike it is the
    /// last frame before the stretch.
    across: Option<f32>,
    /// Signs this frame is the middle of a dissolve, through each of
    /// [`BLENDS`]: how unlike the two ends are, where the frame is their
    /// average.
    blends: [Option<f32>; 2],
    /// How near this frame is to the average of its ends, where it is
    /// a sign of a dissolve through any of [`BLENDS`]: the nearest.
    fit: Option<f32>,
}

impl Glimpse {
    /// How unlike the frame before, in shape and colour together.
    ///
    /// Shape says most, since it does not care for light; but two
    /// pictures made mostly of smooth colour - a sky, a wall, a drawn
    /// scene - can be matched block for block whatever they are of. What
    /// colour the frames no longer share adds to their change in shape:
    /// a light switched on shifts the colours of a picture whose shape
    /// stays, and a flash comes back.
    fn difference(&self) -> f32 {
        if self.change <= 0.0 {
            return 0.0;
        }
        self.change + COLOUR_WEIGHT * (self.colour - COLOUR_SHARED).max(0.0)
    }
}

/// Colour two frames of a shot may stop sharing between them as the
/// light or the framing changes, a share of their pixels.
const COLOUR_SHARED: f32 = 0.4;
/// What the rest counts for, in change of shape.
const COLOUR_WEIGHT: f32 = 0.5;
/// A frame sharing more colour than this with the one before a change is
/// the picture come back, as far as colour can say.
const COLOUR_SAME: f32 = 0.35;

/// A change waiting to see whether the picture comes back.
struct Waiting {
    /// The change's glimpse.
    change: usize,
    /// The frame before it.
    before: usize,
}

/// The watcher of one stretch.
pub(crate) struct Spotter {
    stretch: Stretch,
    /// The latest frames, oldest first; the first is glimpse `base`.
    ring: VecDeque<Look>,
    base: usize,
    spare: Vec<Look>,
    glimpses: Vec<Glimpse>,
    waiting: Vec<Waiting>,
    /// The last frame with a picture before a flat stretch began.
    before_flat: Option<Look>,
    scratch: Scratch,
    /// A frame read larger than [`SIDE`] for another watcher, halved.
    half: Option<Frame>,
}

impl Spotter {
    pub(crate) fn new(stretch: Stretch) -> Spotter {
        Spotter {
            stretch,
            ring: VecDeque::new(),
            base: 0,
            spare: Vec::new(),
            glimpses: Vec::new(),
            waiting: Vec::new(),
            before_flat: None,
            scratch: Scratch::default(),
            half: None,
        }
    }

    /// The frame kept nearest `at`, if one is within half a gap of it.
    fn nearest(&self, at: f64) -> Option<usize> {
        let index = self.ring.partition_point(|look| look.at < at);
        let mut best: Option<(usize, f64)> = None;
        for candidate in index.saturating_sub(1)..(index + 1).min(self.ring.len()) {
            let off = (self.ring[candidate].at - at).abs();
            if best.is_none_or(|(_, least)| off < least) {
                best = Some((candidate, off));
            }
        }
        let (found, off) = best?;
        let gap = if self.ring.len() > 1 {
            (self.ring[self.ring.len() - 1].at - self.ring[0].at) / (self.ring.len() - 1) as f64
        } else {
            1.0 / 30.0
        };
        (off <= gap * 0.6 + 1e-6).then_some(found + self.base)
    }
}

impl Watch for Spotter {
    type Part = Vec<Glimpse>;

    fn see(&mut self, at: f64, frame: &Frame) {
        let mut look = self.spare.pop().unwrap_or_default();
        if frame.width().max(frame.height()) >= 2 * SIDE {
            let half = halve(frame, self.half.take());
            look.fill(at, &half);
            self.half = Some(half);
        } else {
            look.fill(at, frame);
        }
        let index = self.glimpses.len();
        let mut glimpse = Glimpse {
            at,
            brightness: look.mean / 255.0,
            contrast: look.contrast / 255.0,
            sharpness: look.sharpness,
            flat: look.flat,
            ..Glimpse::default()
        };
        if let Some(before) = self.ring.back() {
            glimpse.colour = look.colour_distance(before);
            if !before.flat && !look.flat {
                let found = compare(before, &look, &mut self.scratch);
                let gap = (at - before.at).max(1e-3);
                let width = look.luma.width.max(1) as f64;
                glimpse.change = found.change;
                glimpse.motion = found.motion;
                glimpse.camera =
                    (f64::from(found.shift.0).hypot(f64::from(found.shift.1)) / width / gap) as f32;
            }
            if look.flat && !before.flat {
                self.before_flat = Some(before.clone());
            }
            if !look.flat && before.flat {
                glimpse.across = self
                    .before_flat
                    .take()
                    .map(|last| compare(&last, &look, &mut self.scratch).change);
            }
        }
        self.glimpses.push(glimpse);

        // The frame before this one may be a cut, now that this one's
        // change is known: if it stands out, wait to see whether the
        // picture comes back.
        if index >= 2 {
            let change = self.glimpses[index - 1].difference();
            let around = self.glimpses[index - 2]
                .difference()
                .max(glimpse.difference());
            if change >= CANDIDATE && change >= ISOLATED * around {
                self.waiting.push(Waiting {
                    change: index - 1,
                    before: index - 2,
                });
            }
        }
        let mut still = 0;
        for next in 0..self.waiting.len() {
            let (change, before) = (self.waiting[next].change, self.waiting[next].before);
            if at > self.glimpses[change].at + BACK_WITHIN {
                continue;
            }
            let Some(earlier) = before.checked_sub(self.base).and_then(|i| self.ring.get(i)) else {
                continue;
            };
            if !look.flat {
                // Back means back in shape and in colour: two smooth
                // pictures can look alike in shape alone.
                let found = compare(earlier, &look, &mut self.scratch)
                    .change
                    .max(earlier.colour_distance(&look) * SAME / COLOUR_SAME);
                let back = &mut self.glimpses[change].back;
                *back = Some(back.map_or(found, |least: f32| least.min(found)));
                if found < SAME {
                    continue;
                }
            }
            self.waiting.swap(still, next);
            still += 1;
        }
        self.waiting.truncate(still);

        // A dissolve centred a blend's half-width ago.
        for (scale, half) in BLENDS.iter().enumerate() {
            let (Some(centre), Some(left)) =
                (self.nearest(at - half), self.nearest(at - 2.0 * half))
            else {
                continue;
            };
            if left == centre {
                continue;
            }
            let (l, c) = (&self.ring[left - self.base], &self.ring[centre - self.base]);
            if [l.contrast, c.contrast, look.contrast]
                .iter()
                .any(|contrast| *contrast < BLEND_CONTRAST)
            {
                continue;
            }
            let (apart, off) = blend_fit(&l.luma, &c.luma, &look.luma);
            if apart < BLEND_APART || off > BLEND_LINEAR {
                continue;
            }
            // Smooth colour drifting from one look to another - a sky, a
            // moving backdrop - is a blend of its ends too, frame by frame;
            // a dissolve is told from it by detail that comes and goes.
            let ends = compare(l, &look, &mut self.scratch);
            if ends.change >= CUT && ends.detailed {
                let glimpse = &mut self.glimpses[centre];
                glimpse.blends[scale] = Some(ends.change);
                glimpse.fit = Some(glimpse.fit.map_or(off, |fit| fit.min(off)));
            }
        }

        self.ring.push_back(look);
        while self
            .ring
            .front()
            .is_some_and(|oldest| oldest.at < at - KEEP)
        {
            if let Some(old) = self.ring.pop_front() {
                self.spare.push(old);
            }
            self.base += 1;
        }
    }

    fn part(self) -> Vec<Glimpse> {
        let stretch = self.stretch;
        self.glimpses
            .into_iter()
            .filter(|glimpse| stretch.owns(glimpse.at))
            .collect()
    }
}

/// `frame` at half its size each way, each pixel the mean of four,
/// written into `into` when it is that size already.
fn halve(frame: &Frame, into: Option<Frame>) -> Frame {
    let (w, h) = ((frame.width() / 2).max(1), (frame.height() / 2).max(1));
    let mut out = into
        .filter(|f| f.width() == w && f.height() == h)
        .unwrap_or_else(|| Frame::black(w, h));
    let (source, stride) = (frame.pixels(), frame.width() as usize * BYTES_PER_PIXEL);
    let last = frame.height() as usize - 1;
    for (y, row) in out
        .pixels_mut()
        .chunks_exact_mut(w as usize * BYTES_PER_PIXEL)
        .enumerate()
    {
        let top = &source[2 * y * stride..];
        let bottom = &source[(2 * y + 1).min(last) * stride..];
        for (x, pixel) in row.chunks_exact_mut(BYTES_PER_PIXEL).enumerate() {
            let at = 2 * x * BYTES_PER_PIXEL;
            for c in 0..BYTES_PER_PIXEL {
                let sum = u16::from(top[at + c])
                    + u16::from(top[at + BYTES_PER_PIXEL + c])
                    + u16::from(bottom[at + c])
                    + u16::from(bottom[at + BYTES_PER_PIXEL + c]);
                pixel[c] = ((sum + 2) / 4) as u8;
            }
        }
    }
    out
}

// ----- Deciding -----

/// A change at least this large can be a cut.
const CUT: f32 = 0.4;
/// A cut stands out this far from the frames around it, half a second
/// either side: in a fast pan or a crowd every frame changes a lot.
const STANDS_OUT: f32 = 2.0;
/// How far around a cut is looked, in seconds.
const AROUND: f64 = 0.5;
/// A flat stretch this long is a shot of its own.
const LONG_FLAT: f64 = 1.0;
/// No shot is shorter, in seconds.
const SHORTEST: f64 = 0.2;
/// How far either side a fade is looked for, in seconds.
const FADE_LOOK: f64 = 1.0;
/// A fade takes contrast down to under this share of the shot's.
const FADE_DEPTH: f32 = 0.5;
/// Contrast rising by this much a frame is still a fade.
const RISING: f32 = 1.01;

/// A change found, before changes that overlap are made one.
struct Found {
    cut: Cut,
    /// How sure: how unlike the two sides are.
    strength: f32,
    /// Whether `at` is a frame the picture changes on, rather than the
    /// middle of a blend.
    exact: bool,
}

/// Where the shots change in what was seen.
fn decide(glimpses: &[Glimpse]) -> Vec<Cut> {
    let mut found: Vec<Found> = Vec::new();

    // Dissolves: runs of frames that are each a blend of frames either
    // side. Through a window wider than the dissolve, only frames near
    // its middle are the average of their ends, which are the two shots
    // themselves: so the middle is read from the widest window that saw
    // it. Through a narrower one every frame inside it is a blend, so the
    // narrowest says how far it reaches.
    let mut run: Option<(usize, usize)> = None;
    for index in 0..=glimpses.len() {
        let blended = glimpses
            .get(index)
            .is_some_and(|g| g.blends.iter().any(Option::is_some));
        match (blended, run) {
            (true, None) => run = Some((index, index)),
            (true, Some((first, last))) if index - last <= 2 => run = Some((first, index)),
            (_, Some((first, last))) => {
                let seen = |scale: usize| {
                    let mut at = (first..=last).filter(|i| glimpses[*i].blends[scale].is_some());
                    let start = at.next()?;
                    Some((start, at.next_back().unwrap_or(start)))
                };
                let scales: Vec<(usize, (usize, usize))> = (0..BLENDS.len())
                    .filter_map(|k| seen(k).map(|s| (k, s)))
                    .collect();
                // Colour drifting from one look to another is near a blend
                // of its ends all along; a dissolve is one, somewhere.
                let fit = (first..=last)
                    .filter_map(|i| glimpses[i].fit)
                    .fold(f32::INFINITY, f32::min);
                if let (Some((narrow, (a, b))), Some((_, (c, d)))) = (scales.first(), scales.last())
                    && fit <= BLEND_EXACT
                {
                    let middle = (glimpses[*c].at + glimpses[*d].at) / 2.0;
                    let half = BLENDS[*narrow];
                    let reach = (middle - glimpses[*a].at)
                        .max(glimpses[*b].at - middle)
                        .max(0.0)
                        + half;
                    let nearest = (first..=last)
                        .min_by(|x, y| {
                            (glimpses[*x].at - middle)
                                .abs()
                                .total_cmp(&(glimpses[*y].at - middle).abs())
                        })
                        .unwrap_or(first);
                    let ends = (first..=last)
                        .flat_map(|i| glimpses[i].blends.iter().flatten().copied())
                        .fold(0.0, f32::max);
                    found.push(Found {
                        cut: Cut {
                            at: glimpses[nearest].at,
                            kind: Change::Dissolve,
                            span: (middle - reach, middle + reach),
                        },
                        strength: ends / 2.0,
                        exact: false,
                    });
                }
                run = blended.then_some((index, index));
            }
            (false, None) => {}
        }
    }

    // Cuts from one frame to the next.
    let mut window: Vec<f32> = Vec::new();
    let (mut low, mut high) = (0usize, 0usize);
    for (index, glimpse) in glimpses.iter().enumerate() {
        while glimpses[low].at < glimpse.at - AROUND {
            low += 1;
        }
        while high < glimpses.len() && glimpses[high].at <= glimpse.at + AROUND {
            high += 1;
        }
        let change = glimpse.difference();
        if index == 0 || change < CUT || glimpse.flat || glimpses[index - 1].flat {
            continue;
        }
        let next = glimpses.get(index + 1).map_or(0.0, Glimpse::difference);
        if change < ISOLATED * glimpses[index - 1].difference().max(next) {
            continue;
        }
        window.clear();
        window.extend(
            (low..high)
                .filter(|i| *i != index)
                .map(|i| glimpses[i].difference()),
        );
        if !window.is_empty() {
            let middle = window.len() / 2;
            let usual = *window.select_nth_unstable_by(middle, f32::total_cmp).1;
            if change < STANDS_OUT * usual {
                continue;
            }
        }
        if glimpse.back.is_some_and(|back| back < SAME) {
            continue;
        }
        let (kind, span) = fade_around(glimpses, index - 1, index);
        found.push(Found {
            cut: Cut {
                at: glimpse.at,
                kind,
                span,
            },
            strength: change,
            exact: true,
        });
    }

    // Flat stretches: black, or a card of one colour, between shots.
    let mut index = 0;
    while index < glimpses.len() {
        if !glimpses[index].flat {
            index += 1;
            continue;
        }
        let first = index;
        while index < glimpses.len() && glimpses[index].flat {
            index += 1;
        }
        let last = index - 1;
        let after = (index < glimpses.len()).then_some(index);
        let before = first.checked_sub(1);
        let mut push = |at: f64, (kind, span): (Change, (f64, f64))| {
            found.push(Found {
                cut: Cut { at, kind, span },
                strength: 1.0,
                exact: true,
            });
        };
        match (before, after) {
            (None, Some(after)) => push(glimpses[after].at, fade_around(glimpses, first, after)),
            (Some(before), None) => push(glimpses[first].at, fade_around(glimpses, before, last)),
            (Some(before), Some(after)) => {
                let length = glimpses[after].at - glimpses[first].at;
                let same = glimpses[after].across.is_some_and(|x| x < SAME);
                if length >= LONG_FLAT {
                    // Black long enough to be a shot of its own: into it,
                    // and out of it.
                    push(glimpses[first].at, fade_around(glimpses, before, first));
                    push(glimpses[after].at, fade_around(glimpses, last, after));
                } else if !same {
                    let middle = glimpses[(first + after) / 2].at;
                    push(middle, fade_around(glimpses, before, after));
                }
            }
            (None, None) => {}
        }
    }

    // In order, and what overlaps made one: a fade read as a blend and a
    // cut at its darkest is one change, at the cut.
    found.sort_by(|a, b| a.cut.at.total_cmp(&b.cut.at));
    let mut groups: Vec<Vec<Found>> = Vec::new();
    for change in found {
        let joins = groups.last().is_some_and(|group| {
            let reach = group.iter().map(|f| f.cut.span.1).fold(f64::MIN, f64::max);
            let last = group.iter().map(|f| f.cut.at).fold(f64::MIN, f64::max);
            change.cut.span.0 <= reach || change.cut.at - last < SHORTEST
        });
        match groups.last_mut() {
            Some(group) if joins => group.push(change),
            _ => groups.push(vec![change]),
        }
    }
    let first = glimpses.first().map_or(0.0, |g| g.at);
    groups
        .into_iter()
        .filter_map(|group| {
            let strongest = |exact: bool| {
                group
                    .iter()
                    .filter(|f| f.exact == exact)
                    .max_by(|a, b| a.strength.total_cmp(&b.strength))
            };
            let lead = strongest(true).or_else(|| strongest(false))?;
            let kind = if group.iter().any(|f| f.cut.kind == Change::Fade) {
                Change::Fade
            } else if group.iter().any(|f| f.cut.kind == Change::Dissolve) {
                Change::Dissolve
            } else {
                Change::Cut
            };
            let span = if kind == Change::Cut {
                (lead.cut.at, lead.cut.at)
            } else {
                group.iter().fold((f64::MAX, f64::MIN), |(from, to), f| {
                    (from.min(f.cut.span.0), to.max(f.cut.span.1))
                })
            };
            Some(Cut {
                at: lead.cut.at,
                kind,
                span,
            })
        })
        .filter(|cut| cut.at > first)
        .collect()
}

/// Whether the change between glimpses `before` and `after` comes
/// through a fade: contrast falling into it or rising out of it, against
/// the shot's a little way off. The kind, and the stretch it spans.
fn fade_around(glimpses: &[Glimpse], before: usize, after: usize) -> (Change, (f64, f64)) {
    let (from, to) = (glimpses[before].at, glimpses[after].at);
    let sharpest = |range: &mut dyn Iterator<Item = usize>| {
        range.map(|i| glimpses[i].contrast).fold(0.0f32, f32::max)
    };
    // Walks away from the change while contrast keeps rising.
    let ramp = |start: usize, outwards: &dyn Fn(usize) -> Option<usize>| -> usize {
        let mut at = start;
        while let Some(next) = outwards(at) {
            if (glimpses[next].at - glimpses[start].at).abs() > FADE_LOOK
                || glimpses[next].contrast <= glimpses[at].contrast * RISING + 0.0005
            {
                break;
            }
            at = next;
        }
        at
    };
    let earlier = |i: usize| i.checked_sub(1);
    let later = |i: usize| (i + 1 < glimpses.len()).then_some(i + 1);
    let out_start = ramp(before, &earlier);
    let in_end = ramp(after, &later);
    let lead = sharpest(&mut (out_start..=before));
    let tail = sharpest(&mut (after..=in_end));
    let faded_out = glimpses[before].contrast < FADE_DEPTH * lead && out_start < before;
    let faded_in = glimpses[after].contrast < FADE_DEPTH * tail && in_end > after;
    if faded_out || faded_in {
        (
            Change::Fade,
            (
                if faded_out {
                    glimpses[out_start].at
                } else {
                    from
                },
                if faded_in { glimpses[in_end].at } else { to },
            ),
        )
    } else {
        (Change::Cut, (to, to))
    }
}

/// The shots between `cuts`, each measured over the frames inside it
/// that are not part of a fade or a dissolve.
fn measure(glimpses: &[Glimpse], cuts: &[Cut], seconds: f64) -> Vec<Shot> {
    let mut edges = vec![0.0];
    edges.extend(cuts.iter().map(|cut| cut.at));
    edges.push(seconds.max(edges.last().copied().unwrap_or(0.0)));
    edges
        .windows(2)
        .enumerate()
        .map(|(index, pair)| {
            let (from, to) = (pair[0], pair[1]);
            let (first, last) = (
                glimpses.partition_point(|g| g.at < from),
                glimpses.partition_point(|g| g.at < to),
            );
            let inside: Vec<&Glimpse> = glimpses[first..last].iter().collect();
            // Only the changes either end of a shot can reach into it.
            let ends = [
                index.checked_sub(1).and_then(|i| cuts.get(i)),
                cuts.get(index),
            ];
            let changing = |at: f64| {
                ends.iter()
                    .flatten()
                    .any(|cut| cut.kind != Change::Cut && at >= cut.span.0 && at <= cut.span.1)
            };
            let steady: Vec<&Glimpse> =
                inside.iter().copied().filter(|g| !changing(g.at)).collect();
            let over = if steady.is_empty() { &inside } else { &steady };
            let mean = |value: &dyn Fn(&Glimpse) -> f32| {
                if over.is_empty() {
                    0.0
                } else {
                    over.iter().map(|g| value(g)).sum::<f32>() / over.len() as f32
                }
            };
            // The first frame of a shot compared with the last of the one
            // before says nothing of either.
            let moving: Vec<&&Glimpse> = over.iter().skip(1).collect();
            let moves = |value: &dyn Fn(&Glimpse) -> f32| {
                if moving.is_empty() {
                    0.0
                } else {
                    moving.iter().map(|g| value(g)).sum::<f32>() / moving.len() as f32
                }
            };
            Shot {
                from,
                to,
                motion: moves(&|g| g.motion),
                camera: moves(&|g| g.camera),
                brightness: mean(&|g| g.brightness),
                sharpness: mean(&|g| g.sharpness),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::{Dice, Place, dim, disc, flash, folder, grain, mix, write};

    const W: u32 = 320;
    const H: u32 = 180;

    /// What the finder saw of a file, read in `stretches` on the cores.
    fn seen(path: &Path, stretches: &[Stretch]) -> Vec<Glimpse> {
        let reading = Reading {
            size: picture::shape(W, H, SIDE),
            threads: 4,
            chip: None,
        };
        picture::read(
            path,
            reading,
            stretches,
            60.0,
            &Spotter::new,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("reads")
        .into_iter()
        .flatten()
        .collect()
    }

    fn found(path: &Path) -> (Shots, Vec<Glimpse>) {
        let glimpses = seen(path, &[Stretch::WHOLE]);
        let seconds = glimpses.last().map_or(0.0, |g| g.at + 1.0 / 30.0);
        (Shots::from_glimpses(&glimpses, seconds), glimpses)
    }

    /// Says what was seen around each second asked about.
    fn around(glimpses: &[Glimpse], seconds: &[f64]) -> String {
        let mut out = String::new();
        for at in seconds {
            for g in glimpses.iter().filter(|g| (g.at - at).abs() < 0.12) {
                out += &format!(
                    "{:6.3} change {:5.2} colour {:4.2} motion {:4.2} camera {:4.2} light {:4.2} contrast {:4.3} sharp {:4.2} flat {} back {:?} across {:?} blends {:?}\n",
                    g.at,
                    g.change,
                    g.colour,
                    g.motion,
                    g.camera,
                    g.brightness,
                    g.contrast,
                    g.sharpness,
                    g.flat,
                    g.back,
                    g.across,
                    g.blends
                );
            }
            out += "--\n";
        }
        out
    }

    /// Cuts, flashes and pans: twelve seconds of five places.
    fn cuts_flashes_pans(path: &Path, preset: &str) {
        let a = Place::new(1, 960, 540);
        let b = Place::new(2, 960, 540);
        let c = Place::new(3, 1600, 540);
        let d = Place::new(4, 960, 540);
        let e = Place::new(5, 1600, 540);
        let mut dice = Dice::new(9);
        write(path, 360, preset, &mut |n| {
            let mut frame = match n {
                0..90 => {
                    let mut f = a.view(100.0, 100.0, 1.0, W, H);
                    disc(&mut f, 20.0 + 3.0 * n as f64, 90.0, 18.0, [240, 220, 30]);
                    f
                }
                90..180 => {
                    let mut f = b.view(50.0 + 6.0 * (n - 90) as f64, 150.0, 1.0, W, H);
                    match n {
                        135 => flash(&mut f, 0.7),
                        136 => flash(&mut f, 0.4),
                        _ => {}
                    }
                    f
                }
                180..240 => c.view(20.0 + 20.0 * (n - 180) as f64, 120.0, 1.0, W, H),
                240..270 => {
                    let (jx, jy) = (dice.below(11) as f64 - 5.0, dice.below(11) as f64 - 5.0);
                    d.view(300.0 + jx, 200.0 + jy, 1.0, W, H)
                }
                270..300 => d.view(620.0, 340.0, 1.0, W, H),
                _ => {
                    let k = (n - 300).min(14) as f64;
                    e.view(20.0 + 40.0 * k, 200.0, 1.0, W, H)
                }
            };
            grain(&mut frame, 6, &mut dice);
            frame
        });
    }

    /// Fades and dissolves: fifteen seconds of six places.
    fn fades_and_dissolves(path: &Path, preset: &str) {
        let places: Vec<Place> = (11..17).map(|seed| Place::new(seed, 960, 540)).collect();
        let view = |p: usize, n: usize| {
            let mut f = places[p].view(200.0, 150.0, 1.0, W, H);
            disc(
                &mut f,
                40.0 + (n % 90) as f64 * 2.5,
                60.0,
                14.0,
                [250, 250, 250],
            );
            f
        };
        let mut dice = Dice::new(10);
        write(path, 450, preset, &mut |n| {
            let mut frame = match n {
                0..90 => view(0, n),
                90..105 => {
                    let mut f = view(0, n);
                    dim(&mut f, 1.0 - (n - 89) as f64 / 15.0);
                    f
                }
                105..114 => Frame::black(W, H),
                114..129 => {
                    let mut f = view(1, n);
                    dim(&mut f, (n - 113) as f64 / 15.0);
                    f
                }
                129..180 => view(1, n),
                180..210 => mix(
                    &view(1, n),
                    &view(2, n),
                    (n - 180) as f64 / 30.0 + 1.0 / 60.0,
                ),
                210..270 => view(2, n),
                270..280 => mix(&view(2, n), &view(3, n), (n - 270) as f64 / 10.0 + 0.05),
                280..330 => view(3, n),
                330..345 => {
                    let mut f = view(3, n);
                    dim(&mut f, 1.0 - 0.92 * (n - 329) as f64 / 15.0);
                    f
                }
                345..360 => {
                    let mut f = view(4, n);
                    dim(&mut f, 0.08 + 0.92 * (n - 345) as f64 / 15.0);
                    f
                }
                360..390 => view(4, n),
                _ => view(5, n),
            };
            if !(105..114).contains(&n) {
                grain(&mut frame, 3, &mut dice);
            }
            frame
        });
    }

    /// One shot that does everything but cut: grain, the exposure
    /// wandering, someone large crossing close, a flash.
    fn one_busy_shot(path: &Path) {
        let a = Place::new(21, 960, 540);
        let mut dice = Dice::new(11);
        write(path, 300, "veryfast", &mut |n| {
            let t = n as f64 / 30.0;
            let mut f = a.view(150.0 + 20.0 * (t * 1.3).sin(), 120.0 + 8.0 * t, 1.0, W, H);
            if (150..180).contains(&n) {
                disc(
                    &mut f,
                    -80.0 + 16.0 * (n - 150) as f64,
                    100.0,
                    75.0,
                    [60, 40, 35],
                );
            }
            let exposure =
                1.0 - 0.4 * ((t - 1.0).clamp(0.0, 4.0) * std::f64::consts::PI / 4.0).sin();
            dim(&mut f, exposure);
            if (240..243).contains(&n) {
                flash(&mut f, [0.8, 0.6, 0.3][n - 240]);
            }
            grain(&mut f, 20, &mut dice);
            f
        });
    }

    /// The cuts found, as (seconds, kind).
    fn cuts(shots: &Shots) -> Vec<(f64, Change)> {
        shots.cuts.iter().map(|cut| (cut.at, cut.kind)).collect()
    }

    /// Whether `found` is `want`, each within `slack` seconds and of its
    /// kind, and nothing else; says what was seen around them if not.
    fn matches(found: &Shots, glimpses: &[Glimpse], want: &[(f64, Change)], slack: f64) {
        let got = cuts(found);
        let same = got.len() == want.len()
            && got
                .iter()
                .zip(want)
                .all(|(a, b)| (a.0 - b.0).abs() <= slack + 1e-6 && a.1 == b.1);
        let seconds: Vec<f64> = want.iter().map(|w| w.0).collect();
        assert!(
            same,
            "found {got:?}, wanted {want:?}\n{}",
            around(glimpses, &seconds)
        );
    }

    const FRAME: f64 = 1.0 / 30.0;

    #[test]
    fn cuts_are_found_to_the_frame_and_flashes_and_pans_are_not() {
        let dir = folder("cuts");
        let file = dir.join("cuts.mp4");
        cuts_flashes_pans(&file, "ultrafast");
        let (shots, glimpses) = found(&file);
        let want: Vec<(f64, Change)> = [3.0, 6.0, 8.0, 9.0, 10.0]
            .iter()
            .map(|at| (*at, Change::Cut))
            .collect();
        matches(&shots, &glimpses, &want, 0.0);

        // What each shot is like: still, a slow pan, a fast one, a shaken
        // camera; the ball in the first.
        assert_eq!(shots.shots.len(), 6);
        let [still, slow, fast, shaken, other, whip] = shots.shots[..] else {
            unreachable!()
        };
        assert!(still.camera < 0.05, "{still:?}");
        assert!((slow.camera - 6.0 * 30.0 / 320.0).abs() < 0.1, "{slow:?}");
        assert!((fast.camera - 20.0 * 30.0 / 320.0).abs() < 0.2, "{fast:?}");
        assert!(shaken.camera > 0.2 && shaken.camera < 1.0, "{shaken:?}");
        assert!(
            other.camera < 0.05 && other.motion < still.motion,
            "{other:?} {still:?}"
        );
        assert!(whip.camera > slow.camera, "{whip:?}");
        for shot in &shots.shots {
            assert!(shot.brightness > 0.2 && shot.brightness < 0.8, "{shot:?}");
            assert!(shot.sharpness > 0.03, "{shot:?}");
        }
        assert_eq!(shots.shot_at(7.0), Some(&fast));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Most files are written with frames built from frames on both
    /// sides, which the reading skips. An encoder that looks for cuts
    /// starts each shot on a frame that is never skipped, so the cut is
    /// found to the frame; one that does not may leave the first frame of
    /// a shot to be skipped, and the cut is found on the frame after.
    /// Made with the ffmpeg tool, since the linked encoder writes no such
    /// frames; skipped where there is none.
    #[test]
    fn cuts_are_found_where_frames_are_skipped() {
        let dir = folder("skipped");
        let plain = dir.join("plain.mp4");
        cuts_flashes_pans(&plain, "ultrafast");
        let want: Vec<(f64, Change)> = [3.0, 6.0, 8.0, 9.0, 10.0]
            .iter()
            .map(|at| (*at, Change::Cut))
            .collect();
        for (name, params, slack) in [
            ("looks.mp4", "bframes=3:b-adapt=0:b-pyramid=normal", 0.0),
            (
                "blind.mp4",
                "bframes=3:b-adapt=0:b-pyramid=normal:scenecut=0",
                FRAME,
            ),
        ] {
            let file = dir.join(name);
            let made = std::process::Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-i"])
                .arg(&plain)
                .args(["-c:v", "libx264", "-crf", "20", "-x264-params", params])
                .arg(&file)
                .status();
            if !made.is_ok_and(|status| status.success()) {
                eprintln!("no ffmpeg here; skipped");
                return;
            }
            let (shots, glimpses) = found(&file);
            assert!(
                glimpses.len() < 300,
                "{name}: {} frames read",
                glimpses.len()
            );
            matches(&shots, &glimpses, &want, slack);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fades_and_dissolves_are_found_and_told_from_cuts() {
        let dir = folder("fades");
        let file = dir.join("fades.mp4");
        fades_and_dissolves(&file, "ultrafast");
        let (shots, glimpses) = found(&file);
        // Out of black at 3.5 to 3.8, through blends centred at 6.5 and
        // 9.15, a dip to near black whose shots change at 11.5, a cut.
        matches(
            &shots,
            &glimpses,
            &[
                (3.65, Change::Fade),
                (6.48, Change::Dissolve),
                (9.15, Change::Dissolve),
                (11.5, Change::Fade),
                (13.0, Change::Cut),
            ],
            2.0 * FRAME,
        );
        let fade = shots.cuts[0].span;
        assert!(
            (fade.0 - 3.0).abs() < 0.1 && (fade.1 - 4.3).abs() < 0.1,
            "{fade:?}"
        );
        let dissolve = shots.cuts[1].span;
        assert!(
            (dissolve.0 - 6.0).abs() < 0.15 && (dissolve.1 - 7.0).abs() < 0.15,
            "{dissolve:?}"
        );
        assert_eq!(shots.cuts[4].span, (13.0, 13.0));
        // A shot is measured away from the changes either end of it.
        let second = shots.shots[1];
        assert!(second.brightness > 0.4, "{second:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Two pictures of smooth colour, nothing in either to match by shape:
    /// the cut between them is found by their colours, and a flash on the
    /// first, or its light going down, which change its colours too, are
    /// not taken for one.
    #[test]
    fn a_cut_between_smooth_pictures_is_found() {
        let dir = folder("smooth");
        let file = dir.join("smooth.mp4");
        let picture = |first: bool| {
            let mut pixels = Vec::with_capacity((W * H * 4) as usize);
            for y in 0..H {
                for x in 0..W {
                    let (u, v) = (f64::from(x) / f64::from(W), f64::from(y) / f64::from(H));
                    let px = if first {
                        [40.0 + 200.0 * u, 60.0 + 180.0 * u, 50.0 + 150.0 * v]
                    } else {
                        [200.0 + 40.0 * v, 30.0 + 60.0 * u, 120.0 + 100.0 * v]
                    };
                    pixels.extend(px.map(|c| c as u8));
                    pixels.push(255);
                }
            }
            Frame::from_rgba(W, H, pixels).expect("sized")
        };
        let mut dice = Dice::new(12);
        write(&file, 90, "veryfast", &mut |n| {
            let mut f = picture(n < 45);
            if (20..22).contains(&n) {
                flash(&mut f, [0.7, 0.4][n - 20]);
            }
            if (30..45).contains(&n) {
                dim(&mut f, 0.55);
            }
            grain(&mut f, 3, &mut dice);
            f
        });
        let (shots, glimpses) = found(&file);
        matches(&shots, &glimpses, &[(1.5, Change::Cut)], 0.0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_busy_shot_is_one_shot() {
        let dir = folder("busy");
        let file = dir.join("busy.mp4");
        one_busy_shot(&file);
        let (shots, glimpses) = found(&file);
        matches(&shots, &glimpses, &[], 0.0);
        assert_eq!(shots.shots.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_read_in_stretches_is_seen_as_read_through() {
        let dir = folder("stretches");
        let file = dir.join("cuts.mp4");
        cuts_flashes_pans(&file, "ultrafast");
        let whole = seen(&file, &[Stretch::WHOLE]);
        // Edges either side of a cut, and one through a pan.
        let edges = [f64::NEG_INFINITY, 2.95, 6.02, 7.0, f64::INFINITY];
        let parts: Vec<Stretch> = edges
            .windows(2)
            .map(|pair| Stretch {
                from: pair[0],
                to: pair[1],
                start: (pair[0] - picture::CONTEXT).max(0.0),
                end: pair[1] + picture::CONTEXT,
            })
            .collect();
        let pieced = seen(&file, &parts);
        assert_eq!(whole.len(), pieced.len());
        for (a, b) in whole.iter().zip(&pieced) {
            assert!((a.at - b.at).abs() < 1e-9, "{a:?} {b:?}");
            assert!((a.change - b.change).abs() < 1e-6, "{a:?} {b:?}");
            assert_eq!(a.back, b.back, "{a:?} {b:?}");
        }
        assert_eq!(decide(&whole), decide(&pieced));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_upright_picture_is_looked_at_upright() {
        let dir = folder("upright");
        let file = dir.join("upright.mp4");
        let (a, b) = (Place::new(31, 540, 960), Place::new(32, 540, 960));
        let mut dice = Dice::new(3);
        write(&file, 90, "veryfast", &mut |n| {
            let mut f = if n < 50 {
                a.view(100.0, 100.0 + n as f64 * 4.0, 1.0, H, W)
            } else {
                b.view(150.0, 300.0, 1.0, H, W)
            };
            grain(&mut f, 5, &mut dice);
            f
        });
        let (reading, seconds) = Reading::of(&file, SIDE, 2).expect("probes");
        assert_eq!(reading.size, (72, 128));
        let shots = Shots::read(
            &file,
            Reading {
                chip: None,
                ..reading
            },
            &[],
            seconds,
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("reads");
        assert_eq!(cuts(&shots), vec![(50.0 / 30.0, Change::Cut)]);
        assert!((shots.seconds - 3.0).abs() < 0.05, "{}", shots.seconds);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shots_found_are_kept() {
        let dir = folder("kept");
        let file = dir.join("one.mp4");
        let a = Place::new(41, 960, 540);
        write(&file, 30, "ultrafast", &mut |_| a.view(0.0, 0.0, 1.0, W, H));
        let dirs = AppDirs::under(&dir);
        let first =
            Shots::of(&dirs, &file, 2, &AtomicBool::new(false), &mut |_| {}).expect("reads");
        assert_eq!(first.shots.len(), 1);
        // Asked again, it is not read: a cancelled reading would fail.
        let again = Shots::of(&dirs, &file, 2, &AtomicBool::new(true), &mut |_| {}).expect("kept");
        assert_eq!(first, again);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_reading_stops_when_told() {
        let dir = folder("told");
        let file = dir.join("one.mp4");
        let a = Place::new(42, 960, 540);
        write(&file, 30, "ultrafast", &mut |_| a.view(0.0, 0.0, 1.0, W, H));
        let stopped = Shots::find(&file, 2, &AtomicBool::new(true), &mut |_| {});
        assert_eq!(stopped, Err(Halt::Cancelled));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
