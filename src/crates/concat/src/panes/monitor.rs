// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The monitor: the frame at the playhead, one request at a time.
//!
//! The pane owns the picture, the busy and wanted flags that serialise
//! requests, the quality tier per timeline, and the worker that draws a
//! frame. What goes into the frame - the flattened clips with their
//! titles, a look being auditioned, a cutout being painted - is the
//! controller's to say, and the pane asks it for that list. A request
//! while one is out waits for it, and the newest wins; a frame that
//! could not be drawn says so once per project and then stops repeating
//! itself.
//!
//! The stage's gestures - pressing, dragging and releasing a picture on
//! the monitor - are not here: one [`crate::studio::Gesture`] spans the
//! stage and the lanes, so they live with the timeline's.

use std::collections::HashMap;
use std::sync::Arc;

use concat_doc::model::{Frame, Media, Model};
use concat_host::preview::FrameSpec;

use crate::doc_view;

use crate::host::{spawn_detached, spawn_frame};
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::studio::Studio;

/// Everything that can happen to the monitor.
pub enum MonitorMsg {
    /// The frame at the playhead is wanted.
    Request,
    /// The worker is done: a frame, or why not, and whether it was the
    /// exact frame asked for once a scrub rested.
    Frame(Result<Picture, String>, FrameSpec, Lane),
    /// A scrub has rested on a picture that was only the nearest one at
    /// hand: the exact frame is wanted now.
    Refine,
    /// The quality picker: 0 full, 1 half, 2 quarter.
    QualityChanged(i32),
    /// A project opened: the monitor starts clean and may complain again.
    Opened,
    /// The project closed: nothing to show.
    Closed,
}

impl std::fmt::Debug for MonitorMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request => write!(f, "Request"),
            Self::Refine => write!(f, "Refine"),
            Self::Frame(result, spec, lane) => write!(
                f,
                "Frame({}, {spec:?}, {lane:?})",
                match result {
                    Ok(Picture::Sources(_)) => "sources".to_owned(),
                    Ok(Picture::Pixels(_, w, h, _)) => format!("{w}x{h} pixels"),
                    Err(error) => format!("error {error:?}"),
                }
            ),
            Self::QualityChanged(index) => write!(f, "QualityChanged({index})"),
            Self::Opened => write!(f, "Opened"),
            Self::Closed => write!(f, "Closed"),
        }
    }
}

/// A monitor frame on its way to the window.
pub enum Picture {
    /// Decoded and placed, waiting to be drawn on the window's own device -
    /// which happens back on this thread, never on the worker that decoded
    /// it. See `Monitor::texture_of`.
    Sources(concat_export::PreviewSources),
    /// Raw RGBA, to be uploaded, and whether every picture in it is the
    /// exact one.
    Pixels(Vec<u8>, u32, u32, bool),
}

impl Picture {
    /// Whether every picture in the frame is the one at its instant, not
    /// the nearest at hand a scrub was shown; see `FrameSpec::nearest`.
    fn exact(&self) -> bool {
        match self {
            Picture::Sources(sources) => sources.exact(),
            Picture::Pixels(_, _, _, exact) => *exact,
        }
    }
}

/// Which of the monitor's two requests a frame answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// The frame at the playhead: one at a time, the newest wins.
    Main,
    /// The exact frame where a scrub rested, after the nearest one was
    /// shown. Out beside the main lane, so a scrub that starts again does
    /// not wait for a walk that may take most of a second.
    Refine,
}

/// How soon after its last move the playhead counts as still moving, so
/// the next frame asked for is a scrub's: a pointer reports every 16 ms
/// while it drags, a held arrow key every 30 to 50.
const SCRUB_GAP: std::time::Duration = std::time::Duration::from_millis(250);

/// How long a scrub rests on a nearest picture before the exact frame is
/// asked for: past a pause between a hand's movements, short enough that
/// the true frame is there by the time anyone looks.
const SCRUB_REST: std::time::Duration = std::time::Duration::from_millis(120);

