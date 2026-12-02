// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The bin, caption lanes, lanes and timelines.

use crate::id::TypedId;
use crate::model::{
    Background, CaptionLook, Content, Cover, Frame, Item, ItemId, LaneId, Media, MediaId,
    MediaKind, Sequence, SequenceId, Speed, Take, TimeMap,
};
use crate::time::{Tick, TickLen};

use super::place::{Stack, is_free, lanes, nearest_gap};
use super::speed::with_in_point;
use super::{CommandError, Cue, Ed, LaneFlag, MIN_LEN, first_line, refuse};

/// A caption look as a lane holds it: no words or runs of its own.
fn tidy_look(look: &CaptionLook) -> CaptionLook {
    let mut look = CaptionLook::of(&look.title, look.offset_y);
    if !look.offset_y.is_finite() {
        look.offset_y = 0.0;
    }
    look.offset_y = look.offset_y.clamp(-2.0, 2.0);
    look
}

impl Ed<'_> {
    /// A file into the bin, or the one already there at its path.
    pub(crate) fn add_media(&mut self, media: &Media) -> Result<MediaId, CommandError> {
        if !media.path.is_empty()
            && let Some((id, _)) = self.d.media.iter().find(|(_, m)| m.path == media.path)
        {
            return Ok(id);
        }
        let id: MediaId = self.mint()?;
        self.d.media.insert(id, media.clone())?;
        Ok(id)
    }

    /// `removeMedia`.
    pub(crate) fn remove_media(&mut self, media: MediaId) -> Result<(), CommandError> {
        if !self.d.media.contains(media) {
            return Ok(());
        }
        let users: Vec<ItemId> = self.d.items.index().using_media(media).collect();
        let sequences = self.sequences_of(&users);
        for id in users {
            let Some(item) = self.d.items.get(id).cloned() else {
                continue;
            };
            if matches!(&item.content, Content::Media(cut) if cut.media == media) {
                self.take_out(id)?;
                continue;
            }
            self.update(id, |item| {
                if let Content::Media(cut) = &mut item.content
                    && cut.enhanced.as_ref().is_some_and(|e| e.copy == media)
                {
                    cut.enhanced = None;
                }
                if item.picture.background.as_ref().and_then(Background::media) == Some(media) {
                    item.picture.background = None;
                }
            })?;
        }
        let behind: Vec<SequenceId> = self
            .d
            .sequences
            .iter()
            .filter(|(_, s)| s.background.media() == Some(media))
            .map(|(id, _)| id)
            .collect();
        for id in behind {
            self.d
                .sequences
                .update(id, |s| s.background = Background::None)?;
        }
        if matches!(self.d.cover, Some(Cover::Picture { media: cover }) if cover == media) {
            self.d.cover = None;
        }
        self.d.media.remove(media)?;
        for sequence in sequences {
            self.sweep_transitions(sequence)?;
        }
        Ok(())
    }

    /// `fillSlot`.
    pub(crate) fn fill_slot(&mut self, media: MediaId, file: &Media) -> Result<(), CommandError> {
        let Some(slot) = self.d.media.get(media).cloned() else {
            return Err(CommandError::Gone {
                what: "file",
                id: media.any(),
            });
        };
        if !slot.placeholder {
            return refuse("Only a template's slot can be filled.");
        }
        let mut new = file.clone();
        new.placeholder = false;
        self.d.media.replace(media, new)?;
        let users: Vec<ItemId> = self.d.items.index().using_media(media).collect();
        for id in users {
            let name = file.name.clone();
            self.update(id, |item| {
                let offset = item.offset;
                if let Content::Media(cut) = &mut item.content
                    && cut.media == media
                {
                    if let Some(time) = with_in_point(&cut.time, offset, Tick::ZERO) {
                        cut.time = time;
                    }
                    cut.stream = None;
                    cut.enhanced = None;
                    item.name = name;
                }
            })?;
        }
        Ok(())
    }

    /// `replaceMedia`: swaps an existing bin entry in place while keeping
    /// its id and keeping dependent clips, backgrounds, and cover valid.
    pub(crate) fn replace_media_entry(
        &mut self,
        media: MediaId,
        file: &Media,
    ) -> Result<(), CommandError> {
        let Some(existing) = self.d.media.get(media).cloned() else {
            return Err(CommandError::Gone {
                what: "file",
                id: media.any(),
            });
        };
        if existing.placeholder {
            return refuse("A template slot must be filled with fillSlot.");
        }

        let mut new = file.clone();
        new.placeholder = false;
        self.d.media.replace(media, new.clone())?;

        if new.kind != MediaKind::Image {
            if matches!(self.d.cover, Some(Cover::Picture { media: cover }) if cover == media) {
                self.d.cover = None;
            }
            let behind: Vec<SequenceId> = self
                .d
                .sequences
                .iter()
                .filter(|(_, s)| s.background.media() == Some(media))
                .map(|(id, _)| id)
                .collect();
            for id in behind {
                self.d
                    .sequences
                    .update(id, |s| s.background = Background::None)?;
            }
        }

        let users: Vec<ItemId> = self.d.items.index().using_media(media).collect();
        let sequences = self.sequences_of(&users);
        let mut changed_span = false;

        for id in users {
            let Some(item) = self.d.items.get(id).cloned() else {
                continue;
            };
            if let Content::Media(cut) = &item.content
                && cut.media == media
                && cut.take == Take::Sound
                && new.kind.can_sound() == Some(false)
            {
                self.take_out(id)?;
                changed_span = true;
                continue;
            }

            let new_kind = new.kind.clone();
            let new_len = new.length;
            let new_name = new.name.clone();
            let old_len = item.len;
            self.update(id, |item| {
                if new_kind != MediaKind::Image
                    && item.picture.background.as_ref().and_then(Background::media) == Some(media)
                {
                    item.picture.background = None;
                }
                let offset = item.offset;
                if let Content::Media(cut) = &mut item.content {
                    if cut.media == media {
                        cut.stream = None;
                        cut.enhanced = None;
                        let mut next_time = with_in_point(&cut.time, offset, Tick::ZERO)
                            .unwrap_or_else(|| cut.time.clone());

                        if new_kind != MediaKind::Image
                            && let Some(max_len) = new_len
                        {
                            let end_tick = offset + item.len;
                            let fits = next_time.source_of(offset).is_some_and(|a| a >= Tick::ZERO)
                                && next_time
                                    .source_of(end_tick)
                                    .is_some_and(|b| b >= Tick::ZERO && b <= Tick::ZERO + max_len);
                            if !fits {
                                match &next_time {
                                    TimeMap::Linear { speed, .. } if speed.display() > 0.0 => {
                                        let max_timeline =
                                            ((max_len.get() as f64) / speed.display()).floor()
                                                as i64;
                                        if let Some(clamped) = TickLen::new(max_timeline)
                                            && clamped >= MIN_LEN
                                        {
                                            item.len = item.len.min(clamped);
                                        } else {
                                            next_time = TimeMap::Linear {
                                                src_in: Tick::ZERO,
                                                speed: Speed::NORMAL,
                                            };
                                            item.len = item.len.min(max_len);
                                        }
                                    }
                                    _ => {
                                        next_time = TimeMap::Linear {
                                            src_in: Tick::ZERO,
                                            speed: Speed::NORMAL,
                                        };
                                        item.len = item.len.min(max_len);
                                    }
                                }
                            }
                        }

                        cut.time = next_time;
                        item.name = new_name;
                    } else if cut.enhanced.as_ref().is_some_and(|e| e.copy == media) {
                        cut.enhanced = None;
                    }
                }
            })?;
            if let Some(updated) = self.d.items.get(id)
                && updated.len != old_len
            {
                changed_span = true;
            }
        }

        if changed_span {
            for sequence in sequences {
                self.sweep_transitions(sequence)?;
            }
        }
        Ok(())
    }

    /// `placeCaptions`.
    pub(crate) fn place_captions(
        &mut self,
        cues: &[Cue],
        look: &CaptionLook,
        lane: Option<LaneId>,
    ) -> Result<(), CommandError> {
        let (lane, look) = match lane {
            Some(lane) => {
                let held = self
                    .d
                    .lanes
                    .get(lane)
                    .ok_or(CommandError::Gone {
                        what: "lane",
                        id: lane.any(),
                    })?
                    .captions
                    .clone();
                match held {
                    Some(look) => (lane, look),
                    None => {
                        let look = tidy_look(look);
                        let set = look.clone();
                        self.d.lanes.update(lane, |l| l.captions = Some(set))?;
                        (lane, look)
                    }
                }
            }
            // The top lane when nothing is on it and it is shown, so a
            // timeline with an empty lane up there does not grow another.
            None => {
                let sequence = self.showing()?;
                let empty_top = lanes(self.d, sequence).last().copied().filter(|lane| {
                    self.d.lanes.get(*lane).is_some_and(|l| l.visible)
                        && self.d.items.index().on_lane(*lane).next().is_none()
                });
                let lane = match empty_top {
                    Some(lane) => lane,
                    None => self.new_lane(sequence, Stack::Top)?,
                };
                let look = tidy_look(look);
                let set = look.clone();
                self.d.lanes.update(lane, |l| l.captions = Some(set))?;
                (lane, look)
            }
        };
        let mut cues: Vec<&Cue> = cues.iter().filter(|c| !c.words.trim().is_empty()).collect();
        cues.sort_by_key(|c| c.start);
        for (n, cue) in cues.iter().enumerate() {
            let start = cue.start.max(Tick::ZERO);
            let mut end = start + cue.len;
            if let Some(next) = cues.get(n + 1)
                && next.start > start
            {
                end = end.min(next.start);
            }
            let Some(len) = (end - start).to_len() else {
                continue;
            };
            let start = if is_free(self.d, lane, start, len, &[]) {
                start
            } else {
                nearest_gap(self.d, lane, start, len, &[])
            };
            let mut item = Item::new(
                lane,
                start,
                len,
                Content::Title(look.title_for(
                    cue.words.clone(),
                    Vec::new(),
                    crate::model::tidy_words(&cue.words, &cue.times),
                )),
            );
            item.name = first_line(&cue.words);
            item.picture.offset_y.value = look.offset_y;
            item.heard = cue
                .heard
                .and_then(|clip| super::heard::heard_at(self.d, clip, lane, start, len));
            self.insert_item(item)?;
        }
        self.out.created = Some(lane.any());
        Ok(())
    }

    /// `setCaptionLook`.
    pub(crate) fn set_caption_look(
        &mut self,
        lane: LaneId,
        look: Option<&CaptionLook>,
    ) -> Result<(), CommandError> {
        if !self.d.lanes.contains(lane) {
            return Ok(());
        }
        let look = look.map(tidy_look);
        // Where the lane's captions sat before, if it had a place for them.
        let was = self
            .d
            .lanes
            .get(lane)
            .and_then(|l| l.captions.as_ref())
            .map(|look| look.offset_y);
        self.d
            .lanes
            .update(lane, |l| l.captions.clone_from(&look))?;
        let Some(look) = look else {
            return Ok(());
        };
        // The captions go where the look puts them when that is a new
        // place. A restyle that leaves the lane's place alone leaves each
        // caption where it is, one moved apart from the rest included.
        let placed = was != Some(look.offset_y);
        let on: Vec<ItemId> = self
            .d
            .items
            .index()
            .on_lane(lane)
            .map(|(id, _, _)| id)
            .collect();
        for id in on {
            self.update(id, |item| {
                if let Content::Title(title) = &item.content {
                    let restyled = look.title_for(
                        title.content.clone(),
                        title.runs.clone(),
                        title.words.clone(),
                    );
                    item.content = Content::Title(restyled);
                    if placed {
                        item.picture.offset_y.value = look.offset_y;
                    }
                }
            })?;
        }
        Ok(())
    }

    /// `removeTrack`.
    pub(crate) fn remove_lane(&mut self, lane: LaneId) -> Result<(), CommandError> {
        let sequence = self.sequence_of(lane)?;
        if lanes(self.d, sequence).len() <= 1 {
            return refuse("A timeline keeps at least one lane.");
        }
        let on: Vec<ItemId> = self
            .d
            .items
            .index()
            .on_lane(lane)
            .map(|(id, _, _)| id)
            .collect();
        for id in on {
            self.take_out(id)?;
        }
        self.d.lanes.remove(lane)?;
        self.sweep_transitions(sequence)
    }

    /// `setTrackFlag`.
    pub(crate) fn set_lane_flag(
        &mut self,
        lane: LaneId,
        flag: LaneFlag,
        value: bool,
    ) -> Result<(), CommandError> {
        if !self.d.lanes.contains(lane) {
            return Ok(());
        }
        self.d.lanes.update(lane, |l| match flag {
            LaneFlag::Visible => l.visible = value,
            LaneFlag::Muted => l.muted = value,
        })?;
        Ok(())
    }

    /// `addTimeline`.
    pub(crate) fn add_timeline(&mut self) -> Result<(), CommandError> {
        let highest = self
            .d
            .sequences
            .iter()
            .filter_map(|(_, s)| s.name.strip_prefix("Timeline ")?.trim().parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        let frame = self
            .d
            .view
            .showing
            .and_then(|s| self.d.sequences.get(s))
            .map_or_else(Frame::hd, |s| s.frame.clone());
        let id: SequenceId = self.mint()?;
        let name = format!("Timeline {}", highest.saturating_add(1));
        self.d.sequences.insert(id, Sequence::new(name, frame))?;
        for _ in 0..4 {
            self.new_lane(id, Stack::Top)?;
        }
        self.d.view.showing = Some(id);
        self.d.view.tabs.push(id);
        self.out.created = Some(id.any());
        Ok(())
    }

    /// `removeTimeline`.
    pub(crate) fn remove_timeline(&mut self, sequence: SequenceId) -> Result<(), CommandError> {
        if !self.d.sequences.contains(sequence) {
            return Ok(());
        }
        if self.d.sequences.len() <= 1 {
            return refuse("A project keeps at least one timeline.");
        }
        if self.d.items.index().nesting(sequence).next().is_some() {
            return refuse("That timeline is placed inside another; take it out of there first.");
        }
        for lane in lanes(self.d, sequence) {
            let on: Vec<ItemId> = self
                .d
                .items
                .index()
                .on_lane(lane)
                .map(|(id, _, _)| id)
                .collect();
            for id in on {
                self.d.items.remove(id)?;
            }
            self.d.lanes.remove(lane)?;
        }
        self.d.sequences.remove(sequence)?;
        let tabs = &mut self.d.view.tabs;
        let place = tabs.iter().position(|t| *t == sequence);
        tabs.retain(|t| *t != sequence);
        if self.d.view.showing == Some(sequence) {
            let tabs = &self.d.view.tabs;
            let next = place
                .and_then(|at| {
                    tabs.get(at)
                        .or_else(|| at.checked_sub(1).and_then(|b| tabs.get(b)))
                })
                .or(tabs.first())
                .copied()
                .or_else(|| self.d.sequences.ids().next());
            self.d.view.showing = next;
        }
        Ok(())
    }

    /// `selectTimeline`.
    pub(crate) fn select_timeline(&mut self, sequence: SequenceId) -> Result<(), CommandError> {
        if !self.d.sequences.contains(sequence) {
            return Ok(());
        }
        self.d.view.showing = Some(sequence);
        if !self.d.view.tabs.contains(&sequence) {
            self.d.view.tabs.push(sequence);
        }
        Ok(())
    }

    /// `moveTimeline`.
    pub(crate) fn move_timeline(
        &mut self,
        sequence: SequenceId,
        index: usize,
    ) -> Result<(), CommandError> {
        let tabs = &mut self.d.view.tabs;
        let Some(at) = tabs.iter().position(|t| *t == sequence) else {
            return Ok(());
        };
        tabs.remove(at);
        let index = index.min(tabs.len());
        tabs.insert(index, sequence);
        Ok(())
    }
}
