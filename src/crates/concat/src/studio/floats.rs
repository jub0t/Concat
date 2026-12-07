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
        self.floating.push(FloatPanel::new(kind, (x, y, width, height)).clamped(self.workspace));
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
        self.dock_layout().seats.get(seat).copied()
    }

    /// Every floating panel off the top, before one joins them in front.
    fn put_in_front(&mut self) {
        for panel in &mut self.floating {
            panel.front = false;
        }
    }

    /// Whether a view of this kind is up anywhere a person can look at it:
    /// in a seat, or floating over the workspace. What the Text to speech
    /// coupling asks — the pane being somewhere and the tool being open
    /// are one fact, whichever side moved.
    pub fn pane_open(&self, kind: PaneKind) -> bool {
        self.dock.contains(kind) || self.floating.iter().any(|panel| panel.kind == kind)
    }
}
