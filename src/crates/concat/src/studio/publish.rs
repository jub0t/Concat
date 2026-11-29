// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors
//! Notices, and publishing the state into Slint.

use super::*;

impl Studio {
    // ── notices ──

    /// Raises the bottom-right notice: done, or failed. Every caller is
    /// some other handler that has just done - or refused to do - the thing
    /// it is reporting, so this only records; the publish that handler was
    /// going to make anyway is what puts it on screen. A confirmation over a
    /// failure still up is dropped; see [`ToastState::raise`].
    pub fn notify(&mut self, message: &str, failed: bool) {
        let kind = if failed {
            ToastKind::Failed
        } else {
            ToastKind::Done
        };
        self.toast.raise(message, kind);
    }

    /// [`Studio::notify`] for something that worked, but not as well as it
    /// should: the work goes on, and the person may want the log.
    pub fn warn(&mut self, message: &str) {
        self.toast.raise(message, ToastKind::Warning);
    }

    // ── publishing ──

    pub fn publish(&self, app: &App, models: &Models) {
        // The tray's three menu labels and the tooltips' bare-letter
        // hints, spelled from the keymap so a rebind moves the words
        // with the key. An action left unbound shows an em dash rather
        // than an empty bracket: there is a key, there just is not one
        // now.
        let hint = |id: &str| {
            let shown = keymap::label(&self.prefs, id);
            if shown.is_empty() {
                "—".to_owned()
            } else {
                shown
            }
        };
        let editor = app.global::<Editor>();
        editor.set_keys_undo(hint("undo").into());
        editor.set_keys_redo(hint("redo").into());
        editor.set_keys_split(hint("split").into());
        editor.set_keys_split_tool(hint("split-tool").into());
        editor.set_keys_delete_left(hint("delete-left").into());
        editor.set_keys_delete_right(hint("delete-right").into());
        editor.set_keys_pan(hint("pan").into());
        editor.set_keys_preview_axis(hint("preview-axis").into());
        self.publish_lanes(app, models);
        self.publish_chrome(app, models);
        self.publish_dock(app, models);
    }

    /// The bin's cards and nothing else: what the scrub copies' progress
    /// needs redrawn while they are written, without the lanes and the
    /// rest of the window a whole publish would rebuild twice a second.
    pub fn publish_bin(&self, models: &Models) {
        super::sync(&models.media, self.media.rows(self));
    }

    /// The project's saved state and the toast, and nothing else: what a
    /// save changes. The autosave publishes only this - a whole publish a
    /// second and a half after every edit was all cost (#622).
    pub fn publish_status(&self, app: &App) {
        app.set_project_status(
            if self.dirty {
                "unsaved changes"
            } else {
                "saved"
            }
            .into(),
        );
        app.set_toast(ToastData {
            token: self.toast.token,
            message: self.toast.message.as_str().into(),
            kind: self.toast.kind,
            hold: self.toast.hold_ms,
        });
    }

