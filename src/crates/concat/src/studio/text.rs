// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors
//! Fonts, and the styled words of a title.

use super::*;

impl From<model::Perspective> for CornerOffsets {
    fn from(p: model::Perspective) -> Self {
        let [tl, tr, br, bl] = p.0;
        Self {
            tl_x: tl[0] as f32,
            tl_y: tl[1] as f32,
            tr_x: tr[0] as f32,
            tr_y: tr[1] as f32,
            br_x: br[0] as f32,
            br_y: br[1] as f32,
            bl_x: bl[0] as f32,
            bl_y: bl[1] as f32,
        }
    }
}

/// A flip swaps the visible grips as well as the direction of a drag.
/// The same reflection takes a dragged corner back to title coordinates.
pub(super) fn reflected(mut p: model::Perspective, clip: &Item) -> model::Perspective {
    if clip.picture.flip_h {
        let [a, b, c, d] = p.0;
        p.0 = [b, a, d, c].map(|[x, y]| [-x, y]);
    }
    if clip.picture.flip_v {
        let [a, b, c, d] = p.0;
        p.0 = [d, c, b, a].map(|[x, y]| [x, -y]);
    }
    p
}

/// A side (5..=8) takes its two corners together. Stop at the last
/// convex position on the pointer's path, even for a single long jump.
pub(super) fn move_pin(
    start: model::Perspective,
    grip: usize,
    delta: [f64; 2],
) -> model::Perspective {
    let [dx, dy] = delta;
    let at = |amount: f64| {
        let mut next = start;
        let mut shift = |i: usize| {
            next.0[i][0] += dx * amount;
            next.0[i][1] += dy * amount;
        };
        if grip < 4 {
            shift(grip);
        } else {
            shift(grip - 5);
            shift((grip - 4) % 4);
        }
        next
    };
    let wanted = at(1.0);
    if wanted.valid() {
        return wanted;
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        if at(mid).valid() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    if lo == 0.0 { start } else { at(lo) }
}

impl Studio {
    // ── fonts ──

    /// The families a title can be set in, in the order the picker shows
    /// them: the bundled face; then the user's own - the project's fonts
    /// and the app's installed ones, once each, in alphabetical order; then
    /// the system's, likewise, less any already listed.
    pub fn font_families(&self) -> Vec<String> {
        let mut out = vec![concat_text::BUNDLED_FAMILY.to_owned()];
        let mut own: Vec<String> = self
            .installed_fonts
            .iter()
            .map(|(family, _)| family.clone())
            .chain(self.doc().fonts.iter().map(|font| font.family.clone()))
            .filter(|family| !family.is_empty())
            .collect();
        own.sort_by_cached_key(|family| family.to_lowercase());
        own.dedup();
        let mut held: std::collections::HashSet<String> = out
            .iter()
            .map(|family| family.to_ascii_lowercase())
            .collect();
        for family in own.into_iter().chain(self.system_fonts.iter().cloned()) {
            if held.insert(family.to_ascii_lowercase()) {
                out.push(family);
            }
        }
        out
    }

    /// What [`Studio::font_families`] is made of, hashed: the same number
    /// for the same list, without building it.
    pub(super) fn fonts_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.installed_fonts.hash(&mut hasher);
        for font in &self.doc().fonts {
            font.family.hash(&mut hasher);
        }
        self.system_fonts.hash(&mut hasher);
        hasher.finish()
    }

    /// The machine's families have been read; see `system_fonts`.
    pub fn system_fonts_known(&mut self, families: Vec<String>) {
        self.system_fonts = families;
    }

    /// Font files the user picked: each is copied to the app's own folder,
    /// so it is there next session and for every project, and registered
    /// on this project; the selected title is set in the first of them.
    pub fn import_fonts(&mut self, paths: Vec<std::path::PathBuf>) {
        log::debug!("fonts: importing {} file(s)", paths.len());
        let mut first: Option<String> = None;
        for path in paths {
            let families = concat_text::families_in(&path);
            let file_name = crate::studio::file_name_of(&path.to_string_lossy());
            if families.is_empty() {
                log::warn!(
                    "fonts: {file_name} was picked as a font and holds none; it is not imported"
                );
                self.notify(&tf("studio.notAFont", &[&path.display()]), true);
                continue;
            }
            let Some(installed) = presets::install_font_file(&self.host.dirs, &path) else {
                log::warn!(
                    "fonts: {file_name} could not be copied into Concat's fonts; it is not imported"
                );
                self.notify(&tf("studio.notAFont", &[&path.display()]), true);
                continue;
            };
            log::info!("fonts: imported {file_name} · {}", families.join(", "));
            let file = installed.to_string_lossy().into_owned();
            for family in families {
                if !self.installed_fonts.iter().any(|(held, _)| *held == family) {
                    self.installed_fonts.push((family.clone(), file.clone()));
                }
                self.ensure_font(&family);
                first.get_or_insert(family);
            }
        }
        if let Some(family) = first {
            self.notify(&tf("studio.fontImported", &[&family]), false);
            if self.sole_selection().is_some() {
                self.clip_set_text(ClipTextField::FontFamily, &family);
                self.clip_commit();
            }
        }
    }

    /// Registers the file behind one of the app's installed families on the
    /// project, once, so the painter - which reads a project's fonts and
    /// the system's, and nothing else - finds it. Nothing for a family the
    /// project already carries, or one that is not the app's to register.
    pub(super) fn ensure_font(&mut self, family: &str) {
        let family = family.trim().trim_matches('"');
        let carried =
            self.session.is_some() && self.doc().fonts.iter().any(|font| font.family == family);
        if carried {
            return;
        }
        let Some((_, path)) = self.installed_fonts.iter().find(|(held, _)| held == family) else {
            return;
        };
        let (family, path) = (family.to_owned(), path.clone());
        self.apply(Command::AddFont { family, path });
    }

    pub fn clip_set_colour(&mut self, field: ClipTextField, value: slint::Color) {
        if field == ClipTextField::Color
            && let Some((id, start, end)) = self.styled_words()
        {
            let mut opaque = doc_view::from_slint(value);
            opaque.a = 255;
            let patch = concat_doc::commands::RunStyle {
                color: Some(opaque),
                ..Default::default()
            };
            self.style_words(&id, start, end, &patch);
            return;
        }
        let ids = self.edit_targets();
        if ids.is_empty() {
            return;
        }
        self.commit_targets = ids.clone();
        self.begin_echo();
        let colour = doc_view::from_slint(value);
        for id in ids {
            self.echo_edit(&id, |clip| {
                let Some(text) = doc_view::title_mut(clip) else {
                    return;
                };
                match field {
                    // The fill is the words' own colour; its strength is
                    // the title's opacity.
                    ClipTextField::Color => text.color = model::Color { a: 255, ..colour },
                    // A plate seen through entirely is no plate.
                    ClipTextField::Background => text.plate = (colour.a > 0).then_some(colour),
                    _ => {}
                }
            });
        }
    }

    /// One of a shape's colours from the Shape section: 0 the fill, 1 the
    /// blend's second colour, 2 the outline - a line's own colour - and 3
    /// the shadow. Each keeps its alpha.
    pub fn clip_shape_colour(&mut self, which: i32, value: slint::Color) {
        let ids = self.edit_targets();
        if ids.is_empty() {
            return;
        }
        self.commit_targets = ids.clone();
        self.begin_echo();
        let colour = doc_view::from_slint(value);
        for id in ids {
            self.echo_edit(&id, |clip| {
                let Some(shape) = doc_view::shape_mut(clip) else {
                    return;
                };
                match which {
                    0 => shape.fill = Some(colour),
                    1 => {
                        shape
                            .gradient
                            .get_or_insert(model::Gradient {
                                color: colour,
                                angle: 0.0,
                                radial: false,
                            })
                            .color = colour;
                    }
                    2 => shape.stroke = Some(colour),
                    3 => {
                        shape
                            .shadow
                            .get_or_insert(model::ShapeShadow {
                                color: colour,
                                angle: 90.0,
                                distance: 0.01,
                                blur: 0.02,
                            })
                            .color = colour;
                    }
                    _ => {}
                }
            });
        }
    }

    // ── styled words ──
    //
    // A title is one look, and over it some of its words can wear their
    // own: drag over them in the Text tab's box and the colour, B/I/U/S
    // and size go on those words alone, the way After Effects recolours
    // a dragged-over word. They are runs on the title's style, kept
    // with the words as they are typed.

    /// The text box's selection, from the box: where its anchor and its
    /// cursor are, as bytes into its words. A selection with nothing in it
    /// - a caret - styles the whole title again.
    pub fn select_words(&mut self, anchor: i32, cursor: i32) {
        let Some(id) = self.sole_selection() else {
            self.words = None;
            return;
        };
        let Some(content) = self
            .clip(&id)
            .and_then(doc_view::title)
            .map(|text| text.content.clone())
        else {
            self.words = None;
            return;
        };
        let (anchor, cursor) = (char_at(&content, anchor), char_at(&content, cursor));
        let (start, end) = (anchor.min(cursor), anchor.max(cursor));
        self.words = (start < end).then_some((id, start, end));
    }

    /// The selected words the styling controls are aimed at, while there
    /// are some on the title still selected alone: (clip, start, end) in
    /// characters, clamped to its words.
    pub(super) fn styled_words(&self) -> Option<(String, usize, usize)> {
        let (id, start, end) = self.words.as_ref()?;
        if self.sole_selection().as_deref() != Some(id.as_str()) {
            return None;
        }
        let text = doc_view::title(self.clip(id)?)?;
        let count = doc_view::char_count(text);
        let (start, end) = ((*start).min(count), (*end).min(count));
        (start < end).then(|| (id.clone(), start, end))
    }

    /// What a typography control means for some words: the override it
    /// lays on them, or none for a control that is the whole title's -
    /// its outline, its box, its alignment. A size is kept relative to the
    /// title's, so the words stay bigger by as much when the title grows.
    pub(super) fn word_patch(
        &self,
        id: &str,
        field: ClipField,
        value: f64,
    ) -> Option<concat_doc::commands::RunStyle> {
        let mut patch = concat_doc::commands::RunStyle::default();
        match field {
            ClipField::FontSize => {
                let size = doc_view::title(self.clip(id)?)?.font_size.max(0.005);
                patch.font_scale = Some(value.clamp(0.01, 0.5) / size);
            }
            ClipField::FontWeight => patch.font_weight = Some(value.clamp(100.0, 900.0)),
            ClipField::Italic => patch.italic = Some(value != 0.0),
            ClipField::Underline => patch.underline = Some(value != 0.0),
            ClipField::Strikethrough => patch.strikethrough = Some(value != 0.0),
            _ => return None,
        }
        Some(patch)
    }

    /// Lays `patch` over the characters `start..end` of a title, on the
    /// echo, for the inspector's commit to land as one step.
    pub(super) fn style_words(
        &mut self,
        id: &str,
        start: usize,
        end: usize,
        patch: &concat_doc::commands::RunStyle,
    ) {
        self.commit_targets = vec![id.to_owned()];
        self.begin_echo();
        self.echo_edit(id, |clip| {
            if let Some(text) = doc_view::title_mut(clip) {
                text.runs =
                    doc_view::restyle_runs(&text.runs, start as u32, end as u32, Some(patch));
            }
        });
    }

    /// The selected words back in the title's own look.
    pub fn reset_words(&mut self) {
        let Some((id, start, end)) = self.styled_words() else {
            return;
        };
        self.commit_targets = vec![id.clone()];
        self.begin_echo();
        self.echo_edit(&id, |clip| {
            if let Some(text) = doc_view::title_mut(clip) {
                text.runs = doc_view::restyle_runs(&text.runs, start as u32, end as u32, None);
            }
        });
        self.clip_commit();
    }

    /// The selected title's look becomes the one new titles start from,
    /// and the one generated captions are set in: its family, weight,
    /// colours, stroke, shadow and background, never its words. Kept in
    /// the preferences, so it outlives the project.
    /// https://github.com/jub0t/Concat/issues/224
    pub fn use_title_style_for_new(&mut self) {
        let Some(mut style) = self
            .edit_targets()
            .first()
            .and_then(|id| self.clip(id))
            .and_then(doc_view::title)
            .cloned()
        else {
            return;
        };
        // The words are this title's own, and so are the looks of some of
        // them: a run says nothing about another title's words.
        style.content.clear();
        style.runs.clear();
        self.prefs.title_look = Some(crate::prefs::TitleLook::from_title(&style));
        self.prefs.save(&self.host.dirs);
        self.paint_text_cards();
        self.notify(&t("textPanel.newTitlesUseThisStyle"), false);
    }

    /// Gives the selected caption's style to every caption on its lane, and
    /// to those laid on it later, as one step to undo. Only the style: each
    /// stays where it is and keeps its words.
    pub fn style_all_captions(&mut self) {
        self.flush_commit();
        let found = self.sole_selection().and_then(|id| {
            let doc = self.committed();
            let item = doc_view::item_by(doc, &id)?;
            if !doc.is_caption(item) || self.lane_locked(item.lane) {
                return None;
            }
            let held = doc_view::lane(doc, item.lane)?.captions.as_ref()?;
            let look = model::CaptionLook::of(doc_view::title(item)?, held.offset_y);
            Some((item.lane, look))
        });
        let Some((lane, look)) = found else {
            return;
        };
        self.apply(Command::SetCaptionLook {
            lane,
            look: Some(look),
        });
    }

    /// The inspector's gesture is over: what differs between the echo and
    /// the session becomes commands, as one batch.
    /// An inspector control changed something on the echo and wants it
    /// committed. Held, not applied: a knob commits on every move, and the
    /// command, the mix and the publish happen once the moves pause. The
    /// monitor follows the echo in the meantime.
    pub fn clip_commit(&mut self) {
        self.commit_pending = true;
        self.request_preview();
        self.commit_timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(120),
            || {
                crate::host::Shell::with(|shell, app| {
                    shell.studio.borrow_mut().flush_commit();
                    shell.studio.borrow().publish(&app, &shell.models);
                });
            },
        );
    }

    /// Lands the held commit now, if there is one. Called before anything
    /// that would drop the echo it lives on - a command from elsewhere, an
    /// undo, a gesture on the lanes or the stage.
    pub fn flush_commit(&mut self) {
        if !self.commit_pending {
            return;
        }
        self.commit_pending = false;
        self.commit_timer.stop();
        self.commit_now();
    }

    pub(super) fn commit_now(&mut self) {
        // The clips the echo was written for, whatever is selected now; see
        // `commit_targets`. The selection is the fallback for a commit asked
        // for with nothing written, which has nothing to land anyway.
        let mut ids = std::mem::take(&mut self.commit_targets);
        if ids.is_empty() {
            ids = self.sole_selection().into_iter().collect();
        }
        let Some(echo) = self.echo.take() else {
            return;
        };
        let mut commands = Vec::new();
        for id in &ids {
            let Some(item) = doc_view::parse::<ItemId>(id) else {
                continue;
            };
            let (Some(after), Some(before)) = (
                doc_view::item(&echo, item),
                doc_view::item(self.committed(), item),
            ) else {
                continue;
            };
            commands.extend(clip_edit_commands(
                item,
                before,
                after,
                self.prefs.magnetic(),
            ));
        }
        if commands.is_empty() {
            return;
        }
        // Every caption of a caption lane restyled or moved alike: the
        // lane's look follows, so captions laid on it later take this one.
        if let Some(first) = ids.first()
            && let Some(after) = doc_view::item_by(&echo, first)
            && let Some(lane) = doc_view::lane(self.committed(), after.lane)
            && let Some(look) = lane.captions.as_ref()
            && let Some(next) = lane_look_after(&echo, after.lane, &ids, look)
        {
            commands.push(Command::SetCaptionLook {
                lane: after.lane,
                look: Some(next),
            });
        }
        // One undo step per gesture, not per pointer move: a commit that
        // changes the same things on the same clips as the last, within a
        // moment of it, folds into the last one's step. The editor does the
        // folding; this decides when a pause is long enough to be a new
        // gesture on the same knob.
        let key = format!("{}:{}", ids.join("+"), commit_key(&commands));
        let now = std::time::Instant::now();
        self.continue_gesture(&key, now);
        let command = match commands.len() {
            1 => commands.remove(0),
            _ => Command::Batch { commands },
        };
        self.apply_within(&key, command);
        self.last_commit = Some((key, now));
    }
}

