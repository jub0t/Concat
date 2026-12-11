// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Placement that changes over a clip.
//!
//! A clip's transform and opacity are one value each. An *animation* is a
//! set of keys on top of them: for each of scale, the two offsets, rotation
//! and opacity, a list of `(at, value)` with `at` a fraction of the clip's
//! length, eased between neighbours. The values are relative to the clip's
//! own - a scale key is a factor, an offset key an addition, an opacity key
//! a factor - so the same animation means the same motion on any clip, and
//! a preset never has to know where the clip sits.
//!
//! This is the one place the per-frame arithmetic lives; the plan asks the
//! clip, and the clip asks here.

use crate::mask::{ShapeMask, StackedMask};
use crate::timeline::Transform;

/// How a key is approached from the one before it: a CSS timing function,
/// as its two control points.
///
/// Four numbers rather than a handful of named shapes, because the named
/// shapes are four numbers each and a curve editor is not - the panel hands
/// people a bezier to drag, and the presets below are what its chips write.
/// The endpoints are pinned at (0,0) and (1,1), so only the middle two
/// points are stored, and `x` is clamped into `0..=1` where a legal timing
/// function keeps it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Ease {
    /// First control point's x, `0..=1`.
    pub x1: f64,
    /// First control point's y; may overshoot.
    pub y1: f64,
    /// Second control point's x, `0..=1`.
    pub x2: f64,
    /// Second control point's y; may overshoot.
    pub y2: f64,
}

impl Default for Ease {
    fn default() -> Self {
        Ease::LINEAR
    }
}

impl Ease {
    /// A straight line.
    pub const LINEAR: Ease = Ease::new(0.0, 0.0, 1.0, 1.0);
    /// Starts slow, arrives fast. CSS `ease-in`.
    pub const IN: Ease = Ease::new(0.42, 0.0, 1.0, 1.0);
    /// Starts fast, arrives slow. CSS `ease-out`.
    pub const OUT: Ease = Ease::new(0.0, 0.0, 0.58, 1.0);
    /// Slow at both ends. CSS `ease-in-out`.
    pub const IN_OUT: Ease = Ease::new(0.42, 0.0, 0.58, 1.0);

    /// The four control-point numbers, as given.
    pub const fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Ease {
        Ease { x1, y1, x2, y2 }
    }

    /// Whether this is the straight line, to within a hair. What lets the
    /// mixer skip resampling a ride that has nothing to resample.
    pub fn is_linear(self) -> bool {
        (self.x1 - self.y1).abs() < 1e-6 && (self.x2 - self.y2).abs() < 1e-6
    }

    /// The eased fraction for a linear one.
    pub fn apply(self, t: f64) -> f64 {
        if self.is_linear() {
            return t.clamp(0.0, 1.0);
        }
        bezier_y_at_x(self.x1, self.y1, self.x2, self.y2, t)
    }
}

/// x of a cubic bezier with endpoints pinned at 0 and 1, at parameter `t`.
fn bezier_axis(p1: f64, p2: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
}

fn bezier_axis_slope(p1: f64, p2: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * p1 + 6.0 * u * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

/// Solve a CSS cubic-bezier for y at a given x: Newton first, bisection as
/// the fallback where the curve is flat enough that Newton stalls.
///
/// The one solver. The window's `Curves.ease` global reaches it through
/// `format::bezier_y_at_x`, because Slint's expression language has no loops
/// and so cannot do this itself; the engine reaches it through `Ease::apply`
/// on every frame of every keyed property. Two callers, one definition -
/// which matters here more than most, because a preview whose easing
/// disagreed with the export's would disagree invisibly.
pub fn bezier_y_at_x(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let mut t = x;

    for _ in 0..8 {
        let error = bezier_axis(x1, x2, t) - x;
        if error.abs() < 1e-7 {
            return bezier_axis(y1, y2, t);
        }
        let slope = bezier_axis_slope(x1, x2, t);
        if slope.abs() < 1e-9 {
            break;
        }
        t -= error / slope;
    }

    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    t = x;
    for _ in 0..32 {
        let at = bezier_axis(x1, x2, t);
        if (at - x).abs() < 1e-7 {
            break;
        }
        if at > x {
            hi = t;
        } else {
            lo = t;
        }
        t = (lo + hi) / 2.0;
    }
    bezier_axis(y1, y2, t)
}

/// One key of one property.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Key {
    /// Where in the clip, `0..=1`.
    pub at: f64,
    /// The value there, in the property's relative terms.
    pub value: f64,
    /// How this key is approached from the previous one.
    pub ease: Ease,
}

