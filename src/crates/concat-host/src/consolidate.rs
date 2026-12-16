// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Merging selected clips into one rendered clip, as the host plans it.
//!
//! The selection rule and the edit that puts the file in the clips' place
//! are the document's ([`consolidation`], [`Command::ConsolidateClips`]).
//! This holds what lies between them: what of the document a render of the
//! selection reads, the request that renders it, and whether the finished
//! file may still stand in for the clips once it is written.

use std::path::Path;
use std::sync::Arc;

use concat_doc::TICKS_PER_SECOND;
use concat_doc::commands::Command;
use concat_doc::commands::consolidation::consolidation;
use concat_doc::model::{
    Background, Content, Frame, Item, ItemId, LaneId, Media, MediaId, Model, SequenceId,
};
use concat_export::{ClipKind, ColorSpace, ExportClip, ExportRequest};
use concat_media::{ColorRange, RateMode, VideoCodec};

const NO_TIMELINE: &str = "There is no timeline open.";
const GONE: &str = "A selected clip no longer exists.";
const NO_MEDIA: &str = "A selected clip's media is missing.";
const CHANGED: &str = "The selected clips changed while merging. Please try again.";

/// A selection that may be merged, and everything of the document its
/// render reads: the timeline's frame and background, the clips, and the
/// bin's entries they draw from. Held as the document's own shared
/// snapshots, so taking one is cheap enough for every redraw of the window.
pub struct Consolidation {
    sequence: SequenceId,
    frame: Frame,
    background: Background,
    /// The clips, in timeline order.
    items: Vec<(ItemId, Arc<Item>)>,
    media: Vec<(MediaId, Arc<Media>)>,
}

impl Consolidation {
    /// The selection `ids` of the timeline showing, or the first reason it
    /// cannot be merged, in plain words.
    pub fn new(project: &Model, ids: &[ItemId]) -> Result<Self, String> {
        let sequence = project.view.showing.ok_or(NO_TIMELINE)?;
        let showing = project.sequences.get(sequence).ok_or(NO_TIMELINE)?;
        let ordered = consolidation(project, ids)?;
        let mut items = Vec::with_capacity(ordered.len());
        let mut media: Vec<(MediaId, Arc<Media>)> = Vec::new();
        // A clip's own file must be there; a copy or a background image
        // that is not is left out of the render, and so out of this.
        let mut read = |id: MediaId, required: bool| -> Result<(), String> {
            if media.iter().any(|(held, _)| *held == id) {
                return Ok(());
            }
            match project.media.get(id) {
                Some(file) => media.push((id, Arc::clone(file))),
                None if required => return Err(NO_MEDIA.to_owned()),
                None => {}
            }
            Ok(())
        };
        for id in ordered {
            let item = project.items.get(id).ok_or(GONE)?;
            if let Content::Media(cut) = &item.content {
                read(cut.media, true)?;
                if let Some(enhanced) = &cut.enhanced {
                    read(enhanced.copy, false)?;
                }
            }
            if let Some(image) = item.picture.background.as_ref().and_then(Background::media) {
                read(image, false)?;
            }
            items.push((id, Arc::clone(item)));
        }
        if let Some(image) = showing.background.media() {
            read(image, false)?;
        }
        Ok(Consolidation {
            sequence,
            frame: showing.frame.clone(),
            background: showing.background.clone(),
            items,
            media,
        })
    }

    /// The lane the clips are on, and the merged clip goes on.
    pub fn lane(&self) -> LaneId {
        self.items[0].1.lane
    }

    /// The clip that becomes the merged one: the earliest, whose id the
    /// merged clip keeps.
    pub fn kept(&self) -> ItemId {
        self.items[0].0
    }

    /// The edit that puts the rendered `file` in the clips' place, while
    /// what was rendered is still what the document holds and the
    /// selection would still be taken; otherwise why not.
    ///
    /// An edit anywhere the render did not read - another clip, another
    /// lane, the bin's other files - leaves the file good. One to a clip it
    /// drew, however small, to a file it read, to the timeline's frame or
    /// background, or another timeline brought to the front, does not: the
    /// file shows what is no longer there.
    pub fn replacement(&self, project: &Model, file: Media) -> Result<Command, String> {
        let showing = project
            .sequences
            .get(self.sequence)
            .filter(|_| project.view.showing == Some(self.sequence));
        let same_timeline = showing.is_some_and(|showing| {
            showing.frame == self.frame && showing.background == self.background
        });
        let same_items = self
            .items
            .iter()
            .all(|(id, item)| project.items.get(*id).is_some_and(|now| now == item));
        let same_media = self
            .media
            .iter()
            .all(|(id, file)| project.media.get(*id).is_some_and(|now| now == file));
        let ids: Vec<ItemId> = self.items.iter().map(|(id, _)| *id).collect();
        // What it drew is as it was, but what is around it may not be: a
        // picture laid beneath the span, or a transition on its edge, that
        // the opaque file would now cover or cut short.
        if !(same_timeline && same_items && same_media) || consolidation(project, &ids).is_err() {
            return Err(CHANGED.to_owned());
        }
        Ok(Command::ConsolidateClips { items: ids, file })
    }

