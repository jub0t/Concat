// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The Text tab's look: a style worn whole or a part at a time, a look
//! dealt out of the styles' parts, and each part turned by hand. What a
//! part is and how two looks mix is `concat_host::look_parts`; this is the
//! panel's side of it.
//!
//! Every edit goes where the tab's others do - to the selected titles, or
//! to every caption of a lane - on the echo, and lands as one step to
//! undo: a press at once, a knob when it comes to rest.

use super::*;
use crate::ui::{
    Look, LookColour, LookField, LookFill, LookLayer, LookOutlineData, LookShadowData,
};
use concat_doc::model::{
    BlendStop, Color, PlateCut, TextBlend, TextDepth, TextOutline, TextShadow,
};
use concat_host::look_parts::{self as parts, Part};

/// How many of a look's colours the panel has room for.
const SWATCHES: usize = 6;
/// The most layers of one kind, and the most colours in a fill.
const LAYERS: usize = 6;
/// How far down its line a marker's stroke starts.
const MARKER_TOP: f64 = 0.55;

/// What the panel remembers that the document does not.
#[derive(Default)]
pub struct LookPanel {
    query: String,
    /// Which part of a style is taken: 0 is all of it, then `Part::ALL`.
    part: usize,
    /// How many looks have been dealt.
    dealt: u64,
    /// Styles to deal from were asked for, this launch.
    stocked: bool,
    /// A colour of the look being changed; see `look_recolour`.
    recolour: Option<Recolour>,
}

/// A colour dragged through another of the look's would become one with
/// it and take it along from there. So each move of the picker starts from
/// the titles as they were before the first.
struct Recolour {
    index: usize,
    palette: Vec<Color>,
    before: Vec<(String, Title)>,
    /// The first title as the last move left it. While it is still so,
    /// nothing else has happened to the look.
    after: Title,
}

impl LookPanel {
    fn part(&self) -> Option<Part> {
        self.part
            .checked_sub(1)
            .and_then(|index| Part::ALL.get(index).copied())
    }
}

impl Studio {
    /// The title the panel shows: the selected one, or a batch's first.
    fn look_shown(&self) -> Option<&Title> {
        self.edit_targets()
            .first()
            .and_then(|id| self.clip(id))
            .and_then(doc_view::title)
    }

    /// Changes the look of every title the panel stands for, on the echo.
    fn edit_look(&mut self, mut change: impl FnMut(&str, &mut Title)) {
        let ids = self.style_targets();
        if ids.is_empty() {
            return;
        }
        self.commit_targets = ids.clone();
        self.begin_echo();
        for id in ids {
            self.echo_edit(&id, |clip| {
                if let Some(title) = doc_view::title_mut(clip) {
                    change(&id, title);
                }
            });
        }
    }

    /// A press: a step of its own, there at once.
    fn look_press(&mut self, change: impl FnMut(&str, &mut Title)) {
        self.flush_commit();
        self.last_commit = None;
        self.edit_look(change);
        self.commit_now();
        self.last_commit = None;
        self.request_preview();
    }

    /// A knob's move, landed when it rests.
    fn look_turn(&mut self, change: impl FnMut(&str, &mut Title)) {
        self.edit_look(change);
        self.clip_commit();
    }

    /// The panel's search over the styles.
    pub fn look_search(&mut self, text: &str) {
        text.clone_into(&mut self.look_panel.query);
    }

    /// Which part of a style a press takes, as the panel lists them.
    pub fn look_part(&mut self, part: i32) {
        self.look_panel.part = usize::try_from(part).unwrap_or(0);
    }

    /// The selected titles in a style, or in the part of it asked for.
    pub fn look_wear(&mut self, id: &str) {
        let wanted = id.to_owned();
        if self.fetch_first(id, move |studio| studio.look_wear(&wanted)) {
            return;
        }
        let Some(preset) = self.text_presets.iter().find(|held| held.id == id) else {
            return;
        };
        let part = self.look_panel.part();
        let style = self.title_of_preset(preset);
        if matches!(part, None | Some(Part::Letters)) {
            // One of a style's own fonts goes where the app keeps them,
            // and on the project.
            if let Some((family, file)) = presets::install_font(&self.host.dirs, preset)
                && !self.installed_fonts.iter().any(|(held, _)| *held == family)
            {
                self.installed_fonts.push((family, file));
                self.invalidate_fonts();
            }
            self.flush_commit();
            self.ensure_font(&style.font_family);
        }
        self.look_press(|_, title| *title = parts::take(title, &style, part));
    }