/// A caption lane's look after an edit to the clips `ids`, as `echo` has
/// them, when the edit gives it a new one.
///
/// The lane follows only an edit to every caption on it that leaves them
/// all in one style: some of them restyled or moved are theirs alone, and
/// applying one's look to captions that differ would take their own from
/// them. A title of its own on the lane is no part of it. The lane's place
/// is where the captions sit when they all sit at one height;
/// with any of them apart, or riding keys, the lane keeps the place it
/// had, and applying the look moves none of them.
pub(super) fn lane_look_after(
    echo: &model::Model,
    lane: model::LaneId,
    ids: &[String],
    look: &model::CaptionLook,
) -> Option<model::CaptionLook> {
    let captions: Vec<(String, &Item)> = doc_view::on_lane(echo, lane)
        .filter(|(_, item)| echo.is_caption(item))
        .map(|(id, item)| (id.to_string(), item))
        .collect();
    if !captions.iter().all(|(id, _)| ids.contains(id)) {
        return None;
    }
    let (_, first) = captions.first()?;
    let style = doc_view::title(first)?;
    let worn = model::CaptionLook::of(style, look.offset_y);
    let alike = captions.iter().all(|(_, caption)| {
        doc_view::title(caption)
            .is_some_and(|title| model::CaptionLook::of(title, look.offset_y) == worn)
    });
    if !alike {
        return None;
    }
    let height = &first.picture.offset_y;
    let together = captions.iter().all(|(_, caption)| {
        let own = &caption.picture.offset_y;
        own.keys.is_empty() && own.value == height.value
    });
    let next = model::CaptionLook::of(
        style,
        if together {
            height.value
        } else {
            look.offset_y
        },
    );
    (next != *look).then_some(next)
}

