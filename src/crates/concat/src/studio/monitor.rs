// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors
//! The monitor, playback and the preview axis.

use slint::ComponentHandle;

use super::*;
use crate::ui::Editor;

/// How many titles a change in flight paints on the window's thread: the
/// one being changed, or the few a batch edit touches. More than that are
/// a timeline not painted yet, and wait for the painter's thread.
const LIVE_AT_ONCE: usize = 4;

impl Studio {
    // ── the monitor ──

    /// Asks the monitor for the frame at the playhead; see
    /// `MonitorPane`.
    pub fn request_preview(&mut self) {
        self.handle(crate::panes::Msg::Monitor(
            crate::panes::monitor::MonitorMsg::Request,
        ));
    }

    /// What the monitor draws at the playhead: the document flattened with
    /// its titles, plus the frame's own additions - a look being shown, a
    /// cutout being painted - and the frame they are drawn to. None without
    /// a project.
    pub fn preview_clips(
        &mut self,
    ) -> Option<(std::sync::Arc<Vec<concat_export::ExportClip>>, model::Frame)> {
        let session = self.session.as_ref()?;
        // A library file on the monitor: its clip alone, flattened once.
        if let Some(source) = self.source.as_ref() {
            return Some((std::sync::Arc::clone(&source.clips), session.frame()));
        }
        // The echo when there is one: a picture being dragged on the stage
        // is drawn where the pointer has it, not where the document last
        // had it. Same flattening the session does for itself, project
        // folder included: that is what names a cutout's masks, and
        // without it the monitor would show every cutout as shot.
        let project_dir = std::path::PathBuf::from(session.path());
        let (width, height) = self.output_size();
        // The flattening is the document's, not the frame's: kept between
        // frames of an unchanged document and handed over by pointer, so
        // playback and scrubbing neither flatten nor plan again. A gesture
        // in flight - the echo - is not the document, and flattens fresh.
        // Compare, held, is a document of its own for as long as it is.
        let bare = self.ungraded_doc();
        let cached = self.echo.is_none()
            && bare.is_none()
            && self
                .flat
                .as_ref()
                .is_some_and(|(at, w, h, _)| *at == self.revision && *w == width && *h == height);
        let mut painted_all = true;
        let clips = if cached {
            std::sync::Arc::clone(&self.flat.as_ref().expect("checked").3)
        } else {
            let mut clips =
                doc_view::flattened(bare.as_ref().unwrap_or(self.doc()), Some(&project_dir));
            // Titles, painted to pictures and rejoined; see concat-host's
            // titles. Always at the output's own size, whatever the
            // monitor's quality: a title is painted once, the monitor
            // scales it like any picture, and Quarter, Half and Full share
            // one painting - where each quality, and each change in flight,
            // painted every caption again at its own size. Held in memory
            // as its words alone, and handed to the monitor once each.
            let (titles, complete) = if self.echo.is_some() {
                // A change in flight: the title being changed is painted
                // on the spot, the rest are the paintings already held. A
                // timeline not painted yet is left to the painter below.
                self.host.titles.clips_live_within(
                    bare.as_ref().unwrap_or(self.doc()),
                    width,
                    height,
                    LIVE_AT_ONCE,
                )
            } else {
                // The titles painted already; the rest are painted on a
                // thread of their own and the frame asked for again when
                // they are in. A transcribed interview is hundreds of
                // captions, and painting them here held the window.
                self.host
                    .titles
                    .ready_live(bare.as_ref().unwrap_or(self.doc()), width, height)
            };
            for title in titles {
                self.title_blocks
                    .insert(title.clip_id.to_string(), (title.block, title.offset));
                if let Some(held) = title.held {
                    self.host
                        .monitor
                        .hold_sparse(std::path::Path::new(&title.clip.path), held);
                }
                clips.push(title.clip);
            }
            painted_all = complete;
            let clips = std::sync::Arc::new(clips);
            // Kept only once every title is in it, so the frame after the
            // painter is done flattens again and finds them.
            if self.echo.is_none() && bare.is_none() && painted_all {
                self.flat = Some((self.revision, width, height, std::sync::Arc::clone(&clips)));
            }
            clips
        };
        // The frame's own additions - a look being shown, a cutout being
        // painted - go on a copy, so the kept list stays the document's.
        let mut own: Option<Vec<concat_export::ExportClip>> = None;
        // The look being shown before it is laid down goes into this
        // frame only, as the layer it would be: over every track, the
        // whole way along, at full strength. The timeline is as it was.
        if let Some(filter_id) = self.audition.clone() {
            let effects = vec![concat_effects::AppliedFilter::new(filter_id)];
            let track = clips
                .iter()
                .map(|flat| flat.track)
                .max()
                .map_or(0, |top| top + 1);
            own.get_or_insert_with(|| (*clips).clone())
                .push(concat_export::ExportClip {
                    muted: true,
                    volume: 0.0,
                    effects,
                    has_audio: Some(false),
                    ..concat_export::ExportClip::blank(
                        concat_export::ClipKind::Layer,
                        0.0,
                        f64::from(self.duration()).max(1.0),
                        track,
                    )
                });
        }
        // While the brushes are out, the clip being painted is drawn with
        // its cutout tinted over the whole picture rather than cut, so a
        // stroke shows what it grabbed against what it left.
        if self.painting
            && let Some(target) = self.paint_target()
            && let Some(media) = doc_view::media_of(self.doc(), target)
        {
            let (path, start) = (media.path.clone(), doc_view::start_s(target));
            if let Some(flat) = own
                .get_or_insert_with(|| (*clips).clone())
                .iter_mut()
                .find(|flat| flat.path == path && (flat.start - start).abs() < 1e-6)
            {
                flat.highlighted = true;
            }
        }
        // The title being typed in is drawn at rest, whatever it is
        // animated to do here; see `typing_rests`.
        if let Some(is_it) = self.typing_rests() {
            for flat in own.get_or_insert_with(|| (*clips).clone()) {
                if is_it(flat) {
                    flat.motion = None;
                    (flat.fade_in, flat.fade_out) = (0.0, 0.0);
                }
            }
        }
        let clips = own.map(std::sync::Arc::new).unwrap_or(clips);
        let settings = session.frame();
        if !painted_all {
            self.paint_titles(width, height);
        }
        Some((clips, settings))
    }

