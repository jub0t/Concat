// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The bin, caption lanes, lanes and timelines.

use crate::id::TypedId;
use crate::model::{
    Background, CaptionLook, Content, Cover, Folder, FolderId, Frame, Item, ItemId, LaneId, Media,
    MediaId, Sequence, SequenceId,
};
use crate::time::Tick;

use super::place::{Stack, is_free, lanes, nearest_gap};
use super::speed::with_in_point;
use super::{CommandError, Cue, Ed, LaneFlag, first_line, refuse};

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
        let mut media = media.clone();
        // One carried over from another project may name a folder of that
        // one's.
        media.folder = media.folder.filter(|f| self.d.folders.contains(*f));
        self.d.media.insert(id, media)?;
        Ok(id)
    }

    /// `AddMediaUnder`.
    pub(crate) fn add_media_under(
        &mut self,
        into: Option<FolderId>,
        files: &[(Vec<String>, Media)],
    ) -> Result<(), CommandError> {
        self.folder_there(into)?;
        for (under, media) in files {
            // Files the bin has already make no folders.
            if self.d.media.iter().any(|(_, m)| m.path == media.path) {
                continue;
            }
            let mut at = into;
            for name in under {
                let name = name.trim();
                if name.is_empty() {
                    continue;
                }
                let held = self
                    .d
                    .folders
                    .iter()
                    .find(|(_, f)| f.parent == at && f.name == name)
                    .map(|(id, _)| id);
                at = Some(match held {
                    Some(id) => id,
                    None => self.add_folder(name, at)?,
                });
            }
            let mut media = media.clone();
            media.folder = at;
            let id = self.add_media(&media)?;
            self.out.created = Some(id.any());
        }
        Ok(())
    }

    /// Refuses a folder that is not there.
    fn folder_there(&self, folder: Option<FolderId>) -> Result<(), CommandError> {
        match folder {
            Some(id) if !self.d.folders.contains(id) => Err(CommandError::Gone {
                what: "folder",
                id: id.any(),
            }),
            _ => Ok(()),
        }
    }

    /// A folder, with nothing in it.
    pub(crate) fn add_folder(
        &mut self,
        name: &str,
        parent: Option<FolderId>,
    ) -> Result<FolderId, CommandError> {
        self.folder_there(parent)?;
        let name = name.trim();
        if name.is_empty() {
            return refuse("A folder has to have a name.");
        }
        let id: FolderId = self.mint()?;
        self.d.folders.insert(
            id,
            Folder {
                name: name.to_owned(),
                parent,
                ..Folder::default()
            },
        )?;
        Ok(id)
    }

    /// `RenameFolder`.
    pub(crate) fn rename_folder(
        &mut self,
        folder: FolderId,
        name: &str,
    ) -> Result<(), CommandError> {
        self.folder_there(Some(folder))?;
        let name = name.trim();
        if name.is_empty() {
            return refuse("A folder has to have a name.");
        }
        self.d
            .folders
            .update(folder, |held| name.clone_into(&mut held.name))?;
        Ok(())
    }

    /// `RemoveFolder`: its files and folders go where it was.
    pub(crate) fn remove_folder(&mut self, folder: FolderId) -> Result<(), CommandError> {
        let Some(parent) = self.d.folders.get(folder).map(|held| held.parent) else {
            return Ok(());
        };
        let media: Vec<MediaId> = self
            .d
            .media
            .iter()
            .filter(|(_, held)| held.folder == Some(folder))
            .map(|(id, _)| id)
            .collect();
        let folders: Vec<FolderId> = self
            .d
            .folders
            .iter()
            .filter(|(_, held)| held.parent == Some(folder))
            .map(|(id, _)| id)
            .collect();
        self.move_to_folder(&media, &folders, parent)?;
        self.d.folders.remove(folder)?;
        Ok(())
    }

    /// `MoveToFolder`. What is not there any more, or is there already, is
    /// left as it is.
    pub(crate) fn move_to_folder(
        &mut self,
        media: &[MediaId],
        folders: &[FolderId],
        into: Option<FolderId>,
    ) -> Result<(), CommandError> {
        self.folder_there(into)?;
        let way = into.map(|into| self.d.way_to(into)).unwrap_or_default();
        if folders.iter().any(|folder| way.contains(folder)) {
            return refuse("A folder cannot go inside itself.");
        }
        for id in media {
            if self.d.media.get(*id).is_some_and(|m| m.folder != into) {
                self.d.media.update(*id, |m| m.folder = into)?;
            }
        }
        for id in folders {
            if self.d.folders.get(*id).is_some_and(|f| f.parent != into) {
                self.d.folders.update(*id, |f| f.parent = into)?;
            }
        }
        Ok(())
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
        new.folder = slot.folder;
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
                if let Content::Title(title) = &item.content
                    && !item.own_title
                {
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
