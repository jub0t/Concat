// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Clips cut into pieces and laid out afresh, as one edit: an edit to the
//! beat of a song, the good shots of a day in a row.

use std::collections::BTreeMap;

use crate::model::{Item, ItemId};
use crate::time::{Tick, TickDur, TickLen};

use super::excerpt::cut_to;
use super::place::{Stack, is_free, lanes};
use super::{CommandError, Ed, refuse};

/// A part of a clip, and where on the timeline it goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    /// The clip.
    pub item: ItemId,
    /// How far into what the clip shows the piece begins.
    pub from: TickDur,
    /// Where it goes.
    pub start: Tick,
    /// How long it is.
    pub len: TickLen,
}

impl Ed<'_> {
    /// `layPieces`.
    pub(crate) fn lay_pieces(&mut self, pieces: &[Piece]) -> Result<(), CommandError> {
        let mut of: BTreeMap<ItemId, Vec<Piece>> = BTreeMap::new();
        for piece in pieces {
            let item = self.item(piece.item)?;
            if piece.from < TickDur::ZERO
                || piece.start < Tick::ZERO
                || piece.from + piece.len.dur() > item.len.dur()
            {
                return refuse("A piece is of what its clip shows.");
            }
            of.entry(piece.item).or_default().push(*piece);
        }
        let sequences = self.sequences_of(&of.keys().copied().collect::<Vec<_>>());
        let mut selection = Vec::new();
        let mut moved = Vec::new();
        for (id, pieces) in &of {
            let was = self.item(*id)?;
            // Sound detached from the whole clip is cut as the clip is.
            let tied: Vec<ItemId> = self.d.items.index().tied_to(*id).collect();
            let sounds: Vec<(ItemId, std::sync::Arc<Item>)> = tied
                .into_iter()
                .filter_map(|id| Some((id, self.d.items.get(id).cloned()?)))
                .filter(|(_, item)| item.start == was.start && item.len == was.len)
                .collect();
            let laid = self.lay_one(*id, &was, pieces)?;
            for (sound, item) in sounds {
                let sounds = self.lay_one(sound, &item, pieces)?;
                for (sound, picture) in sounds.iter().zip(&laid) {
                    let link = item.link.clone().map(|mut link| {
                        link.to = *picture;
                        link
                    });
                    self.update(*sound, |item| item.link = link)?;
                }
                moved.extend(sounds);
            }
            selection.extend(laid);
        }
        for sound in &moved {
            let item = self.item(*sound)?;
            if is_free(self.d, item.lane, item.start, item.len, &[*sound]) {
                continue;
            }
            let sequence = self.sequence_of(item.lane)?;
            let free = lanes(self.d, sequence)
                .into_iter()
                .find(|lane| is_free(self.d, *lane, item.start, item.len, &[]));
            let lane = match free {
                Some(lane) => lane,
                None => self.new_lane(sequence, Stack::Bottom)?,
            };
            self.update(*sound, |item| item.lane = lane)?;
        }
        // Where everything is now, nothing may be on anything else.
        let lanes: Vec<(ItemId, std::sync::Arc<Item>)> = selection
            .iter()
            .filter_map(|id| Some((*id, self.d.items.get(*id).cloned()?)))
            .collect();
        for (id, item) in lanes {
            if !is_free(self.d, item.lane, item.start, item.len, &[id]) {
                return refuse("Something else is in the way on that track.");
            }
        }
        for sequence in sequences {
            self.sweep_transitions(sequence)?;
        }
        self.out.selection = Some(selection);
        Ok(())
    }

    /// Lays one item's pieces: the first is the item, the rest are new.
    fn lay_one(
        &mut self,
        id: ItemId,
        was: &Item,
        pieces: &[Piece],
    ) -> Result<Vec<ItemId>, CommandError> {
        let mut out = Vec::with_capacity(pieces.len());
        for (index, piece) in pieces.iter().enumerate() {
            let mut item = if index == 0 {
                was.clone()
            } else {
                self.copy_of(was)?
            };
            let from = was.start + piece.from;
            if !cut_to(&mut item, from, from + piece.len) {
                return refuse("A piece is of what its clip shows.");
            }
            item.start = piece.start;
            item.cut_in = None;
            if index == 0 {
                self.update(id, |held| *held = item)?;
                out.push(id);
            } else {
                out.push(self.insert_item(item)?);
            }
        }
        Ok(out)
    }
}
