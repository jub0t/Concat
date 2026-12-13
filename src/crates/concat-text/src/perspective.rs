// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah
//! Project a finished title, including its plate, outline and soft shadow.

use super::{Error, Ink, Painted, Pixmap, WordRect};

type Point = [f64; 2];

/// A projective map in coordinates relative to the unwarped text block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Map([[f64; 3]; 3]);

impl Map {
    /// Solve for the two denominator terms from the fourth corner. A
    /// parallelogram has both zero, giving the affine stretch/shear case.
    pub(super) fn to_quad([a, b, c, d]: [Point; 4]) -> Option<Self> {
        let (u, v) = (b[0] - c[0], b[1] - c[1]);
        let (s, t) = (d[0] - c[0], d[1] - c[1]);
        let (x, y) = (a[0] - b[0] + c[0] - d[0], a[1] - b[1] + c[1] - d[1]);
        let det = u * t - s * v;
        if det.abs() < 1e-9 {
            return None;
        }
        let g = (x * t - s * y) / det;
        let h = (u * y - x * v) / det;
        let row = |i: usize| [b[i] * (1.0 + g) - a[i], d[i] * (1.0 + h) - a[i], a[i]];
        Some(Self([row(0), row(1), [g, h, 1.0]]))
    }

    pub(super) fn inverse(&self) -> Self {
        // The common determinant cancels on the homogeneous divide.
        let [[a, b, c], [d, e, f], [g, h, i]] = self.0;
        Self([
            [e * i - f * h, c * h - b * i, b * f - c * e],
            [f * g - d * i, a * i - c * g, c * d - a * f],
            [d * h - e * g, b * g - a * h, a * e - b * d],
        ])
    }

    pub(super) fn project(&self, x: f64, y: f64) -> Option<Point> {
        let [u, v, w] = self.0.map(|[a, b, c]| a * x + b * y + c);
        (w > 1e-9).then(|| [u / w, v / w])
    }
}

/// Bilinear sampling in premultiplied colour keeps the transparent edges
/// of a white glyph white. Pixel centres are at half-integer coordinates.
fn sample(src: &Pixmap, x: f64, y: f64, out: &mut [u8]) {
    let (x, y) = (x - 0.5, y - 0.5);
    let (w, h) = (src.width() as i32, src.height() as i32);
    if x <= -1.0 || x >= w as f64 || y <= -1.0 || y >= h as f64 {
        return;
    }
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = ((x - ix as f64) as f32, (y - iy as f64) as f32);
    let mut rgba = [0.0; 4];
    for (row, wy) in [(iy, 1.0 - fy), (iy + 1, fy)] {
        for (col, wx) in [(ix, 1.0 - fx), (ix + 1, fx)] {
            if (0..w).contains(&col) && (0..h).contains(&row) {
                let start = ((row * w + col) * 4) as usize;
                let pixel = &src.data()[start..start + 4];
                for k in 0..4 {
                    rgba[k] += pixel[k] as f32 * (wx * wy);
                }
            }
        }
    }
    out.copy_from_slice(&rgba.map(|c| (c + 0.5) as u8));
}

pub(super) fn warp(
    painted: Painted,
    corners: [Point; 4],
    ink: Ink,
    width: u32,
    height: u32,
) -> Result<Painted, Error> {
    let (Some(forward), Some([l, t, r, b])) = (Map::to_quad(corners), ink.0) else {
        return Ok(painted);
    };
    let (src, block, mut words, mut runs) = painted;
    let (bw, bh) = (f64::from(block.0.max(1)), f64::from(block.1.max(1)));
    let left = (f64::from(width) - bw) * 0.5 + f64::from(block.2);
    let top = (f64::from(height) - bh) * 0.5 + f64::from(block.3);
    let sx = f64::from(src.width() - width) * 0.5;
    let sy = f64::from(src.height() - height) * 0.5;
    // The outline and shadow can reach beyond the handles. Project the
    // ink bounds too, growing the canvas symmetrically around its anchor.
    let bounds = |l: f64, t: f64, r: f64, b: f64| {
        let mut limits = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for (x, y) in [(l, t), (r, t), (r, b), (l, b)] {
            let [u, v] = forward.project((x - left) / bw, (y - top) / bh)?;
            let (x, y) = (left + bw * u, top + bh * v);
            limits[0] = limits[0].min(x);
            limits[1] = limits[1].min(y);
            limits[2] = limits[2].max(x);
            limits[3] = limits[3].max(y);
        }
        Some(limits)
    };
    // If stray ink extends behind the projection plane, bound the work
    // by the visible frame and the projected block instead.
    let [l, t, r, b] = bounds(
        l as f64 - 1.0,
        t as f64 - 1.0,
        r as f64 + 1.0,
        b as f64 + 1.0,
    )
    .unwrap_or_else(|| {
        let [l, t, r, b] = bounds(left, top, left + bw, top + bh).unwrap_or([0.0; 4]);
        [
            l.min(0.0),
            t.min(0.0),
            r.max(width as f64),
            b.max(height as f64),
        ]
    });
    let (mx, my) = Ink(Some([l as f32, t as f32, r as f32, b as f32])).margins(width, height);
    let (w, h) = (width + 2 * mx, height + 2 * my);
    let mut dst = Pixmap::new(w, h).ok_or(Error::Canvas(w, h))?;
    let (mx, my) = (f64::from(mx), f64::from(my));
    let inverse = forward.inverse();
    // Inverse mapping fills each destination pixel once without gaps or
    // a diagonal seam. Only visit the part of the canvas with ink.
    for y in (t + my).floor() as u32..((b + my).ceil() as u32).min(h) {
        let v = (y as f64 + 0.5 - my - top) / bh;
        for x in (l + mx).floor() as u32..((r + mx).ceil() as u32).min(w) {
            let u = (x as f64 + 0.5 - mx - left) / bw;
            if let Some([a, b]) = inverse.project(u, v) {
                let at = ((y * w + x) * 4) as usize;
                sample(
                    &src,
                    left + sx + a * bw,
                    top + sy + b * bh,
                    &mut dst.data_mut()[at..at + 4],
                );
            }
        }
    }
    // Word reveals and animated captions follow the projected ink. Keep
    // the original block for the editor so a second drag never compounds.
    for word in words.iter_mut().chain(runs.iter_mut().flatten()) {
        let (x, y) = (word.x as f64 - sx, word.y as f64 - sy);
        if let Some([l, t, r, b]) = bounds(x, y, x + word.width as f64, y + word.height as f64) {
            *word = WordRect {
                x: (l + mx).floor() as i32,
                y: (t + my).floor() as i32,
                width: (r.ceil() - l.floor()) as u32,
                height: (b.ceil() - t.floor()) as u32,
            };
        }
    }
    Ok((dst, block, words, runs))
}
