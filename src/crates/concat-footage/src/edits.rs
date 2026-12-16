// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! From what is known of a file to one edit of the timeline.

use concat_doc::commands::{Command, plays, shows};
use concat_doc::model::{Content, Item, ItemId, MediaCut, Model, SequenceId};
use concat_doc::{Rate, TICKS_PER_SECOND, Tick, TickDur};

/// A stretch of the timeline.
type Span = (Tick, Tick);

/// The cut of a file an item is, when it is one.
pub fn cut_of(item: &Item) -> Option<&MediaCut> {
    match &item.content {
        Content::Media(cut) => Some(cut),
        _ => None,
    }
}

/// The seconds of its file a clip shows.
pub fn window(item: &Item) -> Option<(f64, f64)> {
    shows(item).map(|(from, to)| (from.display_seconds(), to.display_seconds()))
}

/// What to cut out of one clip, in the seconds of its file.
#[derive(Clone, Debug, PartialEq)]
pub struct Cuts {
    /// The clip.
    pub clip: ItemId,
    /// What goes.
    pub source: Vec<(f64, f64)>,
}

/// A cut worked out against the timeline, ready to be made or shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// The clips it cuts.
    pub clips: Vec<ItemId>,
    /// What goes from the timeline, in order, apart.
    pub spans: Vec<(Tick, Tick)>,
}

impl Plan {
    /// How much shorter the edit will be.
    pub fn saved(&self) -> TickDur {
        self.spans
            .iter()
            .fold(TickDur::ZERO, |sum, (from, to)| sum + (*to - *from))
    }

    /// The edit. `None` when there is nothing to cut.
    pub fn command(self) -> Option<Command> {
        (!self.spans.is_empty()).then_some(Command::CutOut {
            items: self.clips,
            spans: self.spans,
        })
    }
}

/// Lays cuts in files onto the timeline.
///
/// - Where clips named play at once, only what every one of them loses
///   goes: one person's pause is the other's line.
/// - Something wholly inside a stretch - a sound effect dropped in a
///   pause, a title over it - keeps its stretch of the timeline: it was
///   put there on purpose.
/// - Each stretch is held to whole frames, inwards, so every piece starts
///   on a frame and no word loses one.
pub fn plan(model: &Model, cuts: &[Cuts]) -> Plan {
    let mut clips = Vec::new();
    let mut gone = Vec::new();
    let mut kept = Vec::new();
    let mut within: Option<SequenceId> = None;
    for cut in cuts {
        let Some(item) = model.items.get(cut.clip) else {
            continue;
        };
        let sequence = model.lanes.get(item.lane).map(|lane| lane.sequence);
        if within.is_some() && within != sequence {
            continue;
        }
        within = sequence;
        let Some(end) = item.end() else { continue };
        let mine = joined(
            cut.source
                .iter()
                .filter_map(|(from, to)| {
                    plays(
                        item,
                        Tick::from_display_seconds(*from)?,
                        Tick::from_display_seconds(*to)?,
                    )
                })
                .collect(),
        );
        kept.extend(without(vec![(item.start, end)], &mine));
        gone.extend(mine);
        clips.push(cut.clip);
    }
    let Some(sequence) = within else {
        return Plan {
            clips,
            spans: Vec::new(),
        };
    };
    let mut spans = without(joined(gone), &joined(kept));
    spans = without(spans.clone(), &inside(model, sequence, &clips, &spans));
    if let Some(rate) = model.sequences.get(sequence).map(|s| s.frame.rate) {
        spans = spans
            .into_iter()
            .filter_map(|span| on_frames(span, rate))
            .collect();
    }
    Plan { clips, spans }
}

/// What lies wholly inside one of `spans` and is none of `clips`, nor
/// follows one: captions heard in a clip and sound detached from it do.
fn inside(model: &Model, sequence: SequenceId, clips: &[ItemId], spans: &[Span]) -> Vec<Span> {
    let mut found = Vec::new();
    for (lane, _) in model.lanes.index().of(sequence) {
        for (from, to) in spans {
            for (id, start, end) in model.items.index().overlapping(lane, *from, *to) {
                let Some(item) = model.items.get(id) else {
                    continue;
                };
                let follows = clips.contains(&id)
                    || item.heard.is_some()
                    || item.is_transition()
                    || item
                        .link
                        .as_ref()
                        .is_some_and(|link| clips.contains(&link.to));
                if !follows && start >= *from && end <= *to {
                    found.push((start, end));
                }
            }
        }
    }
    joined(found)
}

/// The whole frames inside a stretch; `None` when it holds none.
fn on_frames((from, to): Span, rate: Rate) -> Option<Span> {
    let first = rate.frame_at(from)?;
    let first = if rate.frame_start(first)? < from {
        first + 1
    } else {
        first
    };
    let (from, to) = (
        rate.frame_start(first)?,
        rate.frame_start(rate.frame_at(to)?)?,
    );
    (from < to).then_some((from, to))
}

