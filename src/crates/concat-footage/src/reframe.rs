// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A picture of one shape shown in a frame of another - a wide recording
//! made tall for a phone, a tall one made square - with the crop kept on
//! the people in it, moment by moment.
//!
//! The crop is the largest of the frame's shape the picture holds, so it
//! moves one way only: across a wide picture, down a tall one. Where it
//! sits is planned as a camera operator works, from what is known of the
//! file ([`crate::shots`], [`crate::people`]):
//!
//! - **each shot on its own**: the crop jumps only at a cut, and at a cut
//!   it may;
//! - **who is framed is settled for the whole shot**: whoever is in it
//!   most, and largest, with the next beside them when the two fit;
//! - **still while they stay near its middle**: the crop rests while the
//!   framed heads stay inside a comfortable middle of it, and small
//!   corrections are not made at all;
//! - **one eased glide when it must follow**, begun a little before they
//!   go and ended a little after - the whole file is known, so the crop
//!   need not wait to be left behind. A glide is never faster, nor starts
//!   or stops more sharply, than a viewer follows easily, and someone who
//!   leans out and back is followed only as far as that allows;
//! - **nobody's head cut in two**: where it can, the crop's edge passes
//!   beside the heads it does not frame, not through them.
//!
//! The plan is a few resting places a shot with glides between them, so
//! it becomes few keys: [`command`] turns it into one edit of a clip's
//! placement, through the clip's speed and trims, that one undo takes
//! back.

use std::collections::HashMap;

use concat_doc::Tick;
use concat_doc::commands::{Command, HAIR, KeyProperty};
use concat_doc::model::{
    Animated, Crop, Ease, ItemId, MediaKind, Model, SequenceId, Take, TimeMap,
};

use crate::edits::{cut_of, window};
use crate::people::{Area, People, RATE, Sample, Seen};
use crate::shots::Shots;

/// The way the crop moves over the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Along {
    /// Left and right: the frame is narrower than the picture.
    Across,
    /// Up and down: the frame is wider.
    Down,
    /// Not at all: the two are one shape.
    Neither,
}

/// Where the crop sits over a stretch of a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Reframe {
    /// The crop's width and height, as shares of the picture's.
    pub size: (f64, f64),
    /// The way it moves.
    pub along: Along,
    /// One a shot, in order, from the stretch's start to its end.
    pub pieces: Vec<Piece>,
}

/// The crop through one shot.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    /// Where the shot starts showing, in the file's seconds.
    pub from: f64,
    /// Where it stops.
    pub to: f64,
    /// Where the crop rests, in order and apart: it glides from each to
    /// the next.
    pub stops: Vec<Stop>,
}

/// One place the crop rests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    /// From here, in the file's seconds...
    pub from: f64,
    /// ...to here; the same when it only turns there.
    pub to: f64,
    /// Where the crop's middle is, along the way it moves, as a share of
    /// the picture.
    pub at: f64,
}

impl Reframe {
    /// Where the crop's middle is at `t`, in the file's seconds, as
    /// shares of the picture's width and height.
    pub fn centre(&self, t: f64) -> (f64, f64) {
        let along = self.piece(t).map_or(0.5, |piece| piece.at(t));
        match self.along {
            Along::Across => (along, 0.5),
            Along::Down => (0.5, along),
            Along::Neither => (0.5, 0.5),
        }
    }

    /// The crop's size along the way it moves.
    pub fn extent(&self) -> f64 {
        match self.along {
            Along::Across => self.size.0,
            _ => self.size.1,
        }
    }

    /// The shot `t` is in.
    fn piece(&self, t: f64) -> Option<&Piece> {
        let index = self.pieces.partition_point(|piece| piece.to <= t);
        self.pieces
            .get(index.min(self.pieces.len().saturating_sub(1)))
    }
}

impl Piece {
    /// Where the crop is along its way at `t`.
    pub fn at(&self, t: f64) -> f64 {
        let next = self.stops.partition_point(|stop| stop.from <= t);
        let Some(before) = next.checked_sub(1).map(|i| self.stops[i]) else {
            return self.stops.first().map_or(0.5, |stop| stop.at);
        };
        match self.stops.get(next) {
            Some(after) if t > before.to => {
                let u = (t - before.to) / (after.from - before.to);
                before.at + (after.at - before.at) * smooth(u)
            }
            _ => before.at,
        }
    }
}

/// The eased glide: no speed at either end, fastest in the middle.
fn smooth(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// The fastest the crop glides, in its own widths (or heights) a second:
/// a viewer follows a picture sliding at this and not much more.
pub const FASTEST: f64 = 1.0;
/// The most its speed changes, in the same a second each second.
pub const SHARPEST: f64 = 1.5;
/// The shortest glide, in seconds: less looks like a jolt.
const SHORTEST_GLIDE: f64 = 0.5;
/// How far a framed middle may wander from the crop's middle before the
/// crop follows, as a share of half the crop.
const COMFORT: f64 = 0.3;
/// A move smaller than this share of the crop is not made.
const LEAST_MOVE: f64 = 0.15;
/// A shot shorter than this, in seconds, is framed once.
const SHORT_SHOT: f64 = 1.5;
/// Beside a framed head, a share of its width each side kept in the crop
/// too, so a face is not against the edge.
const ROOM: f64 = 0.5;
/// Above a head when the crop moves up and down, a share of its height.
const HEADROOM: f64 = 0.4;
/// Two people are framed together when both fit in this share of the
/// crop...
const FIT: f64 = 0.9;
/// ...at this share of the moments both are seen.
const FIT_MOSTLY: f64 = 0.8;
/// The second person is framed with the first only when they are in the
/// shot at least this share as much.
const SECOND: f32 = 0.5;
/// Seconds those framed may be out of sight before the crop goes to whoever
/// else is there.
const GONE: f64 = 1.5;
/// Moments the aims are steadied over, by their middle value: of people,
/// and of where things move, which wanders more.
const STEADY: usize = 5;
const STEADY_WANDERING: usize = 9;

/// Where a crop of `target`'s shape (its width over its height) sits over
/// a picture of `picture`'s, from the file's second `from` to `to`.
pub fn plan(
    shots: &Shots,
    people: &People,
    picture: f64,
    target: f64,
    from: f64,
    to: f64,
) -> Reframe {
    let (size, along) = if (target / picture - 1.0).abs() < 1e-3 {
        ((1.0, 1.0), Along::Neither)
    } else if target < picture {
        ((target / picture, 1.0), Along::Across)
    } else {
        ((1.0, picture / target), Along::Down)
    };
    let mut edges = vec![from];
    edges.extend(
        shots
            .cuts
            .iter()
            .map(|cut| cut.at)
            .filter(|at| *at > from && *at < to),
    );
    edges.push(to);
    let mut reframe = Reframe {
        size,
        along,
        pieces: Vec::new(),
    };
    let (extent, tall) = (reframe.extent(), size.1);
    reframe.pieces = edges
        .windows(2)
        .filter(|pair| pair[1] > pair[0])
        .map(|pair| {
            let (from, to) = (pair[0], pair[1]);
            let stops = match along {
                Along::Neither => vec![Stop { from, to, at: 0.5 }],
                _ => frame_shot(people.between(from, to), along, extent, tall, from, to),
            };
            Piece { from, to, stops }
        })
        .collect();
    reframe
}

/// What the crop should hold at one moment, along its way.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Aim {
    /// Where its middle would best be.
    best: f64,
    /// What should be inside it: from...
    low: f64,
    /// ...to.
    high: f64,
}

