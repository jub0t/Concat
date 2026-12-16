// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah
//! Cropping on the monitor: an edge of the picture dragged in trims it
//! where it stands.
//!
//! A crop is shares of the source's edges, and what is left of the source
//! is fitted to the frame again. A crop changed on its own therefore makes
//! the rest of the picture jump and grow, which is not what a person
//! pulling one edge in means. So every crop made here also writes the scale
//! and the place that hold the remaining pixels exactly where they were:
//! the edge moves, and nothing else does.
//!
//! All of it is plain numbers, so the phone's gestures and an agent's
//! "crop to this box" can go through the same functions.

use concat_doc::model::{Crop, Picture};

/// The least share of a side a crop made here leaves.
const LEAST: f64 = 0.1;

/// No crop.
pub const NONE: Crop = Crop {
    left: 0.0,
    top: 0.0,
    right: 0.0,
    bottom: 0.0,
};

/// A picture's numbers at one moment, as a crop is worked against them:
/// its scale, its pull across and down, and its clockwise turn in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stance {
    pub scale: f64,
    pub stretch: (f64, f64),
    pub rotation: f64,
}

/// What `crop` leaves of a `source`, in the source's pixels.
pub fn kept(source: (f64, f64), crop: Crop) -> (f64, f64) {
    (
        source.0 * (1.0 - crop.left - crop.right).max(LEAST),
        source.1 * (1.0 - crop.top - crop.bottom).max(LEAST),
    )
}

/// How many frame pixels a source pixel is given when what `crop` leaves is
/// fitted inside `frame`, before the clip's own scale.
fn fit(source: (f64, f64), crop: Crop, frame: (f64, f64)) -> f64 {
    let (w, h) = kept(source, crop);
    (frame.0 / w.max(1e-9)).min(frame.1 / h.max(1e-9))
}

/// Frame pixels a source pixel covers across and down, with `crop` and at
/// `stance`.
pub fn density(source: (f64, f64), crop: Crop, frame: (f64, f64), stance: Stance) -> (f64, f64) {
    let fit = fit(source, crop, frame);
    (
        fit * stance.scale * stance.stretch.0,
        fit * stance.scale * stance.stretch.1,
    )
}

/// A crop as it is seen: a picture mirrored left to right shows its
/// source's right edge on the left, and so on down. The same call turns a
/// seen crop back into the source's.
pub fn seen(crop: Crop, flip_h: bool, flip_v: bool) -> Crop {
    Crop {
        left: if flip_h { crop.right } else { crop.left },
        right: if flip_h { crop.left } else { crop.right },
        top: if flip_v { crop.bottom } else { crop.top },
        bottom: if flip_v { crop.top } else { crop.bottom },
    }
}

/// A move in frame pixels, turned back into the picture's own axes:
/// across it and down it.
pub fn along(delta: (f64, f64), rotation: f64) -> (f64, f64) {
    let (sin, cos) = rotation.to_radians().sin_cos();
    (
        delta.0 * cos + delta.1 * sin,
        -delta.0 * sin + delta.1 * cos,
    )
}

/// `crop`, as seen, with the grabbed edges moved by `by` - shares of the
/// source's width and height, positive right and down. `edges` says which
/// are grabbed: -1 the left or top, 1 the right or bottom, 0 neither. An
/// edge stops at the source's own edge and before it meets the one
/// across from it.
pub fn trimmed(crop: Crop, edges: (i8, i8), by: (f64, f64)) -> Crop {
    let mut next = crop;
    let most = 1.0 - LEAST;
    match edges.0 {
        -1 => next.left = (crop.left + by.0).clamp(0.0, (most - crop.right).max(0.0)),
        1 => next.right = (crop.right - by.0).clamp(0.0, (most - crop.left).max(0.0)),
        _ => {}
    }
    match edges.1 {
        -1 => next.top = (crop.top + by.1).clamp(0.0, (most - crop.bottom).max(0.0)),
        1 => next.bottom = (crop.bottom - by.1).clamp(0.0, (most - crop.top).max(0.0)),
        _ => {}
    }
    next
}

/// How wide what `crop` keeps is for its height, in the source's pixels.
pub fn shape(source: (f64, f64), crop: Crop) -> f64 {
    let (w, h) = kept(source, crop);
    w / h.max(1e-9)
}