/// Stretches in order, those that touch made one.
fn joined(mut spans: Vec<Span>) -> Vec<Span> {
    spans.retain(|(from, to)| from < to);
    spans.sort();
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    for (from, to) in spans {
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

/// `spans` less `holes`, both in order and apart.
fn without(spans: Vec<Span>, holes: &[Span]) -> Vec<Span> {
    let mut out = Vec::new();
    for (mut from, to) in spans {
        let first = holes.partition_point(|hole| hole.1 <= from);
        for (start, end) in &holes[first..] {
            if *start >= to {
                break;
            }
            if *start > from {
                out.push((from, *start));
            }
            from = from.max(*end);
        }
        if from < to {
            out.push((from, to));
        }
    }
    out
}

/// Seconds as a person reads them.
pub fn seconds(length: TickDur) -> f64 {
    length.get() as f64 / TICKS_PER_SECOND as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_doc::commands::{made, speed_from_decimal};
    use concat_doc::model::{Media, MediaKind, Size};
    use concat_doc::{Document, TickLen, TypedId};

    fn secs(s: f64) -> Tick {
        Tick::from_display_seconds(s).unwrap()
    }

    fn run<I: TypedId>(doc: &mut Document<Model>, command: Command) -> I {
        let (after, applied) = made(doc, &command).unwrap();
        *doc = after;
        applied.created.unwrap().typed().unwrap()
    }

    /// A timeline with ten seconds of a file at zero on its main lane, and
    /// another like it on a lane above when `two`.
    fn talk(two: bool) -> (Document<Model>, Vec<ItemId>) {
        let mut doc = Document::new();
        let _: SequenceId = run(&mut doc, Command::AddTimeline);
        let media = run(
            &mut doc,
            Command::AddMedia {
                media: Media {
                    path: "talk.mp4".into(),
                    name: "talk.mp4".into(),
                    kind: MediaKind::Video,
                    length: TickLen::new(10 * TICKS_PER_SECOND),
                    size: Size::new(1920, 1080),
                    has_sound: true,
                    ..Media::default()
                },
            },
        );
        let clips = (0..if two { 2 } else { 1 })
            .map(|_| {
                run(
                    &mut doc,
                    Command::AddClipAtFirstFree {
                        media,
                        start: Tick::ZERO,
                    },
                )
            })
            .collect();
        (doc, clips)
    }

    fn title(doc: &mut Document<Model>, start: f64, seconds: f64) -> ItemId {
        run(
            doc,
            Command::AddTextClip {
                start: secs(start),
                len: secs(seconds).checked_since(Tick::ZERO).unwrap().to_len(),
                lane: None,
                above: true,
                offset_y: None,
                title: None,
            },
        )
    }

    fn spans(plan: &Plan) -> Vec<(f64, f64)> {
        plan.spans
            .iter()
            .map(|(a, b)| (a.display_seconds(), b.display_seconds()))
            .collect()
    }

    fn cuts(clip: ItemId, source: &[(f64, f64)]) -> Cuts {
        Cuts {
            clip,
            source: source.to_vec(),
        }
    }

    #[test]
    fn a_stretch_is_held_to_whole_frames_inwards() {
        let (doc, clips) = talk(false);
        let plan = plan(
            doc.tables(),
            &[cuts(clips[0], &[(2.01, 3.99), (5.0, 5.01)])],
        );
        // Thirty frames a second: 2.0333 to 3.9667, and no frame in the other.
        let found = spans(&plan);
        assert_eq!(found.len(), 1);
        assert!((found[0].0 - 61.0 / 30.0).abs() < 1e-6, "{found:?}");
        assert!((found[0].1 - 119.0 / 30.0).abs() < 1e-6, "{found:?}");
    }

    #[test]
    fn a_fast_clips_stretch_is_found_where_it_plays() {
        let (mut doc, clips) = talk(false);
        let (after, _) = made(
            &doc,
            &Command::SetClipSpeed {
                item: clips[0],
                speed: speed_from_decimal(2.0).unwrap(),
                ripple: true,
            },
        )
        .unwrap();
        doc = after;
        let plan = plan(doc.tables(), &[cuts(clips[0], &[(4.0, 6.0)])]);
        assert_eq!(spans(&plan), vec![(2.0, 3.0)]);
    }

    #[test]
    fn one_persons_pause_is_the_others_line() {
        let (doc, clips) = talk(true);
        let plan = plan(
            doc.tables(),
            &[cuts(clips[0], &[(2.0, 6.0)]), cuts(clips[1], &[(4.0, 8.0)])],
        );
        assert_eq!(spans(&plan), vec![(4.0, 6.0)]);
    }

    #[test]
    fn what_was_put_in_a_pause_keeps_its_place_in_it() {
        let (mut doc, clips) = talk(false);
        title(&mut doc, 4.0, 1.0);
        // This one only reaches into it.
        title(&mut doc, 5.5, 3.0);
        let plan = plan(doc.tables(), &[cuts(clips[0], &[(3.0, 6.0)])]);
        assert_eq!(spans(&plan), vec![(3.0, 4.0), (5.0, 6.0)]);
        assert_eq!(seconds(plan.saved()), 2.0);
        assert!(plan.command().is_some());
    }
}
