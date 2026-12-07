// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The workspace's arrangement: a tree of splits and views, walked flat
//! for Slint, which has no recursion.

use crate::ui::{DockDivider, DockSide, PaneKind, SeatBox};

pub const SEAT_MIN_W: f32 = 240.0;
pub const SEAT_MIN_H: f32 = 140.0;
/// The floor that holds where the one above cannot: enough of a seat left to
/// find its corner button with, which is the only way back from a layout that
/// has been squeezed too far.
pub const SEAT_MIN_GRAB: f32 = 64.0;
/// The gutter between the halves of a split, and the margin round the lot.
pub const SEAT_GAP: f32 = 8.0;

pub enum Dock {
    /// One view, filling its box.
    Leaf(PaneKind),
    /// Two nodes and the gutter between them. `columns` means side by side,
    /// which is a vertical gutter dragged left and right; `ratio` is the share
    /// of the usable extent — the box less the gutter — that the first takes.
    Split {
        columns: bool,
        ratio: f32,
        first: Box<Dock>,
        second: Box<Dock>,
    },
}

impl Dock {
    pub fn leaf(kind: PaneKind) -> Box<Dock> {
        Box::new(Dock::Leaf(kind))
    }

    /// The node a path names, following each step into the first branch or the
    /// second. A path that runs past a leaf stops there, which cannot happen
    /// for a path this module produced.
    pub fn at(&self, path: &[bool]) -> &Dock {
        let Some((step, rest)) = path.split_first() else {
            return self;
        };
        match self {
            Dock::Split { first, second, .. } => {
                if *step {
                    second.at(rest)
                } else {
                    first.at(rest)
                }
            }
            leaf => leaf,
        }
    }

    pub fn at_mut(&mut self, path: &[bool]) -> &mut Dock {
        let Some((step, rest)) = path.split_first() else {
            return self;
        };
        match self {
            Dock::Split { first, second, .. } => {
                if *step {
                    second.at_mut(rest)
                } else {
                    first.at_mut(rest)
                }
            }
            leaf => leaf,
        }
    }

    /// The path to the nth leaf, counted in the same walk `lay_out` uses — so
    /// the number a seat carries and the number a drop reports are the same
    /// number. Paths rather than indices for the editing below, because an
    /// index is invalidated by a change elsewhere in the tree and a path is
    /// only invalidated by a change on its own way down.
    pub fn leaf_path(&self, index: usize) -> Option<Vec<bool>> {
        fn walk(node: &Dock, want: usize, seen: &mut usize, path: &mut Vec<bool>) -> bool {
            match node {
                Dock::Leaf(_) => {
                    if *seen == want {
                        return true;
                    }
                    *seen += 1;
                    false
                }
                Dock::Split { first, second, .. } => {
                    path.push(false);
                    if walk(first, want, seen, path) {
                        return true;
                    }
                    path.pop();
                    path.push(true);
                    if walk(second, want, seen, path) {
                        return true;
                    }
                    path.pop();
                    false
                }
            }
        }
        let (mut seen, mut path) = (0, Vec::new());
        walk(self, index, &mut seen, &mut path).then_some(path)
    }

    /// The same for the nth split — parent before children, which is the order
    /// `lay_out` numbers the gutters in.
    pub fn split_path(&self, index: usize) -> Option<Vec<bool>> {
        fn walk(node: &Dock, want: usize, seen: &mut usize, path: &mut Vec<bool>) -> bool {
            let Dock::Split { first, second, .. } = node else {
                return false;
            };
            if *seen == want {
                return true;
            }
            *seen += 1;
            path.push(false);
            if walk(first, want, seen, path) {
                return true;
            }
            path.pop();
            path.push(true);
            if walk(second, want, seen, path) {
                return true;
            }
            path.pop();
            false
        }
        let (mut seen, mut path) = (0, Vec::new());
        walk(self, index, &mut seen, &mut path).then_some(path)
    }

