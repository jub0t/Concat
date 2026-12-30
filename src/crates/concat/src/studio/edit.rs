// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors
//! Reading the edit back out of the session, and changing it.

use concat_host::session::Fold;

use super::*;

impl Studio {
    // ── reading the edit ──

    /// The document as the window should draw it: the echo while a
    /// gesture runs, the session's snapshot otherwise, and an empty one on
    /// the launch screen.
    pub fn doc(&self) -> &Doc {
        self.echo.as_ref().unwrap_or(&self.document)
    }

    /// The session's snapshot, never the echo: what a commit is measured
    /// against.
    pub fn committed(&self) -> &Doc {
        &self.document
    }

    /// Takes the session's snapshot again, after anything that changed it.
    pub(super) fn refresh_document(&mut self) {
        self.document = self
            .session
            .as_ref()
            .map_or_else(Document::default, |session| session.document());
    }

    /// The item an id the panels hold names, on the document drawn.
    pub fn clip(&self, id: &str) -> Option<&Item> {
        doc_view::item_by(self.doc(), id)
    }

    /// What an item is to the panels.
    pub fn kind(&self, item: &Item) -> Kind {
        doc_view::kind(self.doc(), item)
    }

    /// What the item under an id is; [`Kind::Other`] when it is gone.
    pub fn kind_by(&self, id: &str) -> Kind {
        self.clip(id).map_or(Kind::Other, |item| self.kind(item))
    }

    /// Every item of the sequence showing, each with its id as the panels
    /// hold it, lane by lane from the bottom.
    pub fn clips(&self) -> Vec<(String, &Item)> {
        doc_view::items(self.doc())
            .into_iter()
            .map(|(id, item)| (id.to_string(), item))
            .collect()
    }

    /// The sequence showing's frame rate; 30 with nothing open.
    pub fn frame_rate(&self) -> f32 {
        doc_view::rate(self.doc()) as f32
    }

    /// The sequence showing's output size.
    pub fn output_size(&self) -> (u32, u32) {
        doc_view::frame_size(self.doc())
    }

    /// The monitor's quality tier for the sequence showing: 0 full, 1 half,
    /// 2 quarter; see `MonitorPane::quality_of`.
    pub fn quality_of(&self) -> usize {
        self.monitor.quality_of(self.doc())
    }

    /// The track a row index names. Rows count from the top of the panel and
    /// the model stores lanes bottom-most first - the compositing order - so
    /// this is the one place the two orders meet.
    /// Asks before the track on lane `row` goes, empty or not: a track is
    /// a whole lane of the cut, and the button that drops it sits beside
    /// the ones that hide and mute it.
    /// Lets go of every picture and waveform made for the project's media,
    /// as a project closes or another opens: the bin's thumbnails, the
    /// filmstrips, the waveform pyramids and their drawn envelopes. They
    /// were never dropped, so each project opened in a session added its
    /// art to the last one's until the app quit.
    pub(super) fn forget_art(&mut self) {
        self.peaks.clear();
        self.strips.clear();
        self.windows.clear();
        self.art_pending.clear();
        self.window_pending.clear();
        self.waves.borrow_mut().clear();
        self.media.thumbs.clear();
    }

    pub fn ask_remove_track(&mut self, row: i32) {
        let Some(lane) = self.row_track(row) else {
            return;
        };
        self.confirm = Some(Confirm::RemoveTrack { lane });
    }

    /// The confirmation sheet's answer: go ahead with what it asked about.
    pub fn confirm_accepted(&mut self) {
        match self.confirm.take() {
            Some(Confirm::RemoveTrack { lane }) => {
                self.apply(Command::RemoveTrack { lane });
            }
            Some(Confirm::ReplaceExport { .. }) => {
                self.handle(crate::panes::Msg::Export(
                    crate::panes::export::ExportMsg::Overwrite,
                ));
            }
            Some(Confirm::ReplaceSubtitles { path }) => {
                self.handle(crate::panes::Msg::Captions(
                    crate::panes::captions::CaptionsMsg::ExportTo {
                        path: std::path::PathBuf::from(path),
                        confirmed: true,
                    },
                ));
            }
            Some(Confirm::Restart) => {
                let project = self
                    .session
                    .as_ref()
                    .map(|session| std::path::PathBuf::from(session.path()));
                crate::panes::settings::restart(project);
            }
            Some(Confirm::StopServerJobs { .. }) => {
                self.handle(crate::panes::Msg::Settings(
                    crate::panes::settings::SettingsMsg::ServerApply { stop_jobs: true },
                ));
            }
            Some(Confirm::SignOut) => {
                self.handle(crate::panes::Msg::Account(
                    crate::panes::account::AccountMsg::SignOutConfirmed,
                ));
            }
            Some(Confirm::QuitWithoutSaving { .. }) => {
                crate::closing("by Quit without saving");
                log::warn!(
                    "close: {} could not be saved, and the person chose to leave without it; its unsaved edits are lost",
                    self.project_name
                );
                self.release_project();
                slint::quit_event_loop().ok();
            }
            None => {}
        }
    }