/// The stops of one shot: `samples` its moments, `extent` the crop's
/// size along its way and `tall` its height, from `from` to `to`.
fn frame_shot(
    samples: &[Sample],
    along: Along,
    extent: f64,
    tall: f64,
    from: f64,
    to: f64,
) -> Vec<Stop> {
    let half = extent / 2.0;
    let clamp = |x: f64| x.clamp(half, 1.0 - half);
    let Aims {
        aims,
        avoid,
        wandering,
    } = aims(samples, along, extent, tall);
    let Some(first) = aims.iter().position(Option::is_some) else {
        return vec![Stop { from, to, at: 0.5 }];
    };
    // A moment nothing was seen in holds what was seen last.
    let mut last = aims[first];
    let mut aims: Vec<Aim> = aims
        .into_iter()
        .filter_map(|aim| {
            last = aim.or(last);
            last
        })
        .collect();
    steady(&mut aims, if wandering { STEADY_WANDERING } else { STEADY });
    let times: Vec<f64> = samples.iter().map(|s| s.at).collect();

    // Where the crop's middle keeps the aim inside it, and where it
    // keeps the aim's middle comfortably near its own.
    let must: Vec<(f64, f64)> = aims
        .iter()
        .map(|aim| {
            let (a, b) = (clamp(aim.high - half), clamp(aim.low + half));
            if a <= b {
                (a, b)
            } else {
                (clamp(aim.best), clamp(aim.best))
            }
        })
        .collect();
    let comfort: Vec<(f64, f64)> = aims
        .iter()
        .zip(&must)
        .zip(&avoid)
        .map(|((aim, must), avoid)| {
            let (a, b) = (
                (aim.best - COMFORT * half).max(must.0),
                (aim.best + COMFORT * half).min(must.1),
            );
            let near = aim.best.clamp(must.0, must.1);
            let room = if a <= b { (a, b) } else { (near, near) };
            whole_heads(room, avoid, half, aim.best)
        })
        .collect();

    // The fewest rests that keep each moment comfortable: as long a run
    // as one place suits.
    let mut runs: Vec<Run> = Vec::new();
    let mut start = 0;
    let (mut low, mut high) = comfort[0];
    for (index, (a, b)) in comfort.iter().enumerate().skip(1) {
        let (l, h) = (low.max(*a), high.min(*b));
        if l <= h {
            (low, high) = (l, h);
        } else {
            runs.push(Run::new(start, index - 1, &aims, (low, high)));
            start = index;
            (low, high) = (*a, *b);
        }
    }
    runs.push(Run::new(start, comfort.len() - 1, &aims, (low, high)));

    // Small moves are not made: two rests near each other are one, where
    // one place keeps both inside.
    let mut merged: Vec<Run> = Vec::new();
    for run in runs {
        if let Some(before) = merged.last_mut()
            && (run.at - before.at).abs() < LEAST_MOVE * extent
            && let Some(both) = within(&must[before.first..=run.last])
        {
            let best = mean(&aims[before.first..=run.last]);
            *before = Run {
                first: before.first,
                last: run.last,
                at: best.clamp(both.0, both.1),
            };
            continue;
        }
        merged.push(run);
    }

    // Framed once: where the shot is best seen from, kept inside.
    let once = || {
        let middle = median(aims.iter().map(|aim| aim.best).collect());
        let at = match within(&must) {
            Some((a, b)) => middle.clamp(a, b),
            None => clamp(middle),
        };
        vec![Stop { from, to, at }]
    };
    if merged.len() < 2 {
        let at = merged.first().map_or(0.5, |run| run.at);
        return vec![Stop { from, to, at }];
    }
    if to - from < SHORT_SHOT {
        return once();
    }
    let count = merged.len();
    let mut stops: Vec<Stop> = merged
        .iter()
        .enumerate()
        .map(|(index, run)| Stop {
            from: if index == 0 { from } else { times[run.first] },
            to: if index + 1 == count {
                to
            } else {
                times[run.last]
            },
            at: run.at,
        })
        .collect();
    let glide = |a: f64, b: f64| glide_time((b - a).abs() / extent);
    if make_room(&mut stops, &glide, from, to) {
        stops
    } else {
        once()
    }
}

/// A run of moments one rest suits.
#[derive(Clone, Copy, Debug)]
struct Run {
    first: usize,
    last: usize,
    at: f64,
}

impl Run {
    fn new(first: usize, last: usize, aims: &[Aim], (low, high): (f64, f64)) -> Run {
        Run {
            first,
            last,
            at: mean(&aims[first..=last]).clamp(low, high),
        }
    }
}

fn mean(aims: &[Aim]) -> f64 {
    aims.iter().map(|aim| aim.best).sum::<f64>() / aims.len().max(1) as f64
}

fn median(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return 0.5;
    }
    let middle = values.len() / 2;
    *values.select_nth_unstable_by(middle, f64::total_cmp).1
}

/// Where every one of `spans` holds, if anywhere.
fn within(spans: &[(f64, f64)]) -> Option<(f64, f64)> {
    let low = spans.iter().map(|s| s.0).fold(f64::MIN, f64::max);
    let high = spans.iter().map(|s| s.1).fold(f64::MAX, f64::min);
    (low <= high).then_some((low, high))
}

/// How long a glide over `travel` crops takes, at the gentlest it may:
/// an eased glide's top speed is one and a half times its average, and
/// its sharpest change of speed six times its travel over its time
/// squared.
fn glide_time(travel: f64) -> f64 {
    if travel < 1e-9 {
        return 0.0;
    }
    (1.5 * travel / FASTEST)
        .max((6.0 * travel / SHARPEST).sqrt())
        .max(SHORTEST_GLIDE)
}