    /// Whether a view of this kind is anywhere in the tree.
    pub fn contains(&self, kind: PaneKind) -> bool {
        match self {
            Dock::Leaf(held) => *held == kind,
            Dock::Split { first, second, .. } => first.contains(kind) || second.contains(kind),
        }
    }

    /// How many views the tree holds: the number the seats the workspace
    /// draws arrive as, said without laying anything out. What the last of
    /// the tree's rules needs — a seat that floats leaves none behind
    /// (`leaf_count` one), and one of many does (`leaf_count` two or more)
    /// — is a question about the tree and not the layout.
    pub fn leaf_count(&self) -> usize {
        match self {
            Dock::Leaf(_) => 1,
            Dock::Split { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    /// Where the first view of this kind is, as a path from the root.
    pub fn path_of(&self, kind: PaneKind) -> Option<Vec<bool>> {
        match self {
            Dock::Leaf(held) => (*held == kind).then(Vec::new),
            Dock::Split { first, second, .. } => {
                let (step, mut path) = match first.path_of(kind) {
                    Some(path) => (false, path),
                    None => (true, second.path_of(kind)?),
                };
                path.insert(0, step);
                Some(path)
            }
        }
    }

    pub fn kind_at(&self, index: usize) -> Option<PaneKind> {
        match self.at(&self.leaf_path(index)?) {
            Dock::Leaf(kind) => Some(*kind),
            _ => None,
        }
    }

    /// Turn one leaf into a split, with a new view on the named side of it.
    /// Half and half: the seat being split is the only thing that knows how
    /// much room there is, and half of it is the answer that needs no rule.
    pub fn split_leaf(&mut self, path: &[bool], kind: PaneKind, side: DockSide) {
        let node = self.at_mut(path);
        let existing = Box::new(std::mem::replace(node, Dock::Leaf(kind)));
        let (columns, first, second) = match side {
            DockSide::Left => (true, Dock::leaf(kind), existing),
            DockSide::Right => (true, existing, Dock::leaf(kind)),
            DockSide::Top => (false, Dock::leaf(kind), existing),
            _ => (false, existing, Dock::leaf(kind)),
        };
        *node = Dock::Split {
            columns,
            ratio: 0.5,
            first,
            second,
        };
    }

    /// Take a leaf out, and let its sibling take the space — the split it was
    /// half of stops existing. A path with nothing above it is the whole tree,
    /// which cannot be removed: a window with no seats has nowhere to put
    /// anything back.
    pub fn remove_leaf(&mut self, path: &[bool]) {
        let Some((last, above)) = path.split_last() else {
            return;
        };
        let parent = self.at_mut(above);
        let survivor = match parent {
            Dock::Split { first, second, .. } => {
                let keep = if *last { first } else { second };
                std::mem::replace(keep.as_mut(), Dock::Leaf(PaneKind::Media))
            }
            _ => return,
        };
        *parent = survivor;
    }
}

/// The tree walked flat: a box per view, a box per gutter.
#[derive(Default)]
pub struct DockLayout {
    pub seats: Vec<SeatBox>,
    pub dividers: Vec<DockDivider>,
    /// The usable extent of each split — its box less the gutter — in the same
    /// order as `dividers`. A divider drag is a delta in pixels and a ratio is
    /// a fraction, and this is what converts between them.
    pub extents: Vec<f32>,
}

/// One view with the whole box to itself, edge to edge: no gutters, since
/// there is nothing to stand apart from. What the full-screen preview shows
/// in place of the arrangement, which it leaves alone. Nothing for a box
/// with no size yet.
pub fn alone(kind: PaneKind, width: f32, height: f32) -> DockLayout {
    let mut out = DockLayout::default();
    if width > 0.0 && height > 0.0 {
        out.seats.push(SeatBox {
            index: 0,
            kind,
            x: 0.0,
            y: 0.0,
            width,
            height,
        });
    }
    out
}

pub fn lay_out(node: &Dock, (x, y, w, h): (f32, f32, f32, f32), out: &mut DockLayout) {
    match node {
        Dock::Leaf(kind) => out.seats.push(SeatBox {
            index: out.seats.len() as i32,
            kind: *kind,
            x,
            y,
            width: w.max(0.0),
            height: h.max(0.0),
        }),
        Dock::Split {
            columns,
            ratio,
            first,
            second,
        } => {
            // The slot is taken before the children are walked, so a gutter's
            // number is its split's position in a parent-first walk — which is
            // what `split_path` counts and what a drag reports back.
            let index = out.dividers.len();
            out.dividers.push(DockDivider::default());
            out.extents.push(0.0);

            let along = if *columns { w } else { h };
            let usable = (along - SEAT_GAP).max(0.0);
            let head = (usable * ratio).clamp(0.0, usable);
            out.extents[index] = usable;
            out.dividers[index] = if *columns {
                DockDivider {
                    index: index as i32,
                    columns: true,
                    x: x + head,
                    y,
                    width: SEAT_GAP,
                    height: h.max(0.0),
                }
            } else {
                DockDivider {
                    index: index as i32,
                    columns: false,
                    x,
                    y: y + head,
                    width: w.max(0.0),
                    height: SEAT_GAP,
                }
            };

            if *columns {
                lay_out(first, (x, y, head, h), out);
                lay_out(second, (x + head + SEAT_GAP, y, usable - head, h), out);
            } else {
                lay_out(first, (x, y, w, head), out);
                lay_out(second, (x, y + head + SEAT_GAP, w, usable - head), out);
            }
        }
    }
}

/// One panel floating over the workspace, out of the arrangement: the
/// view, and the box it floats in. The box is in workspace pixels, the
/// same frame the seats are laid out in, and is pulled back inside that
/// frame whenever the workspace says its size — see [`FloatPanel::clamped`].
///
/// `front` says which of them is drawn on top, which is the one grabbed
/// last. It is a fact of this run and not of the arrangement, so the
/// settings file does not keep it: the panel a session opens floating
/// over another is whichever was front when it closed, and that is a
/// coin toss nobody will notice. The list's own order never changes
/// after a panel joins it — the list is what the drags address a panel
/// by, and a list that moves its rows under a pointer mid-gesture moves
/// the drag to another panel — which is why being on top is a flag
/// rather than the back-to-front place in the list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloatPanel {
    pub kind: PaneKind,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Whether this one is drawn over the others.
    pub front: bool,
}

impl FloatPanel {
    /// A panel that has just been let go of at `(x, y, width, height)`,
    /// in front until another is grabbed.
    pub fn new(kind: PaneKind, (x, y, width, height): (f32, f32, f32, f32)) -> Self {
        Self {
            kind,
            x,
            y,
            width,
            height,
            front: true,
        }
    }

    /// The panel, pulled back inside the workspace: over whichever edge it
    /// crosses, and no smaller than a seat's own floor. That floor is the
    /// seat's, because a floating panel is a seat with no gutter around
    /// it — small enough to lose is small enough to lose either way.
    pub fn clamped(self, (width, height): (f32, f32)) -> Self {
        let width = width.max(0.0);
        let height = height.max(0.0);
        let min_w = SEAT_MIN_W.min(width);
        let min_h = SEAT_MIN_H.min(height);
        let w = self.width.clamp(min_w, width);
        let h = self.height.clamp(min_h, height);
        Self {
            x: self.x.clamp(0.0, width - w),
            y: self.y.clamp(0.0, height - h),
            width: w,
            height: h,
            ..self
        }
    }
}

/// A floating panel as the settings file keeps it: the view by name, so
/// one this build does not know is dropped and never the whole file, and
/// the box beside it. The same shape [`SavedDock`] has, for the same
/// reason.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedFloat {
    pub pane: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl FloatPanel {
    pub fn to_saved(self) -> SavedFloat {
        SavedFloat {
            pane: pane_name(self.kind).to_owned(),
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
        }
    }

    /// The panel a saved one describes, or None when any of it does not
    /// read: a view this build does not know, a box that is not numbers.
    /// Not front: which of them is on top is not kept, so a panel read
    /// back starts underneath whatever else comes back.
    pub fn from_saved(saved: &SavedFloat) -> Option<Self> {
        let kind = pane_of(&saved.pane)?;
        let panel = Self {
            kind,
            x: saved.x,
            y: saved.y,
            width: saved.width,
            height: saved.height,
            front: false,
        };
        (panel.x.is_finite()
            && panel.y.is_finite()
            && panel.width.is_finite()
            && panel.height.is_finite())
        .then_some(panel)
    }
}

/// The arrangement the editor opens with: the inspector a column down the
/// whole right side, and in the rest the library and the monitor across the
/// top and the timeline under both of them. The inspector is the tallest
/// thing in the window - a stack of sections that would otherwise scroll -
/// and the timeline gives up its right end to it, which is the end with
/// nothing on it yet. About 0.22 of the width to the inspector and 0.25 to
/// the library, which is 0.32 of what is left once the inspector has had
/// its share; the timeline takes the lower 0.4 of the height.
pub fn default_dock() -> Dock {
    Dock::Split {
        columns: true,
        ratio: 0.78,
        first: Box::new(Dock::Split {
            columns: false,
            ratio: 0.6,
            first: Box::new(Dock::Split {
                columns: true,
                ratio: 0.32,
                first: Dock::leaf(PaneKind::Media),
                second: Dock::leaf(PaneKind::Preview),
            }),
            // The timeline, whose VU meters are a column at its own right
            // edge (see vu-meter.slint) rather than a seat of their own.
            second: Dock::leaf(PaneKind::Timeline),
        }),
        second: Dock::leaf(PaneKind::Inspector),
    }
}

/// A dock as the settings file keeps it between runs: the same tree, with
/// each view by name, so a view renamed or added later fails one layout
/// and never the whole file.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SavedDock {
    Pane(String),
    Split {
        columns: bool,
        ratio: f32,
        first: Box<SavedDock>,
        second: Box<SavedDock>,
    },
}

/// Deeper than any arrangement a person builds by hand; a file claiming
/// more is not one Concat wrote.
const SAVED_DEPTH: usize = 24;

pub(crate) fn pane_name(kind: PaneKind) -> &'static str {
    match kind {
        PaneKind::Media => "media",
        PaneKind::Preview => "preview",
        PaneKind::Inspector => "inspector",
        PaneKind::Timeline => "timeline",
        PaneKind::Keyframes => "keyframes",
        PaneKind::Speech => "speech",
    }
}