    /// The confirmation sheet, as Slint shows it.
    pub(super) fn confirm_data(&self) -> crate::ui::ConfirmData {
        let Some(confirm) = &self.confirm else {
            return crate::ui::ConfirmData::default();
        };
        match confirm {
            Confirm::RemoveTrack { lane } => {
                let clips = doc_view::on_lane(self.doc(), *lane).count();
                let message = match clips {
                    0 => t("timeline.deleteTrackEmpty"),
                    1 => t("timeline.deleteTrackOneClip"),
                    many => tf("timeline.deleteTrackClips", &[&many]),
                };
                crate::ui::ConfirmData {
                    open: true,
                    title: t("timeline.deleteTrackTitle").into(),
                    message: message.into(),
                    action: t("common.delete").into(),
                    ..Default::default()
                }
            }
            // Subtitles are an export too, and replaced the same way.
            Confirm::ReplaceExport { path } | Confirm::ReplaceSubtitles { path } => {
                crate::ui::ConfirmData {
                    open: true,
                    title: t("export.replaceFileTitle").into(),
                    message: tf("export.replaceFileMessage", &[path]).into(),
                    action: t("export.replace").into(),
                    ..Default::default()
                }
            }
            Confirm::QuitWithoutSaving { error } => crate::ui::ConfirmData {
                open: true,
                title: t("close.unsavedTitle").into(),
                message: tf("close.unsavedMessage", &[error]).into(),
                action: t("close.quitWithoutSaving").into(),
                ..Default::default()
            },
            Confirm::Restart => crate::ui::ConfirmData {
                open: true,
                title: t("settings.restartTitle").into(),
                message: t("settings.restartMessage").into(),
                action: t("settings.restartNow").into(),
                cancel: t("settings.restartLater").into(),
                calm: true,
                glyph: crate::ui::Glyph::Reset,
            },
            Confirm::SignOut => crate::ui::ConfirmData {
                open: true,
                title: t("account.signOutTitle").into(),
                message: t("account.signOutMessage").into(),
                action: t("account.signOut").into(),
                glyph: crate::ui::Glyph::LogOut,
                ..Default::default()
            },
            Confirm::StopServerJobs { jobs } => crate::ui::ConfirmData {
                open: true,
                title: t("settings.stopJobsTitle").into(),
                message: match jobs {
                    1 => t("settings.stopJobsOne"),
                    many => tf("settings.stopJobsMany", &[many]),
                }
                .into(),
                action: t("settings.applyAndStop").into(),
                ..Default::default()
            },
        }
    }

    /// The lane on row `row` of the panel, rows counted from the top.
    pub fn row_track(&self, row: i32) -> Option<LaneId> {
        doc_view::lane_at_row(self.doc(), usize::try_from(row).ok()?)
    }

    /// The row of a lane; the top row for one not showing.
    pub fn row_of_lane(&self, lane: LaneId) -> i32 {
        doc_view::row_of(self.doc(), lane).map_or(0, |row| row as i32)
    }

    /// Whether a lane is locked on the panel.
    pub fn lane_locked(&self, lane: LaneId) -> bool {
        self.locked(&lane.to_string())
    }

    pub fn locked(&self, track_id: &str) -> bool {
        self.lanes
            .lane_view
            .get(track_id)
            .is_some_and(|view| view.locked)
    }

    pub(super) fn lane_size(&self, track_id: &str) -> TrackSize {
        self.lanes
            .lane_view
            .get(track_id)
            .map_or(TrackSize::Auto, |view| view.size)
    }

    /// How tall one lane is drawn: a lane takes the height of the tallest
    /// thing on it, without the lanes having to be typed. An empty one takes
    /// the middle size.
    pub(super) fn lane_height(&self, lane: LaneId) -> f32 {
        match self.lane_size(&lane.to_string()) {
            TrackSize::Small => LANE_SMALL,
            TrackSize::Medium => LANE_MEDIUM,
            TrackSize::Large => LANE_LARGE,
            TrackSize::Auto => {
                let tallest = doc_view::on_lane(self.doc(), lane)
                    .map(|(_, item)| match self.kind(item) {
                        Kind::Video | Kind::Image | Kind::Other => LANE_LARGE,
                        Kind::Audio => LANE_MEDIUM,
                        // A title is its name strip alone; a layer has no
                        // picture at all; a shape's name says what it is.
                        // None needs a body's height.
                        Kind::Text
                        | Kind::Layer
                        | Kind::SoundLayer
                        | Kind::Shape
                        | Kind::Transition => LANE_SMALL,
                    })
                    .fold(0.0_f32, f32::max);
                if tallest > 0.0 { tallest } else { LANE_MEDIUM }
            }
        }
    }