/// The monitor's state.
#[derive(Default)]
pub struct MonitorPane {
    /// The last frame drawn.
    pub image: slint::Image,
    busy: bool,
    wanted: bool,
    /// Said once per project: a monitor that cannot decode says so, and
    /// then stops repeating itself.
    failed: bool,
    /// Said once a run: the picture is drawn on the CPU, slower and without
    /// effects, since no graphics device would draw it.
    told_slow: bool,
    /// 0 Full, 1 Half, 2 Quarter of the output size, by timeline id. Kept
    /// per timeline because the cost it trades against is the timeline's
    /// frame - a 4K cut wants the quarter setting that a 1080p cut beside
    /// it does not - and the trade is the window's, not the document's,
    /// so it is remembered here and not saved.
    quality: HashMap<String, usize>,
    /// When the request out now was sent.
    asked: Option<std::time::Instant>,
    /// How the frames of the current playback arrived.
    cadence: Cadence,
    /// The instant last asked for, and when the playhead last moved: a
    /// move within [`SCRUB_GAP`] of the one before is a scrub.
    moved: Option<(f32, std::time::Instant)>,
    /// The picture on the monitor is only the nearest one at hand.
    inexact: bool,
    /// An exact frame is out on the [`Lane::Refine`] lane.
    refining: bool,
    /// Asks for the exact frame once a scrub has rested; see [`SCRUB_REST`].
    rest: slint::Timer,
}

/// How smoothly a playback's frames reached the monitor: one line in the
/// log when it stops, so a stutter is a number and not an impression.
#[derive(Default, Debug, PartialEq)]
struct Cadence {
    shown: u32,
    /// Frames showing the same timeline frame as the one before.
    repeated: u32,
    /// Timeline frames that passed without ever being shown.
    skipped: u32,
    /// The longest a request waited for its frame.
    worst: std::time::Duration,
    last: Option<i64>,
}

impl Cadence {
    /// Counts a frame of the timeline frame `index` that took `wait`.
    fn count(&mut self, index: i64, wait: std::time::Duration) {
        self.shown += 1;
        self.worst = self.worst.max(wait);
        match self.last {
            Some(last) if index == last => self.repeated += 1,
            Some(last) if index > last + 1 => {
                self.skipped += u32::try_from(index - last - 1).unwrap_or(u32::MAX);
            }
            _ => {}
        }
        self.last = Some(index);
    }

    /// Logs what was counted and starts over.
    fn report(&mut self, fps: f64) {
        if self.shown > 0 {
            log::info!(
                "playback: {} frames shown at {fps:.3} fps · {} repeated, {} skipped · worst wait {}",
                self.shown,
                self.repeated,
                self.skipped,
                concat_log::span(self.worst),
            );
        }
        *self = Self::default();
    }
}