/// Gives every glide between `stops` the time it needs, centred on where
/// the rests meet, taken from the rests either side. A rest left no time
/// goes: the glides either side of it become one when they go the same
/// way, and when they turn, the crop turns short of it rather than glide
/// faster. `false` when the shot cannot hold its glides.
fn make_room(stops: &mut Vec<Stop>, glide: &dyn Fn(f64, f64) -> f64, from: f64, to: f64) -> bool {
    for _ in 0..4 * stops.len() + 8 {
        if stops.len() < 2 {
            return true;
        }
        // Each gap widened to its glide, about its middle.
        for k in 0..stops.len() - 1 {
            let need = glide(stops[k].at, stops[k + 1].at);
            let have = stops[k + 1].from - stops[k].to;
            if have < need {
                let middle = (stops[k].to + stops[k + 1].from) / 2.0;
                stops[k].to = middle - need / 2.0;
                stops[k + 1].from = middle + need / 2.0;
            }
        }
        // The shot's ends do not move: a glide that would start before
        // the shot starts with it, and one that would end after it ends
        // with it.
        let last = stops.len() - 1;
        if stops[0].to < from {
            let need = glide(stops[0].at, stops[1].at);
            stops[0].to = from;
            stops[1].from = stops[1].from.max(from + need);
        }
        if stops[last].from > to {
            let need = glide(stops[last - 1].at, stops[last].at);
            stops[last].from = to;
            stops[last - 1].to = stops[last - 1].to.min(to - need);
        }
        stops[0].from = from;
        stops[last].to = to;
        let Some(j) = stops.iter().position(|stop| stop.to < stop.from - 1e-9) else {
            return stops
                .windows(2)
                .all(|pair| pair[1].from - pair[0].to >= glide(pair[0].at, pair[1].at) - 1e-6);
        };
        if j == 0 || j == last {
            // An end of the shot with no time to rest in: what the glide
            // to it could not reach is not reached.
            if stops.len() == 2 {
                return false;
            }
            stops.remove(j);
            continue;
        }
        let (a, b, c) = (stops[j - 1].at, stops[j].at, stops[j + 1].at);
        if (b - a) * (c - b) >= 0.0 {
            // Two glides one way: one glide, through.
            stops.remove(j);
            continue;
        }
        // A turn: the crop goes as far toward it as the time allows.
        let room = stops[j + 1].from - stops[j - 1].to;
        let nearer = if (b - a).abs() < (b - c).abs() { a } else { c };
        let fits = |at: f64| glide(a, at) + glide(at, c) <= room + 1e-9;
        if !fits(nearer) {
            stops.remove(j);
            continue;
        }
        let (mut short, mut long) = (nearer, b);
        if fits(long) {
            short = long;
        } else {
            for _ in 0..40 {
                let mid = (short + long) / 2.0;
                if fits(mid) {
                    short = mid;
                } else {
                    long = mid;
                }
            }
        }
        if (short - nearer).abs() < 1e-9 {
            stops.remove(j);
            continue;
        }
        let first = glide(a, short);
        let spare = (room - first - glide(short, c)).max(0.0);
        let at = stops[j - 1].to + first + spare / 2.0;
        stops[j] = Stop {
            from: at,
            to: at,
            at: short,
        };
    }
    false
}

/// `room` less the places where the crop's edge, `half` from its middle,
/// would pass through one of the heads in `avoid`: the part nearest
/// `best`, or `room` as it is when every part of it would.
fn whole_heads(room: (f64, f64), avoid: &[(f64, f64)], half: f64, best: f64) -> (f64, f64) {
    let mut parts = vec![room];
    for (low, high) in avoid {
        for cut in [(low - half, high - half), (low + half, high + half)] {
            parts = parts
                .into_iter()
                .flat_map(|(a, b)| {
                    let mut left = Vec::new();
                    if a < cut.0 {
                        left.push((a, b.min(cut.0)));
                    }
                    if b > cut.1 {
                        left.push((a.max(cut.1), b));
                    }
                    left
                })
                .collect();
        }
    }
    parts
        .into_iter()
        .min_by(|x, y| distance(*x, best).total_cmp(&distance(*y, best)))
        .unwrap_or(room)
}

fn distance((a, b): (f64, f64), x: f64) -> f64 {
    if x < a {
        a - x
    } else if x > b {
        x - b
    } else {
        0.0
    }
}

/// What a shot's crop aims at.
struct Aims {
    /// Each moment's aim; `None` where nothing was seen to aim at.
    aims: Vec<Option<Aim>>,
    /// Each moment's heads not framed, for the crop's edges to keep off.
    avoid: Vec<Vec<(f64, f64)>>,
    /// Aimed only where the picture's interest is, which wanders more
    /// than people do.
    wandering: bool,
}

/// Who a shot frames, and so where its crop aims.
fn aims(samples: &[Sample], along: Along, extent: f64, tall: f64) -> Aims {
    let span = |area: &Area| match along {
        Along::Down => (f64::from(area.top), f64::from(area.bottom)),
        _ => (f64::from(area.left), f64::from(area.right)),
    };
    // Who is in the shot most, and largest.
    let mut presence: HashMap<u32, f32> = HashMap::new();
    for sample in samples {
        for seen in &sample.people {
            let (a, b) = span(&seen.head);
            *presence.entry(seen.who).or_default() += seen.sure * (b - a) as f32;
        }
    }
    let mut ranked: Vec<(u32, f32)> = presence.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let region = |head: &Area| {
        let (a, b) = span(head);
        let size = b - a;
        match along {
            Along::Down => Aim {
                // The eyes, a little under halfway down a head, a third of
                // the way down the crop.
                best: a + 0.45 * size + tall / 6.0,
                low: a - HEADROOM * size,
                high: b + 0.25 * size,
            },
            _ => Aim {
                best: (a + b) / 2.0,
                low: a - ROOM * size,
                high: b + ROOM * size,
            },
        }
    };
    let join = |x: Aim, y: Aim| Aim {
        best: (x.best + y.best) / 2.0,
        low: x.low.min(y.low),
        high: x.high.max(y.high),
    };
    let mut framed: Vec<u32> = ranked.first().map(|r| r.0).into_iter().collect();
    if let [first, second, ..] = ranked.as_slice()
        && second.1 >= SECOND * first.1
    {
        let (mut both, mut fit) = (0usize, 0usize);
        for sample in samples {
            let find = |who: u32| sample.people.iter().find(|p| p.who == who);
            if let (Some(a), Some(b)) = (find(first.0), find(second.0)) {
                both += 1;
                let aim = join(region(&a.head), region(&b.head));
                if aim.high - aim.low <= FIT * extent {
                    fit += 1;
                }
            }
        }
        if both > 0 && fit as f64 >= FIT_MOSTLY * both as f64 {
            framed.push(second.0);
        }
    }
    let wandering = framed.is_empty();
    let mut out = Aims {
        aims: Vec::with_capacity(samples.len()),
        avoid: Vec::with_capacity(samples.len()),
        wandering,
    };
    for sample in samples {
        let aim = if wandering {
            sample.interest.map(|area| {
                let (a, b) = span(&area);
                let middle = (a + b) / 2.0;
                // All of it when it fits; its middle when it does not.
                let reach = if b - a <= extent {
                    (b - a) / 2.0
                } else {
                    0.1 * extent
                };
                Aim {
                    best: middle,
                    low: middle - reach,
                    high: middle + reach,
                }
            })
        } else {
            sample
                .people
                .iter()
                .filter(|p| framed.contains(&p.who))
                .map(|p| region(&p.head))
                .reduce(join)
        };
        out.aims.push(aim);
        out.avoid.push(
            sample
                .people
                .iter()
                .filter(|p| !framed.contains(&p.who))
                .map(|p| span(&p.head))
                .collect(),
        );
    }
    if !wandering {
        // Those framed gone a good while, with somebody else there: that
        // stretch is the others', or the same people met again.
        let mut start = 0;
        while start < samples.len() {
            let end = start
                + out.aims[start..]
                    .iter()
                    .take_while(|aim| aim.is_none())
                    .count();
            let gone = &samples[start..end];
            if gone.len() as f64 > GONE * RATE
                && gone.iter().any(|sample| !sample.people.is_empty())
            {
                let others = aims(gone, along, extent, tall);
                out.aims.splice(start..end, others.aims);
                out.avoid.splice(start..end, others.avoid);
            }
            start = end + 1;
        }
    }
    out
}