    /// Every lane's height, top-most first.
    pub fn lane_heights(&self) -> Vec<f32> {
        doc_view::lanes(self.doc())
            .into_iter()
            .rev()
            .map(|lane| self.lane_height(lane))
            .collect()
    }

    pub fn row_at(&self, y: f32) -> i32 {
        row_at(&self.lane_heights(), y)
    }

    /// Seconds the project runs to, for Fit and for the scroll floor.
    pub fn duration(&self) -> f32 {
        doc_view::secs(doc_view::duration(self.doc())) as f32
    }

    /// The edit point next to the playhead - the nearest clip start or end
    /// on any lane, the origin or the project's end - after it when
    /// `forward`, before it otherwise; the playhead itself when there is
    /// none that way. Counted in whole frames, so a playhead parked on a
    /// cut is on it and the next press goes on to the one beyond, however
    /// the seconds round. Up and Down, as Premiere and Resolve put them.
    pub fn edit_point(&self, forward: bool) -> f32 {
        let spans: Vec<(f64, f64)> = doc_view::items(self.doc())
            .into_iter()
            .map(|(_, item)| (doc_view::start_s(item), doc_view::len_s(item)))
            .collect();
        edit_point(&spans, self.playhead, self.frame_rate(), forward)
    }

    /// Clip edges, the playhead and zero all pull, and the nearest inside
    /// the threshold wins.
    /// How far a moving set of clips should shift so the nearest of its
    /// edges - any clip's start or end - lands on a snap target: the
    /// origin, the playhead, or an edge of a clip that is not moving. Zero
    /// when nothing is in reach. A drag used to snap only the dragged
    /// clip's start, so an end never met the next clip (reported on
    /// Reddit), and a group could snap to where its own clips had been.
    ///
    /// Each edge says the lane its clip lands on, and an edge of a clip on
    /// that lane is taken before anything else in reach: a clip pushed up
    /// to its neighbour meets it, rather than stopping short on a nearer
    /// edge on another lane and leaving a gap that plays as silence
    /// (#985). In seconds of double precision, so a snap on an hour-long
    /// timeline lands on the neighbour's tick, not a sample beside it.
    pub fn snap_shift(&self, edges: &[(f64, LaneId)], threshold: f64, moving: &[&str]) -> f64 {
        if !self.lanes.snap {
            return 0.0;
        }
        let mut targets: Vec<(f64, Option<LaneId>)> =
            vec![(0.0, None), (f64::from(self.playhead), None)];
        let moving: Vec<ItemId> = moving.iter().filter_map(|id| doc_view::parse(id)).collect();
        for (id, item) in doc_view::items(self.doc()) {
            if moving.contains(&id) {
                continue;
            }
            targets.push((doc_view::start_s(item), Some(item.lane)));
            targets.push((doc_view::end_s(item), Some(item.lane)));
        }
        let nearest = |same_lane: bool| {
            let mut best = None;
            let mut best_distance = threshold;
            for &(edge, lane) in edges {
                for &(target, on) in &targets {
                    if same_lane && on != Some(lane) {
                        continue;
                    }
                    let distance = (target - edge).abs();
                    if distance < best_distance {
                        best = Some(target - edge);
                        best_distance = distance;
                    }
                }
            }
            best
        };
        nearest(true).or_else(|| nearest(false)).unwrap_or(0.0)
    }

    /// Where a scrub asked for `time` lands while the toolbar's playhead
    /// snap is on: on the timeline's start, a clip's edge, a shown beat or
    /// a key of the selected clip when one is within eight pixels, and
    /// otherwise on the nearest step of Settings' playhead steps, a frame
    /// of the timeline's rate until it is changed. A stepped scrub, then,
    /// rather than a smooth one; with the steps set to Smooth, only the
    /// targets pull. At `time` when the toolbar's snap is off. Not the
    /// playhead itself, which [`Self::snapped`] also pulls towards: a
    /// playhead that snapped to where it is would never leave.
    pub fn playhead_snapped(&self, time: f32) -> f32 {
        if !self.prefs.playhead_snaps() {
            return time;
        }
        let edges = doc_view::items(self.doc())
            .into_iter()
            .flat_map(|(_, item)| [doc_view::start_s(item) as f32, doc_view::end_s(item) as f32]);
        let beats = self.timeline_beats().into_iter().map(|beat| beat as f32);
        scrub_lands(
            time,
            PLAYHEAD_PULL_PIXELS * self.lanes.seconds_per_pixel,
            std::iter::once(0.0)
                .chain(edges)
                .chain(beats)
                .chain(self.key_marks()),
            self.prefs
                .playhead_step()
                .grid(doc_view::frame_rate(self.doc())),
        )
    }