pub(crate) fn pane_of(name: &str) -> Option<PaneKind> {
    Some(match name {
        "media" => PaneKind::Media,
        "preview" => PaneKind::Preview,
        "inspector" => PaneKind::Inspector,
        "timeline" => PaneKind::Timeline,
        "keyframes" => PaneKind::Keyframes,
        "speech" => PaneKind::Speech,
        _ => return None,
    })
}

impl Dock {
    pub fn to_saved(&self) -> SavedDock {
        match self {
            Dock::Leaf(kind) => SavedDock::Pane(pane_name(*kind).to_owned()),
            Dock::Split {
                columns,
                ratio,
                first,
                second,
            } => SavedDock::Split {
                columns: *columns,
                ratio: *ratio,
                first: Box::new(first.to_saved()),
                second: Box::new(second.to_saved()),
            },
        }
    }

    /// The dock a saved one describes, or None when any of it does not read:
    /// a view this build does not know, a ratio that is not a number, a tree
    /// deeper than a hand could make. A ratio is pulled back inside the
    /// gutter's reach, so a seat cannot come back squeezed to nothing.
    pub fn from_saved(saved: &SavedDock) -> Option<Dock> {
        fn build(saved: &SavedDock, depth: usize) -> Option<Dock> {
            if depth > SAVED_DEPTH {
                return None;
            }
            Some(match saved {
                SavedDock::Pane(name) => Dock::Leaf(pane_of(name)?),
                SavedDock::Split {
                    columns,
                    ratio,
                    first,
                    second,
                } => {
                    if !ratio.is_finite() {
                        return None;
                    }
                    Dock::Split {
                        columns: *columns,
                        ratio: ratio.clamp(0.05, 0.95),
                        first: Box::new(build(first, depth + 1)?),
                        second: Box::new(build(second, depth + 1)?),
                    }
                }
            })
        }
        build(saved, 0)
    }
}