/// Each of an aim's numbers the middle of the `width` moments around it:
/// a moment the finder got wrong does not move the crop.
fn steady(aims: &mut [Aim], width: usize) {
    let half = width / 2;
    let was = aims.to_vec();
    let pick = |range: &[Aim], number: fn(&Aim) -> f64| median(range.iter().map(number).collect());
    for (index, aim) in aims.iter_mut().enumerate() {
        let range = &was[index.saturating_sub(half)..(index + half + 1).min(was.len())];
        *aim = Aim {
            best: pick(range, |a| a.best),
            low: pick(range, |a| a.low),
            high: pick(range, |a| a.high),
        };
    }
}

// ----- One edit of a clip -----

/// The eased glide as a key's curve: with its handles a third of the
/// way along in time, the curve is the glide exactly.
const GLIDE: Ease = Ease::Bezier {
    x1: 1.0 / 3.0,
    y1: 0.0,
    x2: 2.0 / 3.0,
    y2: 1.0,
};

/// A clip whose picture is larger than its timeline's frame, and what of
/// its file it shows: what to find the people in to frame it by them.
#[derive(Clone, Debug, PartialEq)]
pub struct Overflow {
    /// The clip.
    pub clip: ItemId,
    /// Its file.
    pub path: String,
    /// The seconds of the file it shows.
    pub window: (f64, f64),
}

/// The videos of a timeline that fill its frame from the middle, with more
/// picture than the frame shows: placed there by the edit that made the
/// frame, and by nobody's hand.
pub fn overflowing(model: &Model, sequence: SequenceId) -> Vec<Overflow> {
    let Some(frame) = model.sequences.get(sequence).map(|s| &s.frame) else {
        return Vec::new();
    };
    let (fw, fh) = (f64::from(frame.width.get()), f64::from(frame.height.get()));
    let mut out = Vec::new();
    for (lane, _) in model.lanes.index().of(sequence) {
        for (clip, _, _) in model.items.index().on_lane(lane) {
            let Some(item) = model.items.get(clip) else {
                continue;
            };
            let Some(media) = cut_of(item).and_then(|cut| model.media.get(cut.media)) else {
                continue;
            };
            let (Some(size), Some(window)) = (media.size, window(item)) else {
                continue;
            };
            let picture = &item.picture;
            let crop = picture.crop.unwrap_or(Crop {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            });
            let (w, h) = (
                f64::from(size.width.get()) * (1.0 - crop.left - crop.right),
                f64::from(size.height.get()) * (1.0 - crop.top - crop.bottom),
            );
            if media.kind != MediaKind::Video || media.path.is_empty() || w <= 0.0 || h <= 0.0 {
                continue;
            }
            let cover = (fw / w).max(fh / h) / (fw / w).min(fh / h);
            let is = |number: &Animated<f64>, value: f64| {
                !number.is_keyed() && (number.value - value).abs() < 1e-3
            };
            if cover > 1.0 + 1e-3
                && is(&picture.scale, cover)
                && is(&picture.offset_x, 0.0)
                && is(&picture.offset_y, 0.0)
                && is(&picture.rotation, 0.0)
                && is(&picture.stretch_x, 1.0)
                && is(&picture.stretch_y, 1.0)
            {
                out.push(Overflow {
                    clip,
                    path: media.path.clone(),
                    window,
                });
            }
        }
    }
    out
}

/// The edit that keeps the people of `clip` in its timeline's frame: its
/// picture scaled to cover the frame and moved as [`plan`] says, by keys
/// on its offset. `None` when it is not a video shown upright, or its
/// timeline's frame is the picture's own shape.
pub fn command(model: &Model, clip: ItemId, shots: &Shots, people: &People) -> Option<Command> {
    let item = model.items.get(clip)?;
    let cut = cut_of(item)?;
    let media = model.media.get(cut.media)?;
    if media.kind != MediaKind::Video
        || cut.take != Take::Whole
        || item.picture.rotation.value.abs() > 1e-9
        || item.picture.rotation.is_keyed()
    {
        return None;
    }
    let size = media.size?;
    let sequence = model
        .lanes
        .get(item.lane)
        .and_then(|lane| model.sequences.get(lane.sequence))?;
    let (fw, fh) = (
        f64::from(sequence.frame.width.get()),
        f64::from(sequence.frame.height.get()),
    );
    let crop = item.picture.crop.unwrap_or(Crop {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    });
    let (w, h) = (
        f64::from(size.width.get()) * (1.0 - crop.left - crop.right),
        f64::from(size.height.get()) * (1.0 - crop.top - crop.bottom),
    );
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let (from, to) = window(item)?;
    let seen = as_shown(
        people,
        from,
        to,
        &crop,
        item.picture.flip_h,
        item.picture.flip_v,
    );
    let plan = plan(shots, &seen, w / h, fw / fh, from, to);
    if plan.along == Along::Neither {
        return None;
    }

    // Scaled so the crop's width fills the frame's; moved so its middle
    // is the frame's.
    let fit = (fw / w).min(fh / h);
    let scale = fw / (plan.size.0 * w * fit);
    let (property, offset) = match plan.along {
        Along::Across => (KeyProperty::OffsetX, -1.0 / plan.size.0),
        _ => (KeyProperty::OffsetY, -1.0 / plan.size.1),
    };
    let offset = |at: f64| (at - 0.5) * offset;
    let keys = keys(model, clip, &plan)?;
    let still = keys.first().map_or(0.0, |key| offset(key.along));
    let mut commands: Vec<Command> = [
        KeyProperty::Scale,
        KeyProperty::OffsetX,
        KeyProperty::OffsetY,
        KeyProperty::StretchX,
        KeyProperty::StretchY,
    ]
    .into_iter()
    .map(|property| Command::ClearClipKeys {
        item: clip,
        property,
    })
    .collect();
    let across = property == KeyProperty::OffsetX;
    commands.push(Command::SetClipTransform {
        item: clip,
        offset_x: Some(if across { still } else { 0.0 }),
        offset_y: Some(if across { 0.0 } else { still }),
        rotation: None,
        scale: Some(scale),
        stretch_x: Some(1.0),
        stretch_y: Some(1.0),
    });
    // One place throughout needs no keys.
    if keys
        .iter()
        .any(|key| (key.along - keys[0].along).abs() > 1e-9)
    {
        commands.extend(keys.iter().map(|key| Command::SetClipKey {
            item: clip,
            property,
            at: key.at,
            value: offset(key.along),
            ease: key.ease.clone(),
        }));
    }
    Some(Command::Batch { commands })
}