    pub fn snapped(&self, time: f32, threshold: f32, exclude: &str) -> f32 {
        if !self.lanes.snap {
            return time;
        }
        let mut best = time;
        let mut best_distance = threshold;
        let mut consider = |target: f32| {
            let distance = (target - time).abs();
            if distance < best_distance {
                best = target;
                best_distance = distance;
            }
        };
        consider(0.0);
        consider(self.playhead);
        let exclude: Option<ItemId> = doc_view::parse(exclude);
        for (id, item) in doc_view::items(self.doc()) {
            if Some(id) == exclude {
                continue;
            }
            consider(doc_view::start_s(item) as f32);
            consider(doc_view::end_s(item) as f32);
        }
        // The song's beats, so a cut lands on the beat.
        for beat in self.timeline_beats() {
            consider(beat as f32);
        }
        best
    }

    // ── changing the edit ──

    /// Applies one command to the session and reports the id it minted.
    /// A refusal becomes a notice; the echo, if any, is dropped either way,
    /// because the session's project is the truth again.
    /// Logs one line of the activity trail, folding a burst of one kind
    /// of message into its first line and, when the burst ends - a
    /// different message, an edit, or a pause - one line with the count.
    pub(super) fn note_activity(&mut self, activity: crate::panes::Activity) {
        use crate::panes::Burst;
        let now = std::time::Instant::now();
        let Some(key) = activity.burst else {
            self.end_burst();
            log::log!(activity.level, "{}", activity.line);
            return;
        };
        match &mut self.activity_burst {
            Some(burst) if burst.key == key && now.duration_since(burst.last) < Burst::GAP => {
                burst.count += 1;
                burst.line = activity.line;
                burst.last = now;
            }
            _ => {
                self.end_burst();
                log::log!(activity.level, "{}", activity.line);
                self.activity_burst = Some(Burst {
                    key,
                    line: activity.line,
                    count: 1,
                    began: now,
                    last: now,
                });
            }
        }
    }

    /// Ends the burst being folded, if one is, with its count.
    fn end_burst(&mut self) {
        if let Some(burst) = self.activity_burst.take() {
            burst.flush();
        }
    }

    pub fn apply(&mut self, command: Command) -> Option<AnyId> {
        // An edit ends whatever burst the view was in.
        self.end_burst();
        let words = command_words(&command);
        Asked::log(format_args!("edit: {words}"));
        self.flush_commit();
        // Anything but an inspector commit ends the coalescing window; the
        // commit path sets `last_commit` again right after calling here.
        self.last_commit = None;
        self.apply_as(Fold::Own, command, words)
    }

    /// Whether an edit of `key` now is a move of the gesture the last
    /// commit belongs to: the same thing changed, while the pointer that
    /// drags it is down, or within a moment of the last move when no
    /// pointer says when a gesture ends (a wheel, the arrow keys). Starts
    /// a new gesture when it is not.
    pub(super) fn continue_gesture(&mut self, key: &str, now: std::time::Instant) -> bool {
        let continues = self.last_commit.as_ref().is_some_and(|(last, at)| {
            last == key && (self.held || now.duration_since(*at).as_millis() < 900)
        });
        if !continues && let Some(session) = self.session.as_mut() {
            session.end_gesture();
        }
        continues
    }

    /// A control's pointer went down or came up. Either way the gesture
    /// before it is over: a press starts the drag's own step, and a
    /// release ends it, so the next drag of the same knob is another
    /// (#968).
    pub fn pointer_held(&mut self, on: bool) {
        // A commit still waiting on its timer is the last move of what
        // came before, and lands in that step first.
        self.flush_commit();
        if on || self.held {
            self.last_commit = None;
            if let Some(session) = self.session.as_mut() {
                session.end_gesture();
            }
        }
        self.held = on;
    }

    /// [`Studio::apply`] as one move of an inspector gesture: the same
    /// bookkeeping, but the session folds it into the gesture's undo step
    /// and the coalescing window stays open for the next move.
    pub(super) fn apply_within(&mut self, gesture: &str, command: Command) -> Option<AnyId> {
        // A knob's gesture, folded into one step; said at Debug, since a
        // dial turned is many of these.
        let words = command_words(&command);
        log::debug!("edit: {words} (part of one gesture)");
        self.apply_as(Fold::Move(gesture), command, words)
    }

