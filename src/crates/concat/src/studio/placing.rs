// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors
//! Placing things on the timeline.

use concat_doc::model::{CutIn, FolderId, MediaKind};

use super::*;

/// The library package or style a plan lays down, where it lays one: a
/// file's id, a shape's and a sound's are none of the library's.
fn package_in(plan: &DropPlan) -> &str {
    plan.media
        .strip_prefix("transition:")
        .unwrap_or(&plan.media)
}

/// The kind of a plan made before its package was here to say.
fn kind_now(plan: &DropPlan) -> ClipKind {
    match plan.kind {
        ClipKind::Filter | ClipKind::Effect | ClipKind::Adjustment => {
            super::layer_kind(Some(&plan.media))
        }
        kind => kind,
    }
}

/// The transition a clip's knobs belong to: what it runs when it is a
/// transition itself, and the one on the cut into it otherwise.
pub(super) fn transition_of(clip: &Item) -> Option<&model::Effect> {
    doc_view::transition(clip).or_else(|| clip.cut_in.as_ref().map(|cut| &cut.effect))
}

/// The edit that sets one knob of a clip's transition (see
/// [`transition_of`]), held inside the range its package gives it. A knob
/// the package does not have is refused rather than stored.
pub(super) fn transition_knob(clip: &Item, key: &str, value: f64) -> Option<ItemPatch> {
    let mut effect = transition_of(clip)?.clone();
    let package = Catalogue::builtin().get(&effect.package)?;
    let param = package.manifest.param(key)?;
    if !value.is_finite() {
        return None;
    }
    doc_view::set_param(&mut effect, key, value.clamp(param.min, param.max));
    Some(match &clip.cut_in {
        Some(cut) if !clip.is_transition() => ItemPatch {
            cut_in: Some(Some(CutIn {
                effect,
                len: cut.len,
            })),
            ..ItemPatch::default()
        },
        _ => ItemPatch {
            transition: Some(effect),
            ..ItemPatch::default()
        },
    })
}

impl Studio {
    // ── placing things ──

    /// What a library payload names - "media:12", "text:default:Title" -
    /// before the timeline has decided where to put it.
    pub fn incoming(&self, payload: &str) -> Option<DropPlan> {
        let mut fields = payload.splitn(3, ':');
        let (sort, id) = (fields.next()?, fields.next()?);
        let label = fields.next().unwrap_or(id);
        match sort {
            "media" => {
                let row = id.parse().ok()?;
                if let Some(folder) = self.media.folder_at(self.doc(), row) {
                    return self.incoming_folder(folder);
                }
                let card = self.media.by_row(self.doc(), row)?;
                let (media_id, item) = (card.media, card.item);
                Some(DropPlan {
                    kind: match item.kind {
                        MediaKind::Audio => ClipKind::Audio,
                        MediaKind::Image => ClipKind::Image,
                        MediaKind::Video => ClipKind::Video,
                        MediaKind::Unknown(_) => return None,
                    },
                    label: item.name.clone(),
                    media: media_id.to_string(),
                    start: 0.0,
                    // A still has no length of its own; a file with no stated
                    // duration gets the document's own.
                    duration: if item.kind == MediaKind::Image {
                        LAYER_DURATION
                    } else {
                        doc_view::len_secs(item.length.unwrap_or(concat_doc::commands::STILL_LEN))
                            as f32
                    }
                    .max(MIN_DURATION),
                    row: 0,
                })
            }
            // A title: the preset's id rides where a file's media id would,
            // "default" for the plain one.
            "text" => Some(DropPlan {
                kind: ClipKind::Text,
                label: label.to_owned(),
                media: id.to_owned(),
                start: 0.0,
                duration: LAYER_DURATION,
                row: 0,
            }),
            // A figure from the Stickers page: the shape's name rides
            // where a file's media id would, and the label is what the
            // lane will call it.
            "shape" => Some(DropPlan {
                kind: ClipKind::Shape,
                label: label.to_owned(),
                media: doc_view::shape_preset(id).map(|_| id.to_owned())?,
                start: 0.0,
                duration: LAYER_DURATION,
                row: 0,
            }),
            // A sound from the Audio page: not in the bin yet, so its card
            // rides in `media` behind `sound:`, and the drop imports it.
            "sound" => {
                let (name, duration) = self.sound_summary(id)?;
                Some(DropPlan {
                    kind: ClipKind::Audio,
                    label: name,
                    media: format!("sound:{id}"),
                    start: 0.0,
                    duration: (duration as f32).max(MIN_DURATION),
                    row: 0,
                })
            }
            // A look dragged from the Filters page: a layer over a span.
            // The package id rides in `media`, there being no file.
            "filter" => Some(DropPlan {
                kind: super::layer_kind(Some(id)),
                label: label.to_owned(),
                media: id.to_owned(),
                start: 0.0,
                duration: LAYER_DURATION,
                row: 0,
            }),
            // A transition dragged from the Transitions page: a clip of its
            // own over the lanes beneath it (#621), drawn as a layer is. The
            // package id rides in `media` behind `transition:`, which
            // `place` reads.
            "transition" => Some(DropPlan {
                kind: ClipKind::Transition,
                label: label.to_owned(),
                media: format!("transition:{id}"),
                start: 0.0,
                duration: TRANSITION_DURATION,
                row: 0,
            }),
            // A sound effect dragged from the Effects page's sound shelf:
            // a sound layer over a span, treating everything heard there.
            // The package id rides in `media`, as a filter's does.
            "audio-filter" => Some(DropPlan {
                kind: ClipKind::SoundLayer,
                label: label.to_owned(),
                media: id.to_owned(),
                start: 0.0,
                duration: LAYER_DURATION,
                row: 0,
            }),
            _ => None,
        }
    }