/// The top edge of a row, measured down the stack from the first lane.
/// The dock a narrow window shows: the monitor over the timeline, and
/// nothing beside either. The library and the inspector are a switch away
/// on each seat - see `PaneSwitcher` - which on a phone is how they are
/// reached in every editor: one at a time, in the space the picture had.
pub fn compact_dock() -> Dock {
    Dock::Split {
        columns: false,
        ratio: 0.5,
        first: Dock::leaf(PaneKind::Preview),
        second: Dock::leaf(PaneKind::Timeline),
    }
}

pub fn row_top(heights: &[f32], row: i32) -> f32 {
    heights.iter().take(row.max(0) as usize).sum()
}

/// The row a point down the stack falls in, clamped to the stack.
pub fn row_at(heights: &[f32], y: f32) -> i32 {
    let mut top = 0.0;
    for (row, height) in heights.iter().enumerate() {
        top += height;
        if y < top {
            return row as i32;
        }
    }
    (heights.len() as i32 - 1).max(0)
}

/// The row whose top edge is nearest a point down the stack.
///
/// What a *move* wants, and not the same question as `row_at`: dragging a clip
/// halfway into the lane below should put it there, which is the rounding the
/// old `delta / lane-height` did for free back when every lane was one height.
pub fn nearest_row(heights: &[f32], y: f32) -> i32 {
    let (mut top, mut best, mut best_distance) = (0.0_f32, 0_i32, f32::MAX);
    for (row, height) in heights.iter().enumerate() {
        let distance = (top - y).abs();
        if distance < best_distance {
            best_distance = distance;
            best = row as i32;
        }
        top += height;
    }
    best
}