/// One key of the crop's place, on the clip's content time.
#[derive(Clone, Debug, PartialEq)]
struct PlaceKey {
    at: Tick,
    /// Where the crop's middle is along its way.
    along: f64,
    /// How it is reached from the key before.
    ease: Ease,
}

/// The plan as keys on `clip`'s content time, through its speed: one
/// where each rest starts and ends, and at a cut two, on the last frame
/// of the one shot and the first of the next, so no frame of the
/// timeline shows anything between.
fn keys(model: &Model, clip: ItemId, plan: &Reframe) -> Option<Vec<PlaceKey>> {
    let item = model.items.get(clip)?;
    let map = &cut_of(item)?.time;
    let rate = model
        .lanes
        .get(item.lane)
        .and_then(|lane| model.sequences.get(lane.sequence))
        .map(|sequence| sequence.frame.rate)?;
    let span = (item.offset, item.offset + item.len);
    let mut keys: Vec<PlaceKey> = Vec::new();
    let mut key = |at: Tick, along: f64| {
        keys.push(PlaceKey {
            at,
            along,
            ease: Ease::LINEAR,
        });
    };
    let count = plan.pieces.len();
    for (index, piece) in plan.pieces.iter().enumerate() {
        for stop in &piece.stops {
            for t in [stop.from, stop.to] {
                // A shot's ends at a cut are keyed on frames, below.
                let at_cut = (t <= piece.from && index > 0) || (t >= piece.to && index + 1 < count);
                if !at_cut && let Some(at) = content_at(map, t, span) {
                    key(at, stop.at);
                }
            }
        }
    }
    for pair in plan.pieces.windows(2) {
        let cut = pair[0].to;
        let Some(c) = content_at(map, cut, span) else {
            continue;
        };
        let Some(k) = rate.frame_at(item.start + (c - item.offset)) else {
            continue;
        };
        // A frame's content tick and the second of the file it shows.
        let shown = |frame: i64| -> Option<(Tick, f64)> {
            let start = rate.frame_start(frame)?;
            let content = item.offset + (start - item.start);
            Some((content, map.source_of(content)?.display_seconds()))
        };
        for frame in [k - 1, k, k + 1] {
            let (Some((c0, s0)), Some((c1, s1))) = (shown(frame), shown(frame + 1)) else {
                continue;
            };
            if (s0 < cut) != (s1 < cut) {
                for (c, s) in [(c0, s0), (c1, s1)] {
                    let piece = if s < cut { &pair[0] } else { &pair[1] };
                    if c >= span.0 && c <= span.1 {
                        key(c, piece.at(s));
                    }
                }
                break;
            }
        }
    }
    keys.sort_by_key(|key| key.at);
    // A key within a hair of the one before would replace it: it goes.
    let mut kept: Vec<PlaceKey> = Vec::with_capacity(keys.len());
    for key in keys {
        if kept.last().is_none_or(|last| key.at - last.at > HAIR) {
            kept.push(key);
        }
    }
    // Between two keys of one shot that differ, the crop glides.
    let shot_of = |at: Tick| {
        map.source_of(at).map(|source| {
            let t = source.display_seconds();
            plan.pieces.partition_point(|piece| piece.to <= t)
        })
    };
    for index in 1..kept.len() {
        let (a, b) = (kept[index - 1].at, kept[index].at);
        let middle = Tick::new(a.get() + (b.get() - a.get()) / 2);
        let one_shot =
            shot_of(a).is_some_and(|s| shot_of(middle) == Some(s) && shot_of(b) == Some(s));
        if one_shot && (kept[index].along - kept[index - 1].along).abs() > 1e-9 {
            kept[index].ease = GLIDE;
        }
    }
    Some(kept)
}