    /// The render of the selection into `output`: the clips alone, as an
    /// export of the timeline draws them and on its frame, moved so the
    /// first starts at zero, the gaps between them kept as gaps. `folder`
    /// is the project's, where the clips' cutouts, movement and voices are
    /// found.
    ///
    /// The lane's hide and mute are left to the lane, live on the merged
    /// clip as they were on these, rather than baked into a file that would
    /// stay black or silent once the lane is shown or heard again. A clip's
    /// own mute is the clip's, and is drawn in.
    pub fn request(&self, project: &Model, folder: &Path, output: &Path) -> ExportRequest {
        let origin = self.items[0].1.start.display_seconds();
        let mut clips = Vec::with_capacity(self.items.len() + 1);
        // Item by item, so every clip flattened is paired with the item it
        // came from, however many the flattener makes of one.
        for (id, item) in &self.items {
            let only = [*id];
            let flattened =
                concat_export::flatten::clips_of(project, self.sequence, Some(&only), Some(folder));
            for mut clip in flattened {
                clip.start -= origin;
                clip.hidden = false;
                clip.muted = item.sound.muted;
                clips.push(clip);
            }
        }

        // The file is whole frames and the span need not be. It is drawn
        // on to the next frame, so it reaches the span's end wherever the
        // merged clip is moved to later, by a marker neither seen nor heard
        // on a lane above every clip. No clip or key is stretched for it.
        if let Some(padded) = self.padded_length() {
            let top = clips.iter().map(|clip| clip.track + 1).max().unwrap_or(0);
            clips.push(ExportClip {
                hidden: true,
                muted: true,
                volume: 0.0,
                has_audio: Some(false),
                ..ExportClip::blank(ClipKind::Layer, 0.0, padded, top)
            });
        }

        let color_space = ColorSpace::of(&self.frame.color);
        let hdr = color_space != ColorSpace::Sdr;
        let canvas = self.frame.canvas;
        ExportRequest {
            output: output.to_string_lossy().into_owned(),
            width: self.frame.width.get(),
            height: self.frame.height.get(),
            rate_num: i64::from(self.frame.rate.num()),
            rate_den: i64::from(self.frame.rate.den()),
            // The merged clip stands in for its pieces from here on and is
            // encoded again by every export: a quality nothing is lost at.
            crf: concat_media::KEEP_CRF,
            preset: "fast".to_owned(),
            codec: if hdr {
                VideoCodec::Hevc
            } else {
                VideoCodec::H264
            },
            ten_bit: hdr,
            rate_mode: RateMode::default(),
            bitrate_kbps: 0,
            color_range: ColorRange::default(),
            color_space,
            hdr,
            canvas: [canvas.r, canvas.g, canvas.b, canvas.a],
            clips,
            // Drawn from zero on the clock and the frame grid of where it
            // sits on the timeline; see `ExportRequest::effect_time_offset`.
            effect_time_offset: origin,
            resume: None,
        }
    }

    /// The span's length rounded up to whole frames of the timeline, in
    /// seconds, when it ends inside a frame. Counted in ticks, of which
    /// every rate a timeline runs at has a whole number a frame, so a span
    /// of whole frames is never taken for one a hair longer.
    fn padded_length(&self) -> Option<f64> {
        let from = self.items[0].1.start;
        let to = self
            .items
            .iter()
            .map(|(_, item)| item.start + item.len)
            .max()
            .unwrap_or(from);
        let ticks = i128::from((to - from).get());
        let num = i128::from(self.frame.rate.num());
        let den = i128::from(self.frame.rate.den());
        // Frames = ticks * num / (ticks a second * den).
        let (covered, per_frame) = (ticks * num, i128::from(TICKS_PER_SECOND) * den);
        if covered % per_frame == 0 {
            return None;
        }
        let frames = covered / per_frame + 1;
        Some((frames * den) as f64 / num as f64)
    }
}

#[cfg(test)]
mod tests {
    use concat_doc::commands::Command;
    use concat_doc::model::{Background, ItemId, LaneId, MediaId};

    use super::{CHANGED, Consolidation};
    use crate::test_doc::{Doc, at, video};

    fn place(doc: &mut Doc, media: MediaId, lane: LaneId, start: f64) -> ItemId {
        doc.item(Command::AddClip {
            media,
            lane,
            start: at(start),
            ripple: false,
        })
    }

    #[test]
    fn the_file_is_turned_away_when_what_it_was_drawn_against_changed() {
        let mut doc = Doc::new();
        let sequence = doc.model().view.showing.expect("a timeline");
        let lanes: Vec<LaneId> = doc
            .model()
            .lanes
            .index()
            .of(sequence)
            .map(|(lane, _)| lane)
            .collect();
        let second = doc.media(video("/second.mp4", 1.0));
        let ids = [
            place(&mut doc, second, lanes[1], 0.0),
            place(&mut doc, second, lanes[1], 1.0),
        ];
        let plan = Consolidation::new(doc.model(), &ids).expect("mergeable");
        let file = video("/project/media/merged-1/merged.mp4", 2.0);
        let before = doc.0.clone();

        // A picture laid beneath the span as it rendered, which the opaque
        // file would now hide.
        place(&mut doc, second, lanes[0], 0.5);
        let refused = plan.replacement(doc.model(), file.clone()).err();
        assert_eq!(refused.as_deref(), Some(CHANGED));

        // What fills the frame behind the clips, drawn into the file.
        doc.0 = before;
        doc.apply(Command::SetTimelineBackground {
            sequence,
            background: Background::Blur { amount: 0.5 },
        });
        let refused = plan.replacement(doc.model(), file).err();
        assert_eq!(refused.as_deref(), Some(CHANGED));
    }
}