#[cfg(test)]
mod tests {
    use concat_doc::commands::{Command, Cue, ItemPatch};
    use concat_doc::model::{CaptionLook, Color, ItemId, LaneId, TimedWord, Title};

    use super::{clip_edit_commands, lane_look_after};
    use crate::doc_view::{self, bench::Bench, dur, tick};

    /// Two captions on a lane, with a title typed by hand beside them.
    fn captioned() -> (Bench, LaneId, [ItemId; 2], ItemId) {
        let mut bench = Bench::new();
        let cue = |at: f64| Cue {
            start: tick(at),
            len: concat_doc::TickLen::new(dur(1.0).get()).expect("a length"),
            words: "said".into(),
            times: Vec::new(),
            heard: None,
        };
        bench.apply(&Command::PlaceCaptions {
            cues: vec![cue(0.0), cue(2.0)],
            look: CaptionLook::default(),
            lane: None,
        });
        let lane = doc_view::lanes(bench.doc())
            .into_iter()
            .find(|lane| {
                doc_view::lane(bench.doc(), *lane).is_some_and(|lane| lane.captions.is_some())
            })
            .expect("a caption lane");
        let captions: Vec<ItemId> = doc_view::on_lane(bench.doc(), lane)
            .map(|(id, _)| id)
            .collect();
        bench.apply(&Command::AddTextClip {
            start: tick(5.0),
            len: None,
            lane: Some(lane),
            above: false,
            offset_y: None,
            title: None,
        });
        let typed = doc_view::on_lane(bench.doc(), lane)
            .map(|(id, _)| id)
            .find(|id| !captions.contains(id))
            .expect("the title");
        (bench, lane, [captions[0], captions[1]], typed)
    }