impl MonitorPane {
    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: MonitorMsg, studio: &mut Studio) {
        match msg {
            MonitorMsg::Request => self.request(studio, Lane::Main),
            MonitorMsg::Refine => {
                if self.inexact && !self.busy && !self.refining {
                    self.request(studio, Lane::Refine);
                }
            }
            MonitorMsg::Frame(result, spec, Lane::Refine) => {
                self.refining = false;
                // Shown only where the playhead still is: a scrub that went
                // on meanwhile has a nearer picture up already, of where it
                // is now.
                if (spec.time - f64::from(studio.preview_time())).abs() < 1e-6 {
                    self.show(result, spec, studio);
                }
                if self.wanted && !self.busy {
                    self.request(studio, Lane::Main);
                }
            }
            MonitorMsg::Frame(result, spec, Lane::Main) => {
                self.busy = false;
                let fps = f64::from(studio.frame_rate());
                let wait = self.asked.take().map(|at| at.elapsed()).unwrap_or_default();
                if spec.moving && result.is_ok() {
                    self.cadence
                        .count((spec.time * fps + 1e-6).floor() as i64, wait);
                } else if !spec.moving {
                    self.cadence.report(fps);
                }
                self.show(result, spec, studio);
                if self.wanted {
                    self.request(studio, Lane::Main);
                } else if self.inexact {
                    // The scrub may have rested on a picture that is only
                    // near: the exact one follows unless it moves again.
                    self.rest
                        .start(slint::TimerMode::SingleShot, SCRUB_REST, || {
                            crate::host::Shell::with(|shell, app| {
                                shell
                                    .studio
                                    .borrow_mut()
                                    .handle(Msg::Monitor(MonitorMsg::Refine));
                                shell.studio.borrow().publish_frame(&app);
                            });
                        });
                }
            }
            MonitorMsg::QualityChanged(index) => {
                if let Some(id) = doc_view::showing(studio.doc()) {
                    self.quality
                        .insert(id.to_string(), (index.max(0) as usize).min(2));
                }
                self.request(studio, Lane::Main);
            }
            MonitorMsg::Opened => self.failed = false,
            MonitorMsg::Closed => self.image = slint::Image::default(),
        }
    }

    /// Puts a worker's frame on the monitor, or says once why it could not.
    fn show(&mut self, result: Result<Picture, String>, spec: FrameSpec, studio: &mut Studio) {
        let exact = result.as_ref().map_or(true, Picture::exact);
        let picture = match result {
            // Drawn here and not on the worker: this is the event loop,
            // the one thread the window's renderer submits from, and a
            // second thread submitting beside it hangs the GPU - see
            // `Monitor::texture_of`.
            Ok(Picture::Sources(sources)) => studio
                .host
                .monitor
                .texture_of(&sources, spec)
                .and_then(|texture| {
                    slint::Image::try_from(texture)
                        .map_err(|error| format!("preview texture: {error}"))
                }),
            Ok(Picture::Pixels(bytes, width, height, _)) => {
                if !self.told_slow && studio.host.monitor.drawn_slowly() {
                    self.told_slow = true;
                    studio.warn(&t("monitor.drawnSlowly"));
                }
                let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                    &bytes, width, height,
                );
                Ok(slint::Image::from_rgba8(buffer))
            }
            Err(error) => Err(error),
        };
        match picture {
            Ok(image) => {
                self.image = image;
                // A scrub's picture from a proxy is the right frame at the
                // proxy's size: near enough while the hand moves, and
                // followed by the file's own once it rests, as a nearest
                // picture is. Playback's proxy frames are left as they
                // are; the paused frame after them reads the file.
                self.inexact = !exact || (spec.proxy && !spec.moving);
            }
            Err(error) => {
                log::warn!(
                    "preview: a frame could not be drawn: {error}; the monitor shows the last one it had"
                );
                if !self.failed {
                    self.failed = true;
                    // The chain above is for the log. A file that has gone
                    // is said in a sentence, by its name: the chain names
                    // its whole path twice and reads as a stack trace.
                    let media: Vec<&Media> = doc_view::bin(studio.committed())
                        .map(|(_, media)| media)
                        .collect();
                    let said = match missing_source(&error, &media) {
                        Some(name) => tf("monitor.previewMissing", &[&name]),
                        None => tf("monitor.previewFailed", &[&error]),
                    };
                    studio.notify(&said, true);
                }
            }
        }
    }

    /// The quality tier for the sequence showing: 0 full, 1 half, 2
    /// quarter. Half until chosen, and chosen for each timeline apart.
    pub fn quality_of(&self, doc: &Model) -> usize {
        doc_view::showing(doc)
            .and_then(|id| self.quality.get(&id.to_string()))
            .copied()
            .unwrap_or(1)
    }

    /// The frame's size at a quality tier: the output scaled, rounded to
    /// even dimensions, never smaller than two pixels a side.
    pub fn frame_size(quality: usize, (width, height): (u32, u32)) -> (u32, u32) {
        let scale = match quality {
            0 => 1.0,
            1 => 0.5,
            _ => 0.25,
        };
        let side = |px: u32| ((f64::from(px) * scale).round() as u32).max(2) & !1;
        (side(width), side(height))
    }

    /// Whether the playhead moved within [`SCRUB_GAP`] of its last move and
    /// is somewhere new: a scrub, not a step.
    fn scrubbing(&self, studio: &Studio) -> bool {
        self.moved
            .is_some_and(|(at, when)| at != studio.preview_time() && when.elapsed() < SCRUB_GAP)
    }

    /// Asks the engine for the frame at the playhead - or under the pointer,
    /// while the preview axis has it - one at a time.
    ///
    /// While the playhead keeps moving - a drag, a throw, a held key, the
    /// pointer along the preview axis - a frame is a scrub's: the nearest
    /// picture at hand where the exact one would keep the hand waiting,
    /// and the exact one on [`Lane::Refine`] once it rests. A single move
    /// is asked for exactly, so one step back never flashes another frame.
    fn request(&mut self, studio: &mut Studio, lane: Lane) {
        if studio.on_start || studio.session.is_none() {
            return;
        }
        let refine = lane == Lane::Refine;
        // A refine out does not hold up a scrub - the frame it walks to may
        // be most of a second away - but an exact request waits for it, as
        // it waits for any other.
        if self.busy || (self.refining && !refine && !self.scrubbing(studio)) {
            self.wanted = true;
            return;
        }
        let time = studio.preview_time();
        let moving = studio.playing || studio.source.as_ref().is_some_and(|source| source.playing);
        let nearest = !refine && !moving && self.scrubbing(studio);
        if self.moved.is_none_or(|(at, _)| at != time) {
            self.moved = Some((time, std::time::Instant::now()));
        }
        if !refine {
            self.rest.stop();
        }
        let quality = self.quality_of(studio.doc());
        let (width, height) = Self::frame_size(quality, studio.output_size());
        let Some((clips, settings)) = studio.preview_clips() else {
            return;
        };
        let frame = doc_view::sequence(studio.doc())
            .map_or_else(Frame::hd, |sequence| sequence.frame.clone());
        let spec = FrameSpec {
            time: f64::from(time),
            width,
            height,
            moving,
            source_monitor: studio.source.is_some(),
            // A scrub reads the proxies at every quality: their every frame
            // is a keyframe, so the picture under the hand is one decode
            // away, where the file's own is a walk from a keyframe a second
            // or two back. The exact frame from the file follows once the
            // scrub rests (see `show`). Playback reads them at Half and
            // Quarter; Full plays the files themselves, or Full would be the
            // proxy blurred up. With scrub copies off in Settings it reads the
            // files at every quality, a proxy left from before included.
            proxy: studio.prefs.scrub_copies() && (nearest || (moving && quality > 0)),
            color_space: concat_export::ColorSpace::of(&frame.color),
            canvas: [
                frame.canvas.r,
                frame.canvas.g,
                frame.canvas.b,
                frame.canvas.a,
            ],
            nearest,
        };
        if !studio.playing {
            self.cadence.report(frame.rate.display_per_second());
        }
        let monitor = studio.host.monitor.clone();
        if refine {
            self.refining = true;
        } else {
            self.busy = true;
            self.wanted = false;
            self.asked = Some(std::time::Instant::now());
        }
        spawn_frame(
            move || {
                // On the window's device the frame stays a texture; without
                // one it comes back as pixels and is uploaded here.
                let frame = if monitor.has_gpu() {
                    monitor
                        .frame_sources(Arc::clone(&clips), &settings, spec)
                        .map(Picture::Sources)
                } else {
                    monitor
                        .frame_pixels(Arc::clone(&clips), &settings, spec)
                        .map(|(bytes, exact)| Picture::Pixels(bytes, width, height, exact))
                };
                // Decode-ahead for whatever comes next, on a worker of its
                // own, so the frame goes to the window without waiting for
                // it and the next frame can start meanwhile. Playing, the
                // full window ahead: the scheduler adds only the frames it
                // has not queued yet, so asking for all of them each frame
                // costs nothing and keeps a slow decode from catching up
                // with the playhead. Not for a scrub: the frames after one
                // it is passing through are walks from a keyframe, each one
                // the cost the scrub went to the nearest picture to avoid,
                // and in the way of the next.
                if !spec.nearest {
                    let monitor = monitor.clone();
                    let settings = settings.clone();
                    let ahead = if spec.moving {
                        concat_media::prefetch::AHEAD
                    } else {
                        2
                    };
                    spawn_detached(move || monitor.prefetch(clips, &settings, spec, ahead));
                }
                frame
            },
            move |studio, _, _, result| {
                studio.handle(Msg::Monitor(MonitorMsg::Frame(result, spec, lane)));
            },
        );
    }
}