/// The keys of one property, sorted by `at`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Track {
    keys: Vec<Key>,
}

impl Track {
    /// A track through these keys, sorted.
    ///
    /// A key may lie outside the clip: each half of a split clip keeps
    /// every key of the whole, so the second half holds those before its
    /// start. The ride between them is what the clip plays, so the track
    /// is that stretch of it, the value at each end where the clip is cut
    /// (#988). Pressing them onto the ends instead stacked every earlier
    /// key on the first frame, which showed the oldest: a cut on a ride up
    /// to 227% drew its first frame at 100%.
    pub fn new(mut keys: Vec<Key>) -> Track {
        keys.retain(|key| key.at.is_finite() && key.value.is_finite());
        keys.sort_by(|a, b| a.at.total_cmp(&b.at));
        let whole = Track { keys };
        if whole.keys.iter().all(|key| (0.0..=1.0).contains(&key.at)) {
            return whole;
        }
        whole.slice(0.0, 1.0)
    }

    /// The keys, sorted.
    pub fn keys(&self) -> &[Key] {
        &self.keys
    }

    /// True with no keys: the property is the clip's own.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The value at `x`: `rest` with no keys, the first key's before it,
    /// the last key's after it, and eased between neighbours.
    pub fn value_at(&self, x: f64, rest: f64) -> f64 {
        value_at_over(self.keys.iter().copied(), x, rest)
    }

    /// The same ride, with every eased segment replaced by `steps` straight
    /// ones through the same points.
    ///
    /// For callers that can interpolate but cannot ease. The mixer is the
    /// one that needs it: a clip's gain ride becomes an FFmpeg `volume`
    /// expression, and an expression can lerp but cannot run the Newton
    /// solve a bezier wants. Sampling here rather than there keeps the
    /// easing in the one place that understands it, and leaves the
    /// expression generator with nothing but straight lines to write.
    ///
    /// Linear segments are passed through untouched, so a ride nobody has
    /// eased costs nothing and reads identically on both sides.
    pub fn resample(&self, steps: usize) -> Track {
        let steps = steps.max(1);
        if self.keys.len() < 2 || self.keys.iter().all(|key| key.ease.is_linear()) {
            return self.clone();
        }
        let mut out = vec![self.keys[0]];
        for pair in self.keys.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if b.ease.is_linear() || b.at <= a.at {
                out.push(Key {
                    ease: Ease::LINEAR,
                    ..b
                });
                continue;
            }
            for step in 1..=steps {
                let t = step as f64 / steps as f64;
                out.push(Key {
                    at: a.at + (b.at - a.at) * t,
                    value: a.value + (b.value - a.value) * b.ease.apply(t),
                    ease: Ease::LINEAR,
                });
            }
        }
        Track { keys: out }
    }
}

/// The value at `x` over `keys`: `rest` with none, the first key's before
/// it, the last key's after it, and eased between neighbours - the walk
/// [`Track::value_at`] takes, over keys their keeper has already ordered
/// and sifted. A document that only wants a value reads its run through
/// this directly, and never builds a track to throw away a moment later;
/// `Track::new` sorts and sifts for callers whose keys arrive any old
/// how, which is not the state a document keeps them in.
pub fn value_at_over(keys: impl IntoIterator<Item = Key>, x: f64, rest: f64) -> f64 {
    let mut keys = keys.into_iter();
    let Some(first) = keys.next() else {
        return rest;
    };
    if x <= first.at {
        return first.value;
    }
    let mut a = first;
    for b in keys {
        if x <= b.at {
            if b.at <= a.at {
                return b.value;
            }
            let t = b.ease.apply((x - a.at) / (b.at - a.at));
            return a.value + (b.value - a.value) * t;
        }
        a = b;
    }
    a.value
}

