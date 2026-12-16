// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Where the people are in a file's picture, moment by moment.
//!
//! A few times a second the picture is handed to a [`Finder`], which says
//! where each person is: the box their body fills and the box their head
//! is in, as shares of the picture, and how sure it is. Through a shot the
//! same person keeps one number, so whatever follows them - a crop kept
//! on them in a tall frame, a caption kept off their face - follows one
//! person and not whoever is nearest. A cut forgets everyone: whoever is
//! in the next shot is somebody new, since nothing here knows a face.
//!
//! The finder that ships ([`Onlooker`]) needs nothing downloaded. It looks
//! for faces first: a face is a person for certain, told from whoever is
//! beside them, near or small in a wide shot. Where no face shows - a back
//! turned, a helmet - it falls back on the person mask compiled into the
//! app ([`Silhouettes`]), read as shapes: each patch of it is a person, or
//! several side by side, told apart by their heads - the tops of the patch
//! with a dip between them - and a head is the top of a patch down to
//! where the shoulders widen it. The mask takes a flag or a chair for
//! somebody now and then, which is why it is asked second. The store keeps
//! each finder's answers apart, so a better one finds everything again.
//!
//! When nobody is in the picture, the moment says where its interest is
//! instead: what moves against the rest of it, and where its detail is.
//!
//! It is read in the same pass as the shots ([`crate::shots`]): decoding
//! is nearly all of what looking costs, so the frames are read once, at
//! the size the finder wants, and the shots are found in them shrunk.

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

use concat_core::Halt;
use concat_core::frame::{BYTES_PER_PIXEL, Frame};
use concat_host::dirs::AppDirs;
use concat_vision::faces::{Face, Faces};
use concat_vision::mask::Mask;
use concat_vision::segment::Segmenter;
use serde::{Deserialize, Serialize};

use crate::picture::{self, Reading, Stretch, Watch};
use crate::shots::{Glimpse, Shots, Spotter};
use crate::store::{Fact, Key, Store};

/// Moments looked at a second.
pub const RATE: f64 = 4.0;
/// The longer side frames are read at: the mask model's own size, and
/// enough for a face a twentieth of the picture.
const SIDE: u32 = 256;

/// Where the people are in a file's picture.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct People {
    /// How long the picture runs, in seconds.
    pub seconds: f64,
    /// [`RATE`] a second, in order.
    pub samples: Vec<Sample>,
}

impl Fact for People {
    const KIND: &'static str = "people";
    const VERSION: u32 = 1;
}

/// One moment of the picture.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Sample {
    /// In the file's seconds.
    pub at: f64,
    /// Who is in it, surest first.
    pub people: Vec<Seen>,
    /// When nobody is: where the picture's interest is, if anywhere.
    pub interest: Option<Area>,
}

/// One person at one moment.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Seen {
    /// Who: the same through a shot, never the same in two.
    pub who: u32,
    /// What their body fills.
    pub body: Area,
    /// Where their head is.
    pub head: Area,
    /// How sure the finder is, 0 to 1.
    pub sure: f32,
}

/// A box in the picture, as shares of its width and height from its top
/// left.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    /// Its left edge.
    pub left: f32,
    /// Its top edge.
    pub top: f32,
    /// Its right edge.
    pub right: f32,
    /// Its bottom edge.
    pub bottom: f32,
}

impl Area {
    /// Its middle, across and down.
    pub fn centre(&self) -> (f32, f32) {
        (
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        )
    }

    /// How wide it is.
    pub fn width(&self) -> f32 {
        self.right - self.left
    }

    /// How tall it is.
    pub fn height(&self) -> f32 {
        self.bottom - self.top
    }