    /// Paints the titles the monitor does not have yet, at `width` by
    /// `height`, on every core and off the window's thread, and asks for
    /// the frame again when they are done. One run at a time: a frame asked
    /// for meanwhile shows what is painted and leaves the run to finish.
    fn paint_titles(&mut self, width: u32, height: u32) {
        // Once a document revision and size: a title that will not paint
        // stays missing, and must not send the painter round again for
        // every frame after.
        let attempt = (self.revision, width, height);
        if self.titles_painting || self.titles_tried == Some(attempt) {
            return;
        }
        self.titles_painting = true;
        self.titles_tried = Some(attempt);
        let titles = std::sync::Arc::clone(&self.host.titles);
        let project = Doc::clone(self.doc());
        crate::host::spawn_in_project_publishing(
            move || {
                titles.paint_live_all(&project, width, height);
            },
            |studio, _, _, ()| {
                studio.titles_painting = false;
                studio.flat = None;
                studio.request_preview();
            },
            |_, _, _| {},
        );
    }

    // ── playback ──

    pub fn play_toggle(&mut self, looping: bool) {
        // A voiceover take owns the transport while it runs: Space, the
        // monitor's button and the keymap's play pause or resume the take
        // and the picture together, never the picture alone.
        if let Some(msg) = self.voiceover.on_play() {
            self.handle(crate::panes::Msg::Voiceover(msg));
            return;
        }
        // The monitor's play button and Space play what it shows.
        if self.source.is_some() {
            self.source_toggle();
            return;
        }
        if self.playing {
            self.pause();
            return;
        }
        if self.session.is_none() {
            return;
        }
        // Playing from the tail would sit there doing nothing, so the
        // button rewinds first - what every editor does.
        let end = doc_view::secs(doc_view::duration(self.doc()));
        if self.playhead >= end as f32 {
            self.playhead = 0.0;
        }
        // The transport owns the monitor from here; a frame from under a
        // pointer that happens to be over the lanes must not stay on it.
        self.end_hover();
        self.playing = true;
        log::debug!("playback: playing from {:.3}s", self.playhead);
        self.host.playback.set_loop_end(looping.then_some(end));
        self.host.playback.play(f64::from(self.playhead));
        self.wake_meters();
        // The clock is the audio device's. This looks at it far more often
        // than any timeline's frame rate and acts only when the frame under
        // it changes, so each frame is asked for within a few milliseconds of
        // its time instead of whenever a fixed 30 Hz beat next comes round -
        // which at 24, 25 or 60 fps is unevenly late, and reads as judder.
        let mut shown: Option<i64> = None;
        self.transport.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(8),
            move || {
                crate::host::Shell::with(|shell, app| {
                    {
                        let mut studio = shell.studio.borrow_mut();
                        let end = doc_view::secs(doc_view::duration(studio.doc()));
                        // The switch and the cut can change while rolling.
                        // A take always records through the end just once.
                        let looping = app.global::<Editor>().get_loop_playback()
                            && !studio.voiceover.recording();
                        studio.host.playback.set_loop_end(looping.then_some(end));
                        let position = studio.host.playback.position_now();
                        let fps = doc_view::rate(studio.doc());
                        let frame = (position * fps + 1e-6).floor() as i64;
                        if position < end && shown == Some(frame) {
                            return;
                        }
                        shown = Some(frame);
                        studio.playhead = position.min(end) as f32;
                        // The view follows: a playhead that runs off the
                        // right edge, or sits off the left, pages the lanes
                        // to it, the way every editor keeps the cut in view.
                        if let Some((low, high)) = studio.lanes.published_span() {
                            let screen = (high - low) / 3.0;
                            let left = studio.lanes.scroll_left;
                            if screen > 0.0
                                && (studio.playhead > left + screen * 0.95
                                    || studio.playhead < left)
                            {
                                studio.lanes.scroll_left =
                                    (studio.playhead - screen * 0.05).max(0.0);
                            }
                        }
                        if position >= end {
                            studio.pause();
                        } else {
                            studio.request_preview();
                        }
                    }
                    shell.studio.borrow().publish_lanes(&app, &shell.models);
                });
            },
        );
    }

    pub fn pause(&mut self) {
        // The picture stopped from anywhere - a seek, a step, an edit -
        // stops the take with it. The panel's own pause comes through here
        // with the pane taken out of the studio, so it is not sent back.
        let at_end = self.playhead >= self.duration();
        if let Some(msg) = self.voiceover.on_pause(at_end) {
            self.handle(crate::panes::Msg::Voiceover(msg));
            return;
        }
        if self.playing {
            log::debug!("playback: paused at {:.3}s", self.playhead);
        }
        let was_playing = self.playing;
        self.playing = false;
        self.transport.stop();
        self.host.playback.pause();
        // The textures playback streamed through are let go once it stops.
        if was_playing {
            self.host.monitor.shrink();
        }
    }

    /// Moves the playhead, the transport with it, and asks for the frame.
    /// Never before zero; past the end of the content only when Settings
    /// lets it, which is the default, so the ruler can be clicked beyond the
    /// last clip and something placed at the playhead there.
    pub fn seek(&mut self, seconds: f32) {
        // The playhead belongs to a voiceover take until it stops: moved
        // under it, the words would land away from the frames they were
        // spoken to.
        if let Some(first) = self.voiceover.on_seek() {
            if first {
                self.notify(&t("voiceover.playheadHeld"), false);
            }
            return;
        }
        // The timeline was clicked: it has the monitor back.
        self.close_source();
        self.playhead = seconds.max(0.0);
        if self.prefs.playhead_stops_at_end {
            self.playhead = self.playhead.min(self.duration().max(0.0));
        }
        self.host.playback.seek(f64::from(self.playhead));
        self.request_preview();
    }

    /// A scrub: the playhead goes to `seconds`, snapped as Settings says.
    pub fn scrub(&mut self, seconds: f32) {
        let seconds = self.playhead_snapped(seconds.max(0.0));
        self.seek(seconds);
    }

    // ── the preview axis ──

    /// The instant the monitor shows: the pointer's while it crosses the
    /// lanes with the preview axis on, else the playhead's.
    pub fn preview_time(&self) -> f32 {
        if let Some(source) = self.source.as_ref() {
            return source.time as f32;
        }
        self.hover.unwrap_or(self.playhead)
    }

    /// The pointer is over the lanes at `seconds`. Nothing while playing -
    /// the transport owns the monitor then - and nothing with the axis off.
    pub fn hover(&mut self, seconds: f32) {
        if !self.prefs.preview_axis || self.playing {
            return;
        }
        let seconds = seconds.max(0.0);
        if self.hover == Some(seconds) {
            return;
        }
        self.hover = Some(seconds);
        if self.prefs.preview_axis_audio {
            // A burst of the sound under the pointer: the engine plays from
            // there and is stopped a beat later, then put back where the
            // playhead is, so the next Play starts where the cut says.
            self.host.playback.play(f64::from(seconds));
            let playhead = f64::from(self.playhead);
            self.hover_hush.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(120),
                move || {
                    crate::host::Shell::with(|shell, _| {
                        let studio = shell.studio.borrow();
                        if !studio.playing {
                            studio.host.playback.pause();
                            studio.host.playback.seek(playhead);
                        }
                    });
                },
            );
        }
        self.request_preview();
    }

    /// The pointer left the lanes, or the axis went off: the monitor is the
    /// playhead's again.
    pub fn end_hover(&mut self) {
        if self.hover.take().is_some() {
            self.request_preview();
        }
    }
}