impl Track {
    /// The part of the ride from `from` to `to`, fractions of the clip, as
    /// a ride over a clip that is just that part: what it plays when the
    /// clip is cut into pieces in time, each played on its own. Eased
    /// stretches are walked in straight steps first (see
    /// [`Track::resample`]), so a cut through one bends as the whole did.
    /// No keys, none; a part of no length, the value there.
    pub fn slice(&self, from: f64, to: f64) -> Track {
        if self.keys.is_empty() {
            return Track::default();
        }
        let walked = self.resample(8);
        let span = to - from;
        if span.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return Track::new(vec![Key {
                at: 0.0,
                value: walked.value_at(from, 0.0),
                ease: Ease::LINEAR,
            }]);
        }
        let mut keys = vec![Key {
            at: 0.0,
            value: walked.value_at(from, 0.0),
            ease: Ease::LINEAR,
        }];
        keys.extend(
            walked
                .keys
                .iter()
                .filter(|key| key.at > from && key.at < to)
                .map(|key| Key {
                    at: (key.at - from) / span,
                    ..*key
                }),
        );
        keys.push(Key {
            at: 1.0,
            value: walked.value_at(to, 0.0),
            ease: Ease::LINEAR,
        });
        Track::new(keys)
    }
}

impl MaskTracks {
    /// Every number's ride from `from` to `to`; see [`Track::slice`].
    pub fn slice(&self, from: f64, to: f64) -> MaskTracks {
        MaskTracks {
            x: self.x.slice(from, to),
            y: self.y.slice(from, to),
            width: self.width.slice(from, to),
            height: self.height.slice(from, to),
            rotation: self.rotation.slice(from, to),
            roundness: self.roundness.slice(from, to),
            feather: self.feather.slice(from, to),
            scale: self.scale.slice(from, to),
            opacity: self.opacity.slice(from, to),
            expand: self.expand.slice(from, to),
        }
    }
}

/// Every animatable property's keys.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Animation {
    /// A factor on the clip's scale; 1 is as placed.
    pub scale: Track,
    /// Added to the clip's horizontal offset, in frame widths.
    pub offset_x: Track,
    /// Added to the clip's vertical offset, in frame heights.
    pub offset_y: Track,
    /// Added to the clip's rotation, in degrees.
    pub rotation: Track,
    /// A factor on the clip's pull across, `Transform::stretch_x`; 1 is as
    /// placed. A factor like the scale's, because both are sizes.
    pub stretch_x: Track,
    /// The same for the pull down, `Transform::stretch_y`.
    pub stretch_y: Track,
    /// A factor on the clip's opacity; 1 is as set.
    pub opacity: Track,
    /// A factor on the clip's gain; 1 is as mixed. Sound rather than
    /// picture, but the same shape of fact - a value that changes over the
    /// clip - so it is a track here and not a second mechanism somewhere
    /// else. Nothing in the compositor reads it; the mixer does.
    pub volume: Track,
}

/// The keys of a mask's numbers; see [`ShapeMask`] for what each is.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct MaskTracks {
    /// The centre across.
    pub x: Track,
    /// The centre down.
    pub y: Track,
    /// The box's width.
    pub width: Track,
    /// The box's height.
    pub height: Track,
    /// The turn, in degrees.
    pub rotation: Track,
    /// The corners' roundness.
    pub roundness: Track,
    /// The edge's softness.
    pub feather: Track,
    /// A factor on the box, both ways.
    pub scale: Track,
    /// How much the mask counts.
    pub opacity: Track,
    /// How far its edge is moved out.
    pub expand: Track,
}

impl MaskTracks {
    /// True when no number has a key.
    pub fn is_empty(&self) -> bool {
        self.x.is_empty()
            && self.y.is_empty()
            && self.width.is_empty()
            && self.height.is_empty()
            && self.rotation.is_empty()
            && self.roundness.is_empty()
            && self.feather.is_empty()
            && self.scale.is_empty()
            && self.opacity.is_empty()
            && self.expand.is_empty()
    }

    /// `base` at `x`, a fraction of the clip: each keyed number its ride's
    /// value there, the rest as they are.
    pub fn mask_at(&self, base: ShapeMask, x: f64) -> ShapeMask {
        ShapeMask {
            x: self.x.value_at(x, base.x),
            y: self.y.value_at(x, base.y),
            width: self.width.value_at(x, base.width).max(0.001),
            height: self.height.value_at(x, base.height).max(0.001),
            rotation: self.rotation.value_at(x, base.rotation),
            roundness: self.roundness.value_at(x, base.roundness).clamp(0.0, 1.0),
            feather: self.feather.value_at(x, base.feather).clamp(0.0, 1.0),
            ..base
        }
    }
}

/// One of a clip's masks as the engine plays it: how it stands, its box's
/// scale, and the keys its numbers ride. Unlike the placement's, its keys
/// are absolute - a key is the value itself, not a factor or an addition
/// - since a mask has no preset to be relative to.
#[derive(Clone, PartialEq, Debug)]
pub struct RidingMask {
    /// The mask as it stands, its box at a scale of one.
    pub base: StackedMask,
    /// A factor on the box, both ways.
    pub scale: f64,
    /// Its numbers' keys, by a fraction of the clip.
    pub tracks: MaskTracks,
}