    /// [`Studio::apply`] as one of several edits that are a step together:
    /// made on what the one before it left, where a move of a gesture
    /// takes that one's place. Whoever makes the last one ends the gesture.
    pub(super) fn apply_part(&mut self, gesture: &str, command: Command) -> Option<AnyId> {
        let words = command_words(&command);
        Asked::log(format_args!("edit: {words} (part of one step)"));
        self.apply_as(Fold::Part(gesture), command, words)
    }

    /// The command made on the session, folded into the step before it as
    /// `fold` says. The echo, if any, is dropped either way, because the
    /// session's document is the truth again; a refusal becomes a notice.
    /// The selection the edit reports becomes the window's.
    fn apply_as(&mut self, fold: Fold<'_>, command: Command, words: String) -> Option<AnyId> {
        self.echo = None;
        let selection = self.selected_ids();
        let session = self.session.as_mut()?;
        session.set_selection(selection);
        let chosen = matches!(command, Command::SetTimelineVideo { .. });
        let before = colour_of_showing(&self.document);
        match session.apply_as(fold, &command) {
            Ok(change) => {
                self.refresh_document();
                let after = colour_of_showing(&self.document);
                if let Some(selection) = &change.applied.selection {
                    self.selection = selection.iter().map(ItemId::to_string).collect();
                }
                self.after_change();
                if !chosen {
                    self.tell_of_hdr(&before, &after);
                }
                change.applied.created
            }
            Err(error) => {
                log::warn!("edit: {words} was asked for and refused: {error}; nothing changed");
                self.notify(&error, true);
                None
            }
        }
    }

    /// [`Studio::apply`] for an edit that makes an item, answering with its
    /// id as the panels hold it.
    pub(crate) fn apply_making(&mut self, command: Command) -> Option<String> {
        made_item(self.apply(command))
    }

    /// The selection as the document's ids, for the history to keep.
    pub(super) fn selected_ids(&self) -> Vec<ItemId> {
        self.selection
            .iter()
            .filter_map(|id| doc_view::parse(id))
            .collect()
    }

    /// Says so when an edit turned the sequence showing HDR, so the change
    /// is never a surprise, and says where it is set back.
    fn tell_of_hdr(&mut self, before: &model::ColorSpace, after: &model::ColorSpace) {
        if *before == model::ColorSpace::Sdr
            && matches!(after, model::ColorSpace::Hlg | model::ColorSpace::Pq)
        {
            let name = doc_view::sequence(self.doc())
                .map(|sequence| sequence.name.clone())
                .unwrap_or_default();
            self.notify(&tf("studio.timelineNowHdr", &[&name]), false);
        }
    }
}

/// Idle debounce delay before autosave fires after the last edit.
pub(crate) const AUTOSAVE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Maximum wait ceiling before autosave fires even under continuous editing.
pub(crate) const AUTOSAVE_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(18);

/// Tracks monotonic edit vs saved revisions and enforces both idle debounce
/// and a max-wait ceiling so continuous editing never starves autosave.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SaveState {
    /// Monotonic revision bumped on every edit.
    pub(crate) edit_revision: u64,
    /// Highest revision confirmed written to disk.
    pub(crate) saved_revision: u64,
    /// Timestamp of the oldest unsaved edit while dirty.
    pub(crate) dirty_since: Option<std::time::Instant>,
    /// Revision currently queued/running on the save lane, if any.
    pub(crate) in_flight: Option<u64>,
}

impl SaveState {
    /// True when edits exist that have not yet been confirmed on disk.
    pub(crate) fn is_dirty(&self) -> bool {
        self.edit_revision > self.saved_revision
    }

    /// Resets tracking after opening or releasing a project.
    pub(crate) fn reset(&mut self) {
        self.edit_revision = 0;
        self.saved_revision = 0;
        self.dirty_since = None;
        self.in_flight = None;
    }

    /// Records a new edit at `now` and returns how long to wait before saving.
    ///
    /// Waits [`AUTOSAVE_DEBOUNCE`] after the edit, capped so the age of the
    /// oldest unsaved edit never exceeds [`AUTOSAVE_MAX_WAIT`].
    pub(crate) fn mark_dirty(&mut self, now: std::time::Instant) -> std::time::Duration {
        self.edit_revision = self.edit_revision.saturating_add(1);
        let since = *self.dirty_since.get_or_insert(now);
        let elapsed = now.saturating_duration_since(since);
        let remaining_ceiling = AUTOSAVE_MAX_WAIT.saturating_sub(elapsed);
        AUTOSAVE_DEBOUNCE.min(remaining_ceiling)
    }

