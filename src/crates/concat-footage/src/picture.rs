// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! One reading of a file's picture, for the facts that look at it.
//!
//! Decoding is nearly all of what looking at a file costs. An hour of
//! 1080p at thirty frames a second is 108,000 pictures, and on an M5 the
//! cores decode about 900 of them a second however small they are asked
//! for; what is then measured in each, a hundred and twenty-eight pixels
//! across, is a few percent of that. So the picture is read once, small,
//! and every frame is handed to whatever is watching ([`Watch`]).
//!
//! Every picture is needed - a cut lies between two frames - but not
//! every picture in full: the codec skips its deblocking and the frames
//! no other frame is built from ([`DecodeOptions::at_a_glance`]). Neither
//! shows at this size, and the second never moves a cut: an encoder makes
//! the first frame after a cut one that others are built from.
//!
//! A machine with a video decoder beside its cores reads with both at
//! once: the file is cut into stretches, and the cores and the chip each
//! take the next stretch when they finish one, so the faster takes more
//! and neither waits. The chip's frames cost the cores only their copy
//! back and shrinking: 1080p H.264 went from 838 frames a second on the
//! cores alone to about 1,250 with the chip beside them. A watcher is
//! made for each stretch and sees it with [`CONTEXT`] read either side,
//! so whatever it compares across a stretch's edge it compares the same
//! as if the file had been read in one go; the parts come back in order.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use concat_core::Halt;
use concat_core::frame::Frame;
use concat_core::time::Rational;
use concat_media::{DecodeOptions, Decoder, FrameSource, HwDevice};

/// Something that looks at a stretch of a file's frames, in order.
pub trait Watch: Send {
    /// What it found.
    type Part: Send;
    /// One frame, `at` seconds into the file.
    fn see(&mut self, at: f64, frame: &Frame);
    /// Everything seen: what was found in the stretch.
    fn part(self) -> Self::Part;
}

/// Two watchers of one reading: each frame is decoded once and seen by
/// both, which is what makes a second fact of a file nearly free.
impl<A: Watch, B: Watch> Watch for (A, B) {
    type Part = (A::Part, B::Part);

    fn see(&mut self, at: f64, frame: &Frame) {
        self.0.see(at, frame);
        self.1.see(at, frame);
    }

    fn part(self) -> Self::Part {
        (self.0.part(), self.1.part())
    }
}

/// What one reader reads of a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stretch {
    /// The first second its watcher answers for.
    pub from: f64,
    /// Where it stops answering: the next stretch's `from`.
    pub to: f64,
    /// Where reading starts: [`CONTEXT`] before `from`, or the file's
    /// start.
    pub start: f64,
    /// Where reading stops: [`CONTEXT`] after `to`, or the file's end.
    pub end: f64,
}

impl Stretch {
    /// The whole file, read in one go.
    pub const WHOLE: Stretch = Stretch {
        from: f64::NEG_INFINITY,
        to: f64::INFINITY,
        start: 0.0,
        end: f64::INFINITY,
    };

    /// Whether a frame at `at` is this stretch's to answer for, rather
    /// than context for what is.
    pub fn owns(&self, at: f64) -> bool {
        at >= self.from && at < self.to
    }
}

/// Seconds read either side of a stretch, so a watcher has the frames
/// around its edges that it would have had reading the file through.
pub const CONTEXT: f64 = 1.5;

/// Files shorter than this are read in one go: the second reader's
/// start costs more than it saves.
const SPLIT_FROM: f64 = 90.0;

/// About how long a stretch is: long enough that reading its context
/// and finding its first keyframe is a few percent of it, short enough
/// that the reader left with the last one is not left long.
const STRETCH: f64 = 150.0;

/// How often a reader says how far it has got, in seconds of the file.
const TELL_EVERY: f64 = 2.0;

/// How a file is read: its size, the cores, and whether the chip helps.
#[derive(Clone, Copy, Debug)]
pub struct Reading {
    /// The size frames are decoded at, the picture's own shape.
    pub size: (u32, u32),
    /// The cores the job was given, for the codec on the CPU.
    pub threads: usize,
    /// The video decoder to read beside the cores, if any.
    pub chip: Option<HwDevice>,
}

impl Reading {
    /// Frames whose longer side is `side`, keeping the picture's shape
    /// as the file displays it, on `threads` cores, with the decoder chip
    /// the person's setting allows.
    pub fn of(path: &Path, side: u32, threads: usize) -> Result<(Reading, f64), Halt> {
        let info = concat_media::probe(path).map_err(|error| Halt::from(error.to_string()))?;
        let video = info
            .video
            .as_ref()
            .ok_or_else(|| Halt::from(format!("{}: no picture", path.display())))?;
        let seconds = info.duration.map_or(0.0, Rational::as_f64);
        Ok((
            Reading {
                size: shape(video.width, video.height, side),
                threads: threads.max(1),
                chip: concat_media::hardware::hardware_device(),
            },
            seconds,
        ))
    }
}