    /// A drag over the lanes: the pointer names the moment and the lane.
    pub fn plan(&self, payload: &str, seconds: f32, row: i32) -> Option<DropPlan> {
        let mut plan = self.incoming(payload)?;
        let lanes = doc_view::lanes(self.doc()).len() as i32;
        if lanes == 0 {
            return None;
        }
        plan.row = row.clamp(0, lanes - 1);
        if self
            .row_track(plan.row)
            .is_none_or(|lane| self.lane_locked(lane))
        {
            return None;
        }
        plan.start = self
            .snapped(seconds.max(0.0), 8.0 * self.lanes.seconds_per_pixel, "")
            .max(0.0);
        // A transition near a cut is centred on it, as `place_transition`
        // will lay it, so the ghost is where the clip lands.
        if plan.media.starts_with("transition:") {
            let half = f64::from(plan.duration) / 2.0;
            if let Some(cut) = self.nearest_cut(f64::from(plan.start), half) {
                plan.start = (cut - half).max(0.0) as f32;
            }
        }
        Some(plan)
    }

    /// A folder of the bin over the lanes: what is in it, end to end, drawn
    /// as its first file is. None when there is nothing in it.
    fn incoming_folder(&self, folder: FolderId) -> Option<DropPlan> {
        let doc = self.doc();
        let files = self.media.files_of(doc, &[folder.to_string()]);
        let files: Vec<_> = files.iter().filter_map(|id| doc.media.get(*id)).collect();
        let kind = match files.first()?.kind {
            MediaKind::Audio => ClipKind::Audio,
            MediaKind::Image => ClipKind::Image,
            MediaKind::Video => ClipKind::Video,
            MediaKind::Unknown(_) => return None,
        };
        let long: f32 = files
            .iter()
            .map(|file| match file.kind {
                MediaKind::Image => LAYER_DURATION,
                _ => doc_view::len_secs(file.length.unwrap_or(concat_doc::commands::STILL_LEN))
                    as f32,
            })
            .sum();
        Some(DropPlan {
            kind,
            label: doc.folders.get(folder)?.name.clone(),
            media: folder.to_string(),
            start: 0.0,
            duration: long.max(MIN_DURATION),
            row: 0,
        })
    }

    /// The bin's selection, in the bin's order, when `media_id` is one card
    /// of a selection of several: what a drag of that card carries. A folder
    /// carries what is in it.
    fn dragged_selection(&self, media_id: &str) -> Option<Vec<MediaId>> {
        let held = &self.media.selected;
        if doc_view::parse::<FolderId>(media_id).is_some() && !held.contains(media_id) {
            return Some(self.media.files_of(self.doc(), &[media_id.to_owned()]));
        }
        if held.len() < 2 && doc_view::parse::<FolderId>(media_id).is_none()
            || !held.contains(media_id)
        {
            return None;
        }
        Some(self.media.files_of(self.doc(), held))
    }