    fn paint(bench: &mut Bench, item: ItemId, color: Color) {
        let title = doc_view::title(doc_view::item(bench.doc(), item).expect("there"))
            .expect("a title")
            .clone();
        bench.apply(&Command::UpdateClip {
            item,
            patch: ItemPatch {
                title: Some(Title { color, ..title }),
                ..ItemPatch::default()
            },
        });
    }

    /// The lane's look follows its captions only when they were all edited
    /// and all wear one style: it is what every caption is set in when it
    /// is applied, so following one of several takes the others' from them.
    /// https://github.com/jub0t/Concat/issues/1202
    #[test]
    fn a_lanes_look_follows_only_captions_that_match() {
        let (mut bench, lane, [a, b], typed) = captioned();
        let look = CaptionLook::default();
        let (both, red) = ([a.to_string(), b.to_string()], Color::rgb(255, 0, 0));
        let after = |bench: &Bench, ids: &[String]| lane_look_after(bench.doc(), lane, ids, &look);

        paint(&mut bench, typed, Color::rgb(0, 0, 255));
        assert_eq!(after(&bench, &[typed.to_string()]), None, "no caption");
        paint(&mut bench, a, red);
        assert_eq!(after(&bench, &[a.to_string()]), None, "one of two");
        assert_eq!(after(&bench, &both), None, "two that differ");
        paint(&mut bench, b, red);
        let next = after(&bench, &both).expect("both in one style");
        assert_eq!(next.title.color, red);
    }