    /// The box around both.
    pub fn union(&self, other: &Area) -> Area {
        Area {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    /// How much two boxes overlap: what they share over what they cover.
    pub fn overlap(&self, other: &Area) -> f32 {
        let across = (self.right.min(other.right) - self.left.max(other.left)).max(0.0);
        let down = (self.bottom.min(other.bottom) - self.top.max(other.top)).max(0.0);
        let shared = across * down;
        let covered = self.width() * self.height() + other.width() * other.height() - shared;
        if covered > 0.0 { shared / covered } else { 0.0 }
    }
}

/// One person in one picture, before anyone is told apart over time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    /// What their body fills.
    pub body: Area,
    /// Where their head is.
    pub head: Area,
    /// How sure, 0 to 1.
    pub sure: f32,
}

/// Something that finds people in a picture.
pub trait Finder: Sync {
    /// What it is, kept with what it found: a fact found by another
    /// finder is found again.
    fn name(&self) -> &'static str;
    /// Who is in `frame`, a picture `aspect` times as wide as it is tall
    /// on screen however it was shrunk.
    fn find(&self, frame: &Frame, aspect: f32) -> Result<Vec<Found>, String>;
}

impl People {
    /// The people in a file's picture and its shots, from the store when
    /// they were found before. One reading finds both. `threads` is the
    /// cores the job was given; `progress` hears 0..1.
    pub fn of(
        dirs: &AppDirs,
        path: &Path,
        threads: usize,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<(People, Shots), Halt> {
        let store = Store::open(dirs);
        let key = Key::of(path)?;
        let shots: Option<Shots> = store.get(&key, "0");
        if let (Some(people), Some(shots)) = (store.get(&key, Onlooker::NAME), &shots) {
            return Ok((people, shots.clone()));
        }
        let finder = Onlooker::new().map_err(Halt::from)?;
        let begun = std::time::Instant::now();
        let known = shots.is_some();
        let (people, shots) = People::find(path, &finder, threads, shots, cancel, progress)?;
        log::info!(
            "footage: {} of picture looked at for people in {}",
            concat_log::span(std::time::Duration::from_secs_f64(people.seconds)),
            concat_log::span(begun.elapsed()),
        );
        store.put(&key, finder.name(), &people);
        if !known {
            store.put(&key, "0", &shots);
        }
        Ok((people, shots))
    }

    /// The people and the shots in a file from its second `from` to `to`,
    /// for an edit that shows that much of it: the minute a short is made
    /// of, not the hour it is in. Read from the store when the stretch, or
    /// the whole file, was looked at before.
    pub fn within(
        dirs: &AppDirs,
        path: &Path,
        (from, to): (f64, f64),
        threads: usize,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<(People, Shots), Halt> {
        let store = Store::open(dirs);
        let key = Key::of(path)?;
        let ms = |t: f64| (t * 1000.0).round() as i64;
        let part = format!("@{}-{}", ms(from), ms(to));
        let parts = (format!("{}{part}", Onlooker::NAME), format!("0{part}"));
        for (people, shots) in [(Onlooker::NAME, "0"), (&*parts.0, &*parts.1)] {
            if let (Some(people), Some(shots)) = (store.get(&key, people), store.get(&key, shots)) {
                return Ok((people, shots));
            }
        }
        let finder = Onlooker::new().map_err(Halt::from)?;
        let begun = std::time::Instant::now();
        let (reading, seconds) = Reading::of(path, SIDE, threads)?;
        let aspect = reading.size.0 as f32 / reading.size.1.max(1) as f32;
        let stretch = Stretch {
            from,
            to,
            start: (from - picture::CONTEXT).max(0.0),
            end: to + picture::CONTEXT,
        };
        let (seen, looked) = picture::read(
            path,
            reading,
            &[stretch],
            to - from,
            &|stretch| (Spotter::new(stretch), Looker::new(stretch, &finder, aspect)),
            cancel,
            progress,
        )?
        .pop()
        .ok_or_else(|| Halt::from("a stretch went unread"))?;
        let shots = Shots::from_seen(&seen, seconds);
        let people = follow(looked.map_err(Halt::from)?, &shots, shots.seconds);
        log::info!(
            "footage: {} of picture looked at for people in {}",
            concat_log::span(std::time::Duration::from_secs_f64((to - from).max(0.0))),
            concat_log::span(begun.elapsed()),
        );
        store.put(&key, &parts.0, &people);
        store.put(&key, &parts.1, &shots);
        Ok((people, shots))
    }

    /// Looks at a file through with `finder`, without the store, finding
    /// its shots too unless they are `known`.
    pub fn find(
        path: &Path,
        finder: &dyn Finder,
        threads: usize,
        known: Option<Shots>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<(People, Shots), Halt> {
        let (reading, seconds) = Reading::of(path, SIDE, threads)?;
        let keyframes = concat_media::probe(path)
            .ok()
            .and_then(|info| info.video.map(|video| video.keyframes))
            .unwrap_or_default();
        let aspect = reading.size.0 as f32 / reading.size.1.max(1) as f32;
        let stretches = picture::stretches(seconds, &keyframes, reading.chip.is_some());
        let parts = picture::read(
            path,
            reading,
            &stretches,
            seconds,
            &|stretch| (Spotter::new(stretch), Looker::new(stretch, finder, aspect)),
            cancel,
            progress,
        )?;
        let mut glimpses: Vec<Glimpse> = Vec::new();
        let mut moments: Vec<Moment> = Vec::new();
        for (seen, looked) in parts {
            glimpses.extend(seen);
            moments.extend(looked.map_err(Halt::from)?);
        }
        let shots = match known {
            Some(shots) => shots,
            None => Shots::from_seen(&glimpses, seconds),
        };
        Ok((follow(moments, &shots, shots.seconds), shots))
    }

    /// The moments from one second to another.
    pub fn between(&self, from: f64, to: f64) -> &[Sample] {
        let first = self.samples.partition_point(|s| s.at < from);
        let last = self.samples.partition_point(|s| s.at < to);
        &self.samples[first..last.max(first)]
    }
}

// ----- The finder that ships -----

/// People found by their faces, and by their shape where none shows.
pub struct Onlooker {
    faces: Faces,
    /// Loaded when a picture without a face asks for it.
    shapes: OnceLock<Result<Silhouettes, String>>,
}

impl Onlooker {
    /// The name its answers are kept under.
    pub const NAME: &'static str = "faces-192-silhouettes-256";

    /// Loads the model: a few milliseconds.
    pub fn new() -> Result<Onlooker, String> {
        Ok(Onlooker {
            faces: Faces::new()?,
            shapes: OnceLock::new(),
        })
    }
}

impl Finder for Onlooker {
    fn name(&self) -> &'static str {
        Onlooker::NAME
    }

    fn find(&self, frame: &Frame, aspect: f32) -> Result<Vec<Found>, String> {
        let faces = self.faces.find(frame)?;
        if !faces.is_empty() {
            return Ok(faces.iter().filter_map(of_face).collect());
        }
        match self.shapes.get_or_init(Silhouettes::new) {
            Ok(shapes) => shapes.find(frame, aspect),
            Err(error) => Err(error.clone()),
        }
    }
}

/// How far above its brows a face's head goes on, in heights of the face.
const CROWN: f32 = 0.35;
/// How far past its sides, in widths of it.
const EARS: f32 = 0.08;
/// A body's width in heads, and how many heads it goes down under one.
const SHOULDERS: f32 = 2.6;
const DOWN: f32 = 6.0;

/// Whoever has this face, as much of them as is in the picture: their
/// head from crown to chin, and the body under it as people are built.
fn of_face(face: &Face) -> Option<Found> {
    let [left, top, right, bottom] = face.bounds;
    let (w, h) = (right - left, bottom - top);
    let within = |area: Area| {
        let area = Area {
            left: area.left.clamp(0.0, 1.0),
            top: area.top.clamp(0.0, 1.0),
            right: area.right.clamp(0.0, 1.0),
            bottom: area.bottom.clamp(0.0, 1.0),
        };
        (area.width() > 0.0 && area.height() > 0.0).then_some(area)
    };
    let head = Area {
        left: left - EARS * w,
        top: top - CROWN * h,
        right: right + EARS * w,
        bottom,
    };
    let reach = SHOULDERS * head.width() / 2.0;
    let middle = head.centre().0;
    let body = Area {
        left: middle - reach,
        top: head.top,
        right: middle + reach,
        bottom: bottom + DOWN * head.height(),
    };
    Some(Found {
        head: within(head)?,
        body: within(body)?,
        sure: face.sure,
    })
}

// ----- People by their shape -----

/// People read from the person mask compiled into the app.
pub struct Silhouettes {
    segmenter: Segmenter,
}

impl Silhouettes {
    /// The name its answers are kept under.
    pub const NAME: &'static str = "silhouettes-selfie-256";

    /// Loads the model: a few tens of milliseconds.
    pub fn new() -> Result<Silhouettes, String> {
        Ok(Silhouettes {
            segmenter: Segmenter::selfie()?,
        })
    }
}

impl Finder for Silhouettes {
    fn name(&self) -> &'static str {
        Silhouettes::NAME
    }

    fn find(&self, frame: &Frame, aspect: f32) -> Result<Vec<Found>, String> {
        Ok(shapes(&self.segmenter.mask(frame)?, aspect))
    }
}

/// A mask value at least this is a person's.
const HALF: u8 = 128;
/// A patch smaller than this share of the picture is nobody worth
/// following: a hand at the edge, a poster on a wall, the model unsure.
const SMALLEST: f32 = 0.002;
/// A patch beside a larger one is part of it - an arm, a hand apart from
/// the body - when it is under this share of its size and lies inside its
/// box grown by [`NEAR`] of it each way.
const PART: f32 = 0.3;
/// How far around a patch's box a part of it may lie.
const NEAR: f32 = 0.15;
/// A top of a patch is a head when the dip either side of it is this
/// deep, a share of the patch's height: between two heads is a neck and
/// two shoulders.
const DIP: f32 = 0.12;
/// And as wide, half that depth down from its top, as this share of the
/// widest head's width: a raised hand is narrower.
const HEAD_WIDTH: f32 = 0.6;
/// A head is this many times as tall as it is wide, chin to crown, in
/// the picture's own proportions: what is under it in a mask - a neck,
/// shoulders, hair down to them - says nothing of where the chin is.
const HEAD_TALL: f32 = 1.25;
/// A top narrower than this share of its patch's height, in the picture's
/// own proportions, is no head: somebody standing is eight heads tall, and
/// a head four fifths as wide as it is tall.
const LEAST_HEAD: f32 = 0.05;
/// Nobody is less sure than this and still followed.
const LEAST_SURE: f32 = 0.15;

/// A patch of the mask.
#[derive(Clone, Debug)]
struct Patch {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
    area: usize,
    /// The sum of its values, for how sure the model was.
    sum: u64,
}

impl Patch {
    fn new(x: usize, y: usize) -> Patch {
        Patch {
            left: x,
            right: x,
            top: y,
            bottom: y,
            area: 0,
            sum: 0,
        }
    }