    /// Commits a plan that has a lane, and selects what it made.
    pub fn place(&mut self, plan: &DropPlan) {
        let id = package_in(plan);
        let mut later = plan.clone();
        if self.fetch_first(id, move |studio| {
            later.kind = kind_now(&later);
            studio.place(&later);
        }) {
            return;
        }
        let Some(lane) = self.row_track(plan.row) else {
            return;
        };
        if let Some(card) = plan.media.strip_prefix("sound:") {
            self.place_card(card, Some(lane.to_string()), f64::from(plan.start));
            return;
        }
        if let Some(transition) = plan.media.strip_prefix("transition:") {
            let created = self.place_transition(
                transition,
                &plan.label,
                Some(lane),
                f64::from(plan.start),
                f64::from(plan.duration),
            );
            if let Some(id) = created {
                self.selection = vec![id];
            }
            return;
        }
        let start = doc_view::tick(f64::from(plan.start));
        let len = doc_view::len(f64::from(plan.duration));
        // Only a magnetic timeline makes room by moving what is there.
        // Off, a drop onto a clip lands on a lane of its own above it.
        let ripple = self.prefs.magnetic();
        let created = if plan.kind == ClipKind::Text {
            self.add_title(Some(lane), start, len, &plan.media)
        } else if plan.kind == ClipKind::Shape {
            self.add_shape(Some(lane), start, len, &plan.media, &plan.label)
        } else if matches!(
            plan.kind,
            ClipKind::Filter | ClipKind::Effect | ClipKind::Adjustment | ClipKind::SoundLayer
        ) {
            self.apply_making(Command::AddLayerClip {
                start,
                len: Some(len),
                package: plan.media.clone(),
                name: plan.label.clone(),
                sound: plan.kind == ClipKind::SoundLayer,
                lane: Some(lane),
            })
        } else if let Some(media) = self.dragged_selection(&plan.media) {
            // A card dragged out of a selection in the bin brings the whole
            // selection, laid end to end from the drop, in the bin's order.
            // Only the dragged card used to land (reported on Reddit).
            self.apply_making(Command::AddClipsInSequence {
                media,
                start,
                lane: Some(lane),
                ripple,
            })
        } else if let Some(media) = doc_view::parse::<MediaId>(&plan.media) {
            self.apply_making(Command::AddClip {
                media,
                lane,
                start,
                ripple,
            })
        } else {
            None
        };
        if let Some(id) = created {
            self.selection = vec![id];
        }
    }

    /// A card clicked rather than dragged: the playhead names the moment
    /// and the engine finds a lane with room.
    pub fn place_at_playhead(&mut self, payload: &str) {
        let Some(plan) = self.incoming(payload) else {
            return;
        };
        let again = payload.to_owned();
        if self.fetch_first(package_in(&plan), move |studio| {
            studio.place_at_playhead(&again);
        }) {
            return;
        }
        let seconds = f64::from(self.playhead.max(0.0));
        if let Some(card) = plan.media.strip_prefix("sound:") {
            self.place_card(card, None, seconds);
            return;
        }
        if let Some(transition) = plan.media.strip_prefix("transition:") {
            let created = self.place_transition(
                transition,
                &plan.label,
                None,
                seconds,
                f64::from(plan.duration),
            );
            if let Some(id) = created {
                self.selection = vec![id];
            }
            return;
        }
        let start = doc_view::tick(seconds);
        let len = doc_view::len(f64::from(plan.duration));
        let created = if plan.kind == ClipKind::Text {
            self.add_title(None, start, len, &plan.media)
        } else if plan.kind == ClipKind::Shape {
            self.add_shape(None, start, len, &plan.media, &plan.label)
        } else if matches!(
            plan.kind,
            ClipKind::Filter | ClipKind::Effect | ClipKind::Adjustment | ClipKind::SoundLayer
        ) {
            self.apply_making(Command::AddLayerClip {
                start,
                len: Some(len),
                package: plan.media.clone(),
                name: plan.label.clone(),
                sound: plan.kind == ClipKind::SoundLayer,
                lane: None,
            })
        } else if let Some(media) = doc_view::parse::<MediaId>(&plan.media) {
            self.apply_making(Command::AddClipAtFirstFree { media, start })
        } else {
            None
        };
        if let Some(id) = created {
            self.selection = vec![id];
        }
    }