    /// Deals the selected titles a look out of the styles' parts: one look,
    /// the same for all of them.
    pub fn look_shuffle(&mut self) {
        let Some(shown) = self.look_shown().cloned() else {
            return;
        };
        // A deal wants more than a style or two to deal from: the first one
        // on a new computer brings some.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos() as u64);
        if self.text_presets.len() < ENOUGH
            && !std::mem::replace(&mut self.look_panel.stocked, true)
            && self.fetch_some_styles(seed, Studio::look_shuffle)
        {
            return;
        }
        let part = self.look_panel.part();
        let looks: Vec<&Title> = self
            .text_presets
            .iter()
            .filter(|preset| part != Some(Part::Letters) || writes(preset, &shown.content))
            .map(|preset| &preset.style)
            .collect();
        self.look_panel.dealt += 1;
        let seed = seed.wrapping_add(self.look_panel.dealt);
        let dealt = parts::shuffle(&shown, &looks, part, seed);
        if part == Some(Part::Letters) {
            self.flush_commit();
            self.ensure_font(&dealt.font_family);
        }
        self.look_press(|_, title| *title = parts::take(title, &dealt, part));
    }

    /// Keeps the shown title's look among the styles, for any project.
    pub fn look_save(&mut self) {
        let Some(title) = self.look_shown().cloned() else {
            return;
        };
        match presets::save_style(&self.host.dirs, &title, |number| {
            tf("textPanel.styleNumber", &[&number])
        }) {
            Ok(()) => {
                self.reread_styles();
                self.notify(&t("textPanel.styleSaved"), false);
            }
            Err(error) => {
                log::warn!("text: a style was not saved: {error}");
                self.notify(&tf("textPanel.styleNotSaved", &[&error]), true);
            }
        }
    }

    /// Reads the styles again, away from the window's thread.
    fn reread_styles(&self) {
        let dirs = self.host.dirs.clone();
        std::thread::spawn(move || Self::reread_text_presets(&dirs));
    }

    /// Deletes a style the person saved.
    pub fn look_forget(&mut self, id: &str) {
        match presets::delete_style(&self.host.dirs, id) {
            Ok(()) => self.reread_styles(),
            Err(error) => log::warn!("text: the style {id} was not deleted: {error}"),
        }
    }