    fn add(&mut self, x: usize, y: usize, value: u8) {
        self.left = self.left.min(x);
        self.right = self.right.max(x);
        self.top = self.top.min(y);
        self.bottom = self.bottom.max(y);
        self.area += 1;
        self.sum += u64::from(value);
    }

    fn take(&mut self, other: &Patch) {
        self.left = self.left.min(other.left);
        self.right = self.right.max(other.right);
        self.top = self.top.min(other.top);
        self.bottom = self.bottom.max(other.bottom);
        self.area += other.area;
        self.sum += other.sum;
    }

    /// Whether a point lies within its box grown by `grow` of its size.
    fn near(&self, (x, y): (f32, f32), grow: f32) -> bool {
        let (w, h) = (
            (self.right - self.left + 1) as f32,
            (self.bottom - self.top + 1) as f32,
        );
        x >= self.left as f32 - grow * w
            && x <= self.right as f32 + grow * w
            && y >= self.top as f32 - grow * h
            && y <= self.bottom as f32 + grow * h
    }

    fn middle(&self) -> (f32, f32) {
        (
            (self.left + self.right) as f32 / 2.0,
            (self.top + self.bottom) as f32 / 2.0,
        )
    }
}

/// The people in a person mask of a picture `aspect` times as wide as it
/// is tall.
fn shapes(mask: &Mask, aspect: f32) -> Vec<Found> {
    let (w, h) = (mask.width() as usize, mask.height() as usize);
    if w == 0 || h == 0 || mask.bytes().len() < w * h {
        return Vec::new();
    }
    let values = &mask.bytes()[..w * h];
    let (label, mut patches) = patches(values, (w, h));

    // Parts given to the patch they belong to, largest first.
    let mut order: Vec<usize> = (0..patches.len()).collect();
    order.sort_by(|a, b| patches[*b].area.cmp(&patches[*a].area));
    let mut owner: Vec<usize> = (0..patches.len()).collect();
    let mut kept: Vec<usize> = Vec::new();
    for index in order {
        let patch = patches[index].clone();
        let whole = kept.iter().copied().find(|k| {
            let big = &patches[*k];
            (patch.area as f32) < PART * big.area as f32 && big.near(patch.middle(), NEAR)
        });
        match whole {
            Some(k) => {
                owner[index] = k;
                patches[k].take(&patch);
            }
            None => kept.push(index),
        }
    }

    let total = (w * h) as f32;
    let mut found = Vec::new();
    for k in kept {
        let patch = &patches[k];
        if (patch.area as f32) < SMALLEST * total {
            continue;
        }
        let mine = |at: usize| {
            let l = label[at];
            l != 0 && owner[l as usize - 1] == k
        };
        // Each column's top and bottom, and how much of it is the patch.
        let columns = patch.right - patch.left + 1;
        let mut tops = vec![usize::MAX; columns];
        let mut bottoms = vec![0usize; columns];
        let mut counts = vec![0usize; columns];
        let mut sums = vec![0u64; columns];
        for y in patch.top..=patch.bottom {
            for x in patch.left..=patch.right {
                let at = y * w + x;
                if mine(at) {
                    let c = x - patch.left;
                    tops[c] = tops[c].min(y);
                    bottoms[c] = bottoms[c].max(y);
                    counts[c] += 1;
                    sums[c] += u64::from(values[at]);
                }
            }
        }
        let height = patch.bottom - patch.top + 1;
        // The fewest columns a head of somebody this tall is across.
        let least = LEAST_HEAD * height as f32 / h as f32 * w as f32 / aspect;
        let heads = heads(&tops, patch.bottom + 1, height, least);
        // Between two heads the patch is two people: parted where the
        // dip between them is deepest.
        let mut edges = vec![0usize];
        for pair in heads.windows(2) {
            let (a, b) = (pair[0].column, pair[1].column);
            let deepest = (a..=b)
                .max_by_key(|c| {
                    (
                        tops[*c].min(patch.bottom + 1),
                        usize::MAX - c.abs_diff((a + b) / 2),
                    )
                })
                .unwrap_or((a + b) / 2);
            edges.push(deepest);
        }
        edges.push(columns);
        for (index, span) in edges.windows(2).enumerate() {
            let (from, to) = (span[0], span[1]);
            let area: usize = counts[from..to].iter().sum();
            if (area as f32) < SMALLEST * total {
                continue;
            }
            let sum: u64 = sums[from..to].iter().sum();
            let filled: Vec<usize> = (from..to).filter(|c| counts[*c] > 0).collect();
            let (Some(first), Some(last)) = (filled.first(), filled.last()) else {
                continue;
            };
            let top = filled.iter().map(|c| tops[*c]).min().unwrap_or(patch.top);
            let bottom = filled
                .iter()
                .map(|c| bottoms[*c])
                .max()
                .unwrap_or(patch.bottom);
            let body = Area {
                left: (patch.left + first) as f32 / w as f32,
                top: top as f32 / h as f32,
                right: (patch.left + last + 1) as f32 / w as f32,
                bottom: (bottom + 1) as f32 / h as f32,
            };
            let crown = heads
                .get(index)
                .map(|head| head.column)
                .filter(|c| (from..to).contains(c))
                .unwrap_or_else(|| {
                    filled
                        .iter()
                        .copied()
                        .min_by_key(|c| tops[*c])
                        .unwrap_or(from)
                });
            let head = head_of(
                &|x, y| mine(y * w + x),
                (patch.left + crown, tops[crown]),
                (patch.left + first, patch.left + last),
                bottom,
                (w, h),
                aspect,
            );
            // Surer the more certain the model was, and the larger the
            // person: a small patch is often something else.
            let mean = sum as f32 / area as f32 / 255.0;
            let size = (area as f32 / total / 0.01).min(1.0);
            let sure = ((mean - 0.5) * 2.0).clamp(0.0, 1.0) * (0.5 + 0.5 * size);
            if sure >= LEAST_SURE {
                found.push(Found { body, head, sure });
            }
        }
    }
    found.sort_by(|a, b| b.sure.total_cmp(&a.sure));
    found
}

/// The patches of a mask, four-way connected, and which each pixel is in,
/// counted from 1; 0 is none.
fn patches(values: &[u8], (w, h): (usize, usize)) -> (Vec<u32>, Vec<Patch>) {
    let mut label = vec![0u32; w * h];
    let mut patches: Vec<Patch> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for start in 0..w * h {
        if values[start] < HALF || label[start] != 0 {
            continue;
        }
        let id = patches.len() as u32 + 1;
        let mut patch = Patch::new(start % w, start / w);
        label[start] = id;
        stack.push(start);
        while let Some(at) = stack.pop() {
            let (x, y) = (at % w, at / w);
            patch.add(x, y, values[at]);
            let mut visit = |next: usize| {
                if values[next] >= HALF && label[next] == 0 {
                    label[next] = id;
                    stack.push(next);
                }
            };
            if x > 0 {
                visit(at - 1);
            }
            if x + 1 < w {
                visit(at + 1);
            }
            if y > 0 {
                visit(at - w);
            }
            if y + 1 < h {
                visit(at + w);
            }
        }
        patches.push(patch);
    }
    (label, patches)
}

/// A top of a patch that is a head.
#[derive(Clone, Copy, Debug)]
struct Crown {
    column: usize,
}

/// The heads along a patch's top edge, left to right: `tops` its top row
/// in each column (`usize::MAX` where it has none), `floor` the row under
/// its bottom, `height` its height, `least` the fewest columns a head is
/// across.
fn heads(tops: &[usize], floor: usize, height: usize, least: f32) -> Vec<Crown> {
    let top = |c: usize| tops[c].min(floor);
    let n = tops.len();
    // Each run of columns at one height that nothing beside rises over.
    let mut peaks: Vec<(usize, usize, usize)> = Vec::new();
    let mut c = 0;
    while c < n {
        let mut end = c;
        while end + 1 < n && top(end + 1) == top(c) {
            end += 1;
        }
        let left_lower = c == 0 || top(c - 1) > top(c);
        let right_lower = end + 1 == n || top(end + 1) > top(c);
        if top(c) < floor && left_lower && right_lower {
            peaks.push((c, end, top(c)));
        }
        c = end + 1;
    }
    let deep = (DIP * height as f32).max(3.0) as usize;
    // How far each falls before a higher top: its prominence.
    let mut kept: Vec<(usize, usize, usize, usize)> = Vec::new();
    for (start, end, at) in peaks {
        // Of tops at one height the first stands for them all: the others
        // are only as prominent as the dip before them.
        let fall = |range: &mut dyn Iterator<Item = usize>, over: usize| {
            let mut lowest = at;
            for c in range {
                if top(c) < over {
                    return lowest;
                }
                lowest = lowest.max(top(c));
            }
            floor.max(lowest)
        };
        let left = fall(&mut (0..start).rev(), at + 1);
        let right = fall(&mut (end + 1..n), at);
        let prominence = left.min(right).saturating_sub(at);
        if prominence >= deep {
            // Its width a little way down, the same way down for every
            // top, so a head beside a taller one is measured as it is.
            let line = at + (deep / 2).max(1);
            let mut a = start;
            while a > 0 && top(a - 1) <= line {
                a -= 1;
            }
            let mut b = end;
            while b + 1 < n && top(b + 1) <= line {
                b += 1;
            }
            kept.push(((start + end) / 2, a, b, prominence));
        }
    }
    let widest = kept.iter().map(|k| k.2 - k.1 + 1).max().unwrap_or(0);
    kept.into_iter()
        .filter(|k| (k.2 - k.1 + 1) as f32 >= least.max(HEAD_WIDTH * widest as f32))
        .map(|k| Crown { column: k.0 })
        .collect()
}

/// The box a head is in, its crown at `(x, y)`. A head is round on top:
/// down from the crown a round top widens faster than twice as fast as it
/// deepens, until halfway down, where it is as wide as it will be. So the
/// first row no wider than twice its depth gives the head's width, from
/// whatever is under it - a neck, shoulders, a collar - and its height
/// follows from that. `inside(x, y)` says whether a pixel is the
/// person's, `columns` their left and right, `bottom` their lowest row.
fn head_of(
    inside: &dyn Fn(usize, usize) -> bool,
    (x, y): (usize, usize),
    (left, right): (usize, usize),
    bottom: usize,
    (w, h): (usize, usize),
    aspect: f32,
) -> Area {
    // Widths in heights of the picture, so a head is the same shape in a
    // mask squeezed to a square.
    let across = aspect / w as f32;
    let down = 1.0 / h as f32;
    let least = LEAST_HEAD * (bottom + 1 - y.min(bottom)) as f32 * down;
    let (mut widest, mut middle) = (0.0f32, x as f32);
    for row in y..=bottom {
        // The run of the person's pixels on this row nearest the crown.
        let Some(seed) = (0..=(right - left))
            .flat_map(|d| [x.checked_sub(d), Some(x + d)])
            .flatten()
            .filter(|c| (left..=right).contains(c))
            .find(|c| inside(*c, row))
        else {
            continue;
        };
        let (mut a, mut b) = (seed, seed);
        while a > left && inside(a - 1, row) {
            a -= 1;
        }
        while b < right && inside(b + 1, row) {
            b += 1;
        }
        let width = (b - a + 1) as f32 * across;
        if width > widest {
            widest = width;
            middle = (a + b) as f32 / 2.0;
        }
        // The top row or two of a mask are ragged: a crown a pixel wide
        // says nothing yet.
        let depth = (row - y + 1) as f32 * down;
        if row >= y + 2 && width <= 2.0 * depth && width >= least {
            break;
        }
    }
    let half = widest / across / 2.0;
    let tall = (HEAD_TALL * widest / down).round() as usize;
    Area {
        left: ((middle - half).max(left as f32) / w as f32).clamp(0.0, 1.0),
        top: y as f32 / h as f32,
        right: ((middle + half + 1.0).min(right as f32 + 1.0) / w as f32).clamp(0.0, 1.0),
        bottom: ((y + tall.max(1)).min(bottom + 1) as f32 / h as f32).clamp(0.0, 1.0),
    }
}

// ----- Looking along a stretch -----

/// The grid interest is weighed on, blocks across the longer side.
const GRID: usize = 16;

/// One moment as a stretch saw it, before anyone is told apart.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Moment {
    at: f64,
    found: Vec<Found>,
    interest: Option<Area>,
}

/// The watcher of one stretch, for people.
pub(crate) struct Looker<'f> {
    stretch: Stretch,
    finder: &'f dyn Finder,
    aspect: f32,
    /// The next moment to look at, counted in [`RATE`]s from the start.
    next: i64,
    moments: Vec<Moment>,
    /// The frame before, small and grey, for what moves.
    before: Vec<u8>,
    now: Vec<u8>,
    failed: Option<String>,
}