#[cfg(test)]
mod saved_tests {
    use super::*;

    #[test]
    fn a_dock_comes_back_as_it_was_saved() {
        let saved = default_dock().to_saved();
        let json = serde_json::to_string(&saved).unwrap();
        let read: SavedDock = serde_json::from_str(&json).unwrap();
        assert_eq!(Dock::from_saved(&read).unwrap().to_saved(), saved);
    }

    #[test]
    fn a_view_is_found_by_its_kind_and_taken_out_by_that_path() {
        let mut dock = default_dock();
        let path = dock.path_of(PaneKind::Inspector).unwrap();
        assert!(matches!(dock.at(&path), Dock::Leaf(PaneKind::Inspector)));
        let timeline = dock.path_of(PaneKind::Timeline).unwrap();
        dock.split_leaf(&timeline, PaneKind::Speech, DockSide::Right);
        let speech = dock.path_of(PaneKind::Speech).unwrap();
        assert!(matches!(dock.at(&speech), Dock::Leaf(PaneKind::Speech)));
        dock.remove_leaf(&speech);
        assert!(!dock.contains(PaneKind::Speech));
        assert!(dock.path_of(PaneKind::Speech).is_none());
        assert_eq!(dock.to_saved(), default_dock().to_saved());
    }

    /// The full-screen preview's layout: its one view over the whole box,
    /// no gutter to drag, and nothing at all before the box has a size.
    #[test]
    fn a_view_alone_has_the_whole_box() {
        let layout = alone(PaneKind::Preview, 1920.0, 1080.0);
        assert_eq!(layout.seats.len(), 1);
        let seat = &layout.seats[0];
        assert!(seat.kind == PaneKind::Preview);
        assert_eq!(
            (seat.index, seat.x, seat.y, seat.width, seat.height),
            (0, 0.0, 0.0, 1920.0, 1080.0)
        );
        assert!(layout.dividers.is_empty() && layout.extents.is_empty());
        assert!(alone(PaneKind::Preview, 0.0, 1080.0).seats.is_empty());
    }