    /// Places a title in the look a preset names - "default" for the plain
    /// title - and, when the preset brings a font, registers the font on
    /// the project in the same step, so the painter finds it the first
    /// time it draws the words.
    ///
    /// The plain title is the one the person's choices shape: its words
    /// are the interface's, in the chosen language, where its preset file
    /// can only hold English, and it takes the look kept by "use this
    /// style for new titles" when there is one. Every other preset is its
    /// author's, words and all.
    fn add_title(
        &mut self,
        lane: Option<LaneId>,
        start: Tick,
        len: TickLen,
        preset: &str,
    ) -> Option<String> {
        let found = self.text_presets.iter().find(|held| held.id == preset);
        let title = match found {
            Some(found) => self.title_of_preset(found),
            None => new_title_style(&self.prefs),
        };
        // The look kept for new titles stands for the plain one whole.
        let own =
            found.filter(|_| preset != presets::PLAIN_TITLE || self.prefs.title_look.is_none());
        let offset_y = own.and_then(|found| found.offset_y);
        let motion = own.and_then(|found| found.motion.clone());
        let font = own.and_then(|found| presets::install_font(&self.host.dirs, found));
        // Over the picture, not under it: the first free lane above every
        // occupied one, minted at the top when there is none. A drop onto a
        // lane names its lane and is placed there regardless.
        let add = Command::AddTextClip {
            start,
            len: Some(len),
            lane,
            above: true,
            offset_y,
            title: Some(title),
        };
        let add = match font {
            Some((family, path)) => Command::Batch {
                commands: vec![Command::AddFont { family, path }, add],
            },
            None => add,
        };
        let Some(motion) = motion else {
            return self.apply_making(add);
        };
        // How the look comes and goes is the clip's, so it is given once
        // there is a clip: one step with the adding of it.
        self.flush_commit();
        self.last_commit = None;
        let made = made_item(self.apply_part("title", add));
        if let Some(item) = made.as_deref().and_then(doc_view::parse) {
            self.apply_part(
                "title",
                Command::UpdateClip {
                    item,
                    patch: ItemPatch {
                        motion: Some(motion),
                        ..ItemPatch::default()
                    },
                },
            );
        }
        if let Some(session) = self.session.as_mut() {
            session.end_gesture();
        }
        made
    }

    /// The title a preset stands for: the plain one with the interface's
    /// words, or in the look kept for new titles; any other as its author
    /// wrote it.
    pub(super) fn title_of_preset(&self, preset: &TextPreset) -> Title {
        if preset.id != presets::PLAIN_TITLE {
            return preset.style.clone();
        }
        if self.prefs.title_look.is_some() {
            return new_title_style(&self.prefs);
        }
        let mut style = preset.style.clone();
        style.content = t("studio.newTitle");
        style.runs.clear();
        style
    }

    /// A shape from the Stickers page, placed the way a title is: over
    /// the picture, on the first free lane above it.
    fn add_shape(
        &mut self,
        lane: Option<LaneId>,
        start: Tick,
        len: TickLen,
        shape: &str,
        name: &str,
    ) -> Option<String> {
        self.apply_making(Command::AddShapeClip {
            start,
            len: Some(len),
            name: name.to_owned(),
            style: Some(doc_view::shape_preset(shape).unwrap_or_default()),
            lane,
            above: true,
        })
    }

    /// The clips the inspector's knobs write to: the one selected clip, or
    /// every selected clip when two or more are selected and all of them
    /// are the same kind of thing - titles, pictures, shapes, adjustment
    /// layers or sounds. A batch is edited together: the inspector shows
    /// the first, and each knob turned, effect added or background picked
    /// lands on every one of them as one undo step (#470), which is what a
    /// separate Apply to all button stood in for. Clips on locked lanes are
    /// left out; kinds selected together have no inspector in common.
    /// https://github.com/jub0t/Concat/issues/224
    pub fn edit_targets(&self) -> Vec<String> {
        if let Some(id) = self.sole_selection() {
            return vec![id];
        }
        if self.selection.len() < 2 {
            return Vec::new();
        }
        let family = |id: &String| self.clip(id).map(|clip| inspector_family(self.kind(clip)));
        let first = family(&self.selection[0]);
        if first.is_none() || !self.selection.iter().all(|id| family(id) == first) {
            return Vec::new();
        }
        self.selection
            .iter()
            .filter(|id| {
                self.clip(id)
                    .is_some_and(|clip| !self.lane_locked(clip.lane))
            })
            .cloned()
            .collect()
    }

