// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Empty space is a position on a lane, never an item in the document.

use std::ops::RangeInclusive;

use concat_doc::commands::ClipMove;
use concat_doc::model::{LaneId, Model};
use concat_doc::{Tick, TickDur};

#[derive(Clone, Copy)]
pub(super) struct Target {
    pub lane: LaneId,
    pub at: Tick,
    pub before: bool,
    pub after: bool,
    pub has_gap: bool,
}

impl Target {
    /// Resolve once on a right-click, not on every frame the menu is up.
    pub fn at(doc: &Model, lane: LaneId, at: Tick) -> Option<Self> {
        let mut edge = Tick::ZERO;
        let mut before = false;
        let mut after = false;
        let mut has_gap = false;
        for (_, start, end) in doc.items.index().on_lane(lane) {
            if start < edge || (start <= at && at < end) {
                return None;
            }
            has_gap |= start > edge;
            before |= end <= at;
            after |= start > at;
            edge = end;
        }
        (at >= Tick::ZERO && (before || after)).then_some(Self {
            lane,
            at,
            before,
            after,
            has_gap,
        })
    }

    /// Cut boundaries stay in original time. Each linked lane consumes the
    /// cuts in order, stopping at its own preceding clip when space runs out.
    pub fn moves(&self, doc: &Model, all: bool, linked: &[LaneId]) -> Vec<ClipMove> {
        let mut moves = Vec::new();
        let mut cuts = Vec::new();
        let mut edge = Tick::ZERO;
        let mut shift = TickDur::ZERO;
        for (item, start, end) in doc.items.index().on_lane(self.lane) {
            if start > edge && (all || (edge <= self.at && self.at < start)) {
                let gap = start - edge;
                shift = shift + gap;
                if !linked.is_empty() {
                    cuts.push((start, gap));
                }
            }
            if shift > TickDur::ZERO {
                moves.push(ClipMove {
                    item,
                    start: start - shift,
                    lane: None,
                });
            }
            edge = end;
        }
        for &lane in linked {
            let mut cuts = cuts.iter().peekable();
            let mut shift = TickDur::ZERO;
            let mut floor = Tick::ZERO;
            for (item, start, end) in doc.items.index().on_lane(lane) {
                while let Some(&(_, gap)) = cuts.next_if(|(at, _)| *at <= start) {
                    shift = shift + gap;
                }
                shift = shift.min(start - floor).max(TickDur::ZERO);
                if shift > TickDur::ZERO {
                    moves.push(ClipMove {
                        item,
                        start: start - shift,
                        lane: None,
                    });
                }
                floor = end - shift;
            }
        }
        moves
    }

    pub fn select(&self, doc: &Model, action: &str) -> Vec<String> {
        doc.items
            .index()
            .on_lane(self.lane)
            .filter(|&(_, start, end)| match action {
                "select-before" => end <= self.at,
                "select-after" => start > self.at,
                "select-track" => true,
                _ => false,
            })
            .map(|(id, _, _)| id.to_string())
            .collect()
    }
}

/// A caption follows its speaker even if it wasn't in the move list.
/// Check the effects on locked lanes and caption anchors before committing.
pub(super) fn conflicts(
    document: &concat_doc::Document<Model>,
    command: &concat_doc::commands::Command,
    locked: &[LaneId],
) -> bool {
    use concat_doc::commands::{self, Command};
    let Command::MoveClips { moves } = command else {
        return false;
    };
    if locked.is_empty()
        && !moves.iter().any(|step| {
            document
                .items
                .get(step.item)
                .is_some_and(|item| item.heard.is_some())
        })
    {
        return false;
    }
    let mut draft = document.begin(command.label(), concat_doc::Origin(0));
    if commands::apply(&mut draft, command).is_err() {
        // The regular command path will report the rejection.
        return false;
    }
    let changed = draft.changes().items;
    changed.replaced.iter().any(|edit| {
        locked.contains(&edit.old.lane)
            || locked.contains(&edit.new.lane)
            || (edit.old.heard.is_some() && edit.new.heard.is_none())
    }) || changed
        .added
        .iter()
        .chain(&changed.removed)
        .any(|(_, item)| locked.contains(&item.lane))
}

