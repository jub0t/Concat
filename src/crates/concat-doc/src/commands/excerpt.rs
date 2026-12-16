// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A stretch of a timeline made a timeline of its own: the good minute of
//! an hour as a short, the whole of it as another version to try things on.
//!
//! The original is not touched. Everything playing in the stretch is
//! copied onto lanes like its own, cut to the stretch, with what was tied
//! still tied: a detached sound to its picture, a caption to the clip it
//! was heard in. In a frame of another shape, a picture that filled the old
//! frame by being placed in it fills the new one; what somebody placed by
//! hand stays as they placed it.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use crate::id::TypedId;
use crate::model::{CaptionLook, Content, Entry, Frame, Item, ItemId, SequenceId, Take, Title};
use crate::time::{Tick, TickDur};

use super::place::{Stack, lanes};
use super::{CommandError, Cue, Ed, Framing, refuse};

impl Ed<'_> {
    /// `excerptTimeline`.
    pub(crate) fn excerpt(
        &mut self,
        sequence: SequenceId,
        span: Option<(Tick, Tick)>,
        name: &str,
        size: Option<(NonZeroU32, NonZeroU32)>,
        captions: Option<&(Vec<Cue>, CaptionLook)>,
    ) -> Result<(), CommandError> {
        let Some(original) = self.d.sequences.get(sequence).cloned() else {
            return refuse("That timeline is not there any more.");
        };
        let sources = lanes(self.d, sequence);
        let end = sources
            .iter()
            .flat_map(|lane| self.d.items.index().on_lane(*lane))
            .map(|(_, _, end)| end)
            .max()
            .unwrap_or(Tick::ZERO);
        let (from, to) = span.unwrap_or((Tick::ZERO, end));
        let (from, to) = (from.max(Tick::ZERO), to.min(end));
        if from >= to && span.is_some() {
            return refuse("There is nothing in that stretch of the timeline.");
        }

        let mut copy = (*original).clone();
        copy.residual.derived = None;
        if !name.trim().is_empty() {
            copy.name = name.trim().to_owned();
        }
        let reshaped = size.is_some_and(|(width, height)| {
            let frame = &original.frame;
            let was = u64::from(frame.width.get()) * u64::from(height.get());
            was != u64::from(frame.height.get()) * u64::from(width.get())
        });
        if let Some((width, height)) = size {
            (copy.frame.width, copy.frame.height) = (width, height);
        }
        let smaller = short_side(&copy.frame) / short_side(&original.frame);
        let narrower = reshaped && wide(&copy.frame) < wide(&original.frame);
        copy.markers.clear();
        for entry in &original.markers {
            if let Some(marker) = entry.known()
                && (from..=to).contains(&marker.at)
            {
                let mut marker = marker.clone();
                marker.id = self.mint()?;
                marker.at = Tick::ZERO + (marker.at - from);
                marker.residual.derived = None;
                copy.markers.push(Entry::Known(marker));
            }
        }
        let new: SequenceId = self.mint()?;
        self.d.sequences.insert(new, copy)?;

        let mut copies: BTreeMap<ItemId, ItemId> = BTreeMap::new();
        for source in sources {
            let lane = self.new_lane(new, Stack::Top)?;
            if let Some(was) = self.d.lanes.get(source).cloned() {
                self.d.lanes.update(lane, |lane| {
                    lane.visible = was.visible;
                    lane.muted = was.muted;
                    lane.captions.clone_from(&was.captions);
                    if let Some(look) = lane.captions.as_mut()
                        && reshaped
                    {
                        resize(&mut look.title, smaller, narrower);
                    }
                })?;
            }
            let there: Vec<ItemId> = self
                .d
                .items
                .index()
                .on_lane(source)
                .filter(|(_, start, end)| *start < to && *end > from)
                .map(|(id, _, _)| id)
                .collect();
            for id in there {
                let item = self.item(id)?;
                let mut piece = self.copy_of(&item)?;
                if !cut_to(&mut piece, from, to) {
                    continue;
                }
                piece.lane = lane;
                piece.start = Tick::ZERO + (piece.start - from);
                piece.link = None;
                match &mut piece.content {
                    Content::Title(title) if reshaped => resize(title, smaller, narrower),
                    Content::Shape(shape) if reshaped => {
                        shape.width *= smaller;
                        shape.height *= smaller;
                        shape.stroke_width *= smaller;
                        if let Some(shadow) = &mut shape.shadow {
                            shadow.distance *= smaller;
                            shadow.blur *= smaller;
                        }
                    }
                    _ => {}
                }
                copies.insert(id, self.insert_item(piece)?);
            }
        }
        // What was tied to what is tied the same way among the copies.
        for (was, now) in &copies {
            let item = self.item(*was)?;
            let link = item.link.clone().and_then(|mut link| {
                link.to = *copies.get(&link.to)?;
                Some(link)
            });
            let heard = item.heard.and_then(|mut heard| {
                heard.clip = *copies.get(&heard.clip)?;
                Some(heard)
            });
            if link.is_some() || heard.is_some() {
                self.update(*now, |item| {
                    item.link = link;
                    item.heard = heard;
                })?;
            }
        }
        if reshaped {
            for now in copies.values() {
                let item = self.item(*now)?;
                if as_placed(&item) {
                    self.frame_clip(*now, Framing::Fill, Tick::ZERO)?;
                }
            }
        }
        self.sweep_transitions(new)?;
        self.d.view.showing = Some(new);
        self.d.view.tabs.push(new);
        if let Some((cues, look)) = captions {
            let cues: Vec<Cue> = cues
                .iter()
                .filter_map(|cue| {
                    let start = cue.start.max(from);
                    let len = ((cue.start + cue.len).min(to) - start).to_len()?;
                    Some(Cue {
                        start: Tick::ZERO + (start - from),
                        len,
                        heard: cue.heard.and_then(|clip| copies.get(&clip).copied()),
                        ..cue.clone()
                    })
                })
                .collect();
            if !cues.is_empty() {
                self.place_captions(&cues, look, None)?;
            }
        }
        self.out.created = Some(new.any());
        Ok(())
    }
}