impl<'f> Looker<'f> {
    pub(crate) fn new(stretch: Stretch, finder: &'f dyn Finder, aspect: f32) -> Looker<'f> {
        Looker {
            stretch,
            finder,
            aspect,
            next: (stretch.from.max(0.0) * RATE).ceil() as i64,
            moments: Vec::new(),
            before: Vec::new(),
            now: Vec::new(),
            failed: None,
        }
    }
}

impl Watch for Looker<'_> {
    type Part = Result<Vec<Moment>, String>;

    fn see(&mut self, at: f64, frame: &Frame) {
        let due = self.next as f64 / RATE;
        let looking = at + 1e-6 >= due && self.failed.is_none();
        // Only the frame before a moment is needed to see what moves.
        let gap = 1.0 / 24.0;
        if looking || at + 1.5 * gap >= due {
            std::mem::swap(&mut self.before, &mut self.now);
            grey(frame, &mut self.now);
        }
        if !looking {
            return;
        }
        // The moment this frame answers for: the last one due.
        while (self.next + 1) as f64 / RATE <= at + 1e-6 {
            self.next += 1;
        }
        let when = self.next as f64 / RATE;
        self.next += 1;
        if !self.stretch.owns(when) {
            return;
        }
        match self.finder.find(frame, self.aspect) {
            Ok(found) => {
                let interest = if found.is_empty() {
                    interest(&self.before, &self.now, frame)
                } else {
                    None
                };
                self.moments.push(Moment {
                    at: when,
                    found,
                    interest,
                });
            }
            Err(error) => self.failed = Some(error),
        }
    }