/// `width` by `height` shrunk so the longer side is `side`, even both
/// ways, and never larger than it was.
pub fn shape(width: u32, height: u32, side: u32) -> (u32, u32) {
    let (width, height) = (width.max(1), height.max(1));
    let scale = (f64::from(side) / f64::from(width.max(height))).min(1.0);
    let even = |edge: u32| ((f64::from(edge) * scale).round() as u32).max(8) & !1;
    (even(width), even(height))
}

/// The stretches a file of `seconds` is read in, given where its
/// keyframes are: one when it is short or there is no second reader,
/// otherwise about [`STRETCH`] each, each read from a keyframe so no
/// picture is decoded only to reach its start.
pub fn stretches(seconds: f64, keyframes: &[Rational], two: bool) -> Vec<Stretch> {
    if !two || seconds.is_nan() || seconds < SPLIT_FROM {
        return vec![Stretch::WHOLE];
    }
    let count = (seconds / STRETCH).ceil().max(2.0) as usize;
    let keyframes: Vec<f64> = keyframes.iter().map(|k| k.as_f64()).collect();
    let mut edges = vec![f64::NEG_INFINITY];
    for index in 1..count {
        let wanted = seconds * index as f64 / count as f64;
        // Reading starts CONTEXT before an edge: put that on a keyframe.
        let start = keyframes
            .iter()
            .copied()
            .rev()
            .find(|k| *k <= wanted - CONTEXT)
            .filter(|k| wanted - CONTEXT - k < STRETCH / 4.0)
            .unwrap_or(wanted - CONTEXT);
        let edge = start + CONTEXT;
        if edge > edges.last().copied().unwrap_or(0.0).max(0.0) + CONTEXT * 2.0 {
            edges.push(edge);
        }
    }
    edges.push(f64::INFINITY);
    edges
        .windows(2)
        .map(|pair| Stretch {
            from: pair[0],
            to: pair[1],
            start: (pair[0] - CONTEXT).max(0.0),
            end: pair[1] + CONTEXT,
        })
        .collect()
}