/// How much of a frame's height its short side is: what sizes given as
/// shares of the height are kept to when a frame changes shape.
fn short_side(frame: &Frame) -> f64 {
    let (width, height) = (f64::from(frame.width.get()), f64::from(frame.height.get()));
    width.min(height) / height
}

/// How wide a frame is for its height.
fn wide(frame: &Frame) -> f64 {
    f64::from(frame.width.get()) / f64::from(frame.height.get())
}

/// Sizes a title for a frame of another shape, as large against its short
/// side as it was; in a narrower one its lines wrap inside the frame.
fn resize(title: &mut Title, by: f64, narrower: bool) {
    for size in [
        &mut title.font_size,
        &mut title.tracking,
        &mut title.max_height,
        &mut title.stroke_width,
        &mut title.plate_padding_x,
        &mut title.plate_padding_y,
        &mut title.plate_radius,
    ] {
        *size *= by;
    }
    if narrower && title.max_width == 0.0 {
        title.max_width = 0.9;
    }
}

/// Cuts an item to `[from, to)` where it is, with what its beginning or its
/// end had going with the part that went. Whether any of it is left.
pub(super) fn cut_to(item: &mut Item, from: Tick, to: Tick) -> bool {
    let (start, end) = (item.start, item.start + item.len);
    let (low, high) = (start.max(from), end.min(to));
    let Some(len) = (high - low).to_len() else {
        return false;
    };
    if low > start {
        item.offset += low - start;
        item.sound.fade_in = TickDur::ZERO;
        item.picture.motion.enter = None;
    }
    if low > start || low == from {
        // Nothing is before it any more to come out of.
        item.cut_in = None;
    }
    if high < end {
        item.sound.fade_out = TickDur::ZERO;
        item.picture.motion.exit = None;
    }
    (item.start, item.len) = (low, len);
    let window = item.offset..item.offset + len;
    item.markers
        .retain(|m| m.known().is_none_or(|m| window.contains(&m.at)));
    true
}

/// Whether a picture is where placing its file put it: whole in the middle
/// of the frame, not moved, turned, sized or keyed by anybody.
fn as_placed(item: &Item) -> bool {
    let picture = &item.picture;
    let still = |number: &crate::model::Animated<f64>, value: f64| {
        number.keys.is_empty() && (number.value - value).abs() < 1e-6
    };
    matches!(&item.content, Content::Media(cut) if cut.take == Take::Whole)
        && still(&picture.offset_x, 0.0)
        && still(&picture.offset_y, 0.0)
        && still(&picture.scale, 1.0)
        && still(&picture.rotation, 0.0)
        && still(&picture.stretch_x, 1.0)
        && still(&picture.stretch_y, 1.0)
}