/// The name of the project's file a frame's error is about, when that file
/// is no longer on disk. Matched on the paths the project holds rather than
/// on the decoder's wording, so it holds whatever words the chain is in;
/// the check on disk keeps a file that is there but would not decode from
/// being called missing.
fn missing_source(error: &str, media: &[&Media]) -> Option<String> {
    media
        .iter()
        .filter(|item| !item.path.is_empty() && error.contains(item.path.as_str()))
        .find(|item| !std::path::Path::new(&item.path).exists())
        .map(|item| {
            std::path::Path::new(&item.path).file_name().map_or_else(
                || item.name.clone(),
                |name| name.to_string_lossy().into_owned(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(path: &str) -> Media {
        Media {
            path: path.to_owned(),
            name: "shown name".to_owned(),
            ..Media::default()
        }
    }

    /// A gone file is named, not pathed; one on disk that failed some other
    /// way is not called missing, and an error about no project file is left
    /// as it is.
    #[test]
    fn a_missing_source_is_named_by_its_file() {
        let gone = std::env::temp_dir().join("concat-test-gone/clip-1.mp4");
        let gone = gone.to_string_lossy().into_owned();
        let error = format!(
            "no layer decoded for the paused preview: {gone}: open failed for {gone}: No such file or directory"
        );
        let here = std::env::temp_dir().to_string_lossy().into_owned();
        assert_eq!(
            missing_source(&error, &[&media(&here), &media(&gone)]),
            Some("clip-1.mp4".to_owned())
        );
        let broken = format!("decode failed for {here}: bad data");
        assert_eq!(missing_source(&broken, &[&media(&here)]), None);
        assert_eq!(
            missing_source("preview texture: lost", &[&media(&gone)]),
            None
        );
    }

    #[test]
    fn a_frame_is_even_sided_and_never_vanishes() {
        assert_eq!(MonitorPane::frame_size(0, (1920, 1080)), (1920, 1080));
        assert_eq!(MonitorPane::frame_size(1, (1920, 1080)), (960, 540));
        assert_eq!(MonitorPane::frame_size(2, (1920, 1080)), (480, 270));
        // An odd output at half is rounded to even, as the encoder and the
        // chroma planes need.
        assert_eq!(MonitorPane::frame_size(1, (1001, 1001)), (500, 500));
        // Nothing gets smaller than two pixels a side, whatever the tier.
        assert_eq!(MonitorPane::frame_size(2, (1, 1)), (2, 2));
        assert_eq!(MonitorPane::frame_size(2, (0, 0)), (2, 2));
        // A tier past the picker's three is the smallest one.
        assert_eq!(MonitorPane::frame_size(9, (400, 400)), (100, 100));
    }

    #[test]
    fn a_cadence_counts_repeats_and_gaps() {
        let ms = std::time::Duration::from_millis;
        let mut cadence = Cadence::default();
        for (index, wait) in [(0, 10), (1, 12), (1, 40), (4, 8)] {
            cadence.count(index, ms(wait));
        }
        assert_eq!(cadence.shown, 4);
        assert_eq!(cadence.repeated, 1);
        assert_eq!(cadence.skipped, 2, "frames 2 and 3 never came");
        assert_eq!(cadence.worst, ms(40));
        cadence.report(30.0);
        assert_eq!(cadence, Cadence::default(), "a report starts over");
    }

    #[test]
    fn quality_is_half_until_chosen_and_kept_per_timeline() {
        use concat_doc::commands::Command;
        let mut pane = MonitorPane::default();
        let mut bench = doc_view::bench::Bench::new();
        let first = doc_view::showing(bench.doc()).expect("a timeline");
        assert_eq!(pane.quality_of(bench.doc()), 1);
        pane.quality.insert(first.to_string(), 2);
        assert_eq!(pane.quality_of(bench.doc()), 2);
        bench.apply(&Command::AddTimeline);
        assert_ne!(doc_view::showing(bench.doc()), Some(first));
        assert_eq!(
            pane.quality_of(bench.doc()),
            1,
            "another timeline has its own"
        );
    }
}