    /// The clips a batch's level writes to: two or more selected that all
    /// carry sound, though of different kinds; see [`crate::batch_volume`].
    pub(super) fn volume_targets(&self) -> Vec<String> {
        crate::batch_volume::targets(self.doc(), &self.selection, |lane| self.locked(lane))
    }

    pub fn sole_selection(&self) -> Option<String> {
        (self.selection.len() == 1).then(|| self.selection[0].clone())
    }

    /// The look being shown over the picture, by id, while one is.
    pub fn audition_of(&self) -> Option<&str> {
        self.audition.as_deref()
    }

    /// Shows a look over the whole picture without laying it down: what a
    /// single click on a Filters card does. The same card clicked again
    /// takes it off; a double-click or the card's plus lays the layer.
    pub fn audition_catalogue(&mut self, id: &str) {
        if self.session.is_none() {
            return;
        }
        let wanted = id.to_owned();
        if self.fetch_first(id, move |studio| studio.audition_catalogue(&wanted)) {
            return;
        }
        let same = self.audition.as_deref() == Some(id);
        if !same && self.audition.is_none() {
            self.notify(&t("studio.showingLookOverPicture"), false);
        }
        self.audition = (!same).then(|| id.to_owned());
        self.request_preview();
    }

    /// Takes a look's showing off the picture, when one is up: what a
    /// press on a clip, Esc and the monitor's cross do. A look left showing
    /// after the hand had moved on read as one laid on the clip, with no
    /// tab to take it off by.
    pub fn end_audition(&mut self) {
        if self.audition.take().is_some() {
            self.request_preview();
        }
    }

    /// Lays a filter down as a layer at the playhead - what the Filters
    /// page's double-click and plus do - and ends the showing, the layer
    /// now being on the timeline to see.
    pub fn place_filter_layer(&mut self, id: &str, label: &str) {
        self.audition = None;
        self.place_at_playhead(&format!("filter:{id}:{label}"));
    }

    /// Lays an adjustment layer at the playhead - the colour panel's own
    /// package at its defaults, over everything beneath it, so it changes
    /// nothing until a knob moves - called `label`, and opens the
    /// inspector on its Adjust page, where those knobs are.
    pub fn place_adjustment_layer(&mut self, label: &str) {
        self.place_filter_layer(ADJUST_ID, label);
        self.inspector_jump = (self.inspector_jump.0 + 1, "Layer", "Adjust");
    }

    /// A LUT from the Adjustments page: onto the selected clip's chain -
    /// a picture, a title, a shape or a layer - the way an effect goes on;
    /// with nothing selected, laid at the playhead as a layer of its own.
    pub fn apply_lut(&mut self, id: &str, label: &str) {
        if !self.edit_targets().is_empty() {
            self.apply_catalogue(id, true);
        } else {
            self.place_filter_layer(id, label);
        }
    }

    /// A catalogue filter or effect, applied to the selected clip's chain.
    pub fn apply_catalogue(&mut self, id: &str, video: bool) {
        let ids = self.edit_targets();
        let Some(first) = ids
            .first()
            .and_then(|id| self.clip(id))
            .map(|c| self.kind(c))
        else {
            self.notify(&t("studio.selectClipTimelineFirst"), true);
            return;
        };
        // A batch is one kind of thing, so the first speaks for all of it.
        if video && !(graded(first) || matches!(first, Kind::Text | Kind::Shape)) {
            self.notify(&t("studio.selectVideoImageText"), true);
            return;
        }
        if !video && first == Kind::Image {
            self.notify(&t("studio.stillHasNoSound"), true);
            return;
        }
        let wanted = id.to_owned();
        if self.fetch_first(id, move |studio| studio.apply_catalogue(&wanted, video)) {
            return;
        }
        let mut commands: Vec<Command> = ids
            .iter()
            .filter_map(|clip_id| {
                let clip = self.clip(clip_id)?;
                let entry = doc_view::new_effect(id);
                let patch = if video {
                    let mut effects = doc_view::chain_owned(&clip.effects);
                    effects.push(entry);
                    ItemPatch {
                        effects: Some(effects),
                        ..ItemPatch::default()
                    }
                } else {
                    let mut filters = doc_view::chain_owned(&clip.filters);
                    filters.push(entry);
                    ItemPatch {
                        filters: Some(filters),
                        ..ItemPatch::default()
                    }
                };
                Some(Command::UpdateClip {
                    item: doc_view::parse(clip_id)?,
                    patch,
                })
            })
            .collect();
        let command = match commands.len() {
            0 => return,
            1 => commands.remove(0),
            _ => Command::Batch { commands },
        };
        self.apply(command);
        // Show it: the applied chain is where the knobs are, and a card
        // that did something with no visible result reads as a card that
        // did nothing.
        self.inspector_jump = (
            self.inspector_jump.0 + 1,
            if video { "Effects" } else { "Audio" },
            if video { "Effects" } else { "AudioEffects" },
        );
    }