    /// Captures the current revision for an outgoing save without clearing dirty.
    pub(crate) fn begin_save(&mut self) -> u64 {
        let rev = self.edit_revision;
        self.in_flight = Some(rev);
        rev
    }

    /// Marks `revision` as confirmed written to disk. Newer edits that arrived
    /// while the save was in flight keep the project dirty.
    pub(crate) fn mark_saved(&mut self, revision: u64, now: std::time::Instant) {
        if self.in_flight == Some(revision) {
            self.in_flight = None;
        }
        if revision > self.saved_revision {
            self.saved_revision = revision.min(self.edit_revision);
        }
        self.dirty_since = self.is_dirty().then_some(now);
    }

    /// Marks a superseded save finished without advancing `saved_revision`
    /// (a newer save owns that advancement).
    pub(crate) fn mark_superseded(&mut self, revision: u64) {
        if self.in_flight == Some(revision) {
            self.in_flight = None;
        }
    }

    /// Records that saving `revision` failed. `saved_revision` does not move,
    /// so the project remains dirty (`edit_revision > saved_revision`).
    pub(crate) fn mark_save_failed(&mut self, revision: u64, now: std::time::Instant) {
        if self.in_flight == Some(revision) {
            self.in_flight = None;
        }
        if self.is_dirty() && self.dirty_since.is_none() {
            self.dirty_since = Some(now);
        }
    }
}

impl Studio {
    /// The bookkeeping every change to the edit needs: the caches that
    /// follow the document, the autosave, the monitor and the mix.
    fn after_change(&mut self) {
        let delay = self.save_state.mark_dirty(std::time::Instant::now());
        self.revision += 1;
        self.assign_media_rows();
        let survivors: HashSet<String> = self.clips().into_iter().map(|(id, _)| id).collect();
        self.selection.retain(|id| survivors.contains(id));
        self.schedule_autosave(delay);
        self.sync_audio();
        self.request_media_art();
        self.request_preview();
        self.ensure_cutouts();
        self.ensure_stabilizers();
        self.ensure_voices();
        self.ensure_regions();
        self.follow_transcript();
    }

    /// Brings the Transcript page up to the timeline, while it is up.
    pub(super) fn follow_transcript(&mut self) {
        let mut pane = std::mem::take(&mut self.transcript);
        pane.follow(self);
        self.transcript = pane;
    }

    pub fn undo(&mut self) {
        self.step_history(true);
    }

    pub fn redo(&mut self) {
        self.step_history(false);
    }

    /// Undo when `back`, redo otherwise: the step taken, and the selection
    /// that comes back with it.
    fn step_history(&mut self, back: bool) {
        let word = if back { "Undo" } else { "Redo" };
        self.flush_commit();
        self.echo = None;
        self.words = None;
        let selection = self.selected_ids();
        let change = self.session.as_mut().and_then(|session| {
            session.set_selection(selection);
            if back { session.undo() } else { session.redo() }
        });
        let Some(change) = change else {
            log::debug!("edit: {word} was asked for with nothing to take");
            return;
        };
        self.refresh_document();
        if let Some(selection) = &change.applied.selection {
            self.selection = selection.iter().map(ItemId::to_string).collect();
        }
        Asked::log(format_args!("edit: {word}"));
        self.after_change();
    }

    /// Starts a gesture's preview: the echo is a copy of the document the
    /// pointer will change, a pointer per table to make.
    pub fn begin_echo(&mut self) {
        // An edit is to be seen: a Compare still down ends.
        self.ungraded.clear();
        if self.echo.is_none() {
            self.echo = Some(Doc::clone(self.doc()));
        }
    }

    /// Changes one item on the echo, as a gesture previews it. False when
    /// there is no echo or no such item.
    pub fn echo_edit(&mut self, id: &str, change: impl FnOnce(&mut Item)) -> bool {
        let (Some(echo), Some(id)) = (self.echo.as_mut(), doc_view::parse::<ItemId>(id)) else {
            return false;
        };
        echo.items.update(id, change).is_ok()
    }

    fn schedule_autosave(&mut self, delay: std::time::Duration) {
        // Max-wait ceiling reached: dispatch immediately if no save is already
        // in flight so continuous editing never starves autosave.
        if delay.is_zero() {
            if self.save_state.in_flight.is_none() {
                self.save(false);
                return;
            }
            self.autosave
                .start(slint::TimerMode::SingleShot, AUTOSAVE_DEBOUNCE, || {
                    crate::host::Shell::with(|shell, app| {
                        shell.studio.borrow_mut().save(false);
                        shell.studio.borrow().publish_status(&app);
                    });
                });
            return;
        }
        // Debounce after the last change, capped by AUTOSAVE_MAX_WAIT since the
        // oldest unsaved edit.
        self.autosave
            .start(slint::TimerMode::SingleShot, delay, || {
                crate::host::Shell::with(|shell, app| {
                    shell.studio.borrow_mut().save(false);
                    shell.studio.borrow().publish_status(&app);
                });
            });
    }