    #[test]
    fn a_saved_dock_that_does_not_read_is_none() {
        let unknown = SavedDock::Split {
            columns: true,
            ratio: 0.5,
            first: Box::new(SavedDock::Pane("media".into())),
            second: Box::new(SavedDock::Pane("mixer".into())),
        };
        assert!(Dock::from_saved(&unknown).is_none());
        let nan = SavedDock::Split {
            columns: true,
            ratio: f32::NAN,
            first: Box::new(SavedDock::Pane("media".into())),
            second: Box::new(SavedDock::Pane("preview".into())),
        };
        assert!(Dock::from_saved(&nan).is_none());
    }

    #[test]
    fn a_squeezed_ratio_is_pulled_back() {
        let squeezed = SavedDock::Split {
            columns: false,
            ratio: 0.0,
            first: Box::new(SavedDock::Pane("preview".into())),
            second: Box::new(SavedDock::Pane("timeline".into())),
        };
        let Some(Dock::Split { ratio, .. }) = Dock::from_saved(&squeezed) else {
            panic!("a split reads as a split");
        };
        assert!(ratio >= 0.05);
    }

    #[test]
    fn the_tree_knows_how_many_views_it_holds() {
        assert_eq!(default_dock().leaf_count(), 4);
        assert_eq!(Dock::leaf(PaneKind::Preview).leaf_count(), 1);
    }

    /// A floating panel comes back as it was saved, and one that does not
    /// read — a view this build does not know, a box that is not numbers —
    /// is dropped rather than guessed at.
    #[test]
    fn a_float_comes_back_as_it_was_saved() {
        let held = FloatPanel::new(PaneKind::Keyframes, (120.0, 64.0, 480.0, 320.0));
        let panel = FloatPanel {
            front: false,
            ..held
        };
        assert!(held.front, "a panel that has just been let go of is on top");
        let saved = panel.to_saved();
        let json = serde_json::to_string(&saved).unwrap();
        let read: SavedFloat = serde_json::from_str(&json).unwrap();
        assert_eq!(FloatPanel::from_saved(&read), Some(panel));
        let unknown = SavedFloat {
            pane: "mixer".into(),
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        assert_eq!(FloatPanel::from_saved(&unknown), None);
        let nan = SavedFloat {
            pane: "preview".into(),
            x: f32::NAN,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        assert_eq!(FloatPanel::from_saved(&nan), None);
    }

    /// A floating panel is pulled back inside the workspace, and no
    /// smaller than a seat's own floor. A workspace too small for that
    /// floor is the floor the workspace itself sets: the panel fills it,
    /// rather than being held to a size the window has no room for.
    #[test]
    fn a_float_stays_inside_the_workspace() {
        let inside = FloatPanel::new(PaneKind::Media, (100.0, 50.0, 400.0, 300.0));
        assert_eq!(inside.clamped((1920.0, 1080.0)), inside);
        let out = FloatPanel::new(PaneKind::Media, (1800.0, 1000.0, 400.0, 300.0))
            .clamped((1920.0, 1080.0));
        assert_eq!((out.x + out.width, out.y + out.height), (1920.0, 1080.0));
        let squeezed =
            FloatPanel::new(PaneKind::Media, (10.0, 10.0, 80.0, 40.0)).clamped((1920.0, 1080.0));
        assert_eq!(
            (squeezed.width, squeezed.height),
            (SEAT_MIN_W.min(1920.0), SEAT_MIN_H.min(1080.0))
        );
        let tiny =
            FloatPanel::new(PaneKind::Media, (0.0, 0.0, 500.0, 500.0)).clamped((400.0, 240.0));
        assert_eq!((tiny.width, tiny.height), (400.0, 240.0));
    }
}