    /// Changes one of the look's colours everywhere it is.
    pub fn look_recolour(&mut self, index: i32, value: slint::Color) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let to = doc_view::from_slint(value);
        let ids = self.style_targets();
        let Some(shown) = self.look_shown().cloned() else {
            return;
        };
        let mut going = self.look_panel.recolour.take().filter(|going| {
            going.index == index
                && going.after == shown
                && going.before.iter().map(|(id, _)| id).eq(ids.iter())
        });
        let going = going.get_or_insert_with(|| Recolour {
            index,
            palette: parts::colours(&shown),
            before: ids
                .iter()
                .filter_map(|id| Some((id.clone(), doc_view::title(self.clip(id)?)?.clone())))
                .collect(),
            after: shown,
        });
        let Some(from) = going.palette.get(index).copied() else {
            return;
        };
        let before = &going.before;
        self.look_turn(|id, title| {
            if let Some((_, was)) = before.iter().find(|(held, _)| held == id) {
                title.clone_from(was);
                parts::recolour(title, from, to);
            }
        });
        if let Some(after) = self.look_shown().cloned() {
            self.look_panel.recolour = Some(Recolour {
                index,
                palette: std::mem::take(&mut going.palette),
                before: std::mem::take(&mut going.before),
                after,
            });
        }
    }

    /// What the letters are filled with.
    pub fn look_fill(&mut self, kind: LookFill) {
        self.look_press(|_, title| set_fill(title, kind));
    }

    /// How the background is cut: 0 a block, 1 by the line, 2 a marker.
    pub fn look_cut(&mut self, cut: i32) {
        self.look_press(|_, title| {
            on_cut(title, |plate| {
                plate.by_line = cut > 0;
                plate.top = if cut == 2 { MARKER_TOP } else { 0.0 };
            });
        });
    }

    /// One of the look's numbers.
    pub fn look_set(&mut self, field: LookField, index: i32, value: f32) {
        let index = usize::try_from(index).unwrap_or(0);
        let value = f64::from(value);
        if value.is_finite() {
            self.look_turn(|_, title| set_field(title, field, index, value));
        }
    }

    /// One of the look's colours, in the one place.
    pub fn look_colour(&mut self, which: LookColour, index: i32, value: slint::Color) {
        let index = usize::try_from(index).unwrap_or(0);
        let colour = doc_view::from_slint(value);
        self.look_turn(|_, title| set_colour(title, which, index, colour));
    }

    /// Adds a layer, or a colour to the fill.
    pub fn look_add(&mut self, layer: LookLayer) {
        self.look_press(|_, title| add(title, layer));
    }

    /// Takes one away.
    pub fn look_remove(&mut self, layer: LookLayer, index: i32) {
        let index = usize::try_from(index).unwrap_or(0);
        self.look_press(|_, title| remove(title, layer, index));
    }

    /// Moves a layer nearer the letters or further from them.
    pub fn look_move(&mut self, layer: LookLayer, index: i32, by: i32) {
        let (Ok(from), Ok(to)) = (usize::try_from(index), usize::try_from(index + by)) else {
            return;
        };
        self.look_press(|_, title| match layer {
            LookLayer::Outline => {
                let mut stack = parts::outlines(title);
                if from.max(to) < stack.len() {
                    stack.swap(from, to);
                    parts::set_outlines(title, &stack);
                }
            }
            LookLayer::Shadow => {
                let mut stack = parts::shadows(title);
                if from.max(to) < stack.len() {
                    stack.swap(from, to);
                    parts::set_shadows(title, &stack);
                }
            }
            _ => {}
        });
    }

    /// The shown title's look, part by part.
    pub(super) fn publish_look(&self, app: &App, models: &Models) {
        let Some(title) = self.look_shown() else {
            return;
        };
        let look = app.global::<Look>();
        let finish = title.finish.as_deref().cloned().unwrap_or_default();
        look.set_fill(fill_of(title));
        sync(
            &models.look_fill,
            fill_colours(title)
                .into_iter()
                .map(doc_view::to_slint)
                .collect(),
        );
        if let Some(blend) = &finish.blend {
            look.set_fill_angle(blend.angle.rem_euclid(360.0) as f32);
            look.set_fill_whole(blend.whole);
        }
        look.set_turn_words(finish.turn_words);
        sync(
            &models.look_outlines,
            parts::outlines(title)
                .into_iter()
                .map(|outline| LookOutlineData {
                    colour: doc_view::to_slint(outline.color),
                    width: outline.width as f32,
                })
                .collect(),
        );
        sync(
            &models.look_shadows,
            parts::shadows(title)
                .into_iter()
                .map(|shadow| LookShadowData {
                    colour: doc_view::to_slint(shadow.color),
                    angle: shadow.angle.rem_euclid(360.0) as f32,
                    distance: shadow.distance as f32,
                    blur: shadow.blur as f32,
                    spread: shadow.spread as f32,
                })
                .collect(),
        );
        look.set_deep(finish.depth.is_some());
        if let Some(depth) = finish.depth {
            look.set_depth_colour(doc_view::to_slint(depth.color));
            look.set_depth_angle(depth.angle.rem_euclid(360.0) as f32);
            look.set_depth_distance(depth.distance as f32);
        }
        let cut = finish.plate.unwrap_or_default();
        look.set_plate_cut(match (cut.top > 0.0, cut.by_line) {
            (true, _) => 2,
            (false, true) => 1,
            (false, false) => 0,
        });
        look.set_plate_slant(cut.slant as f32);
        look.set_plate_height((1.0 - cut.top) as f32);
        look.set_plate_edged(cut.edge.is_some());
        if let Some(edge) = cut.edge {
            look.set_plate_edge(doc_view::to_slint(edge));
            look.set_plate_edge_width(cut.edge_width as f32);
        }
        // While one is being changed the colours keep their places, though
        // it passes through another of them.
        let going = self.look_panel.recolour.as_ref();
        let palette = match going.filter(|going| going.after == *title) {
            Some(going) => {
                let from = going.palette.get(going.index).copied();
                let was = going.before.first().map(|(_, was)| was);
                let now = from
                    .zip(was)
                    .map(|(from, was)| changed_to(was, title, from));
                let mut palette = going.palette.clone();
                if let Some((held, now)) = palette.get_mut(going.index).zip(now) {
                    *held = now;
                }
                palette
            }
            None => parts::colours(title),
        };
        sync(
            &models.look_palette,
            palette
                .into_iter()
                .take(SWATCHES)
                .map(doc_view::to_slint)
                .collect(),
        );
    }

    /// The styles the panel offers: those its search finds that have the
    /// part being taken.
    pub(super) fn publish_look_cards(&self, app: &App, models: &Models) {
        let look = app.global::<Look>();
        look.set_part(self.look_panel.part as i32);
        look.set_query(self.look_panel.query.as_str().into());
        if self.look_shown().is_none() {
            return;
        }
        let query = self.look_panel.query.trim().to_lowercase();
        let part = self.look_panel.part();
        let cards = self
            .looks()
            .iter()
            .filter(|look| match look {
                text_shelf::Look::Here(preset) => part.is_none_or(|part| has(&preset.style, part)),
                // What one that is not here is made of is not known, but
                // that it has letters and a fill.
                text_shelf::Look::Away(..) => {
                    matches!(part, None | Some(Part::Letters | Part::Fill))
                }
            })
            .filter(|look| query.is_empty() || look.found_by(&query))
            .map(|look| self.text_card(look))
            .collect();
        sync(&models.look_cards, cards);
    }
}