    fn part(self) -> Result<Vec<Moment>, String> {
        match self.failed {
            Some(error) => Err(error),
            None => Ok(self.moments),
        }
    }
}

/// `frame` as grey blocks, [`GRID`] across its longer side.
fn grey(frame: &Frame, out: &mut Vec<u8>) {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let (gw, gh) = grid(w, h);
    out.clear();
    out.resize(gw * gh * 64, 0);
    // Eight by eight values a block, so detail inside one can be seen.
    let (cw, ch) = (gw * 8, gh * 8);
    let pixels = frame.pixels();
    for y in 0..ch {
        let sy = (y * h / ch).min(h.saturating_sub(1));
        for x in 0..cw {
            let sx = (x * w / cw).min(w.saturating_sub(1));
            let p = &pixels[(sy * w + sx) * BYTES_PER_PIXEL..];
            let luma = (77 * u32::from(p[0]) + 150 * u32::from(p[1]) + 29 * u32::from(p[2])) >> 8;
            out[y * cw + x] = luma as u8;
        }
    }
}

/// Blocks across and down a picture of `w` by `h`.
fn grid(w: usize, h: usize) -> (usize, usize) {
    let long = w.max(h).max(1);
    ((GRID * w / long).max(1), (GRID * h / long).max(1))
}