/// Reads `path` as `reading` says, a watcher from `make` for each
/// stretch, and hands back what each found, in the file's order.
/// `progress` hears 0..1 on the calling thread.
pub fn read<W: Watch>(
    path: &Path,
    reading: Reading,
    stretches: &[Stretch],
    seconds: f64,
    make: &(dyn Fn(Stretch) -> W + Sync),
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<Vec<W::Part>, Halt> {
    let next = AtomicUsize::new(0);
    let parts: Mutex<Vec<Option<W::Part>>> =
        Mutex::new((0..stretches.len()).map(|_| None).collect());
    let failed: Mutex<Option<Halt>> = Mutex::new(None);
    let stop = AtomicBool::new(false);
    let (tell, told) = mpsc::channel::<f64>();

    std::thread::scope(|scope| {
        let reader = |chip: Option<HwDevice>, tell: mpsc::Sender<f64>| {
            let (next, parts, failed, stop) = (&next, &parts, &failed, &stop);
            move || {
                let mut chip = chip;
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(stretch) = stretches.get(index) else {
                        return;
                    };
                    let watcher = make(*stretch);
                    let halted = || cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed);
                    match read_stretch(path, reading, chip, *stretch, watcher, &halted, &tell) {
                        Ok((part, on_chip)) => {
                            if let Ok(mut parts) = parts.lock() {
                                parts[index] = Some(part);
                            }
                            // A chip that would not take the file leaves
                            // its reader on the CPU, beside the one
                            // already there: it stops instead.
                            if chip.is_some() && !on_chip {
                                return;
                            }
                            chip = chip.filter(|_| on_chip);
                        }
                        Err(halt) => {
                            stop.store(true, Ordering::Relaxed);
                            if let Ok(mut failed) = failed.lock()
                                && failed.is_none()
                            {
                                *failed = Some(halt);
                            }
                            return;
                        }
                    }
                }
            }
        };
        if let Some(chip) = reading.chip.filter(|_| stretches.len() > 1) {
            scope.spawn(reader(Some(chip), tell.clone()));
        }
        scope.spawn(reader(None, tell));
        let mut done = 0.0;
        while let Ok(seconds_more) = told.recv() {
            done += seconds_more;
            if seconds > 0.0 {
                progress((done / seconds).min(1.0) as f32);
            }
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return Err(Halt::Cancelled);
    }
    if let Some(halt) = failed.into_inner().ok().flatten() {
        return Err(halt);
    }
    let parts = parts
        .into_inner()
        .map_err(|_| Halt::from("a reader failed"))?;
    parts
        .into_iter()
        .map(|part| part.ok_or_else(|| Halt::from("a stretch went unread")))
        .collect()
}

/// One stretch through one reader: on `chip`, or the cores when `None`.
/// Says too whether it was read on the chip.
fn read_stretch<W: Watch>(
    path: &Path,
    reading: Reading,
    chip: Option<HwDevice>,
    stretch: Stretch,
    mut watcher: W,
    halted: &dyn Fn() -> bool,
    tell: &mpsc::Sender<f64>,
) -> Result<(W::Part, bool), Halt> {
    let told = |error: concat_media::Error| Halt::from(format!("{}: {error}", path.display()));
    let mut options = DecodeOptions::default()
        .scaled_to(reading.size.0, reading.size.1)
        .at_a_glance();
    options = match chip {
        Some(device) => options.accelerated(device),
        None => options
            .in_software()
            .threaded(reading.threads.min(usize::from(u16::MAX)) as u16),
    };
    if stretch.start > 0.0 {
        options =
            options.starting_at(Rational::approximate(stretch.start).unwrap_or(Rational::ZERO));
    }
    let mut decoder = Decoder::open(path, &options).map_err(told)?;
    let on_chip = decoder.hardware().is_some();
    // The watcher looks on a thread of its own, a few frames behind: the
    // reading thread also shrinks every frame, and the codec's own threads
    // wait on it, so what it does besides is time the whole reading waits.
    let (hand, take) = mpsc::sync_channel::<(f64, Frame)>(AHEAD);
    std::thread::scope(|scope| {
        let looking = scope.spawn(move || {
            for (at, frame) in take {
                watcher.see(at, &frame);
            }
            watcher.part()
        });
        // What of the stretch's own seconds has been said, so the
        // readers' sums come to the file's length and no more.
        let mut said = stretch.from.max(0.0);
        let mut last: Option<f64> = None;
        let read = (|| {
            while let Some(frame) = decoder.next_frame().map_err(told)? {
                if halted() {
                    return Err(Halt::Cancelled);
                }
                let at = decoder
                    .position()
                    .map(Rational::as_f64)
                    .unwrap_or_else(|| last.map_or(stretch.start, |last| last + 1.0 / 30.0));
                if at >= stretch.end {
                    break;
                }
                last = Some(at);
                if hand.send((at, frame)).is_err() {
                    return Err(Halt::from("the watcher stopped"));
                }
                let reached = at.min(stretch.to);
                if reached - said >= TELL_EVERY {
                    let _ = tell.send(reached - said);
                    said = reached;
                }
            }
            Ok(())
        })();
        drop(hand);
        let part = looking
            .join()
            .map_err(|_| Halt::from("the watcher failed"))?;
        read?;
        if stretch.to.is_finite() && stretch.to > said {
            let _ = tell.send(stretch.to - said);
        } else if let Some(last) = last.filter(|last| *last > said) {
            let _ = tell.send(last - said);
        }
        Ok((part, on_chip))
    })
}

/// Frames a reader may be ahead of its watcher: enough to ride out a
/// slow frame on either side, few enough to hold nothing much.
const AHEAD: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_shape_small() {
        assert_eq!(shape(1920, 1080, 128), (128, 72));
        assert_eq!(shape(1080, 1920, 128), (72, 128));
        assert_eq!(shape(100, 60, 128), (100, 60));
        assert_eq!(shape(3840, 1600, 128), (128, 52));
    }

    #[test]
    fn a_long_file_is_read_in_stretches_from_keyframes() {
        assert_eq!(stretches(60.0, &[], true), vec![Stretch::WHOLE]);
        assert_eq!(stretches(3600.0, &[], false), vec![Stretch::WHOLE]);
        let keys: Vec<Rational> = (0..1800).map(|k| Rational::new(k * 2, 1)).collect();
        let parts = stretches(3600.0, &keys, true);
        assert_eq!(parts.len(), 24);
        assert_eq!(parts[0].from, f64::NEG_INFINITY);
        assert_eq!(parts[0].start, 0.0);
        assert_eq!(parts[23].to, f64::INFINITY);
        for pair in parts.windows(2) {
            assert_eq!(pair[0].to, pair[1].from, "no gap, no overlap");
            let start = pair[1].start;
            assert!(start % 2.0 == 0.0, "{start} is read from a keyframe");
        }
    }
}