impl RidingMask {
    /// A mask with no keys, at a scale of one.
    pub fn still(base: StackedMask) -> RidingMask {
        RidingMask {
            base,
            scale: 1.0,
            tracks: MaskTracks::default(),
        }
    }

    /// The mask at `x`, a fraction of the clip: its keyed numbers at their
    /// rides' values and its box scaled.
    pub fn at(&self, x: f64) -> StackedMask {
        let shape = self.tracks.mask_at(self.base.shape, x);
        let scale = self.tracks.scale.value_at(x, self.scale).max(0.001);
        StackedMask {
            shape: ShapeMask {
                width: shape.width * scale,
                height: shape.height * scale,
                ..shape
            },
            opacity: self
                .tracks
                .opacity
                .value_at(x, self.base.opacity)
                .clamp(0.0, 1.0),
            expand: self
                .tracks
                .expand
                .value_at(x, self.base.expand)
                .clamp(-0.5, 0.5),
            ..self.base
        }
    }
}

impl Animation {
    /// True when no property has a key.
    pub fn is_empty(&self) -> bool {
        self.scale.is_empty()
            && self.offset_x.is_empty()
            && self.offset_y.is_empty()
            && self.rotation.is_empty()
            && self.stretch_x.is_empty()
            && self.stretch_y.is_empty()
            && self.opacity.is_empty()
            && self.volume.is_empty()
    }

    /// The clip's transform at `x`, a fraction of its length.
    pub fn transform_at(&self, base: Transform, x: f64) -> Transform {
        Transform {
            scale: (base.scale * self.scale.value_at(x, 1.0)).max(0.001),
            offset_x: base.offset_x + self.offset_x.value_at(x, 0.0),
            offset_y: base.offset_y + self.offset_y.value_at(x, 0.0),
            rotation: base.rotation + self.rotation.value_at(x, 0.0),
            stretch_x: (base.stretch_x * self.stretch_x.value_at(x, 1.0)).max(0.001),
            stretch_y: (base.stretch_y * self.stretch_y.value_at(x, 1.0)).max(0.001),
        }
    }

    /// The clip's opacity at `x`.
    pub fn opacity_at(&self, base: f32, x: f64) -> f32 {
        (f64::from(base) * self.opacity.value_at(x, 1.0)).clamp(0.0, 1.0) as f32
    }