/// Where a picture's interest is: in the blocks where more moves than
/// moves all over - a camera's pan moves everything - or, in a still
/// picture, where its detail is. The box holding the middle of it, or `None` when the
/// picture is still and plain.
fn interest(before: &[u8], now: &[u8], frame: &Frame) -> Option<Area> {
    let (gw, gh) = grid(frame.width() as usize, frame.height() as usize);
    let cw = gw * 8;
    if now.len() != gw * gh * 64 {
        return None;
    }
    let moved = before.len() == now.len();
    let mut motion = vec![0f32; gw * gh];
    let mut detail = vec![0f32; gw * gh];
    for by in 0..gh {
        for bx in 0..gw {
            let (mut m, mut d) = (0u32, 0u32);
            for y in 0..8 {
                let row = (by * 8 + y) * cw + bx * 8;
                for x in 0..8 {
                    let at = row + x;
                    if moved {
                        m += u32::from(now[at].abs_diff(before[at]));
                    }
                    if x + 1 < 8 {
                        d += u32::from(now[at].abs_diff(now[at + 1]));
                    }
                    if y + 1 < 8 {
                        d += u32::from(now[at].abs_diff(now[at + cw]));
                    }
                }
            }
            motion[by * gw + bx] = m as f32 / 64.0;
            detail[by * gw + bx] = d as f32 / 112.0;
        }
    }
    let usual = |values: &[f32]| {
        let mut sorted = values.to_vec();
        let middle = sorted.len() / 2;
        *sorted.select_nth_unstable_by(middle, f32::total_cmp).1
    };
    let (moves, detailed) = (usual(&motion), usual(&detail));
    // Above the noise every block moves or holds: where something moves,
    // and only when nothing does, where the detail is.
    let above = |values: &[f32], usual: f32| -> Vec<f32> {
        values.iter().map(|v| (v - usual - 2.0).max(0.0)).collect()
    };
    let mut weights = above(&motion, moves);
    let mut total: f32 = weights.iter().sum();
    if total < 1.0 {
        weights = above(&detail, detailed);
        total = weights.iter().sum();
    }
    if total < 1.0 {
        return None;
    }
    // The middle four fifths of it, across and down.
    let spread = |count: usize, weight: &dyn Fn(usize) -> f32| {
        let mut sums = Vec::with_capacity(count);
        let mut sum = 0.0;
        for i in 0..count {
            sum += weight(i);
            sums.push(sum);
        }
        let at = |share: f32| {
            sums.iter()
                .position(|s| *s >= share * total)
                .unwrap_or(count - 1)
        };
        (
            at(0.1) as f32 / count as f32,
            (at(0.9) + 1) as f32 / count as f32,
        )
    };
    let (left, right) = spread(gw, &|x| (0..gh).map(|y| weights[y * gw + x]).sum());
    let (top, bottom) = spread(gh, &|y| (0..gw).map(|x| weights[y * gw + x]).sum());
    Some(Area {
        left,
        top,
        right,
        bottom,
    })
}

// ----- Telling people apart over time -----

/// How long someone may go unseen and still be the same person: a turn
/// away, a hand over the face.
const GONE: f64 = 1.5;
/// Boxes overlapping at least this much are the same person a moment on.
const SAME_BOX: f32 = 0.2;
/// Or heads this close, in head widths.
const SAME_HEAD: f32 = 1.5;