/// How many styles make a deal worth having.
const ENOUGH: usize = 12;

/// What the colour `from` of `was` has become in `now`, two states of one
/// title that differ in it alone.
fn changed_to(was: &Title, now: &Title, from: Color) -> Color {
    let held = parts::places(was);
    let next = parts::places(now);
    held.iter()
        .zip(&next)
        .find(|(held, _)| (held.r, held.g, held.b) == (from.r, from.g, from.b))
        .map_or(from, |(_, next)| Color { a: 255, ..*next })
}

/// Whether a style has something of `part` to give.
fn has(style: &Title, part: Part) -> bool {
    match part {
        Part::Letters | Part::Fill => true,
        Part::Outlines => !parts::outlines(style).is_empty(),
        Part::Shadows => !parts::shadows(style).is_empty(),
        Part::Depth => style.finish.as_ref().is_some_and(|f| f.depth.is_some()),
        Part::Plate => style.plate.is_some(),
    }
}

/// Whether a style's face is one for the writing `words` are in, going by
/// the writing it shows itself in.
fn writes(preset: &TextPreset, words: &str) -> bool {
    let block = |c: char| c as u32 >> 8;
    match words.chars().find(|c| c.is_alphabetic() && block(*c) > 1) {
        Some(letter) => preset
            .style
            .content
            .chars()
            .any(|c| c.is_alphabetic() && block(c) == block(letter)),
        None => preset.language == "Latin",
    }
}

fn fill_of(title: &Title) -> LookFill {
    match title.finish.as_deref() {
        Some(finish) if finish.hollow => LookFill::Open,
        Some(finish) if !finish.turns.is_empty() => LookFill::Turns,
        Some(finish) if finish.blend.is_some() => LookFill::Blend,
        _ => LookFill::Colour,
    }
}

/// The colours of a fill that has more than one.
fn fill_colours(title: &Title) -> Vec<Color> {
    let finish = title.finish.as_deref();
    match (fill_of(title), finish) {
        (LookFill::Turns, Some(finish)) => finish.turns.clone(),
        (LookFill::Blend, Some(finish)) => finish
            .blend
            .iter()
            .flat_map(|blend| blend.stops.iter().map(|stop| stop.color))
            .collect(),
        _ => Vec::new(),
    }
}