    /// The clip's gain at `x`. Unclamped at the top: a key above unity is a
    /// clip being lifted, which is the whole point of keying gain, and the
    /// mixer is where clipping is anyone's business.
    pub fn volume_at(&self, base: f64, x: f64) -> f64 {
        (base * self.volume.value_at(x, 1.0)).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slice_plays_the_part_of_the_ride_it_was_cut_from() {
        let track = Track::new(vec![
            Key {
                at: 0.0,
                value: 0.0,
                ease: Ease::LINEAR,
            },
            Key {
                at: 0.5,
                value: 10.0,
                ease: Ease::LINEAR,
            },
            Key {
                at: 1.0,
                value: 0.0,
                ease: Ease::LINEAR,
            },
        ]);
        let part = track.slice(0.25, 0.75);
        for (x, whole) in [(0.0, 0.25), (0.5, 0.5), (1.0, 0.75), (0.25, 0.375)] {
            let (a, b) = (part.value_at(x, 0.0), track.value_at(whole, 0.0));
            assert!((a - b).abs() < 1e-9, "{x}: {a} vs {b}");
        }
        assert!(Track::default().slice(0.0, 0.5).is_empty());
        assert_eq!(track.slice(0.5, 0.5).value_at(0.3, 0.0), 10.0);
    }

    fn key(at: f64, value: f64, ease: Ease) -> Key {
        Key { at, value, ease }
    }

    /// A split's second half, its keys where the whole had them: the ride
    /// went from 100% at the clip's start to 227% before the cut, held
    /// there, and the half's first frame is at 227%, not the 100% of the
    /// key furthest back (#988). A half after every key holds the last.
    #[test]
    fn a_cut_clip_plays_its_stretch_of_the_ride() {
        let half = Track::new(vec![
            key(-2.0, 1.0, Ease::LINEAR),
            key(-0.25, 2.27, Ease::LINEAR),
            key(2.0, 2.27, Ease::LINEAR),
        ]);
        for x in [0.0, 1e-6, 0.5, 1.0] {
            let value = half.value_at(x, 1.0);
            assert!((value - 2.27).abs() < 1e-9, "at {x}: {value}");
        }
        assert!(half.keys().iter().all(|key| (0.0..=1.0).contains(&key.at)));

        let rising = Track::new(vec![
            key(-1.0, 0.0, Ease::LINEAR),
            key(1.0, 2.0, Ease::LINEAR),
        ]);
        assert!((rising.value_at(0.0, 0.0) - 1.0).abs() < 1e-9);
        assert!((rising.value_at(1.0, 0.0) - 2.0).abs() < 1e-9);

        let after = Track::new(vec![
            key(-3.0, 0.5, Ease::LINEAR),
            key(-1.0, 0.8, Ease::LINEAR),
        ]);
        assert_eq!(after.value_at(0.0, 1.0), 0.8);
        assert_eq!(after.value_at(1.0, 1.0), 0.8);
    }

    #[test]
    fn a_track_holds_its_ends_and_eases_between() {
        let track = Track::new(vec![
            key(0.5, 1.0, Ease::LINEAR),
            key(0.0, 0.0, Ease::LINEAR),
        ]);
        assert_eq!(track.value_at(-1.0, 7.0), 0.0);
        assert_eq!(track.value_at(0.25, 7.0), 0.5);
        assert_eq!(track.value_at(0.9, 7.0), 1.0);
        assert_eq!(Track::default().value_at(0.5, 7.0), 7.0);

        let eased = Track::new(vec![key(0.0, 0.0, Ease::LINEAR), key(1.0, 1.0, Ease::OUT)]);
        assert!(eased.value_at(0.5, 0.0) > 0.5);
        let eased = Track::new(vec![key(0.0, 0.0, Ease::LINEAR), key(1.0, 1.0, Ease::IN)]);
        assert!(eased.value_at(0.5, 0.0) < 0.5);
    }

    #[test]
    fn an_animation_is_relative_to_the_clip() {
        let animation = Animation {
            scale: Track::new(vec![
                key(0.0, 0.5, Ease::LINEAR),
                key(1.0, 1.0, Ease::LINEAR),
            ]),
            offset_x: Track::new(vec![
                key(0.0, 0.5, Ease::LINEAR),
                key(1.0, 0.0, Ease::LINEAR),
            ]),
            stretch_x: Track::new(vec![
                key(0.0, 1.0, Ease::LINEAR),
                key(1.0, 2.0, Ease::LINEAR),
            ]),
            opacity: Track::new(vec![
                key(0.0, 0.0, Ease::LINEAR),
                key(0.5, 1.0, Ease::LINEAR),
            ]),
            ..Animation::default()
        };
        let base = Transform {
            scale: 2.0,
            offset_x: 0.1,
            offset_y: -0.2,
            rotation: 10.0,
            stretch_x: 0.5,
            stretch_y: 0.8,
        };
        let mid = animation.transform_at(base, 0.5);
        assert!((mid.scale - 1.5).abs() < 1e-12);
        assert!((mid.offset_x - 0.35).abs() < 1e-12);
        assert_eq!(mid.offset_y, -0.2);
        assert_eq!(mid.rotation, 10.0);
        // A pull is a factor, as the scale is, and each axis rides alone.
        assert!((mid.stretch_x - 0.75).abs() < 1e-12);
        assert_eq!(mid.stretch_y, 0.8);
        assert!((animation.opacity_at(0.8, 0.25) - 0.4).abs() < 1e-6);
        assert_eq!(animation.opacity_at(0.8, 0.9), 0.8);
        assert!(!animation.is_empty());
        assert!(Animation::default().is_empty());
    }

    #[test]
    fn a_mask_rides_its_keys_absolutely() {
        let tracks = MaskTracks {
            width: Track::new(vec![
                key(0.0, 0.2, Ease::LINEAR),
                key(1.0, 0.6, Ease::LINEAR),
            ]),
            feather: Track::new(vec![
                key(0.0, 0.0, Ease::LINEAR),
                key(0.5, 2.0, Ease::LINEAR),
            ]),
            opacity: Track::new(vec![
                key(0.0, 1.0, Ease::LINEAR),
                key(1.0, 0.0, Ease::LINEAR),
            ]),
            ..MaskTracks::default()
        };
        assert!(!tracks.is_empty());
        let riding = RidingMask {
            base: StackedMask::adding(ShapeMask {
                width: 5.0,
                x: 0.1,
                ..ShapeMask::default()
            }),
            scale: 2.0,
            tracks,
        };
        let mid = riding.at(0.5);
        assert!(
            (mid.shape.width - 0.8).abs() < 1e-12,
            "the key, not a factor on 5, then the scale"
        );
        assert_eq!(mid.shape.x, 0.1, "an unkeyed number is the base's");
        assert_eq!(mid.shape.feather, 1.0, "held to its range");
        assert!((mid.opacity - 0.5).abs() < 1e-12);
        assert!((riding.at(0.25).shape.feather - 1.0).abs() < 1e-12);
    }

    #[test]
    fn the_eases_bend_the_way_their_names_say() {
        // The endpoints are pinned whatever the control points are.
        for ease in [Ease::LINEAR, Ease::IN, Ease::OUT, Ease::IN_OUT] {
            assert!((ease.apply(0.0) - 0.0).abs() < 1e-6, "{ease:?} at 0");
            assert!((ease.apply(1.0) - 1.0).abs() < 1e-6, "{ease:?} at 1");
        }
        // Only the straight line is straight, and it costs no solve.
        assert!(Ease::LINEAR.is_linear());
        assert_eq!(Ease::LINEAR.apply(0.37), 0.37);
        assert!(!Ease::IN.is_linear());

        // In starts slow, out starts fast, and in-out is symmetric about
        // the middle.
        assert!(Ease::IN.apply(0.5) < 0.5);
        assert!(Ease::OUT.apply(0.5) > 0.5);
        assert!((Ease::IN_OUT.apply(0.5) - 0.5).abs() < 1e-6);
        assert!(Ease::IN_OUT.apply(0.25) < 0.25);
        assert!(Ease::IN_OUT.apply(0.75) > 0.75);

        // Out of range is held, not extrapolated.
        assert_eq!(Ease::IN.apply(-1.0), 0.0);
        assert_eq!(Ease::IN.apply(2.0), 1.0);
    }

    #[test]
    fn resampling_follows_the_curve_it_flattens() {
        let track = Track::new(vec![
            key(0.0, 0.0, Ease::LINEAR),
            key(1.0, 4.0, Ease::IN_OUT),
        ]);
        let flat = track.resample(12);

        // Every segment of the flattened ride is straight, so a caller that
        // can only lerp - the mixer's filtergraph - reads it correctly.
        assert!(flat.keys().iter().all(|key| key.ease.is_linear()));
        assert!(flat.keys().len() > track.keys().len());

        // And it is the same ride, to a few thousandths of its range -
        // which on a gain ramp is a hundredth of a decibel.
        let range = 4.0;
        for step in 0..=40 {
            let x = f64::from(step) / 40.0;
            let error = (flat.value_at(x, 0.0) - track.value_at(x, 0.0)).abs();
            assert!(error < range * 0.005, "at {x}: off by {error}");
        }

        // A ride with nothing to flatten is handed back untouched, so the
        // common case costs neither keys nor expression length.
        let straight = Track::new(vec![
            key(0.0, 0.0, Ease::LINEAR),
            key(1.0, 1.0, Ease::LINEAR),
        ]);
        assert_eq!(straight.resample(12), straight);
    }

    #[test]
    fn the_walk_over_keys_reads_what_a_track_would() {
        // The same keys read one at a time, without the track: what a
        // document that keeps its run ordered reads, and it must not be
        // able to tell the difference.
        let keys = [
            key(0.1, 0.0, Ease::LINEAR),
            key(0.4, 2.0, Ease::OUT),
            key(0.8, 4.0, Ease::IN),
        ];
        let track = Track::new(keys.to_vec());
        for x in [-0.5, 0.0, 0.1, 0.2, 0.4, 0.5, 0.6, 0.8, 0.9, 1.0] {
            assert_eq!(
                value_at_over(keys, x, 7.0),
                track.value_at(x, 7.0),
                "at {x}"
            );
        }

        // No keys is the rest, and one key holds both ends of it.
        assert_eq!(value_at_over([], 0.5, 7.0), 7.0);
        assert_eq!(value_at_over([key(0.3, 5.0, Ease::LINEAR)], 0.9, 7.0), 5.0);
        assert_eq!(value_at_over([key(0.3, 5.0, Ease::LINEAR)], 0.1, 7.0), 5.0);
    }
}