    /// Publishes the shared `Branding` global (Logo anti-reup + 2-part Outro + saved Presets)
    /// consumed by both the Threads Creator dialog and the in-editor Frames sidebar.
    pub fn publish_branding(&self, app: &App) {
        let b = app.global::<Branding>();
        let store = &self.branding.store;
        let cfg = &store.current;

        let mut preset_labels: Vec<SharedString> = Vec::with_capacity(store.presets.len() + 1);
        preset_labels.push(t("branding.presetCustom").into());
        for preset in &store.presets {
            preset_labels.push(preset.name.as_str().into());
        }
        let shown = b.get_preset_names();
        let same_presets = shown.row_count() == preset_labels.len()
            && preset_labels
                .iter()
                .enumerate()
                .all(|(i, lbl)| shown.row_data(i).as_ref() == Some(lbl));
        if !same_presets {
            b.set_preset_names(ModelRc::from(Rc::new(VecModel::from(preset_labels))));
        }

        let basename = |raw: &str| -> String {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                std::path::Path::new(trimmed)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| trimmed.to_owned())
            }
        };

        b.set_profile_open(self.branding.profile_open);
        b.set_profile_tab(self.branding.profile_tab);
        b.set_has_open_project(self.session.is_some());
        b.set_preview_image(crate::panes::branding::render_profile_preview(self));

        if b.get_meme_revision() != self.branding.meme_revision {
            let folder_name = self
                .branding
                .meme_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            b.set_meme_folder_name(folder_name.into());
            let items: Vec<MemeVaultItem> = self
                .branding
                .meme_assets
                .iter()
                .map(|asset| MemeVaultItem {
                    path: asset.path.to_string_lossy().into_owned().into(),
                    name: asset.display_name.as_str().into(),
                    thumb: crate::threads_assets::load_meme_thumbnail(&asset.path)
                        .unwrap_or_default(),
                    is_video: asset.is_video,
                })
                .collect();
            b.set_meme_items(ModelRc::from(Rc::new(VecModel::from(items))));
            b.set_meme_revision(self.branding.meme_revision);
        }

        b.set_meme_scale(store.normalized_meme_scale());
        b.set_preset_index(store.active_preset_index() as i32);
        b.set_preset_name(self.branding.preset_name_draft.as_str().into());
        b.set_can_delete_preset(!store.active_preset.trim().is_empty());
        b.set_revision(self.branding.revision);

        let intro_img_file = basename(&cfg.intro.image_path);
        let intro_audio_file = basename(&cfg.intro.audio_path);
        let mut intro_parts: Vec<String> = Vec::new();
        intro_parts.push(format!("{:.1}s", cfg.intro.duration.clamp(0.5, 8.0)));
        if !intro_audio_file.is_empty() {
            intro_parts.push(format!(
                "{intro_audio_file} ({}%)",
                (cfg.intro.audio_volume.clamp(0.0, 1.0) * 100.0).round() as i32
            ));
        } else if !intro_img_file.is_empty() {
            intro_parts.push(intro_img_file.clone());
        } else if !cfg.intro.title.trim().is_empty() {
            intro_parts.push(cfg.intro.title.trim().to_owned());
        }
        b.set_intro_summary(intro_parts.join(" · ").into());
        b.set_intro_enabled(cfg.intro.enabled);
        b.set_intro_image_file(intro_img_file.into());
        b.set_intro_icon(cfg.intro.icon.index());
        b.set_intro_title(cfg.intro.title.as_str().into());
        b.set_intro_duration(cfg.intro.duration);
        b.set_intro_audio_file(intro_audio_file.into());
        b.set_intro_audio_volume(cfg.intro.audio_volume);
        b.set_intro_audio_playing(self.branding.intro_audio_playing);

        let logo_file = basename(&cfg.logo.image_path);
        let mut logo_parts: Vec<String> = Vec::new();
        if !cfg.logo.tiktok.trim().is_empty() {
            logo_parts.push(cfg.logo.tiktok.trim().to_owned());
        }
        if !cfg.logo.fanpage.trim().is_empty() {
            logo_parts.push(cfg.logo.fanpage.trim().to_owned());
        }
        if !cfg.logo.youtube.trim().is_empty() {
            logo_parts.push(cfg.logo.youtube.trim().to_owned());
        }
        if logo_parts.is_empty() && !logo_file.is_empty() {
            logo_parts.push(logo_file.clone());
        }
        b.set_logo_summary(logo_parts.join(" · ").into());

        let aff_file = basename(&cfg.outro.affiliate_video_path);
        b.set_affiliate_summary(aff_file.as_str().into());

        let thanks_title = cfg.outro.thank_you_title.trim();
        let thanks_summary = if thanks_title.is_empty() {
            String::new()
        } else if cfg.outro.thank_you_voice_enabled {
            format!("{thanks_title} · {}", t("branding.withVoiceBadge"))
        } else {
            thanks_title.to_owned()
        };
        b.set_thank_you_summary(thanks_summary.into());

        b.set_logo_enabled(cfg.logo.enabled);
        b.set_logo_file(logo_file.into());
        b.set_logo_tiktok(cfg.logo.tiktok.as_str().into());
        b.set_logo_fanpage(cfg.logo.fanpage.as_str().into());
        b.set_logo_youtube(cfg.logo.youtube.as_str().into());
        b.set_logo_position(cfg.logo.position.index());
        b.set_logo_opacity(cfg.logo.opacity);
        b.set_logo_scale(cfg.logo.scale);
        b.set_logo_watermark_mode(cfg.logo.watermark_mode.index());

        b.set_affiliate_enabled(cfg.outro.affiliate_enabled);
        b.set_affiliate_file(basename(&cfg.outro.affiliate_video_path).into());
        b.set_affiliate_keep_audio(cfg.outro.affiliate_keep_audio);
        b.set_affiliate_cta(cfg.outro.affiliate_cta_text.as_str().into());

        b.set_thank_you_enabled(cfg.outro.thank_you_enabled);
        b.set_thank_you_title(cfg.outro.thank_you_title.as_str().into());
        b.set_thank_you_body(cfg.outro.thank_you_body.as_str().into());
        b.set_thank_you_cta(cfg.outro.thank_you_cta.as_str().into());
        b.set_thank_you_duration(cfg.outro.thank_you_duration);
        b.set_thank_you_show_socials(cfg.outro.thank_you_show_socials);
        b.set_thank_you_voice_enabled(cfg.outro.thank_you_voice_enabled);
        b.set_thank_you_voice_script(cfg.outro.thank_you_voice_script.as_str().into());
        let cached_voice = crate::panes::branding::fresh_outro_voice(self);
        b.set_outro_voice_ready(cached_voice.is_some());
        b.set_outro_voice_duration(
            cached_voice
                .map(|audio| format!("{:.1}s", audio.duration_seconds.max(0.5)))
                .unwrap_or_default()
                .into(),
        );
        b.set_outro_voice_busy(self.branding.outro_voice_busy);
        b.set_outro_voice_playing(self.branding.outro_voice_playing);
    }

    pub fn publish_dock(&self, _app: &App, models: &Models) {
        let out = self.dock_layout();
        sync(&models.seats, out.seats);
        sync(&models.dividers, out.dividers);
        // A timeline put back while something plays brings its meters
        // with it; one taken away stops them at their next tick.
        self.wake_meters();
    }

    /// [`Studio::publish_dock`] for a change to the arrangement, which is
    /// remembered once the panels settle.
    pub fn publish_dock_remembered(&self, app: &App, models: &Models) {
        self.publish_dock(app, models);
        self.remember_layout_soon();
    }

    /// Saves the layout a moment after the last change: a gutter drag or a
    /// window resize arrives as a stream, and the file is written once.
    pub fn remember_layout_soon(&self) {
        if !self.prefs.remembers_layout() || self.meters.phone {
            return;
        }
        self.layout_timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(600),
            || {
                crate::host::Shell::with(|shell, app| {
                    shell.studio.borrow_mut().save_layout(app.window());
                });
            },
        );
    }

    /// Writes the docks and the window's size into the settings, when they
    /// changed and Settings > General says to remember them. A phone's
    /// shell has no dock to keep.
    pub fn save_layout(&mut self, window: &slint::Window) {
        self.layout_timer.stop();
        if !self.prefs.remembers_layout() || self.meters.phone {
            return;
        }
        let (wide, compact) = if self.compact {
            (&self.dock_aside, &self.dock)
        } else {
            (&self.dock, &self.dock_aside)
        };
        let mut layout = self.prefs.layout.clone().unwrap_or_default();
        layout.wide = Some(wide.to_saved());
        layout.compact = Some(compact.to_saved());
        let maximized = crate::platform::is_maximized(window);
        layout.maximized = maximized;
        // A maximised, full-screen or minimised window's size is not the
        // one to come back to; the last ordinary size is kept instead.
        let size = window.size().to_logical(window.scale_factor());
        if !maximized && !window.is_fullscreen() && size.width >= 320.0 && size.height >= 240.0 {
            layout.width = Some(size.width);
            layout.height = Some(size.height);
        }
        if self.prefs.layout.as_ref() != Some(&layout) {
            self.prefs.layout = Some(layout);
            self.prefs.save(&self.host.dirs);
        }
    }

    /// The window is a phone's: the lanes keep the playhead at their middle
    /// and glide under it. See `platform::phone` and `TimelinePane::centred`.
    pub fn set_phone(&mut self, phone: bool) {
        // A phone's Filters and Transitions sheets open on every shelf at
        // once, under their All pill; a desk's strip starts on the first.
        if phone {
            self.library[0].group = -1;
            self.library[3].group = -1;
        }
        self.lanes.centred = phone;
        self.meters.phone = phone;
        let playhead = self.playhead;
        self.lanes.recentre(playhead);
    }

    /// Shows the compact dock, or the wide one, keeping whichever is put
    /// away whole; see `COMPACT_WIDTH`.
    pub fn set_compact(&mut self, compact: bool) {
        if compact != self.compact {
            std::mem::swap(&mut self.dock, &mut self.dock_aside);
            self.compact = compact;
            // Text to speech moves with the window: open in the wide dock,
            // it is the compact one's sheet, and a sheet open as the window
            // widens becomes its pane - or, closed meanwhile, its pane goes.
            if compact {
                self.speech_docked = self.dock.contains(crate::ui::PaneKind::Speech);
            } else {
                self.speech_to_dock();
            }
        }
    }

    pub fn dock_layout(&self) -> DockLayout {
        let mut out = DockLayout::default();
        let (width, height) = self.workspace;
        if width > SEAT_GAP * 2.0 && height > SEAT_GAP * 2.0 {
            lay_out(
                &self.dock,
                (
                    SEAT_GAP,
                    SEAT_GAP,
                    width - 2.0 * SEAT_GAP,
                    height - 2.0 * SEAT_GAP,
                ),
                &mut out,
            );
        }
        out
    }

    pub fn split_extent(&self, index: usize) -> Option<f32> {
        self.dock_layout().extents.get(index).copied()
    }

    pub fn split_ratio(&self, index: usize) -> Option<f32> {
        match self.dock.at(&self.dock.split_path(index)?) {
            Dock::Split { ratio, .. } => Some(*ratio),
            _ => None,
        }
    }

    /// The monitor's picture alone: what a frame arriving during playback
    /// changes.
    pub fn publish_frame(&self, app: &App) {
        app.global::<Editor>()
            .set_preview_frame(self.monitor.image.clone());
    }

    /// The timeline and the readouts that follow it: what runs on every
    /// event of a scrub, a drag, a trim or a knob.
    /// Lightweight playhead-only update for each playback frame so the UI
    /// thread does not rebuild all timeline tracks/clips/waveforms 30-60x/sec.
    pub fn publish_playhead(&self, app: &App) {
        let editor = app.global::<Editor>();
        editor.set_playhead(self.playhead);
        editor.set_scroll_left(self.lanes.scroll_left);
    }

    pub fn publish_lanes(&self, app: &App, models: &Models) {
        let editor = app.global::<Editor>();
        let beats = self.beats_shown();
        editor.set_beats_shown(beats.shown);
        editor.set_beats_tempo(beats.tempo.into());
        editor.set_beats_note(beats.note.into());
        editor.set_beats_on(beats.on);
        editor.set_beats_marks(beats.marks);
        let project = self.project();
        sync(
            &models.tabs,
            project
                .timelines
                .iter()
                .map(|timeline| TimelineTabData {
                    id: timeline.id.as_str().into(),
                    name: timeline.name.as_str().into(),
                })
                .collect(),
        );

        let timeline = self.timeline();
        let mut top = 0.0;
        sync(
            &models.tracks,
            timeline
                .tracks
                .iter()
                .rev()
                .map(|lane| {
                    let height = self.lane_height(lane);
                    // Eye drops picture from the composite. Enable it when the
                    // lane has any picture, when it is empty, or when it is
                    // already hidden (so picture can be brought back). Dim
                    // only on a visible lane that holds only audio / sound
                    // layers (#833); the slot stays so header columns align.
                    let shows_eye = !lane.visible
                        || timeline.clips.iter().any(|clip| {
                            clip.track_id == lane.id
                                && !matches!(
                                    clip.kind,
                                    model::ClipKind::Audio | model::ClipKind::SoundLayer
                                )
                        })
                        || !timeline.clips.iter().any(|clip| clip.track_id == lane.id);
                    let row = TrackData {
                        id: lane.id.as_str().into(),
                        visible: lane.visible,
                        muted: lane.muted,
                        locked: self.locked(&lane.id),
                        size: self.lane_size(&lane.id),
                        height,
                        top,
                        shows_eye,
                    };
                    top += height;
                    row
                })
                .collect(),
        );

        // Only the clips near the view: what the lanes show plus a screen
        // either side; see `TimelinePane::published_span`.
        let span = self.lanes.published_span();
        sync(
            &models.clips,
            timeline
                .clips
                .iter()
                .filter(|clip| {
                    crate::panes::timeline::TimelinePane::shows(
                        span,
                        clip.start as f32,
                        clip.duration as f32,
                    )
                })
                .map(|clip| {
                    let wave =
                        if matches!(clip.kind, model::ClipKind::Audio | model::ClipKind::Video) {
                            self.wave(clip)
                        } else {
                            Default::default()
                        };
                    let marks = self.beat_marks(clip);
                    ClipData {
                        id: clip.id.as_str().into(),
                        name: clip.name.as_str().into(),
                        kind: kind_of(clip),
                        row: self.row_of(&clip.track_id),
                        start: clip.start as f32,
                        duration: clip.duration as f32,
                        selected: self.selection.iter().any(|id| id == &clip.id),
                        transition_selected: self
                            .selected_transition()
                            .is_some_and(|picked| picked.id == clip.id),
                        fx: clip.video_effects.iter().any(|effect| effect.enabled),
                        transition_duration: clip
                            .transition_in
                            .as_ref()
                            .map(|transition| transition.duration as f32)
                            .unwrap_or(0.0),
                        fade_in: clip.fade_in as f32,
                        fade_out: clip.fade_out as f32,
                        volume: clip.volume as f32,
                        text_body: clip
                            .text
                            .as_ref()
                            .map(|text| text.content.as_str())
                            .unwrap_or_default()
                            .into(),
                        wave: wave.0,
                        wave_from: wave.1,
                        wave_span: wave.2,
                        beats: marks.0,
                        bars: marks.1,
                        has_audio: self.clip_has_sound(clip),
                        strip: self.strip_of(clip),
                    }
                })
                .collect(),
        );

        // What is under the playhead. The topmost picture wins, the way the
        // compositor stacks them.
        let playhead = f64::from(self.playhead);
        let showing = timeline
            .clips
            .iter()
            .filter(|clip| {
                (clip.kind.is_visual()
                    || matches!(clip.kind, model::ClipKind::Text | model::ClipKind::Shape))
                    && clip.start <= playhead
                    && playhead < clip.start + clip.duration
            })
            .max_by_key(|clip| -self.row_of(&clip.track_id));
        // A picture from the bin on the monitor is shown whatever is under
        // the timeline's playhead: in a new project there is nothing, and
        // its frame was decoded and then hidden (#464).
        let source = self
            .source
            .as_ref()
            .filter(|source| source.kind != model::MediaKind::Audio);
        editor.set_has_picture(source.is_some() || showing.is_some());
        editor.set_see_through(self.project().active().video.canvas[3] < 255);
        editor.set_preview_clip_name(
            source
                .map(|source| source.name.as_str())
                .or(showing.map(|clip| clip.name.as_str()))
                .unwrap_or_default()
                .into(),
        );
        editor.set_preview_duration(self.duration());
        editor.set_playhead_free(!self.prefs.playhead_stops_at_end);
        editor.set_playing(self.playing);
        self.publish_frame(app);
        sync(&models.stage, self.stage_items());
        sync(&models.guides, self.stage_guides.clone());
        let (path, width, erase) = self.stroke_overlay();
        editor.set_stroke_path(path.into());
        editor.set_stroke_width(width);
        editor.set_stroke_erase(erase);
        editor.set_brush_tool(self.brush as i32);
        editor.set_brush_size(self.brush_size as f32);
        editor.set_painting(self.painting);
        editor.set_picking_colour(self.picking.is_some());

        editor.set_drop(match &self.drop {
            Some(plan) => DropData {
                active: true,
                kind: plan.kind,
                label: plan.label.as_str().into(),
                start: plan.start,
                duration: plan.duration,
                row: plan.row,
            },
            None => DropData::default(),
        });

        editor.set_selected_clip(self.selected());
        editor.set_selected_transition(self.selected_transition_data());
        let (knobs, choices) = self.transition_knobs();
        sync(&models.transition_knobs, knobs);
        sync_with(&models.transition_choices, choices, same_transition_choice);
        // The background and Fit and Fill, on their own global: the Details
        // panel, the Video panel and the phone all read it.
        self.publish_backdrop(app);
        // Written only when it differs: a fresh model is a change to every
        // binding that reads it, and this one is read on every publish.
        let labels = self.audio_track_labels();
        let shown = editor.get_audio_tracks();
        let same = shown.row_count() == labels.len()
            && labels
                .iter()
                .enumerate()
                .all(|(row, label)| shown.row_data(row).as_ref() == Some(label));
        if !same {
            editor.set_audio_tracks(slint::ModelRc::new(VecModel::from(labels)));
        }
        // The keyframe cluster's state, on its own global: every keyable row
        // in the inspector reads it, and none of them is threaded to.
        let keys = app.global::<Keyframes>();
        // The Keyframes panel: a row holds a model of its keys, so rows are
        // compared by what those keys are, and an unchanged row is left be.
        sync_with(
            &models.key_editor_rows,
            self.key_editor_rows(),
            same_key_row,
        );
        app.global::<KeyEditor>().set_at(
            self.sole_selection()
                .and_then(|id| self.clip(&id))
                .map_or(0.0, |clip| place_in(clip, self.playhead) as f32),
        );
        self.publish_speed_ramp(app, models);
        let rows = self.key_rows();
        keys.set_available(!rows.is_empty());
        sync(&models.key_rows, rows);
        let fonts = Some(self.fonts_fingerprint());
        let searched = Some({
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (fonts, &self.font_query).hash(&mut hasher);
            hasher.finish()
        });
        if self.fonts_published.get() != fonts || self.font_search_published.get() != searched {
            self.fonts_published.set(fonts);
            self.font_search_published.set(searched);
            let families = self.font_families();
            let query = self.font_query.trim().to_lowercase();
            sync(
                &models.font_matches,
                families
                    .iter()
                    .filter(|family| query.is_empty() || family.to_lowercase().contains(&query))
                    .map(SharedString::from)
                    .collect(),
            );
            sync(
                &models.font_families,
                families.into_iter().map(SharedString::from).collect(),
            );
        }
        editor.set_inspector_jump_token(self.inspector_jump.0);
        editor.set_library_audition(self.audition_of().unwrap_or("").into());
        editor.set_inspector_jump_tab(self.inspector_jump.1.into());
        editor.set_inspector_jump_section(self.inspector_jump.2.into());
        let active = project
            .timelines
            .iter()
            .position(|timeline| timeline.id == project.active_timeline_id)
            .unwrap_or(0);
        editor.set_timeline_current_tab(active as i32);
        editor.set_playhead(self.playhead);
        sync(&models.key_marks, self.key_marks());
        editor.set_scroll_left(self.lanes.scroll_left);
        editor.set_seconds_per_pixel(self.lanes.seconds_per_pixel);
        editor.set_duration_seconds(self.duration());
        editor.set_frame_rate(self.frame_rate());
        editor.set_tool(self.lanes.tool);
        editor.set_snap(self.lanes.snap);
        editor.set_magnetic(self.prefs.magnetic());
        editor.set_linkage(self.timeline().linkage);
        editor.set_trim_follow(self.prefs.trim_follow);
        editor.set_meters_shown(self.prefs.meters_shown());
        editor.set_preview_axis(self.prefs.preview_axis);
        editor.set_preview_axis_audio(self.prefs.preview_axis_audio);
        editor.set_pan_mode(self.lanes.pan_mode);
        editor.set_selected_count(self.selection.len() as i32);
        // The tray's undo and redo buttons grey out on these; the Edit menu
        // asks the session itself when it opens.
        // https://github.com/jub0t/Concat/issues/154
        let (can_undo, can_redo) = self.session.as_ref().map_or((false, false), |session| {
            (session.can_undo(), session.can_redo())
        });
        editor.set_can_undo(can_undo);
        editor.set_can_redo(can_redo);
        let (sound_selected, title_selected) = self.sound_tools();
        editor.set_sound_selected(sound_selected);
        editor.set_title_selected(title_selected);
        let (picture_selected, freezable, reversible) = self.transform_tools();
        editor.set_picture_selected(picture_selected);
        editor.set_freezable(freezable);
        editor.set_reversible(reversible);
        editor.set_merge_label(self.merge_label().into());
        editor.set_merge_blocked_because(match self.merge_blocked() {
            Some(reason) => reason.into(),
            None => SharedString::new(),
        });

        // The selected clip's chains, as the inspector's two stacks.
        let (video, audio) = match self.sole_selection().and_then(|id| self.clip(&id)) {
            Some(clip) => (
                clip.video_effects
                    .iter()
                    .enumerate()
                    .map(|(index, effect)| EffectData {
                        id: index as i32 + 1,
                        name: label_of(&effect.id).into(),
                        audio: false,
                    })
                    .collect(),
                clip.filters
                    .iter()
                    .enumerate()
                    .map(|(index, filter)| EffectData {
                        id: index as i32 + 1000,
                        name: label_of(&filter.id).into(),
                        audio: true,
                    })
                    .collect(),
            ),
            None => (Vec::new(), Vec::new()),
        };
        sync(&models.video_effects, video);
        sync(&models.audio_effects, audio);

        // The same chains as the inspector's stacks see them: a row per
        // link and a row per knob, from the catalogue's manifests.
        let (visual, visual_params, sound, sound_params) =
            match self.sole_selection().and_then(|id| self.clip(&id)) {
                Some(clip) => {
                    let (visual, visual_params) = chain_rows(&clip.video_effects);
                    let (sound, sound_params) = chain_rows(&clip.filters);
                    (visual, visual_params, sound, sound_params)
                }
                None => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
            };
        sync(&models.applied_visual, visual);
        sync(&models.visual_params, visual_params);
        sync(
            &models.visual_colours,
            match self.sole_selection().and_then(|id| self.clip(&id)) {
                Some(clip) => chain_colours(
                    &clip.video_effects,
                    picks_colour(clip.kind),
                    self.picking
                        .as_ref()
                        .filter(|pick| pick.clip == clip.id)
                        .map(|pick| (pick.entry, pick.key.as_str())),
                ),
                None => Vec::new(),
            },
        );
        sync_with(
            &models.visual_choices,
            match self.sole_selection().and_then(|id| self.clip(&id)) {
                Some(clip) => chain_choices(&clip.video_effects),
                None => Vec::new(),
            },
            same_chain_choice,
        );
        sync(&models.applied_audio, sound);
        sync(&models.audio_params, sound_params);
        sync(
            &models.adjust_params,
            match self.sole_selection().and_then(|id| self.clip(&id)) {
                Some(clip) if graded(clip.kind) => {
                    adjust_rows(&clip.video_effects, self.key_point().map(|(_, at)| at))
                }
                _ => Vec::new(),
            },
        );

        // The wheels and curves: the chain's by link, the colour panel's
        // keyable at the playhead. Each curve's points go into the model
        // kept for it.
        let clip = self.sole_selection().and_then(|id| self.clip(&id));
        let (visual_wheels, visual_curves) =
            clip.map_or_else(Default::default, |clip| chain_grading(&clip.video_effects));
        let (adjust_wheels, adjust_curves) = match (clip, Catalogue::builtin().get(ADJUST_ID)) {
            (Some(clip), Some(package)) if graded(clip.kind) => grading_rows(
                package,
                clip.video_effects
                    .iter()
                    .find(|entry| entry.id == ADJUST_ID),
                -1,
                Some(self.key_point().map(|(_, at)| at)),
            ),
            _ => Default::default(),
        };
        let placed = |curves: Vec<(CurveData, Vec<CurvePointData>)>| -> Vec<CurveData> {
            let mut kept = models.curve_points.borrow_mut();
            curves
                .into_iter()
                .map(|(mut curve, points)| {
                    let model = Rc::clone(
                        kept.entry((curve.entry, curve.key.to_string()))
                            .or_insert_with(|| Rc::new(VecModel::default())),
                    );
                    sync(&model, points);
                    curve.points = ModelRc::from(model);
                    curve
                })
                .collect()
        };
        sync(&models.adjust_wheels, adjust_wheels);
        sync(&models.adjust_curves, placed(adjust_curves));
        // The chain's, one group a link, in chain order, each group's list
        // the model kept for its link.
        let visual_curves = placed(visual_curves);
        let mut entries: Vec<i32> = visual_wheels
            .iter()
            .map(|wheel| wheel.entry)
            .chain(visual_curves.iter().map(|curve| curve.entry))
            .collect();
        entries.sort_unstable();
        entries.dedup();
        let (mut wheel_groups, mut curve_groups) = (Vec::new(), Vec::new());
        for entry in entries {
            let wheels: Vec<WheelData> = visual_wheels
                .iter()
                .filter(|wheel| wheel.entry == entry)
                .cloned()
                .collect();
            if !wheels.is_empty() {
                let model = Rc::clone(
                    models
                        .link_wheels
                        .borrow_mut()
                        .entry(entry)
                        .or_insert_with(|| Rc::new(VecModel::default())),
                );
                sync(&model, wheels);
                wheel_groups.push(WheelGroupData {
                    entry,
                    wheels: ModelRc::from(model),
                });
            }
            let curves: Vec<CurveData> = visual_curves
                .iter()
                .filter(|curve| curve.entry == entry)
                .cloned()
                .collect();
            if !curves.is_empty() {
                let model = Rc::clone(
                    models
                        .link_curves
                        .borrow_mut()
                        .entry(entry)
                        .or_insert_with(|| Rc::new(VecModel::default())),
                );
                sync(&model, curves);
                curve_groups.push(CurveGroupData {
                    entry,
                    curves: ModelRc::from(model),
                });
            }
        }
        sync(&models.visual_wheels, wheel_groups);
        sync(&models.visual_curves, curve_groups);
    }
}