/// Colours spread evenly along a blend.
fn spread(colours: &[Color]) -> Vec<BlendStop> {
    let last = colours.len().saturating_sub(1).max(1) as f64;
    colours
        .iter()
        .enumerate()
        .map(|(index, color)| BlendStop {
            at: index as f64 / last,
            color: *color,
        })
        .collect()
}

/// Another colour that goes with `colour`: gold beside a grey, or the hue
/// a third of the way round halfway mixed in.
fn beside(colour: Color) -> Color {
    let [r, g, b] = [colour.r, colour.g, colour.b].map(u16::from);
    if r.max(g).max(b) - r.min(g).min(b) < 40 {
        return Color::rgb(255, 201, 60);
    }
    let mix = |a: u16, b: u16| ((a + b) / 2 + 40).min(255) as u8;
    Color::rgb(mix(r, b), mix(g, r), mix(b, g))
}

/// Black by a light colour, white by a dark one.
fn against(colour: Color) -> Color {
    let light = u32::from(colour.r) * 3 + u32::from(colour.g) * 6 + u32::from(colour.b);
    if light > 1275 {
        Color::rgb(0, 0, 0)
    } else {
        Color::rgb(255, 255, 255)
    }
}

/// The colour a look is mostly seen in.
fn main_colour(title: &Title) -> Color {
    parts::colours(title)
        .first()
        .copied()
        .unwrap_or(title.color)
}

fn set_fill(title: &mut Title, kind: LookFill) {
    if kind == fill_of(title) {
        return;
    }
    let mut colours = fill_colours(title);
    if colours.is_empty() {
        colours.push(title.color);
    }
    let wanted = if kind == LookFill::Turns { 3 } else { 2 };
    while colours.len() < wanted {
        let next = beside(colours[colours.len() - 1]);
        colours.push(next);
    }
    if kind == LookFill::Colour {
        title.color = Color {
            a: 255,
            ..colours[0]
        };
    }
    let several = title.content.split_whitespace().count() > 1;
    parts::on_finish(title, |finish| {
        finish.hollow = kind == LookFill::Open;
        finish.blend = (kind == LookFill::Blend).then(|| TextBlend {
            stops: spread(&colours),
            angle: 90.0,
            whole: false,
        });
        finish.turns.clear();
        finish.turn_words = kind == LookFill::Turns && several;
        if kind == LookFill::Turns {
            finish.turns = colours;
        }
    });
    // Open letters are their outline, so they are given one.
    if kind == LookFill::Open && parts::outlines(title).is_empty() {
        let color = title.color;
        parts::set_outlines(title, &[TextOutline { color, width: 0.04 }]);
    }
}

/// Changes how the plate is cut, which is said only when it is.
fn on_cut(title: &mut Title, change: impl FnOnce(&mut PlateCut)) {
    parts::on_finish(title, |finish| {
        let mut cut = finish.plate.unwrap_or_default();
        change(&mut cut);
        finish.plate = (cut != PlateCut::default()).then_some(cut);
    });
}

fn set_field(title: &mut Title, field: LookField, index: usize, value: f64) {
    let long = value.clamp(0.0, 2.0);
    match field {
        LookField::FillAngle | LookField::FillWhole => parts::on_finish(title, |finish| {
            if let Some(blend) = &mut finish.blend {
                if field == LookField::FillAngle {
                    blend.angle = value;
                } else {
                    blend.whole = value != 0.0;
                }
            }
        }),
        LookField::TurnWords => {
            parts::on_finish(title, |finish| finish.turn_words = value != 0.0);
        }
        LookField::OutlineWidth => {
            let mut stack = parts::outlines(title);
            if let Some(layer) = stack.get_mut(index) {
                // One of no width would be no layer, and go from under the
                // hand that is dragging it.
                layer.width = long.max(0.005);
                parts::set_outlines(title, &stack);
            }
        }
        LookField::ShadowAngle
        | LookField::ShadowDistance
        | LookField::ShadowBlur
        | LookField::ShadowSpread => {
            let mut stack = parts::shadows(title);
            if let Some(layer) = stack.get_mut(index) {
                match field {
                    LookField::ShadowAngle => layer.angle = value,
                    LookField::ShadowDistance => layer.distance = long,
                    LookField::ShadowBlur => layer.blur = long,
                    _ => layer.spread = long,
                }
                parts::set_shadows(title, &stack);
            }
        }
        LookField::DepthAngle | LookField::DepthDistance => parts::on_finish(title, |finish| {
            if let Some(depth) = &mut finish.depth {
                if field == LookField::DepthAngle {
                    depth.angle = value;
                } else {
                    depth.distance = long;
                }
            }
        }),
        LookField::PlateSlant => on_cut(title, |cut| cut.slant = value.clamp(-2.0, 2.0)),
        // Never the whole line, which would be a plate a line and no
        // longer a marker.
        LookField::PlateHeight => on_cut(title, |cut| cut.top = (1.0 - value).clamp(0.01, 0.95)),
        LookField::PlateEdgeWidth => on_cut(title, |cut| cut.edge_width = long),
    }
}