/// Shares of the source's height a frame of `shape` - width over height, in
/// the source's pixels - is tall for each share of its width.
fn rise(source: (f64, f64), shape: f64) -> f64 {
    source.0 / (source.1 * shape).max(1e-9)
}

/// `crop` remade to `shape`: about the same middle and over the same area,
/// then moved and shrunk as the source's own edges require. The same area,
/// so a frame turned from wide to tall and back is the frame it was unless
/// an edge of the source got in its way, and from no crop at all it is the
/// most of the source that shape can hold.
pub fn reshaped(crop: Crop, source: (f64, f64), shape: f64) -> Crop {
    let rise = rise(source, shape);
    let (kw, kh) = (
        (1.0 - crop.left - crop.right).max(LEAST),
        (1.0 - crop.top - crop.bottom).max(LEAST),
    );
    let w = (kw * kh / rise).sqrt().min(1.0).min(1.0 / rise);
    let h = w * rise;
    let cx = (crop.left + kw / 2.0).clamp(w / 2.0, 1.0 - w / 2.0);
    let cy = (crop.top + kh / 2.0).clamp(h / 2.0, 1.0 - h / 2.0);
    Crop {
        left: (cx - w / 2.0).max(0.0),
        right: (1.0 - cx - w / 2.0).max(0.0),
        top: (cy - h / 2.0).max(0.0),
        bottom: (1.0 - cy - h / 2.0).max(0.0),
    }
}

/// As [`trimmed`], with the frame held to `shape`. A corner takes the
/// larger of the two sizes the pointer asks for, against the corner
/// across from it. A side moves with the pointer and the two sides beside
/// it open or close evenly about their middle. The frame stops growing
/// when any edge reaches the source's.
pub fn trimmed_to(
    crop: Crop,
    edges: (i8, i8),
    by: (f64, f64),
    source: (f64, f64),
    shape: f64,
) -> Crop {
    let rise = rise(source, shape);
    let (kw, kh) = (1.0 - crop.left - crop.right, 1.0 - crop.top - crop.bottom);
    let least = LEAST.max(LEAST / rise);
    let (ex, ey) = (f64::from(edges.0), f64::from(edges.1));
    let mut next = crop;
    // The width the frame is given, between the least and what the fixed
    // edges and the source leave room for.
    let width = |asked: f64, most: f64| asked.clamp(least.min(most), most);
    match edges {
        (0, 0) => {}
        (_, 0) => {
            let fixed = if edges.0 < 0 { crop.right } else { crop.left };
            let cy = crop.top + kh / 2.0;
            let w = width(
                kw + ex * by.0,
                (1.0 - fixed).min(2.0 * cy.min(1.0 - cy) / rise),
            );
            let h = w * rise;
            if edges.0 < 0 {
                next.left = (1.0 - fixed - w).max(0.0);
            } else {
                next.right = (1.0 - fixed - w).max(0.0);
            }
            next.top = (cy - h / 2.0).max(0.0);
            next.bottom = (1.0 - cy - h / 2.0).max(0.0);
        }
        (0, _) => {
            let fixed = if edges.1 < 0 { crop.bottom } else { crop.top };
            let cx = crop.left + kw / 2.0;
            let w = width(
                (kh + ey * by.1) / rise,
                ((1.0 - fixed) / rise).min(2.0 * cx.min(1.0 - cx)),
            );
            let h = w * rise;
            if edges.1 < 0 {
                next.top = (1.0 - fixed - h).max(0.0);
            } else {
                next.bottom = (1.0 - fixed - h).max(0.0);
            }
            next.left = (cx - w / 2.0).max(0.0);
            next.right = (1.0 - cx - w / 2.0).max(0.0);
        }
        _ => {
            let fixed = (
                if edges.0 < 0 { crop.right } else { crop.left },
                if edges.1 < 0 { crop.bottom } else { crop.top },
            );
            let w = width(
                (kw + ex * by.0).max((kh + ey * by.1) / rise),
                (1.0 - fixed.0).min((1.0 - fixed.1) / rise),
            );
            let h = w * rise;
            if edges.0 < 0 {
                next.left = (1.0 - fixed.0 - w).max(0.0);
            } else {
                next.right = (1.0 - fixed.0 - w).max(0.0);
            }
            if edges.1 < 0 {
                next.top = (1.0 - fixed.1 - h).max(0.0);
            } else {
                next.bottom = (1.0 - fixed.1 - h).max(0.0);
            }
        }
    }
    next
}