    /// Captions made from speech, moved together, stay where they were put:
    /// all of them or some, to one height or each by as much. Their timed
    /// words once told the lane's look apart from their own, and the lane
    /// put every one of them back.
    /// https://github.com/jub0t/Concat/issues/1120
    #[test]
    fn captions_moved_together_stay_where_they_are_put() {
        let mut bench = Bench::new();
        let cue = |at: f64| Cue {
            start: tick(at),
            len: concat_doc::TickLen::new(dur(1.0).get()).expect("a length"),
            words: "said".into(),
            times: vec![TimedWord {
                start: 0.0,
                end: 0.4,
                from: 0,
                to: 4,
                ..TimedWord::default()
            }],
            heard: None,
        };
        let look = CaptionLook {
            offset_y: 0.35,
            ..CaptionLook::default()
        };
        bench.apply(&Command::PlaceCaptions {
            cues: vec![cue(0.0), cue(2.0), cue(4.0)],
            look,
            lane: None,
        });
        let lane = doc_view::lanes(bench.doc())
            .into_iter()
            .find(|lane| {
                doc_view::lane(bench.doc(), *lane).is_some_and(|lane| lane.captions.is_some())
            })
            .expect("a caption lane");
        let on: Vec<ItemId> = doc_view::on_lane(bench.doc(), lane)
            .map(|(id, _)| id)
            .collect();
        let heights = |bench: &Bench| -> Vec<f64> {
            on.iter()
                .map(|id| {
                    let item = doc_view::item(bench.doc(), *id).expect("there");
                    item.picture.offset_y.value
                })
                .collect()
        };
        // What `commit_now` lands for captions an echo has moved.
        let land = |bench: &mut Bench, moved: &[(ItemId, f64)]| {
            let mut echo = Bench {
                document: bench.document.clone(),
            };
            for (item, offset_y) in moved {
                echo.apply(&Command::SetClipTransform {
                    item: *item,
                    scale: None,
                    offset_x: None,
                    offset_y: Some(*offset_y),
                    rotation: None,
                    stretch_x: None,
                    stretch_y: None,
                });
            }
            let ids: Vec<String> = moved.iter().map(|(id, _)| id.to_string()).collect();
            let mut commands: Vec<Command> = moved
                .iter()
                .flat_map(|(id, _)| {
                    let before = doc_view::item(bench.doc(), *id).expect("there");
                    let after = doc_view::item(echo.doc(), *id).expect("there");
                    clip_edit_commands(*id, before, after, true)
                })
                .collect();
            let held = doc_view::lane(bench.doc(), lane)
                .and_then(|lane| lane.captions.clone())
                .expect("a look");
            if let Some(next) = lane_look_after(echo.doc(), lane, &ids, &held) {
                commands.push(Command::SetCaptionLook {
                    lane,
                    look: Some(next),
                });
            }
            bench.apply(&Command::Batch { commands });
        };

        assert_eq!(heights(&bench), [0.35, 0.35, 0.35]);
        land(&mut bench, &[(on[0], -0.2), (on[1], -0.2), (on[2], -0.2)]);
        assert_eq!(heights(&bench), [-0.2, -0.2, -0.2], "all, to one height");
        land(&mut bench, &[(on[0], 0.1), (on[1], 0.1)]);
        assert_eq!(heights(&bench), [0.1, 0.1, -0.2], "two of three");
        land(&mut bench, &[(on[0], 0.2), (on[1], 0.2), (on[2], -0.1)]);
        assert_eq!(heights(&bench), [0.2, 0.2, -0.1], "each by as much");
    }
}