/// The content tick in `span` at which `map` shows the file's second `t`:
/// found by halving, since a map runs one way all along.
fn content_at(map: &TimeMap, t: f64, (low, high): (Tick, Tick)) -> Option<Tick> {
    let source = |c: i64| map.source_of(Tick::new(c)).map(Tick::display_seconds);
    let (a, b) = (source(low.get())?, source(high.get())?);
    if t < a.min(b) - 1e-6 || t > a.max(b) + 1e-6 {
        return None;
    }
    let rising = b >= a;
    let (mut lo, mut hi) = (low.get(), high.get());
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if (source(mid)? < t) == rising {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let off = |c: i64| source(c).map_or(f64::MAX, |s| (s - t).abs());
    Some(Tick::new(if off(lo) <= off(hi) { lo } else { hi }))
}

/// The people from `from` to `to` as the clip shows its picture: in
/// shares of what its crop leaves, and mirrored as it is.
fn as_shown(
    people: &People,
    from: f64,
    to: f64,
    crop: &Crop,
    flip_h: bool,
    flip_v: bool,
) -> People {
    let (left, top) = (crop.left as f32, crop.top as f32);
    let (w, h) = (
        (1.0 - crop.left - crop.right) as f32,
        (1.0 - crop.top - crop.bottom) as f32,
    );
    let shown = |area: Area| {
        let mut out = Area {
            left: (area.left - left) / w,
            top: (area.top - top) / h,
            right: (area.right - left) / w,
            bottom: (area.bottom - top) / h,
        };
        if flip_h {
            (out.left, out.right) = (1.0 - out.right, 1.0 - out.left);
        }
        if flip_v {
            (out.top, out.bottom) = (1.0 - out.bottom, 1.0 - out.top);
        }
        out
    };
    People {
        seconds: people.seconds,
        samples: people
            .between(from, to)
            .iter()
            .map(|sample| Sample {
                at: sample.at,
                people: sample
                    .people
                    .iter()
                    .map(|seen| Seen {
                        body: shown(seen.body),
                        head: shown(seen.head),
                        ..*seen
                    })
                    .collect(),
                interest: sample.interest.map(shown),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shots::{Change, Cut, Shot};
    use crate::synthetic::Dice;
    use concat_doc::commands::{Edge, made, speed_from_decimal};
    use concat_doc::model::{Media, Size};
    use concat_doc::{AnyId, Document, TICKS_PER_SECOND, TickDur, TickLen};

    const WIDE: f64 = 16.0 / 9.0;
    const TALL: f64 = 9.0 / 16.0;

    /// Shots of a file `seconds` long cut at `cuts`.
    fn shots(seconds: f64, cuts: &[f64]) -> Shots {
        let mut edges = vec![0.0];
        edges.extend_from_slice(cuts);
        edges.push(seconds);
        Shots {
            seconds,
            cuts: cuts
                .iter()
                .map(|at| Cut {
                    at: *at,
                    kind: Change::Cut,
                    span: (*at, *at),
                })
                .collect(),
            shots: edges
                .windows(2)
                .map(|pair| Shot {
                    from: pair[0],
                    to: pair[1],
                    ..Default::default()
                })
                .collect(),
        }
    }

    /// A head `size` wide with its middle at `x` and its top at `y`.
    fn head(x: f64, y: f64, size: f64) -> Area {
        let half = (size / 2.0) as f32;
        let (x, y) = (x as f32, y as f32);
        Area {
            left: x - half,
            top: y,
            right: x + half,
            bottom: y + 2.2 * half,
        }
    }

    /// People seen [`RATE`] times a second for `seconds`, `where_` saying
    /// who is where at each moment: `(who, middle, size)`.
    fn seen(seconds: f64, where_: &dyn Fn(f64) -> Vec<(u32, f64, f64)>) -> People {
        let count = (seconds * RATE).round() as usize;
        People {
            seconds,
            samples: (0..count)
                .map(|k| {
                    let at = k as f64 / RATE;
                    Sample {
                        at,
                        people: where_(at)
                            .into_iter()
                            .map(|(who, x, size)| {
                                let head = head(x, 0.2, size);
                                Seen {
                                    who,
                                    body: Area {
                                        bottom: 1.0,
                                        ..head
                                    },
                                    head,
                                    sure: 0.9,
                                }
                            })
                            .collect(),
                        interest: None,
                    }
                })
                .collect(),
        }
    }

    /// The crop's middle, along its way, at every 120th of a second.
    fn path(plan: &Reframe, seconds: f64) -> Vec<(f64, f64)> {
        let steps = (seconds * 120.0) as usize;
        (0..steps)
            .map(|k| {
                let t = k as f64 / 120.0;
                let (x, y) = plan.centre(t);
                (t, if plan.along == Along::Down { y } else { x })
            })
            .collect()
    }

    /// Checks what holds of every plan: inside the picture, and within a
    /// shot never faster nor turning more sharply than allowed.
    fn sound(plan: &Reframe, seconds: f64, cuts: &[f64]) {
        let extent = plan.extent();
        let half = extent / 2.0;
        let path = path(plan, seconds);
        let dt = 1.0 / 120.0;
        for (t, x) in &path {
            assert!(
                *x >= half - 1e-9 && *x <= 1.0 - half + 1e-9,
                "outside at {t}: {x}"
            );
        }
        let crosses = |a: f64, b: f64| cuts.iter().any(|cut| a < *cut && b >= *cut);
        for pair in path.windows(2) {
            if crosses(pair[0].0, pair[1].0) {
                continue;
            }
            let speed = (pair[1].1 - pair[0].1).abs() / dt / extent;
            assert!(speed <= FASTEST * 1.01, "{speed} crops/s at {}", pair[0].0);
        }
        for three in path.windows(3) {
            if crosses(three[0].0, three[2].0) {
                continue;
            }
            let change = (three[2].1 - 2.0 * three[1].1 + three[0].1).abs() / (dt * dt) / extent;
            assert!(
                change <= SHARPEST * 1.01,
                "{change} crops/s² at {}",
                three[1].0
            );
        }
    }

    #[test]
    fn someone_standing_still_is_framed_once() {
        let mut dice = Dice::new(1);
        let mut wobble: Vec<f64> = (0..40)
            .map(|_| (dice.next() % 1000) as f64 / 1000.0 * 0.02 - 0.01)
            .collect();
        wobble.reverse();
        let people = seen(10.0, &|at| {
            vec![(0, 0.7 + wobble[(at * RATE) as usize], 0.06)]
        });
        let plan = plan(&shots(10.0, &[]), &people, WIDE, TALL, 0.0, 10.0);
        assert_eq!(plan.along, Along::Across);
        assert_eq!(plan.pieces.len(), 1);
        assert_eq!(plan.pieces[0].stops.len(), 1, "{plan:?}");
        assert!((plan.pieces[0].stops[0].at - 0.7).abs() < 0.02, "{plan:?}");
        sound(&plan, 10.0, &[]);
    }

    #[test]
    fn a_walk_is_followed_in_one_glide_and_rested_after() {
        // Standing at a quarter, across to three quarters in two seconds,
        // standing there.
        let x = |at: f64| 0.25 + 0.5 * ((at - 3.0) / 2.0).clamp(0.0, 1.0);
        let people = seen(9.0, &|at| vec![(0, x(at), 0.06)]);
        let plan = plan(&shots(9.0, &[]), &people, WIDE, TALL, 0.0, 9.0);
        let stops = &plan.pieces[0].stops;
        assert!((stops[0].at - 0.25).abs() < 0.03, "{stops:?}");
        assert!((stops.last().unwrap().at - 0.75).abs() < 0.03, "{stops:?}");
        assert!(stops.len() <= 3, "{stops:?}");
        // Never back the way it came.
        let path = path(&plan, 9.0);
        assert!(path.windows(2).all(|p| p[1].1 >= p[0].1 - 1e-12));
        // Their head kept in the crop all along.
        let half = plan.extent() / 2.0;
        for (t, at) in &path {
            assert!((x(*t) - at).abs() + 0.03 <= half, "{t}: {} {at}", x(*t));
        }
        sound(&plan, 9.0, &[]);
    }

    /// Somebody walking across is told apart from themselves halfway: the
    /// crop is on them all along, whichever they are called.
    #[test]
    fn someone_taken_for_another_is_still_in_the_frame() {
        let x = |at: f64| 0.2 + 0.55 * ((at - 10.0) / 4.0).clamp(0.0, 1.0);
        let people = seen(40.0, &|at| vec![(u32::from(at > 12.0), x(at), 0.06)]);
        let plan = plan(&shots(40.0, &[]), &people, WIDE, TALL, 0.0, 40.0);
        sound(&plan, 40.0, &[]);
        for (at, middle) in path(&plan, 40.0) {
            assert!(
                (middle - x(at)).abs() < plan.size.0 / 2.0,
                "{at}: {middle} against {}",
                x(at)
            );
        }
    }

    #[test]
    fn the_crop_jumps_at_a_cut_and_only_there() {
        let people = seen(8.0, &|at| {
            vec![if at < 4.0 {
                (0, 0.2, 0.06)
            } else {
                (1, 0.8, 0.06)
            }]
        });
        let plan = plan(&shots(8.0, &[4.0]), &people, WIDE, TALL, 0.0, 8.0);
        assert_eq!(plan.pieces.len(), 2);
        let (before, after) = (plan.centre(3.999).0, plan.centre(4.0).0);
        assert!(before < 0.3 && after > 0.7, "{before} {after}");
        assert_eq!(plan.pieces[0].stops.len(), 1);
        assert_eq!(plan.pieces[1].stops.len(), 1);
        sound(&plan, 8.0, &[4.0]);
    }

    #[test]
    fn two_who_fit_are_framed_together_and_the_crop_keeps_off_a_head() {
        let together = seen(6.0, &|_| vec![(0, 0.46, 0.05), (1, 0.56, 0.05)]);
        let plan_ = plan(&shots(6.0, &[]), &together, WIDE, TALL, 0.0, 6.0);
        assert!((plan_.centre(3.0).0 - 0.51).abs() < 0.02, "{plan_:?}");

        // Too far apart to frame both: the larger is framed, and the
        // crop's edge passes beside the other's head.
        let apart = seen(6.0, &|_| vec![(0, 0.4, 0.07), (1, 0.62, 0.05)]);
        let plan_ = plan(&shots(6.0, &[]), &apart, WIDE, TALL, 0.0, 6.0);
        let (x, half) = (plan_.centre(3.0).0, plan_.extent() / 2.0);
        assert!((x - 0.4).abs() < half - 0.035 - 0.03, "{x}");
        let other = head(0.62, 0.2, 0.05);
        let (l, r) = (f64::from(other.left), f64::from(other.right));
        let (edge_l, edge_r) = (x - half, x + half);
        assert!(
            !((l < edge_r && edge_r < r) || (l < edge_l && edge_l < r)),
            "an edge through a head: {edge_l}..{edge_r} {l}..{r}"
        );
    }

    #[test]
    fn with_nobody_the_crop_goes_where_something_moves_or_stays_in_the_middle() {
        let empty = seen(4.0, &|_| Vec::new());
        let plan_ = plan(&shots(4.0, &[]), &empty, WIDE, TALL, 0.0, 4.0);
        assert_eq!(plan_.centre(2.0), (0.5, 0.5));

        let mut moving = empty.clone();
        for sample in &mut moving.samples {
            sample.interest = Some(head(0.8, 0.3, 0.1));
        }
        let plan_ = plan(&shots(4.0, &[]), &moving, WIDE, TALL, 0.0, 4.0);
        assert!((plan_.centre(2.0).0 - 0.8).abs() < 0.01, "{plan_:?}");
    }

    #[test]
    fn a_wide_crop_of_a_tall_picture_leaves_room_over_the_head() {
        // A phone's picture made square: the crop moves up and down.
        let people = seen(4.0, &|_| vec![(0, 0.5, 0.2)]);
        let plan_ = plan(&shots(4.0, &[]), &people, TALL, 1.0, 0.0, 4.0);
        assert_eq!(plan_.along, Along::Down);
        let (_, y) = plan_.centre(2.0);
        let (top, bottom) = (y - plan_.size.1 / 2.0, y + plan_.size.1 / 2.0);
        let face = head(0.5, 0.2, 0.2);
        let (crown, chin) = (f64::from(face.top), f64::from(face.bottom));
        assert!(top < crown - 0.02 && chin < bottom, "{top}..{bottom}");
        // The eyes in the top half of the crop.
        let eyes = crown + 0.45 * (chin - crown);
        assert!((eyes - top) / plan_.size.1 < 0.5, "{y}");
    }

    /// Someone moving about a shot as people do: standing a while, then
    /// walking somewhere else no faster than `pace` pictures a second.
    fn wander(dice: &mut Dice, from: f64, to: f64, pace: f64, lo: f64, hi: f64) -> Vec<(f64, f64)> {
        let mut unit = || (dice.next() % 10_000) as f64 / 10_000.0;
        let mut out = vec![(from, lo + (hi - lo) * unit())];
        let mut t = from;
        while t < to {
            let (_, x) = *out.last().unwrap();
            t += 0.5 + 3.0 * unit();
            let next = lo + (hi - lo) * unit();
            let walk = (next - x).abs() / (pace * (0.3 + 0.7 * unit()));
            out.push((t, x));
            t += walk;
            out.push((t, next));
        }
        out
    }

    fn at(walk: &[(f64, f64)], t: f64) -> f64 {
        let i = walk.partition_point(|p| p.0 <= t);
        match (i.checked_sub(1).map(|i| walk[i]), walk.get(i)) {
            (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0),
            (Some(a), None) => a.1,
            (None, Some(b)) => b.1,
            (None, None) => 0.5,
        }
    }

    #[test]
    fn any_path_stays_inside_moves_gently_and_keeps_the_subject() {
        let mut dice = Dice::new(7);
        let mut kept = 0usize;
        let mut moments = 0usize;
        for case in 0..300 {
            let mut unit = || (dice.next() % 10_000) as f64 / 10_000.0;
            let seconds = 3.0 + 25.0 * unit();
            let target = [TALL, 1.0, 0.8][case % 3];
            // Up to three cuts, none right beside another.
            let mut cuts: Vec<f64> = (0..(unit() * 4.0) as usize)
                .map(|_| (0.5 + (seconds - 1.0) * unit()) + 0.01)
                .filter(|c| *c < seconds)
                .collect();
            cuts.sort_by(f64::total_cmp);
            cuts.dedup_by(|a, b| (*a - *b).abs() < 0.3);
            let extent = target / WIDE;
            let size = 0.03 + 0.05 * unit();
            let pace = extent * (0.1 + 0.4 * unit());
            let (lo, hi) = (size, 1.0 - size);
            let mut edges = vec![0.0];
            edges.extend(&cuts);
            edges.push(seconds);
            let walks: Vec<Vec<(f64, f64)>> = edges
                .windows(2)
                .map(|e| wander(&mut dice, e[0], e[1], pace, lo, hi))
                .collect();
            let shot = |t: f64| edges.partition_point(|e| *e <= t).clamp(1, walks.len()) - 1;
            let mut noise = Dice::new(case as u64);
            let mut jitter: Vec<f64> = (0..((seconds * RATE) as usize + 2))
                .map(|_| (noise.next() % 1000) as f64 / 1000.0 * 0.01 - 0.005)
                .collect();
            let mut missing: Vec<bool> = (0..jitter.len())
                .map(|_| noise.next().is_multiple_of(10))
                .collect();
            jitter.reverse();
            missing.reverse();
            let people = seen(seconds, &|t| {
                let k = (t * RATE).round() as usize;
                if missing[k] {
                    return Vec::new();
                }
                let s = shot(t);
                vec![(s as u32, at(&walks[s], t) + jitter[k], size)]
            });
            let plan = plan(&shots(seconds, &cuts), &people, WIDE, target, 0.0, seconds);
            sound(&plan, seconds, &cuts);
            // The subject's head never wholly out of the crop, and most
            // of the time wholly in it.
            let half = plan.extent() / 2.0;
            for (t, x) in path(&plan, seconds) {
                let middle = at(&walks[shot(t)], t);
                let off = (middle - x).abs();
                assert!(off <= half, "case {case}: their head left the crop at {t}");
                moments += 1;
                if off + size / 2.0 <= half {
                    kept += 1;
                }
            }
        }
        let share = kept as f64 / moments as f64;
        assert!(share > 0.99, "{share} of the time wholly in");
    }

    // ----- The edit -----

    fn apply(doc: &mut Document<Model>, command: &Command) -> Option<AnyId> {
        let (after, applied) = made(doc, command).unwrap();
        *doc = after;
        applied.created
    }

    /// A tall timeline with twelve seconds of a wide file on it, at
    /// `speed`, two seconds of it trimmed off.
    fn tall_timeline(speed: f64) -> (Document<Model>, ItemId) {
        let mut doc = Document::new();
        let timeline: SequenceId = apply(&mut doc, &Command::AddTimeline)
            .unwrap()
            .typed()
            .unwrap();
        let mut frame = doc.tables().sequences.get(timeline).unwrap().frame.clone();
        frame.width = 1080.try_into().unwrap();
        frame.height = 1920.try_into().unwrap();
        apply(
            &mut doc,
            &Command::SetTimelineVideo {
                sequence: timeline,
                frame,
            },
        );
        let media = apply(
            &mut doc,
            &Command::AddMedia {
                media: Media {
                    path: "walk.mp4".into(),
                    name: "walk.mp4".into(),
                    kind: MediaKind::Video,
                    length: TickLen::new(12 * TICKS_PER_SECOND),
                    size: Size::new(1920, 1080),
                    ..Media::default()
                },
            },
        )
        .unwrap()
        .typed()
        .unwrap();
        let clip: ItemId = apply(
            &mut doc,
            &Command::AddClipAtFirstFree {
                media,
                start: Tick::ZERO,
            },
        )
        .unwrap()
        .typed()
        .unwrap();
        apply(
            &mut doc,
            &Command::SetClipSpeed {
                item: clip,
                speed: speed_from_decimal(speed).unwrap(),
                ripple: true,
            },
        );
        let item = doc.tables().items.get(clip).unwrap().clone();
        // Two seconds of the file off the clip's head: its start, or
        // played backwards its end.
        apply(
            &mut doc,
            &Command::TrimClip {
                item: clip,
                edge: Edge::Head,
                delta: TickDur::from_display_seconds(2.0 / speed.abs()).unwrap(),
                ripple: false,
            },
        );
        assert_ne!(doc.tables().items.get(clip).unwrap().len, item.len);
        (doc, clip)
    }

    /// A keyed number's value at `at`, eased as the keys say.
    fn value_at(number: &concat_doc::model::Animated<f64>, at: Tick) -> f64 {
        let keys = &number.keys;
        let Some(next) = keys.iter().position(|key| key.at > at) else {
            return keys.last().map_or(number.value, |key| key.value);
        };
        let Some(before) = next.checked_sub(1).map(|i| &keys[i]) else {
            return keys[0].value;
        };
        let after = &keys[next];
        let u = (at - before.at).get() as f64 / (after.at - before.at).get() as f64;
        let Ease::Bezier { x1, y1, x2, y2 } = after.ease else {
            panic!("{:?}", after.ease);
        };
        let y = concat_core::animate::bezier_y_at_x(x1, y1, x2, y2, u);
        before.value + (after.value - before.value) * y
    }

    #[test]
    fn the_edit_follows_the_plan_through_speed_trims_and_reverse() {
        let x = |at: f64| 0.2 + 0.6 * ((at - 5.0) / 2.0).clamp(0.0, 1.0);
        let people = seen(12.0, &|at| {
            vec![if at < 9.0 {
                (0, x(at), 0.06)
            } else {
                (1, 0.3, 0.06)
            }]
        });
        let shots = shots(12.0, &[9.0]);
        for speed in [1.0, 2.0, 0.5, -1.5] {
            let (mut doc, clip) = tall_timeline(speed);
            let item = doc.tables().items.get(clip).unwrap().clone();
            let (from, to) = window(&item).unwrap();
            let want = plan(&shots, &people, WIDE, TALL, from, to);
            let command = command(doc.tables(), clip, &shots, &people).expect("an edit");
            let Command::Batch { commands } = &command else {
                panic!("one edit");
            };
            let keyed = commands
                .iter()
                .filter(|c| matches!(c, Command::SetClipKey { .. }))
                .count();
            let stops: usize = want.pieces.iter().map(|p| p.stops.len()).sum();
            assert!(keyed <= 2 * stops + 2, "{keyed} keys for {stops} rests");
            apply(&mut doc, &command);
            let item = doc.tables().items.get(clip).unwrap().clone();
            let picture = &item.picture;
            assert!((picture.scale.value - WIDE / TALL).abs() < 1e-6);
            assert!(!picture.offset_y.is_keyed() && picture.offset_y.value == 0.0);
            let map = &cut_of(&item).unwrap().time;
            let rate = doc.tables().sequences.iter().next().unwrap().1.frame.rate;
            let first = rate.frame_at(item.start).unwrap();
            let last = rate.frame_at(item.end().unwrap()).unwrap();
            for frame in first..last {
                let start = rate.frame_start(frame).unwrap();
                if start < item.start {
                    continue;
                }
                let content = item.offset + (start - item.start);
                let source = map.source_of(content).unwrap().display_seconds();
                let shown = 0.5 - value_at(&picture.offset_x, content) * want.size.0;
                let planned = want.centre(source).0;
                assert!(
                    (shown - planned).abs() < 0.002,
                    "speed {speed} frame {frame} ({source:.3} s): {shown} against {planned}"
                );
            }
        }
    }

    #[test]
    fn a_clip_already_the_frames_shape_is_left_alone() {
        let (mut doc, clip) = tall_timeline(1.0);
        let (timeline, sequence) = doc.tables().sequences.iter().next().unwrap();
        let mut frame = sequence.frame.clone();
        frame.width = 1920.try_into().unwrap();
        frame.height = 1080.try_into().unwrap();
        apply(
            &mut doc,
            &Command::SetTimelineVideo {
                sequence: timeline,
                frame,
            },
        );
        let people = seen(12.0, &|_| vec![(0, 0.3, 0.06)]);
        assert!(command(doc.tables(), clip, &shots(12.0, &[]), &people).is_none());
    }

    #[test]
    fn a_picture_the_frame_cuts_is_found_until_somebody_places_it() {
        use concat_doc::commands::Framing;
        let (mut doc, clip) = tall_timeline(1.0);
        let timeline = doc.tables().sequences.iter().next().unwrap().0;
        assert!(
            overflowing(doc.tables(), timeline).is_empty(),
            "shown whole"
        );
        let fill = Command::FrameClip {
            item: clip,
            framing: Framing::Fill,
            at: Tick::ZERO,
        };
        apply(&mut doc, &fill);
        let found = overflowing(doc.tables(), timeline);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].clip, &*found[0].path), (clip, "walk.mp4"));
        assert!((found[0].window.0 - 2.0).abs() < 0.01);
        let people = seen(12.0, &|_| vec![(0, 0.3, 0.06)]);
        let framed = command(doc.tables(), clip, &shots(12.0, &[]), &people).unwrap();
        apply(&mut doc, &framed);
        assert!(overflowing(doc.tables(), timeline).is_empty(), "placed now");
    }
}