    /// The clip that ends where `clip` starts, on the same lane - the
    /// outgoing side of the cut a transition into `clip` rides. `None` when
    /// nothing is adjacent, which is when a transition has nothing to
    /// dissolve from.
    fn outgoing_of(&self, clip: &Item) -> Option<&Item> {
        let frame = self.frame_seconds();
        let start = doc_view::start_s(clip);
        doc_view::on_lane(self.doc(), clip.lane)
            .map(|(_, other)| other)
            .find(|other| *other != clip && (doc_view::end_s(other) - start).abs() < frame / 2.0)
    }

    /// One frame of the sequence showing, in seconds - the tolerance the
    /// export's own adjacency test uses, so a clip this call finds adjacent
    /// is one the exporter will too.
    fn frame_seconds(&self) -> f64 {
        1.0 / doc_view::rate(self.doc()).max(1.0)
    }

    /// The duration a transition into `clip` can actually run at, in
    /// seconds: the requested length, clamped to both clips' own durations.
    /// `None` when there is no adjacent clip to dissolve from, or both
    /// clips are shorter than a frame - the ways a transition here would
    /// render as nothing at all.
    pub fn transition_duration(&self, clip: &Item, requested: f64) -> Option<f64> {
        let outgoing = self.outgoing_of(clip)?;
        let frame = self.frame_seconds();
        let max_duration = doc_view::len_s(outgoing).min(doc_view::len_s(clip));
        if max_duration < frame {
            return None;
        }
        let requested = if requested <= 0.0 {
            frame
        } else {
            requested.max(frame)
        };
        let duration = requested.min(max_duration).max(0.0);
        (duration >= frame).then_some(duration)
    }

    /// The cut a transition from the library goes on. Two clips selected
    /// that meet on one lane name the cut between them - the simple way,
    /// and the one the Transitions page asks for. One clip selected names
    /// the cut into it, for a transition picked after a click on the lane.
    /// The incoming clip's id, or what to say instead.
    fn transition_cut(&self) -> Result<String, String> {
        match self.selection.as_slice() {
            [one] => Ok(one.clone()),
            [a_id, b_id] => {
                let (Some(a), Some(b)) = (self.clip(a_id), self.clip(b_id)) else {
                    return Err(t("studio.selectTwoAdjacentClips"));
                };
                let ((first, _), (second, second_id)) = if a.start <= b.start {
                    ((a, a_id), (b, b_id))
                } else {
                    ((b, b_id), (a, a_id))
                };
                if self
                    .outgoing_of(second)
                    .is_some_and(|outgoing| outgoing == first)
                {
                    Ok(second_id.clone())
                } else {
                    Err(t("studio.clipsDoNotMeet"))
                }
            }
            _ => Err(t("studio.selectTwoAdjacentClips")),
        }
    }

    /// Places the catalogue transition `id` as a clip of its own (#621):
    /// centred on the cut the selection names (see
    /// [`Studio::transition_cut`]), or, with no cut selected, at the
    /// playhead - on the cut there if one is near, over the shot under it
    /// if not.
    pub fn apply_transition(&mut self, id: &str) {
        let wanted = id.to_owned();
        if self.fetch_first(id, move |studio| studio.apply_transition(&wanted)) {
            return;
        }
        let label = Catalogue::builtin()
            .get(id)
            .map(|package| package.manifest.effect.name.clone())
            .unwrap_or_default();
        let duration = f64::from(TRANSITION_DURATION);
        let playhead = f64::from(self.playhead.max(0.0));
        let at = match self.transition_cut() {
            Ok(clip_id) => match self.clip(&clip_id) {
                Some(clip) if self.outgoing_of(clip).is_some() => doc_view::start_s(clip),
                _ => playhead,
            },
            Err(_) => playhead,
        };
        if let Some(created) = self.place_transition(id, &label, None, at, duration) {
            self.selection = vec![created];
        }
    }