fn set_colour(title: &mut Title, which: LookColour, index: usize, colour: Color) {
    let solid = Color { a: 255, ..colour };
    match which {
        LookColour::Fill => parts::on_finish(title, |finish| {
            if let Some(held) = finish.turns.get_mut(index) {
                *held = solid;
            } else if let Some(stop) = finish
                .blend
                .as_mut()
                .and_then(|blend| blend.stops.get_mut(index))
            {
                stop.color = solid;
            }
        }),
        LookColour::Outline => {
            let mut stack = parts::outlines(title);
            if let Some(layer) = stack.get_mut(index) {
                layer.color = colour;
                parts::set_outlines(title, &stack);
            }
        }
        LookColour::Shadow => {
            let mut stack = parts::shadows(title);
            if let Some(layer) = stack.get_mut(index) {
                layer.color = colour;
                parts::set_shadows(title, &stack);
            }
        }
        LookColour::Depth => parts::on_finish(title, |finish| {
            if let Some(depth) = &mut finish.depth {
                depth.color = solid;
            }
        }),
        LookColour::PlateEdge => on_cut(title, |cut| cut.edge = Some(colour)),
    }
}

/// A fill's colours, changed; its places are spread evenly again.
fn on_fill_colours(title: &mut Title, change: impl FnOnce(&mut Vec<Color>)) {
    let mut colours = fill_colours(title);
    if colours.is_empty() {
        return;
    }
    change(&mut colours);
    parts::on_finish(title, |finish| {
        if finish.turns.is_empty() {
            if let Some(blend) = &mut finish.blend {
                blend.stops = spread(&colours);
            }
        } else {
            finish.turns = colours;
        }
    });
}

fn add(title: &mut Title, layer: LookLayer) {
    match layer {
        LookLayer::FillColour => on_fill_colours(title, |colours| {
            if let Some(last) = colours.last().copied()
                && colours.len() < LAYERS
            {
                colours.push(beside(last));
            }
        }),
        LookLayer::Outline => {
            let mut stack = parts::outlines(title);
            if stack.len() < LAYERS {
                let (inside, width) = match stack.last() {
                    Some(last) => (last.color, 0.06),
                    None => (main_colour(title), 0.08),
                };
                stack.push(TextOutline {
                    color: against(inside),
                    width,
                });
                parts::set_outlines(title, &stack);
            }
        }
        LookLayer::Shadow | LookLayer::Glow => {
            let mut stack = parts::shadows(title);
            if stack.len() < LAYERS {
                let glow = layer == LookLayer::Glow;
                // Another of a kind goes a step past the last of it, so it
                // can be seen that it came.
                let last = stack
                    .iter()
                    .rev()
                    .find(|held| (held.distance <= 0.0) == glow);
                stack.push(match last {
                    Some(last) if glow => TextShadow {
                        blur: last.blur + 0.25,
                        ..*last
                    },
                    Some(last) => TextShadow {
                        distance: last.distance + 0.08,
                        ..*last
                    },
                    None if glow => TextShadow {
                        color: Color {
                            a: 204,
                            ..main_colour(title)
                        },
                        angle: 90.0,
                        distance: 0.0,
                        blur: 0.35,
                        spread: 0.03,
                    },
                    None => parts::PLAIN_SHADOW,
                });
                parts::set_shadows(title, &stack);
            }
        }
        LookLayer::Depth => {
            let shade = |channel: u8| (u16::from(channel) * 45 / 100) as u8;
            let main = main_colour(title);
            parts::on_finish(title, |finish| {
                finish.depth.get_or_insert(TextDepth {
                    color: Color::rgb(shade(main.r), shade(main.g), shade(main.b)),
                    angle: 45.0,
                    distance: 0.12,
                });
            });
        }
        LookLayer::PlateEdge => {
            let color = against(title.plate.unwrap_or(title.color));
            on_cut(title, |cut| {
                cut.edge = Some(color);
                cut.edge_width = 0.04;
            });
        }
    }
}