/// `crop`, as seen, with the picture slid under it by `by` - shares of the
/// source, positive right and down. The frame keeps its size; the picture
/// stops when one of its own edges reaches the frame's.
pub fn slid(crop: Crop, by: (f64, f64)) -> Crop {
    let x = by.0.clamp(-crop.right, crop.left);
    let y = by.1.clamp(-crop.bottom, crop.top);
    Crop {
        left: crop.left - x,
        right: crop.right + x,
        top: crop.top - y,
        bottom: crop.bottom + y,
    }
}

/// Gives `picture` the crop `to` and leaves every pixel that is still
/// shown where it was: the scale takes back what the new fit would add,
/// and the place moves by half of what came off each side, along the
/// picture's own turn.
///
/// `stance` is the picture at the playhead. A ride of keys on the scale or
/// the place is moved whole, by what holds the picture at the playhead.
pub fn recrop(
    picture: &mut Picture,
    source: (f64, f64),
    frame: (f64, f64),
    to: Crop,
    stance: Stance,
) {
    let from = picture.crop.unwrap_or(NONE);
    let before = density(source, from, frame, stance);
    let ratio = fit(source, from, frame) / fit(source, to, frame).max(1e-9);
    // Where the middle of what is kept moves to, in source pixels as seen.
    let was = seen(from, picture.flip_h, picture.flip_v);
    let now = seen(to, picture.flip_h, picture.flip_v);
    let shift = (
        source.0 * ((now.left - now.right) - (was.left - was.right)) / 2.0,
        source.1 * ((now.top - now.bottom) - (was.top - was.bottom)) / 2.0,
    );
    let (lx, ly) = (shift.0 * before.0, shift.1 * before.1);
    let (sin, cos) = stance.rotation.to_radians().sin_cos();
    let moved = (
        (lx * cos - ly * sin) / frame.0.max(1.0),
        (lx * sin + ly * cos) / frame.1.max(1.0),
    );
    picture.scale.value *= ratio;
    for key in &mut picture.scale.keys {
        key.value *= ratio;
    }
    picture.offset_x.value += moved.0;
    for key in &mut picture.offset_x.keys {
        key.value += moved.0;
    }
    picture.offset_y.value += moved.1;
    for key in &mut picture.offset_y.keys {
        key.value += moved.1;
    }
    picture.crop = held(to);
}

/// A crop as a picture holds it: none at all when nothing is cut.
pub fn held(crop: Crop) -> Option<Crop> {
    let none = [crop.left, crop.top, crop.right, crop.bottom]
        .iter()
        .all(|edge| *edge <= 1e-6);
    (!none).then_some(crop)
}

