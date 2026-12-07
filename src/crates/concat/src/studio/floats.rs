// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The panels floating over the workspace, off the arrangement: the same
//! views the seats hold, in boxes of their own. How they get there and
//! back is the other half of the dock's grammar — a seat's panel let go
//! of where it was floats, a floating panel dropped on a seat docks, and
//! one taken away leaves nothing floating (#982).

use super::*;

impl Studio {
    /// A seat's panel was let go of over its own seat: it lifts out of the
    /// arrangement and floats over the workspace, in the box the seat held.
    /// The panel does not move — only the dock gives way around it — which
    /// is what makes the gesture readable: the panel comes off the wall it
    /// was tiled to and stays put.
    ///
    /// The arrangement's last seat will not go: a dock with nothing in it
    /// has nowhere for a panel to come back to, the same wall the remove
    /// row meets, so the drag that tries it puts the panel back where it
    /// was.
    pub fn float_seat(&mut self, seat: usize) {
        if self.dock.leaf_count() <= 1 {
            return;
        }
        let (Some(path), Some(boxed)) = (self.dock.leaf_path(seat), self.seat_box(seat)) else {
            return;
        };
        let Dock::Leaf(kind) = self.dock.at(&path) else {
            return;
        };
        let kind = *kind;
        self.dock.remove_leaf(&path);
        let (x, y, width, height) = (boxed.x, boxed.y, boxed.width, boxed.height);
        self.put_in_front();
        self.floating
            .push(FloatPanel::new(kind, (x, y, width, height)).clamped(self.workspace));
    }

    /// A floating panel's dropdown was used: show this view in it, and
    /// leave every other panel alone.
    pub fn float_set(&mut self, index: usize, kind: PaneKind) {
        if let Some(panel) = self.floating.get_mut(index) {
            panel.kind = kind;
        }
    }

    /// A floating panel's remove row was used. Unlike a seat's, it always
    /// goes: nothing depends on the arrangement keeping a shape, and a
    /// workspace with no seats to float is not a state a float can reach.
    pub fn float_remove(&mut self, index: usize) {
        if index < self.floating.len() {
            self.floating.remove(index);
        }
    }

    /// A floating panel's header moved: the whole box follows the pointer.
    /// Clamped, so a drag cannot push a panel where the corner that brings
    /// it back could not be reached.
    pub fn float_moved(&mut self, index: usize, dx: f32, dy: f32) {
        if let Some(panel) = self.floating.get_mut(index) {
            *panel = FloatPanel {
                x: panel.x + dx,
                y: panel.y + dy,
                ..*panel
            }
            .clamped(self.workspace);
        }
    }

    /// A floating panel's corner was dragged. The corner opposite the
    /// header's, which is where a window's own resize corner is, for the
    /// same reason: a box is moved by the end you grabbed it by.
    pub fn float_resized(&mut self, index: usize, dx: f32, dy: f32) {
        if let Some(panel) = self.floating.get_mut(index) {
            *panel = FloatPanel {
                width: panel.width + dx,
                height: panel.height + dy,
                ..*panel
            }
            .clamped(self.workspace);
        }
    }

    /// A floating panel was grabbed: it comes to the front, so the one
    /// being moved is never the one disappearing behind another.
    pub fn float_touched(&mut self, index: usize) {
        for (place, panel) in self.floating.iter_mut().enumerate() {
            panel.front = place == index;
        }
    }

    /// A floating panel was dropped on a seat: the same grammar a seat's
    /// own panel arrives with. The middle trades the two — the floating
    /// panel keeps floating, now holding the view the seat had — and an
    /// edge splits the seat and the panel joins the arrangement, which is
    /// the dock taking it back.
    pub fn float_dropped(&mut self, index: usize, onto: usize, side: DockSide) {
        let Some(panel) = self.floating.get(index) else {
            return;
        };
        let taken = panel.kind;
        if side == DockSide::Centre {
            let Some(displaced) = self.dock.kind_at(onto) else {
                return;
            };
            let Some(path) = self.dock.leaf_path(onto) else {
                return;
            };
            if let Dock::Leaf(held) = self.dock.at_mut(&path) {
                *held = taken;
            }
            self.float_set(index, displaced);
            return;
        }
        let Some(path) = self.dock.leaf_path(onto) else {
            return;
        };
        self.dock.split_leaf(&path, taken, side);
        self.float_remove(index);
    }

    /// A floating panel's "Dock panel" row was used: back into the
    /// arrangement beside the largest seat, the way a new panel is placed —
    /// see `add_pane`. The one gesture that does it without a menu is
    /// dropping the panel on a seat; this is the same end by other means.
    pub fn float_dock(&mut self, index: usize) {
        let Some(panel) = self.floating.get(index) else {
            return;
        };
        crate::add_pane(self, panel.kind);
        self.float_remove(index);
    }