fn remove(title: &mut Title, layer: LookLayer, index: usize) {
    match layer {
        LookLayer::FillColour => on_fill_colours(title, |colours| {
            if index < colours.len() && colours.len() > 2 {
                colours.remove(index);
            }
        }),
        LookLayer::Outline => {
            let mut stack = parts::outlines(title);
            if index < stack.len() {
                stack.remove(index);
                parts::set_outlines(title, &stack);
            }
        }
        LookLayer::Shadow | LookLayer::Glow => {
            let mut stack = parts::shadows(title);
            if index < stack.len() {
                stack.remove(index);
                parts::set_shadows(title, &stack);
            }
        }
        LookLayer::Depth => parts::on_finish(title, |finish| finish.depth = None),
        LookLayer::PlateEdge => on_cut(title, |cut| {
            cut.edge = None;
            cut.edge_width = 0.0;
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title() -> Title {
        Title {
            content: "Two words".to_owned(),
            shadow: false,
            ..Title::default()
        }
    }

    #[test]
    fn a_layer_added_is_there_and_taken_away_leaves_the_title_as_it_was() {
        for layer in [
            LookLayer::Outline,
            LookLayer::Shadow,
            LookLayer::Glow,
            LookLayer::Depth,
            LookLayer::PlateEdge,
        ] {
            let mut worn = title();
            add(&mut worn, layer);
            assert_ne!(worn, title(), "{layer:?}");
            remove(&mut worn, layer, 0);
            // A stroke of no width keeps the colour it had.
            worn.stroke_color = title().stroke_color;
            assert_eq!(worn, title(), "{layer:?}");
        }
    }

    #[test]
    fn a_fill_keeps_its_colours_from_kind_to_kind() {
        let mut worn = title();
        set_fill(&mut worn, LookFill::Turns);
        let turns = fill_colours(&worn);
        assert_eq!(turns.len(), 3);
        set_fill(&mut worn, LookFill::Blend);
        assert_eq!(fill_colours(&worn), turns);
        add(&mut worn, LookLayer::FillColour);
        assert_eq!(fill_colours(&worn).len(), 4);
        remove(&mut worn, LookLayer::FillColour, 3);
        set_fill(&mut worn, LookFill::Colour);
        assert_eq!(worn, title());
        set_fill(&mut worn, LookFill::Open);
        assert_eq!(parts::outlines(&worn).len(), 1, "nothing to see without it");
    }

    #[test]
    fn a_layer_dragged_to_nothing_stays_under_the_hand() {
        let mut worn = title();
        add(&mut worn, LookLayer::Outline);
        set_field(&mut worn, LookField::OutlineWidth, 0, 0.0);
        assert_eq!(parts::outlines(&worn).len(), 1);
    }

    #[test]
    fn a_face_is_offered_to_the_writing_it_has() {
        let preset = |language: &str, words: &str| {
            let text = format!(
                "id = \"t.face\"\nname = \"Face\"\nlanguage = \"{language}\"\n\
                 [style]\ncontent = \"{words}\"\n"
            );
            presets::parse(&text, None).expect("it reads")
        };
        let (latin, japanese) = (preset("Latin", "Title"), preset("Japanese", "こんばんは"));
        assert!(writes(&latin, "Hello") && !writes(&japanese, "Hello"));
        assert!(writes(&japanese, "こんにちは") && !writes(&latin, "こんにちは"));
    }
}