/// The whole source's box around a cropped picture's: its middle from the
/// crop's middle, across and down the picture's own axes in frame pixels,
/// and its size in frame pixels. What the monitor draws faintly around a
/// crop so a person sees how much picture there is beyond each edge.
pub fn whole(
    source: (f64, f64),
    crop: Crop,
    frame: (f64, f64),
    stance: Stance,
    flips: (bool, bool),
) -> ((f64, f64), (f64, f64)) {
    let each = density(source, crop, frame, stance);
    let shown = seen(crop, flips.0, flips.1);
    (
        (
            -source.0 * (shown.left - shown.right) / 2.0 * each.0,
            -source.1 * (shown.top - shown.bottom) / 2.0 * each.1,
        ),
        (source.0 * each.0, source.1 * each.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: (f64, f64) = (1920.0, 1080.0);
    const SOURCE: (f64, f64) = (3840.0, 2160.0);

    fn stance(picture: &Picture) -> Stance {
        Stance {
            scale: picture.scale.value,
            stretch: (picture.stretch_x.value, picture.stretch_y.value),
            rotation: picture.rotation.value,
        }
    }

    /// Where a point of the source - in shares of it, from its top left -
    /// lands in the frame, in pixels, by the compositor's rule: the kept
    /// part fitted, scaled and pulled about its middle, turned, and placed.
    fn lands(picture: &Picture, point: (f64, f64)) -> (f64, f64) {
        let crop = picture.crop.unwrap_or(NONE);
        let each = density(SOURCE, crop, FRAME, stance(picture));
        let middle = (
            (crop.left + (1.0 - crop.left - crop.right) / 2.0),
            (crop.top + (1.0 - crop.top - crop.bottom) / 2.0),
        );
        let mut local = (
            (point.0 - middle.0) * SOURCE.0 * each.0,
            (point.1 - middle.1) * SOURCE.1 * each.1,
        );
        if picture.flip_h {
            local.0 = -local.0;
        }
        if picture.flip_v {
            local.1 = -local.1;
        }
        let (sin, cos) = picture.rotation.value.to_radians().sin_cos();
        (
            FRAME.0 * (0.5 + picture.offset_x.value) + local.0 * cos - local.1 * sin,
            FRAME.1 * (0.5 + picture.offset_y.value) + local.0 * sin + local.1 * cos,
        )
    }

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6
    }

    /// The whole point: after any crop, a pixel still shown is where it
    /// was - plain, scaled, pulled, turned, mirrored, and cropped before.
    #[test]
    fn a_crop_leaves_every_pixel_still_shown_where_it_was() {
        let mut turned = Picture::default();
        turned.scale.value = 0.7;
        turned.rotation.value = 33.0;
        turned.stretch_x.value = 1.3;
        turned.offset_x.value = 0.12;
        turned.offset_y.value = -0.2;
        let mut mirrored = turned.clone();
        mirrored.flip_h = true;
        mirrored.flip_v = true;
        let mut cropped = turned.clone();
        cropped.crop = Some(Crop {
            left: 0.2,
            top: 0.0,
            right: 0.05,
            bottom: 0.3,
        });
        let to = Crop {
            left: 0.1,
            top: 0.25,
            right: 0.3,
            bottom: 0.05,
        };
        for picture in [Picture::default(), turned, mirrored, cropped] {
            let mut after = picture.clone();
            recrop(&mut after, SOURCE, FRAME, to, stance(&picture));
            assert_eq!(after.crop, Some(to));
            for point in [(0.5, 0.5), (0.35, 0.3), (0.65, 0.7)] {
                assert!(
                    close(lands(&picture, point), lands(&after, point)),
                    "{point:?} moved: {:?} to {:?}",
                    lands(&picture, point),
                    lands(&after, point)
                );
            }
        }
    }

    #[test]
    fn a_crop_taken_off_is_no_crop_and_the_picture_is_back() {
        let start = Picture::default();
        let mut picture = start.clone();
        let crop = Crop {
            left: 0.25,
            top: 0.25,
            right: 0.25,
            bottom: 0.25,
        };
        recrop(&mut picture, SOURCE, FRAME, crop, stance(&start));
        assert!((picture.scale.value - 0.5).abs() < 1e-9, "half the fit");
        let cropped = picture.clone();
        recrop(&mut picture, SOURCE, FRAME, NONE, stance(&cropped));
        assert_eq!(picture.crop, None);
        assert!((picture.scale.value - 1.0).abs() < 1e-9);
        assert!(picture.offset_x.value.abs() < 1e-9);
    }

    #[test]
    fn an_edge_stops_at_the_source_and_short_of_the_one_across() {
        let crop = Crop { left: 0.2, ..NONE };
        assert_eq!(trimmed(crop, (-1, 0), (-0.5, 0.0)).left, 0.0);
        assert!((trimmed(crop, (1, 0), (-5.0, 0.0)).right - 0.7).abs() < 1e-9);
        let corner = trimmed(crop, (1, 1), (-0.1, -0.2));
        assert!((corner.right - 0.1).abs() < 1e-9 && (corner.bottom - 0.2).abs() < 1e-9);
        assert_eq!(corner.left, 0.2, "an edge not grabbed stays");
    }

    #[test]
    fn a_slide_keeps_the_frames_size_and_stops_at_the_pictures_edge() {
        let crop = Crop {
            left: 0.2,
            top: 0.1,
            right: 0.3,
            bottom: 0.0,
        };
        let moved = slid(crop, (0.5, -0.4));
        assert!((moved.left - 0.0).abs() < 1e-9 && (moved.right - 0.5).abs() < 1e-9);
        assert!((moved.top - 0.1).abs() < 1e-9 && moved.bottom.abs() < 1e-9);
    }

    #[test]
    fn a_frame_remade_to_a_shape_has_it_and_stays_inside_the_source() {
        // From no crop: the most of a wide source a square can hold.
        let square = reshaped(NONE, SOURCE, 1.0);
        assert!((shape(SOURCE, square) - 1.0).abs() < 1e-9);
        assert!(square.top.abs() < 1e-9 && square.bottom.abs() < 1e-9);
        assert!((square.left - square.right).abs() < 1e-9);
        // From a crop in a corner: the same area, moved in from the edge.
        let near = Crop {
            left: 0.0,
            top: 0.0,
            right: 0.6,
            bottom: 0.5,
        };
        let tall = reshaped(near, SOURCE, 9.0 / 16.0);
        assert!((shape(SOURCE, tall) - 9.0 / 16.0).abs() < 1e-9);
        for edge in [tall.left, tall.top, tall.right, tall.bottom] {
            assert!(edge >= 0.0, "{tall:?} leaves the source");
        }
        let (was, now) = (kept(SOURCE, near), kept(SOURCE, tall));
        assert!((was.0 * was.1 - now.0 * now.1).abs() < 1.0);
        // Wide, tall, and wide again is the frame it was, where the
        // source's edges were never in the way.
        let middle = Crop {
            left: 0.35,
            top: 0.3,
            right: 0.35,
            bottom: 0.3,
        };
        let wide = reshaped(middle, SOURCE, 16.0 / 9.0);
        let back = reshaped(reshaped(wide, SOURCE, 9.0 / 16.0), SOURCE, 16.0 / 9.0);
        for (a, b) in [
            (wide.left, back.left),
            (wide.top, back.top),
            (wide.right, back.right),
        ] {
            assert!((a - b).abs() < 1e-9, "{wide:?} came back as {back:?}");
        }
    }

    #[test]
    fn a_shaped_trim_keeps_the_shape_and_what_is_across_from_the_grip() {
        let even = Crop {
            left: 0.2,
            top: 0.2,
            right: 0.2,
            bottom: 0.2,
        };
        let start = reshaped(even, SOURCE, 1.0);
        // A corner pulled in: the corner across from it stays.
        let corner = trimmed_to(start, (1, 1), (-0.05, -0.01), SOURCE, 1.0);
        assert!((shape(SOURCE, corner) - 1.0).abs() < 1e-9);
        assert!((corner.left - start.left).abs() < 1e-9);
        assert!((corner.top - start.top).abs() < 1e-9);
        assert!(corner.right > start.right && corner.bottom > start.bottom);
        // A side pulled in: the sides beside it close evenly.
        let side = trimmed_to(start, (1, 0), (-0.05, 0.0), SOURCE, 1.0);
        assert!((shape(SOURCE, side) - 1.0).abs() < 1e-9);
        assert!((side.left - start.left).abs() < 1e-9);
        let closed = (side.top - start.top, side.bottom - start.bottom);
        assert!(closed.0 > 0.0 && (closed.0 - closed.1).abs() < 1e-9);
        // Pulled out past the source: it stops there, still the shape.
        let out = trimmed_to(start, (1, 1), (5.0, 5.0), SOURCE, 1.0);
        assert!((shape(SOURCE, out) - 1.0).abs() < 1e-9);
        for edge in [out.left, out.top, out.right, out.bottom] {
            assert!(edge >= 0.0, "{out:?} leaves the source");
        }
        assert!(
            out.bottom.abs() < 1e-9,
            "the nearer edge of the source stops it"
        );
    }

    #[test]
    fn a_mirrored_picture_shows_its_far_edge_first() {
        let crop = Crop {
            left: 0.1,
            top: 0.2,
            right: 0.3,
            bottom: 0.4,
        };
        let shown = seen(crop, true, false);
        assert_eq!((shown.left, shown.right, shown.top), (0.3, 0.1, 0.2));
        assert_eq!(seen(shown, true, false), crop);
    }
}