/// Numbers the people in each moment, the same person the same number
/// through a shot.
fn follow(moments: Vec<Moment>, shots: &Shots, seconds: f64) -> People {
    struct Track {
        who: u32,
        body: Area,
        head: Area,
        seen: f64,
    }
    let mut tracks: Vec<Track> = Vec::new();
    let mut next = 0u32;
    let mut shot = usize::MAX;
    let mut samples = Vec::with_capacity(moments.len());
    for moment in moments {
        let now = shots.shots.partition_point(|s| s.to <= moment.at);
        if now != shot {
            tracks.clear();
            shot = now;
        }
        tracks.retain(|track| moment.at - track.seen <= GONE);
        // The likeliest pairs first.
        let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
        for (f, found) in moment.found.iter().enumerate() {
            for (t, track) in tracks.iter().enumerate() {
                let overlap = found.body.overlap(&track.body);
                let (fx, fy) = found.head.centre();
                let (tx, ty) = track.head.centre();
                let size = found.head.width().max(track.head.width()).max(1e-3);
                let near = ((fx - tx).hypot(fy - ty) / size).max(0.0);
                if overlap >= SAME_BOX || near <= SAME_HEAD {
                    pairs.push((overlap - 0.1 * near, f, t));
                }
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut whose: Vec<Option<usize>> = vec![None; moment.found.len()];
        let mut taken = vec![false; tracks.len()];
        for (_, f, t) in pairs {
            if whose[f].is_none() && !taken[t] {
                whose[f] = Some(t);
                taken[t] = true;
            }
        }
        let mut people = Vec::with_capacity(moment.found.len());
        for (found, track) in moment.found.iter().zip(whose) {
            let who = match track {
                Some(t) => {
                    let track = &mut tracks[t];
                    track.body = found.body;
                    track.head = found.head;
                    track.seen = moment.at;
                    track.who
                }
                None => {
                    let who = next;
                    next += 1;
                    tracks.push(Track {
                        who,
                        body: found.body,
                        head: found.head,
                        seen: moment.at,
                    });
                    who
                }
            };
            people.push(Seen {
                who,
                body: found.body,
                head: found.head,
                sure: found.sure,
            });
        }
        samples.push(Sample {
            at: moment.at,
            people,
            interest: moment.interest,
        });
    }
    People { seconds, samples }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::{Dice, Place, disc, folder, grain, write};

    /// A mask of `w` by `h` with people drawn on it: a round head over
    /// wider shoulders, `(middle, crown, head radius)` each, in pixels.
    fn drawn(w: u32, h: u32, people: &[(f32, f32, f32)]) -> Mask {
        let mut values = vec![0u8; (w * h) as usize];
        for (x, y, r) in people {
            for row in 0..h {
                for column in 0..w {
                    let (px, py) = (column as f32, row as f32);
                    let head = (px - x).powi(2) + (py - (y + r)).powi(2) <= r * r;
                    let neck = (px - x).abs() <= r * 0.45 && py >= y + r && py <= y + 2.3 * r;
                    let body =
                        py >= y + 2.3 * r && (px - x).abs() <= r * 2.6 + (py - y - 2.3 * r) * 0.3;
                    if head || neck || body {
                        values[(row * w + column) as usize] = 230;
                    }
                }
            }
        }
        Mask::from_bytes(w, h, values).expect("sized")
    }

    #[test]
    fn a_person_is_a_patch_and_their_head_its_top() {
        let mask = drawn(256, 256, &[(128.0, 40.0, 24.0)]);
        let found = shapes(&mask, 1.0);
        assert_eq!(found.len(), 1, "{found:?}");
        let head = found[0].head;
        assert!((head.centre().0 - 0.5).abs() < 0.02, "{head:?}");
        assert!((head.top - 40.0 / 256.0).abs() < 0.01, "{head:?}");
        // Down to the neck, not the shoulders.
        assert!(
            head.bottom > 80.0 / 256.0 && head.bottom < 105.0 / 256.0,
            "{head:?}"
        );
        assert!((head.width() - 48.0 / 256.0).abs() < 0.03, "{head:?}");
        assert!(
            found[0].body.bottom > 0.99 && found[0].sure > 0.5,
            "{found:?}"
        );
    }

    #[test]
    fn two_people_touching_are_two_and_a_raised_hand_is_nobody() {
        // Shoulder to shoulder: one patch, two heads.
        let mask = drawn(256, 256, &[(80.0, 50.0, 20.0), (176.0, 60.0, 20.0)]);
        let mut found = shapes(&mask, 1.0);
        assert_eq!(found.len(), 2, "{found:?}");
        found.sort_by(|a, b| a.head.left.total_cmp(&b.head.left));
        assert!(
            (found[0].head.centre().0 - 80.0 / 256.0).abs() < 0.03,
            "{found:?}"
        );
        assert!(
            (found[1].head.centre().0 - 176.0 / 256.0).abs() < 0.03,
            "{found:?}"
        );
        assert!(
            found[0].body.right <= found[1].body.left + 1e-6,
            "{found:?}"
        );

        // One person, a thin arm raised beside the head.
        let mut values = drawn(256, 256, &[(128.0, 60.0, 22.0)]).bytes().to_vec();
        for row in 20..120 {
            for column in 168..178 {
                values[row * 256 + column] = 230;
            }
        }
        let found = shapes(&Mask::from_bytes(256, 256, values).unwrap(), 1.0);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!((found[0].head.centre().0 - 0.5).abs() < 0.03, "{found:?}");
    }

    #[test]
    fn a_head_keeps_its_shape_in_a_squeezed_mask() {
        // A wide picture squeezed into a square mask: the head is drawn
        // narrow, and is still read down to its neck.
        let (w, h) = (256u32, 256u32);
        let aspect = 16.0 / 9.0;
        let mut values = vec![0u8; (w * h) as usize];
        let (x, y, r) = (100.0f32, 50.0f32, 30.0f32);
        let squeeze = 1.0 / aspect;
        for row in 0..h {
            for column in 0..w {
                let (px, py) = ((column as f32 - x) / squeeze, row as f32);
                let head = px.powi(2) + (py - (y + r)).powi(2) <= r * r;
                let neck = px.abs() <= r * 0.45 && py >= y + r && py <= y + 2.3 * r;
                let body = py >= y + 2.3 * r && px.abs() <= r * 2.6;
                if head || neck || body {
                    values[(row * w + column) as usize] = 230;
                }
            }
        }
        let found = shapes(&Mask::from_bytes(w, h, values).unwrap(), aspect);
        assert_eq!(found.len(), 1, "{found:?}");
        let head = found[0].head;
        assert!(
            head.bottom > 105.0 / 256.0 && head.bottom < 130.0 / 256.0,
            "{head:?}"
        );
        assert!(
            (head.width() - 2.0 * r * squeeze / 256.0).abs() < 0.03,
            "{head:?}"
        );
    }

    #[test]
    fn specks_and_a_hand_apart_are_not_people() {
        let mut values = drawn(256, 256, &[(100.0, 60.0, 22.0)]).bytes().to_vec();
        // A hand off the body's side, and a speck far away.
        for row in 200..215 {
            for column in 200..213 {
                values[row * 256 + column] = 220;
            }
        }
        for row in 10..14 {
            for column in 240..244 {
                values[row * 256 + column] = 220;
            }
        }
        let found = shapes(&Mask::from_bytes(256, 256, values).unwrap(), 1.0);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].body.right >= 213.0 / 256.0,
            "the hand is theirs: {found:?}"
        );
    }

    /// The top edge of a mask is ragged where the model is unsure: a comb of
    /// points at one height over somebody's head is one head, not many.
    #[test]
    fn points_at_one_height_are_one_head() {
        let mut values = drawn(256, 256, &[(128.0, 60.0, 24.0)]).bytes().to_vec();
        for row in 56..70 {
            for column in (112..146).filter(|c| c % 4 < 2) {
                let value = &mut values[row * 256 + column];
                *value = (*value).max(150);
            }
        }
        let found = shapes(&Mask::from_bytes(256, 256, values).unwrap(), 1.0);
        assert_eq!(found.len(), 1, "{found:?}");
        let head = found[0].head;
        assert!((head.centre().0 - 0.5).abs() < 0.03, "{head:?}");
        assert!((head.width() - 48.0 / 256.0).abs() < 0.04, "{head:?}");
    }

    #[test]
    fn a_face_is_a_head_over_a_body_inside_the_picture() {
        let face = |bounds| Face {
            bounds,
            mouth: (0.0, 0.0),
            nose: (0.0, 0.0),
            sure: 0.9,
        };
        let found = of_face(&face([0.4, 0.2, 0.5, 0.4])).expect("in the picture");
        assert!(
            found.head.top < 0.2 && found.head.bottom == 0.4,
            "{found:?}"
        );
        assert!((found.head.centre().0 - 0.45).abs() < 1e-6, "{found:?}");
        assert!(found.body.width() > 2.0 * found.head.width(), "{found:?}");
        assert!(found.body.bottom <= 1.0, "{found:?}");
        // One at the edge is cut there, and one past it is nobody.
        let edge = of_face(&face([-0.05, 0.2, 0.05, 0.4])).expect("half of it is in");
        assert_eq!(edge.head.left, 0.0);
        assert_eq!(of_face(&face([1.1, 0.2, 1.2, 0.4])), None);
    }

    fn moment(at: f64, heads: &[f32]) -> Moment {
        Moment {
            at,
            found: heads
                .iter()
                .map(|x| Found {
                    body: Area {
                        left: x - 0.1,
                        top: 0.2,
                        right: x + 0.1,
                        bottom: 1.0,
                    },
                    head: Area {
                        left: x - 0.04,
                        top: 0.2,
                        right: x + 0.04,
                        bottom: 0.35,
                    },
                    sure: 0.9,
                })
                .collect(),
            interest: None,
        }
    }

    #[test]
    fn people_keep_their_number_through_a_shot_and_not_past_a_cut() {
        let shots = Shots {
            seconds: 4.0,
            cuts: Vec::new(),
            shots: vec![
                crate::shots::Shot {
                    from: 0.0,
                    to: 2.0,
                    ..Default::default()
                },
                crate::shots::Shot {
                    from: 2.0,
                    to: 4.0,
                    ..Default::default()
                },
            ],
        };
        let moments = vec![
            moment(0.0, &[0.3, 0.7]),
            // Listed the other way round, and one moved a little.
            moment(0.25, &[0.72, 0.3]),
            // One unseen a moment.
            moment(0.5, &[0.3]),
            moment(0.75, &[0.31, 0.71]),
            moment(2.0, &[0.3, 0.7]),
        ];
        let people = follow(moments, &shots, 4.0);
        let who = |i: usize| -> Vec<(u32, f32)> {
            let mut out: Vec<(u32, f32)> = people.samples[i]
                .people
                .iter()
                .map(|p| (p.who, p.head.centre().0))
                .collect();
            out.sort_by(|a, b| a.1.total_cmp(&b.1));
            out
        };
        let first: Vec<u32> = who(0).iter().map(|p| p.0).collect();
        for i in 1..4 {
            let ids: Vec<u32> = who(i).iter().map(|p| p.0).collect();
            let want: Vec<u32> = if who(i).len() == 1 {
                vec![first[0]]
            } else {
                first.clone()
            };
            assert_eq!(ids, want, "moment {i}");
        }
        let after: Vec<u32> = who(4).iter().map(|p| p.0).collect();
        assert!(after.iter().all(|id| !first.contains(id)), "{after:?}");
    }

    #[test]
    fn interest_is_where_something_moves() {
        let place = Place::new(51, 960, 540);
        let mut dice = Dice::new(5);
        let frame = |n: usize, dice: &mut Dice| {
            let mut f = place.view(100.0, 100.0, 1.0, 256, 144);
            // Light on the place's mid tones: what moves is seen by its
            // brightness.
            disc(&mut f, 190.0 + 4.0 * n as f64, 40.0, 14.0, [250, 245, 235]);
            grain(&mut f, 4, dice);
            f
        };
        let (mut before, mut now) = (Vec::new(), Vec::new());
        grey(&frame(0, &mut dice), &mut before);
        let last = frame(1, &mut dice);
        grey(&last, &mut now);
        let area = interest(&before, &now, &last).expect("something moves");
        let (x, y) = area.centre();
        assert!(
            (x - 194.0 / 256.0).abs() < 0.12 && (y - 40.0 / 144.0).abs() < 0.15,
            "{area:?}"
        );
        assert!(area.width() < 0.4, "{area:?}");
        // A still, plain picture has none.
        let plain = Frame::black(256, 144);
        grey(&plain, &mut before);
        grey(&plain, &mut now);
        assert_eq!(interest(&before, &now, &plain), None);
    }

    /// A finder that says a person stands wherever the picture is red.
    struct Red;

    impl Finder for Red {
        fn name(&self) -> &'static str {
            "red"
        }

        fn find(&self, frame: &Frame, _aspect: f32) -> Result<Vec<Found>, String> {
            let (w, h) = (frame.width() as usize, frame.height() as usize);
            let mut box_: Option<Area> = None;
            for (i, p) in frame.pixels().chunks_exact(4).enumerate() {
                if p[0] > 200 && p[1] < 60 && p[2] < 60 {
                    let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
                    let at = Area {
                        left: x,
                        top: y,
                        right: x + 1.0 / w as f32,
                        bottom: y + 1.0 / h as f32,
                    };
                    box_ = Some(box_.map_or(at, |b| b.union(&at)));
                }
            }
            Ok(box_
                .map(|body| Found {
                    body,
                    head: body,
                    sure: 1.0,
                })
                .into_iter()
                .collect())
        }
    }

    #[test]
    fn people_and_shots_are_found_in_one_reading() {
        let dir = folder("people");
        let file = dir.join("people.mp4");
        let (a, b) = (Place::new(61, 960, 540), Place::new(62, 960, 540));
        let mut dice = Dice::new(6);
        write(&file, 120, "veryfast", &mut |n| {
            let mut f = if n < 60 {
                a.view(100.0, 100.0, 1.0, 320, 180)
            } else {
                b.view(300.0, 200.0, 1.0, 320, 180)
            };
            if n < 60 {
                disc(&mut f, 60.0 + 2.0 * n as f64, 90.0, 20.0, [240, 20, 20]);
            }
            grain(&mut f, 3, &mut dice);
            f
        });
        let (people, shots) =
            People::find(&file, &Red, 2, None, &AtomicBool::new(false), &mut |_| {})
                .expect("reads");
        assert_eq!(shots.cuts.len(), 1, "{shots:?}");
        assert!((shots.cuts[0].at - 2.0).abs() < 1e-6, "{shots:?}");
        // Four moments a second for four seconds.
        assert_eq!(people.samples.len(), 16, "{people:?}");
        for sample in people.between(0.0, 2.0) {
            assert_eq!(sample.people.len(), 1, "{sample:?}");
            assert_eq!(sample.people[0].who, 0, "one person through the shot");
            let x = sample.people[0].body.centre().0;
            let want = (60.0 + 2.0 * 30.0 * sample.at) / 320.0;
            assert!(
                (f64::from(x) - want).abs() < 0.03,
                "{} {x} {want}",
                sample.at
            );
        }
        for sample in people.between(2.0, 4.0) {
            assert!(sample.people.is_empty(), "{sample:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_shipped_finder_finds_nobody_in_an_empty_picture() {
        let finder = Onlooker::new().expect("the models are compiled in");
        let mut grey = Frame::black(256, 144);
        for pixel in grey.pixels_mut().chunks_exact_mut(4) {
            pixel[..3].copy_from_slice(&[128, 128, 128]);
        }
        for frame in [Frame::black(256, 144), grey] {
            let found = finder.find(&frame, 16.0 / 9.0).expect("runs");
            assert!(found.is_empty(), "{found:?}");
        }
    }
}