    /// Saves a self-contained copy of the currently open project to `dest`
    /// without changing the open session's folder, lock, or unsaved state.
    #[allow(dead_code)]
    pub fn save_copy_to(&self, dest: &std::path::Path) -> Result<std::path::PathBuf, String> {
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| "no project is open".to_owned())?;
        concat_host::session::save_copy_to(session, dest)
    }

    /// Writes the document, on the save lane. `announce` says so on
    /// success; a failure is always said.
    ///
    /// The snapshot is taken here, on the window's thread, with the edit
    /// that asked for it already applied; the lane only writes it. It has
    /// a thread of its own, so a save never waits behind an export or an
    /// analysis, and a save still waiting when the next is asked for is
    /// replaced by it - see `host::spawn_save`.
    ///
    /// `saved_revision` only advances once the disk write confirms success;
    /// while in flight or after a failure, the project honestly remains dirty.
    pub fn save(&mut self, announce: bool) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        self.autosave.stop();
        // The write order is captured with the snapshot, not later when a
        // write starts: an older snapshot that lands late is passed over.
        let pending = session.prepare_save(None);
        let saving_revision = self.save_state.begin_save();
        let path = pending.folder.to_string_lossy().into_owned();
        let name = self.project_name.clone();
        let began = std::time::Instant::now();
        crate::host::spawn_save(
            path,
            announce,
            move || concat_host::session::write_save_checked(&pending),
            move |studio, _, _, result, announce| match result {
                Ok(concat_host::projects::Saved::Written) => {
                    studio
                        .save_state
                        .mark_saved(saving_revision, std::time::Instant::now());
                    if announce {
                        log::info!(
                            "project: saved {name} in {}",
                            concat_log::span(began.elapsed())
                        );
                        studio.notify(&t("studio.projectSaved"), false);
                    } else {
                        log::debug!(
                            "project: autosaved {name} in {}",
                            concat_log::span(began.elapsed())
                        );
                    }
                }
                Ok(concat_host::projects::Saved::Superseded) => {
                    studio.save_state.mark_superseded(saving_revision);
                    log::debug!("project: save snapshot for {name} was superseded by a newer save");
                    if announce {
                        studio.notify(&t("studio.projectSaved"), false);
                    }
                }
                // The project stays marked as changed (edit_revision > saved_revision),
                // so the next edit's autosave and the next Save both try again.
                Err(error) if announce => {
                    let message = error.to_string();
                    log::error!(
                        "project: saving {name} failed: {message}; it stays marked unsaved and the next edit or Save tries again"
                    );
                    studio
                        .save_state
                        .mark_save_failed(saving_revision, std::time::Instant::now());
                    studio.notify(&tf("studio.couldNotSave", &[&message]), true);
                }
                Err(error) => {
                    let message = error.to_string();
                    log::warn!(
                        "project: autosaving {name} failed: {message}; it stays marked unsaved and the next edit or Save tries again"
                    );
                    studio
                        .save_state
                        .mark_save_failed(saving_revision, std::time::Instant::now());
                    studio.notify(&tf("studio.couldNotSave", &[&message]), true);
                }
            },
            |studio, app, _| studio.publish_status(app),
        );
    }

    /// The audible clip set, handed to playback whenever the edit changes.
    /// Not while a library file has the speakers: the timeline's sound is
    /// handed back when it lets them go.
    pub(crate) fn sync_audio(&mut self) {
        if self.source.is_some() {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let specs = audio_specs(&session.flattened_clips());
        self.host
            .playback
            .set_clips(std::path::PathBuf::from(session.path()), specs);
    }
}

/// How near, in pixels of the lanes, a scrubbed playhead comes to a snap
/// target before it lands on it.
const PLAYHEAD_PULL_PIXELS: f32 = 8.0;

/// The nearest of `targets` to `time` that is closer than `threshold`, if
/// one is.
fn nearest_within(
    time: f32,
    threshold: f32,
    targets: impl IntoIterator<Item = f32>,
) -> Option<f32> {
    let mut best = None;
    let mut best_distance = threshold;
    for target in targets {
        let distance = (target - time).abs();
        if distance < best_distance {
            best = Some(target);
            best_distance = distance;
        }
    }
    best
}

