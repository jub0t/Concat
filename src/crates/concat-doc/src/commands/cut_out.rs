// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Stretches of time taken out of clips, and the timeline closed over
//! them: a pause, a filler word, a sentence struck from a transcript, all
//! but the good minute of an hour.
//!
//! However many stretches there are it is one edit, and one rule places
//! everything after it: a moment goes back by the time taken out before
//! it. The rule never turns two moments round, so nothing it moves can
//! land on anything else, and fifty cuts leave a title as close to its
//! words as one does.
//!
//! - The clips named are cut, with any sound detached from them. A clip's
//!   first piece that is left keeps its id; a clip left with nothing goes.
//! - What else is on their lanes moves back.
//! - With linkage on and the main lane among theirs, every other lane
//!   follows: a clip there that plays over a stretch taken out is shorter
//!   by as much, at its tail, so it still ends with what it ended with;
//!   one that lay wholly inside the stretch goes with it.
//! - Captions heard in a clip are left to [`super::heard`], which places
//!   them where the pieces play their words.

use std::collections::BTreeSet;

use crate::model::{ItemId, LaneId};
use crate::time::{Tick, TickDur};

use super::place::lanes;
use super::{CommandError, Ed};

/// Stretches of the timeline in order, apart, none empty.
struct Spans(Vec<(Tick, Tick)>);

impl Spans {
    /// `spans` put in order, those that touch joined, each held to where
    /// one of `within` is.
    fn of(spans: &[(Tick, Tick)], within: &[(Tick, Tick)]) -> Spans {
        let within = joined(within.to_vec());
        let mut held = Vec::new();
        for (from, to) in joined(spans.to_vec()) {
            for (low, high) in &within {
                let (from, to) = (from.max(*low), to.min(*high));
                if from < to {
                    held.push((from, to));
                }
            }
        }
        Spans(held)
    }

    /// How much is taken out before `t`.
    fn before(&self, t: Tick) -> TickDur {
        self.0
            .iter()
            .take_while(|(from, _)| *from < t)
            .fold(TickDur::ZERO, |sum, (from, to)| sum + (t.min(*to) - *from))
    }

    /// Where the moment `t` is once they are out.
    fn closed(&self, t: Tick) -> Tick {
        t - self.before(t)
    }
}

/// Spans in order, those that touch or overlap made one, the empty left out.
fn joined(mut spans: Vec<(Tick, Tick)>) -> Vec<(Tick, Tick)> {
    spans.retain(|(from, to)| from < to);
    spans.sort();
    let mut out: Vec<(Tick, Tick)> = Vec::with_capacity(spans.len());
    for (from, to) in spans {
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

impl Ed<'_> {
    /// `cutOut`.
    pub(crate) fn cut_out(
        &mut self,
        items: &[ItemId],
        spans: &[(Tick, Tick)],
    ) -> Result<(), CommandError> {
        let mut targets: BTreeSet<ItemId> = items
            .iter()
            .copied()
            .filter(|id| self.d.items.contains(*id))
            .collect();
        let tied: Vec<ItemId> = targets
            .iter()
            .flat_map(|id| self.d.items.index().tied_to(*id).collect::<Vec<_>>())
            .collect();
        targets.extend(tied);

        let mut within = Vec::new();
        let mut on: BTreeSet<LaneId> = BTreeSet::new();
        for id in &targets {
            let item = self.item(*id)?;
            within.push((item.start, item.start + item.len));
            on.insert(item.lane);
        }
        let spans = Spans::of(spans, &within);
        if spans.0.is_empty() {
            return Ok(());
        }

        let sequences = self.sequences_of(&targets.iter().copied().collect::<Vec<_>>());
        for sequence in &sequences {
            let all = lanes(self.d, *sequence);
            let linked = self.d.sequences.get(*sequence).is_some_and(|s| s.linkage);
            if linked && all.first().is_some_and(|main| on.contains(main)) {
                on.extend(all);
            }
        }

        // The pieces that are left, still where they were.
        let mut kept = Vec::new();
        for id in &targets {
            kept.extend(self.carve(*id, &spans)?);
        }
        // Then everything on those lanes, by the one rule.
        for lane in &on {
            let there: Vec<(ItemId, Tick, Tick)> = self.d.items.index().on_lane(*lane).collect();
            for (id, start, end) in there {
                let item = self.item(id)?;
                let follows = item
                    .heard
                    .and_then(|heard| self.d.items.get(heard.clip))
                    .is_some_and(|clip| on.contains(&clip.lane));
                if follows {
                    continue;
                }
                let (to, to_end) = (spans.closed(start), spans.closed(end));
                match (to_end - to).to_len() {
                    Some(len) => {
                        if to != start || len != item.len {
                            self.update(id, |item| {
                                item.start = to;
                                item.len = len;
                            })?;
                        }
                    }
                    None => self.take_out(id)?,
                }
            }
        }
        for sequence in sequences {
            self.sweep_transitions(sequence)?;
        }
        self.out.selection = Some(kept);
        Ok(())
    }

    /// Takes `spans` out of one clip, leaving the gaps. Gives back the
    /// pieces left, the first of them the clip itself.
    fn carve(&mut self, id: ItemId, spans: &Spans) -> Result<Vec<ItemId>, CommandError> {
        let mut tails = Vec::new();
        // The latest first: the clip itself is always the piece before.
        for (from, to) in spans.0.iter().rev() {
            let item = self.item(id)?;
            let (start, end) = (item.start, item.start + item.len);
            let (from, to) = ((*from).max(start), (*to).min(end));
            if from >= to {
                continue;
            }
            if from == start && to == end {
                self.take_out(id)?;
                tails.reverse();
                return Ok(tails);
            }
            if from == start {
                // Its beginning went, and what it began with.
                let Some(len) = (end - to).to_len() else {
                    continue;
                };
                self.update(id, |item| {
                    item.offset += to - start;
                    item.start = to;
                    item.len = len;
                    item.cut_in = None;
                    item.sound.fade_in = TickDur::ZERO;
                    item.picture.motion.enter = None;
                })?;
                continue;
            }
            if to < end {
                tails.extend(self.split_one(id, to, TickDur::ZERO)?);
            }
            let Some(len) = (from - start).to_len() else {
                continue;
            };
            self.update(id, |item| {
                item.len = len;
                item.sound.fade_out = TickDur::ZERO;
                item.picture.motion.exit = None;
            })?;
        }
        tails.push(id);
        tails.reverse();
        Ok(tails)
    }
}