/// Rows count from the top, while selection order runs from the bottom.
/// Keep inclusive display-time comparisons, including a click on an edge.
pub(super) fn band(
    doc: &Model,
    lanes: &[LaneId],
    rows: RangeInclusive<i32>,
    times: RangeInclusive<f32>,
    locked: impl Fn(LaneId) -> bool,
) -> Vec<String> {
    let mut caught = Vec::new();
    for (index, &lane) in lanes.iter().enumerate() {
        let row = (lanes.len() - index - 1) as i32;
        if !rows.contains(&row) || locked(lane) {
            continue;
        }
        for (id, start, end) in doc.items.index().on_lane(lane) {
            if start.display_seconds() as f32 > *times.end() {
                break;
            }
            if end.display_seconds() as f32 >= *times.start() {
                caught.push(id.to_string());
            }
        }
    }
    caught
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_view::{bench::Bench, tick};
    use concat_doc::commands::Command;
    use concat_doc::model::MediaKind;

    #[test]
    fn a_gap_is_half_open_and_closes_without_changing_other_spaces() {
        let mut b = Bench::new();
        let lane = b.main_lane();
        let media = b.add_media("rush.mov", MediaKind::Video, 2.0);
        assert!(Target::at(b.doc(), lane, Tick::ZERO).is_none());
        let a = b.add_clip(media, lane, 1.0);
        let c = b.add_clip(media, lane, 5.0);
        let d = b.add_clip(media, lane, 9.0);
        assert!(Target::at(b.doc(), lane, tick(5.0)).is_none());
        assert!(Target::at(b.doc(), lane, tick(-1.0)).is_none());
        let gap = Target::at(b.doc(), lane, tick(3.0)).unwrap();
        assert!(gap.before && gap.after && gap.has_gap);
        assert_eq!(gap.select(b.doc(), "select-before"), [a.to_string()]);
        assert_eq!(
            gap.select(b.doc(), "select-after"),
            [c.to_string(), d.to_string()]
        );
        assert_eq!(gap.select(b.doc(), "select-track").len(), 3);
        let tail = Target::at(b.doc(), lane, tick(11.0)).unwrap();
        assert!(!tail.after && tail.moves(b.doc(), false, &[]).is_empty());
        let moves = gap.moves(b.doc(), false, &[]);
        assert_eq!(moves.len(), 2);
        b.apply(&Command::MoveClips { moves });
        let starts: Vec<_> = b
            .doc()
            .items
            .index()
            .on_lane(lane)
            .map(|(_, start, _)| start)
            .collect();
        assert_eq!(starts, [tick(1.0), tick(3.0), tick(7.0)]);
    }

    #[test]
    fn close_all_compacts_from_zero_and_stops_linked_clips_at_their_neighbours() {
        let mut b = Bench::new();
        let lane = b.main_lane();
        let peer = b.lane(0);
        let locked = b.lane(1);
        let media = b.add_media("clip.mov", MediaKind::Video, 2.0);
        for start in [1.0, 5.0, 9.0] {
            b.add_clip(media, lane, start);
        }
        for start in [0.0, 2.0, 5.0, 11.0] {
            b.add_clip(media, peer, start);
        }
        b.add_clip(media, locked, 9.0);
        let gap = Target::at(b.doc(), lane, Tick::ZERO).unwrap();
        assert!(!gap.before && gap.after);
        let moves = gap.moves(b.doc(), true, &[peer]);
        b.apply(&Command::MoveClips { moves });
        let starts = |lane| {
            b.doc()
                .items
                .index()
                .on_lane(lane)
                .map(|(_, s, _)| s)
                .collect::<Vec<_>>()
        };
        assert_eq!(starts(lane), [Tick::ZERO, tick(2.0), tick(4.0)]);
        assert_eq!(starts(peer), [Tick::ZERO, tick(2.0), tick(4.0), tick(8.0)]);
        assert_eq!(starts(locked), [tick(9.0)]);
        let tail = Target::at(b.doc(), lane, tick(6.0)).unwrap();
        assert!(!tail.has_gap);
        assert!(tail.moves(b.doc(), true, &[]).is_empty());
    }

    #[test]
    fn a_locked_caption_cannot_be_moved_indirectly_or_detached() {
        let mut b = Bench::new();
        let lane = b.main_lane();
        let file = b.add_media("voice.mov", MediaKind::Video, 4.0);
        let speaker = b.add_clip(file, lane, 3.0);
        b.apply(&Command::PlaceCaptions {
            cues: vec![concat_doc::commands::Cue {
                start: tick(4.0),
                len: crate::doc_view::len(1.0),
                words: "Hello".into(),
                times: Vec::new(),
                heard: Some(speaker),
            }],
            look: Default::default(),
            lane: None,
        });
        let caption = b.doc().items.index().heard_in(speaker).next().unwrap();
        let captions = b.doc().items.get(caption).unwrap().lane;
        let close = |lane| Command::MoveClips {
            moves: Target::at(b.doc(), lane, Tick::ZERO)
                .unwrap()
                .moves(b.doc(), true, &[]),
        };
        assert!(conflicts(&b.document, &close(lane), &[captions]));
        assert!(!conflicts(&b.document, &close(lane), &[]));
        assert!(conflicts(&b.document, &close(captions), &[]));
    }

    #[test]
    fn band_keeps_inclusive_edges_and_bottom_first_order() {
        let mut b = Bench::new();
        let low = b.main_lane();
        let high = b.lane(0);
        let media = b.add_media("clip.mov", MediaKind::Video, 1.0);
        let a = b.add_clip(media, low, 0.0);
        let c = b.add_clip(media, high, 1.0);
        b.add_clip(media, high, 4.0);
        let lanes = [low, high];
        assert_eq!(
            band(b.doc(), &lanes, 0..=1, 1.0..=1.0, |_| false),
            [a.to_string(), c.to_string()]
        );
        assert_eq!(
            band(b.doc(), &lanes, 0..=0, 0.0..=2.0, |_| false),
            [c.to_string()]
        );
        assert_eq!(
            band(b.doc(), &lanes, 0..=1, 0.0..=2.0, |lane| lane == high),
            [a.to_string()]
        );
    }
}