    /// Pulls every floating panel back inside the workspace, once it has
    /// said its size: a smaller window, or one opened on a smaller screen
    /// than the last had, would otherwise float panels where no part of
    /// them can be reached.
    pub fn clamp_floats(&mut self) {
        let size = self.workspace;
        for panel in &mut self.floating {
            *panel = panel.clamped(size);
        }
    }

    /// The box a seat of the arrangement is laid out in, as the workspace
    /// draws it. A seat is named by its walk index — the number its
    /// payload and its drops know it by — and `lay_out` numbers seats in
    /// the order it walks them, so the row and the number are the same.
    fn seat_box(&self, seat: usize) -> Option<SeatBox> {
        self.dock_layout().seats.get(seat).cloned()
    }

    /// Every floating panel off the top, before one joins them in front.
    fn put_in_front(&mut self) {
        for panel in &mut self.floating {
            panel.front = false;
        }
    }

    /// Whether a view of this kind is up anywhere a person can look at it:
    /// in a seat, floating over the workspace, or in a window of its own.
    /// What the Text to speech coupling asks — the pane being somewhere and
    /// the tool being open are one fact, whichever side moved.
    pub fn pane_open(&self, kind: PaneKind) -> bool {
        self.dock.contains(kind)
            || self.floating.iter().any(|panel| panel.kind == kind)
            || self.popped.contains(&kind)
    }

    /// A panel was taken out into a window of its own (#982): it leaves
    /// wherever it was — a float, or a seat of the arrangement — and is
    /// drawn by nothing in this window. Returns the box it came from, so
    /// its window opens at the size the panel was, and None when it will
    /// not go: the arrangement's last seat stays, as ever, and a panel
    /// that is not up anywhere has nothing to take out.
    pub fn take_out(&mut self, kind: PaneKind) -> Option<(f32, f32, f32, f32)> {
        if let Some(index) = self.floating.iter().position(|panel| panel.kind == kind) {
            let panel = self.floating.remove(index);
            self.popped.push(kind);
            return Some((panel.x, panel.y, panel.width, panel.height));
        }
        if self.dock.contains(kind)
            && self.dock.leaf_count() > 1
            && let Some(path) = self.dock.path_of(kind)
        {
            let Some(seat) = self.seat_of(kind) else {
                return None;
            };
            let boxed = self.dock_layout().seats[seat].clone();
            self.dock.remove_leaf(&path);
            self.popped.push(kind);
            return Some((boxed.x, boxed.y, boxed.width, boxed.height));
        }
        None
    }

    /// The walk index of the first seat holding `kind`, which is the number
    /// its payload and its drops know it by; see `Dock::leaf_path`.
    fn seat_of(&self, kind: PaneKind) -> Option<usize> {
        (0..self.dock.leaf_count()).find(|&seat| self.dock.kind_at(seat) == Some(kind))
    }

    /// A panel's window was closed, or its "Put panel back" row was used:
    /// the panel comes back over the workspace, floating. The dock has had
    /// the room it stood in divided up while it was away, and a float is
    /// where a panel goes that has no seat — which is also the road back
    /// into the arrangement, by the panel's own dropdown.
    pub fn return_out(&mut self, kind: PaneKind) {
        if let Some(at) = self.popped.iter().position(|held| *held == kind) {
            self.popped.swap_remove(at);
            self.put_in_front();
            self.floating.push(FloatPanel {
                kind,
                x: self.workspace.0 / 2.0 - 320.0,
                y: self.workspace.1 / 2.0 - 200.0,
                width: 640.0,
                height: 400.0,
                front: true,
            });
            self.clamp_floats();
        }
    }

    /// The window's own dropdown was used: the view it held is traded for
    /// the one picked, in the windows' own list. The workspace is not
    /// touched — the other windows' panels are not this window's to move.
    pub fn popped_swap(&mut self, held: PaneKind, picked: PaneKind) {
        if let Some(at) = self.popped.iter().position(|panel| *panel == held) {
            self.popped[at] = picked;
        } else {
            self.popped.push(picked);
        }
    }

    /// The windows the last session left panels in, opened one by one as
    /// the project opens. Held back on the launch screen — there is
    /// nothing in them to look at until there is a project — and drained
    /// at the end of the first handler after the open, which is where
    /// every other thing the window does is published too.
    pub fn take_pending_outs(&mut self) -> Vec<PaneKind> {
        if self.on_start || self.compact {
            return Vec::new();
        }
        std::mem::take(&mut self.pending_outs)
    }
}