/// Where a stepped scrub asked for `time` lands: on the nearest of
/// `targets` closer than `reach`, and when none is, on the nearest step of
/// `grid` - `every` frames of a rate, counted from the timeline's start -
/// or at `time` itself for no grid. The step is found in ticks, the
/// document's own frame maths, so frame N of a rate the tick does not
/// divide is frame N exactly and not a sum of rounded frame lengths; a
/// place halfway between two steps goes to the later.
pub(crate) fn scrub_lands(
    time: f32,
    reach: f32,
    targets: impl IntoIterator<Item = f32>,
    grid: Option<(concat_doc::Rate, i64)>,
) -> f32 {
    if let Some(target) = nearest_within(time, reach, targets) {
        return target;
    }
    let Some((rate, every)) = grid else {
        return time;
    };
    on_step(time, rate, every.max(1)).unwrap_or(time)
}

/// The nearest step of `every` frames of `rate` to `time`; `None` where
/// the answer does not fit. In seconds, rounded up to the nearest `f32` at
/// or after the step's first tick: rounded down, the playhead would sit a
/// hair before the frame it stepped to, and show the one before it.
fn on_step(time: f32, rate: concat_doc::Rate, every: i64) -> Option<f32> {
    let at = doc_view::tick(f64::from(time.max(0.0)));
    let step = rate.frame_at(at)?.div_euclid(every);
    let before = rate.frame_start(step.checked_mul(every)?)?;
    let after = rate.frame_start(step.checked_add(1)?.checked_mul(every)?)?;
    let nearer = if at.checked_since(before)? < after.checked_since(at)? {
        before
    } else {
        after
    };
    let seconds = doc_view::secs(nearer);
    let shown = seconds as f32;
    Some(if f64::from(shown) < seconds {
        shown.next_up()
    } else {
        shown
    })
}

#[cfg(test)]
mod save_state_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn scenario_d4_continuous_edits_fire_at_max_wait_ceiling() {
        let mut state = SaveState::default();
        let origin = Instant::now();
        let edit_interval = Duration::from_millis(500);
        let mut timer_due: Option<Instant> = None;
        let mut autosaves_fired = 0usize;
        let mut first_fire_elapsed: Option<Duration> = None;

        for step in 0..=50 {
            let now = origin + edit_interval * step;
            if timer_due.is_some_and(|due| now >= due) {
                let rev = state.begin_save();
                assert!(state.is_dirty(), "must stay dirty while save is in flight");
                state.mark_saved(rev, now);
                autosaves_fired += 1;
                if first_fire_elapsed.is_none() {
                    first_fire_elapsed = Some(now.duration_since(origin));
                }
            }
            let delay = state.mark_dirty(now);
            if delay.is_zero() {
                let rev = state.begin_save();
                assert!(state.is_dirty(), "must stay dirty while save is in flight");
                state.mark_saved(rev, now);
                autosaves_fired += 1;
                if first_fire_elapsed.is_none() {
                    first_fire_elapsed = Some(now.duration_since(origin));
                }
                timer_due = None;
            } else {
                timer_due = Some(now + delay);
            }
        }

        println!(
            "D4_AFTER_RESULT autosaves_during_25s={autosaves_fired} first_fire_ms={} dirty_after_edits={}",
            first_fire_elapsed.expect("must fire").as_millis(),
            state.is_dirty()
        );
        assert!(
            autosaves_fired >= 1,
            "continuous edits must trigger autosave"
        );
        assert_eq!(first_fire_elapsed, Some(AUTOSAVE_MAX_WAIT));
    }

    #[test]
    fn failed_save_and_concurrent_edit_preserve_dirty_revision() {
        let mut state = SaveState::default();
        let t0 = Instant::now();
        state.mark_dirty(t0);
        assert!(state.is_dirty());

        let rev1 = state.begin_save();
        assert_eq!(rev1, 1);
        assert!(state.is_dirty(), "no optimistic dirty clear before write");

        state.mark_save_failed(rev1, t0 + Duration::from_secs(1));
        assert!(state.is_dirty());
        assert!(state.edit_revision > state.saved_revision);
        assert_eq!(state.in_flight, None);

        // Retry save while another edit arrives concurrently.
        let rev2 = state.begin_save();
        assert_eq!(rev2, 1);
        state.mark_dirty(t0 + Duration::from_secs(2));
        assert_eq!(state.edit_revision, 2);

        state.mark_saved(rev2, t0 + Duration::from_secs(3));
        assert_eq!(state.saved_revision, 1);
        assert!(
            state.is_dirty(),
            "edit arriving during save must remain dirty"
        );
        assert!(state.dirty_since.is_some());

        // Final save catches up completely.
        let rev3 = state.begin_save();
        state.mark_saved(rev3, t0 + Duration::from_secs(4));
        assert!(!state.is_dirty());
        assert_eq!(state.dirty_since, None);
    }
}