    /// Lays the catalogue transition `id` as a clip `duration` seconds long
    /// (#621): centred on the cut nearest `at` when one is within half its
    /// length, from `at` over the shot there otherwise. On `lane` when that
    /// lane is free over its span; over the picture otherwise, where a
    /// layer goes, since a transition acts on what is beneath it.
    fn place_transition(
        &mut self,
        id: &str,
        label: &str,
        lane: Option<LaneId>,
        at: f64,
        duration: f64,
    ) -> Option<String> {
        let shortest = doc_view::len_secs(concat_doc::commands::MIN_TRANSITION);
        let duration = duration.max(shortest);
        let start = match self.nearest_cut(at, duration / 2.0) {
            Some(cut) => (cut - duration / 2.0).max(0.0),
            None => at.max(0.0),
        };
        let (start, len) = (doc_view::tick(start), doc_view::len(duration));
        let lane = lane.filter(|lane| doc_view::is_free(self.doc(), *lane, start, len, &[]));
        self.apply_making(Command::AddTransitionClip {
            start,
            len: Some(len),
            package: id.to_owned(),
            name: label.to_owned(),
            lane,
        })
    }

    /// The cut nearest `at`, within `within` seconds: where a picture ends
    /// and the next on its lane begins.
    fn nearest_cut(&self, at: f64, within: f64) -> Option<f64> {
        let clips = doc_view::items(self.doc());
        clips
            .iter()
            .filter(|(id, incoming)| {
                self.kind(incoming).is_visual()
                    && clips.iter().any(|(other, outgoing)| {
                        other != id
                            && self.kind(outgoing).is_visual()
                            && outgoing.lane == incoming.lane
                            && (doc_view::end_s(outgoing) - doc_view::start_s(incoming)).abs()
                                < 1e-3
                    })
            })
            .map(|(_, clip)| doc_view::start_s(clip))
            .filter(|cut| (cut - at).abs() <= within)
            .min_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs()))
    }

    /// The clip whose incoming transition is selected: the one picked on
    /// its own while no clip is, if it still has a transition.
    pub fn selected_transition(&self) -> Option<&Item> {
        if !self.selection.is_empty() {
            return None;
        }
        let id = self.transition_selected.as_deref()?;
        self.clip(id).filter(|clip| clip.cut_in.is_some())
    }

    /// The clip a transition verb acts on: the selected transition's, or
    /// the one selected clip's.
    pub(super) fn transition_target(&self) -> Option<String> {
        if self.selected_transition().is_some() {
            return self.transition_selected.clone();
        }
        self.sole_selection()
    }

    /// Takes the transition off its clip, leaving a plain cut.
    pub fn remove_transition(&mut self) {
        let Some(item) = self.transition_target().and_then(|id| doc_view::parse(&id)) else {
            return;
        };
        self.transition_selected = None;
        self.apply(Command::UpdateClip {
            item,
            patch: ItemPatch {
                cut_in: Some(None),
                ..ItemPatch::default()
            },
        });
    }

    /// Sets the selected clip's transition to `seconds`, clamped to what
    /// the cut can actually support - the same ceiling `apply_transition`
    /// enforces, kept here so a drag on the timeline can never ask for more
    /// than the render will give it.
    pub fn set_transition_duration(&mut self, seconds: f64) {
        let Some(clip_id) = self.transition_target() else {
            return;
        };
        self.set_clip_transition_duration(&clip_id, seconds);
    }

    /// Sets one of the selected transition's own knobs: the one on a cut,
    /// or a transition placed as a clip.
    pub fn set_transition_param(&mut self, key: &str, value: f64) {
        let Some(clip_id) = self.transition_target() else {
            return;
        };
        let Some(item) = doc_view::parse::<ItemId>(&clip_id) else {
            return;
        };
        let Some(patch) = self
            .clip(&clip_id)
            .and_then(|clip| transition_knob(clip, key, value))
        else {
            return;
        };
        // One undo step a drag, not one a tick of it.
        self.apply_within(
            &format!("transition-knob:{clip_id}:{key}"),
            Command::UpdateClip { item, patch },
        );
    }

    /// Sets `clip_id`'s transition to `seconds`, clamped to what the cut can
    /// actually support.
    pub fn set_clip_transition_duration(&mut self, clip_id: &str, seconds: f64) {
        let (Some(item), Some(clip)) = (doc_view::parse::<ItemId>(clip_id), self.clip(clip_id))
        else {
            return;
        };
        let Some(existing) = clip.cut_in.clone() else {
            return;
        };
        let Some(duration) = self.transition_duration(clip, seconds.max(0.0)) else {
            return;
        };
        self.apply(Command::UpdateClip {
            item,
            patch: ItemPatch {
                cut_in: Some(Some(CutIn {
                    len: doc_view::len(duration),
                    ..existing
                })),
                ..ItemPatch::default()
            },
        });
    }

    /// Drops one entry from the selected clip's chains, by the row id the
    /// inspector shows: video effects count from 1, audio filters from 1000.
    pub fn remove_effect(&mut self, row: i32) {
        if row >= 1000 {
            self.chain_remove(true, row - 1000);
        } else {
            self.chain_remove(false, (row - 1).max(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_view::bench::Bench;
    use crate::studio::keyframes::transition_rows;

    /// A transition placed as a clip shows every knob its package has, the
    /// choices with the numbers, and each can be set: a linear wipe's way
    /// across could not be (#1108). One riding on a cut is set as before.
    #[test]
    fn a_transition_s_knobs_show_and_set_on_a_clip_of_its_own_and_on_a_cut() {
        let mut bench = Bench::new();
        let media = bench.add_media("a.mov", MediaKind::Video, 4.0);
        let lane = bench.main_lane();
        let shot = bench.add_clip(media, lane, 0.0);
        let wipe = bench
            .apply(&Command::AddTransitionClip {
                start: doc_view::tick(1.0),
                len: None,
                package: "concat.linear-wipe".to_owned(),
                name: "Linear wipe".to_owned(),
                lane: None,
            })
            .created
            .and_then(|id| id.typed::<ItemId>())
            .expect("a transition");
        let effect = transition_of(bench.doc().items.get(wipe).expect("the wipe"))
            .expect("what it runs")
            .clone();
        bench.apply(&Command::UpdateClip {
            item: shot,
            patch: ItemPatch {
                cut_in: Some(Some(CutIn {
                    effect,
                    len: doc_view::len(0.5),
                })),
                ..ItemPatch::default()
            },
        });

        for id in [wipe, shot] {
            for (key, value) in [("direction", 2.0), ("softness", 900.0)] {
                let item = bench.doc().items.get(id).expect("it is there").clone();
                let patch = transition_knob(&item, key, value).expect("a knob it has");
                bench.apply(&Command::UpdateClip { item: id, patch });
            }
            let item = bench.doc().items.get(id).expect("it is there").clone();
            let (knobs, choices) = transition_rows(transition_of(&item).expect("a transition"));
            assert_eq!(choices.len(), 1);
            assert_eq!(choices[0].key, "direction");
            assert_eq!(choices[0].current, 2);
            assert_eq!(knobs.len(), 1);
            assert_eq!(knobs[0].key, "softness");
            assert_eq!(knobs[0].value, 100.0, "held to the package's range");

            assert!(transition_knob(&item, "nothing", 1.0).is_none());
            assert!(transition_knob(&item, "direction", f64::NAN).is_none());
        }
        let cut = bench.doc().items.get(shot).and_then(|i| i.cut_in.clone());
        assert_eq!(cut.map(|cut| cut.len), Some(doc_view::len(0.5)));
    }

    /// A clip with no transition has no knobs to set.
    #[test]
    fn a_plain_clip_has_no_transition_knob() {
        let mut bench = Bench::new();
        let media = bench.add_media("a.mov", MediaKind::Video, 4.0);
        let lane = bench.main_lane();
        let shot = bench.add_clip(media, lane, 0.0);
        let item = bench.doc().items.get(shot).expect("the shot").clone();
        assert!(transition_of(&item).is_none());
        assert!(transition_knob(&item, "direction", 1.0).is_none());
    }
}
