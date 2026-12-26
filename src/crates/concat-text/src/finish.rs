// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What a title's letters wear beyond one colour, one outline and the
//! plain shadow: a blend for a fill, colours taken in turn, outline over
//! outline, shadows and glows of any colour, depth, letters left open, and
//! a plate cut to each line.
//!
//! Every length here is a multiple of the title's em, so a look keeps its
//! proportions whatever size its words are set at. From the back: the
//! plate, the shadows in the order they are given, the plain shadow, the
//! depth, the outlines from the widest in, and the fill.
//!
//! A title with no finish does not come through here at all, and is
//! painted as it always was.

use tiny_skia::{
    BlendMode, Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path,
    PathBuilder, Pixmap, PixmapPaint, Point, Rect, Shader, SpreadMode, Stroke, Transform,
};

use super::{Look, blur_within, push_rounded_rect};

/// A colour, red, green, blue and alpha.
pub type Rgba = [u8; 4];

/// The most steps depth is drawn in: past this they are spread apart, so a
/// title pulled across a large frame costs no more than this many layers.
const DEPTH_STEPS: f32 = 160.0;

/// See the module docs. The document's finish, field for field.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Finish {
    /// The fill as a blend of colours, for letters with no colour of
    /// their own.
    pub blend: Option<Blend>,
    /// Colours the letters take in turn, instead of the fill or the blend.
    pub turns: Vec<Rgba>,
    /// The turns go word by word rather than letter by letter.
    pub turn_words: bool,
    /// The letters are open: outlines and what lies behind, no fill.
    pub hollow: bool,
    /// Outlines past the title's own, from the inside out, each beyond the
    /// one before it.
    pub outlines: Vec<Outline>,
    /// Shadows and glows, the furthest back first.
    pub shadows: Vec<Shadow>,
    /// Sides, as if the letters were cut from something thick.
    pub depth: Option<Depth>,
    /// How the title's plate is cut, where it has one.
    pub plate: Option<PlateCut>,
}

/// A fill that runs through colours.
#[derive(Clone, PartialEq, Debug)]
pub struct Blend {
    /// Where each colour stands, 0 to 1 in order; two at one place are a
    /// hard edge.
    pub stops: Vec<(f64, Rgba)>,
    /// Which way it runs, in degrees: 0 left to right, 90 down.
    pub angle: f64,
    /// Over the whole block, rather than each line by itself.
    pub whole: bool,
}

/// One outline.
#[derive(Clone, PartialEq, Debug)]
pub struct Outline {
    /// Its colour.
    pub color: Rgba,
    /// How far it reaches past what is inside it.
    pub width: f64,
}

/// One shadow, or a glow when it has no distance.
#[derive(Clone, PartialEq, Debug)]
pub struct Shadow {
    /// Its colour; the alpha is its strength.
    pub color: Rgba,
    /// Which way it falls, in degrees: 90 straight down.
    pub angle: f64,
    /// How far it falls.
    pub distance: f64,
    /// How soft its edge is.
    pub blur: f64,
    /// How much fatter than the letters it is.
    pub spread: f64,
}

/// The letters' sides.
#[derive(Clone, PartialEq, Debug)]
pub struct Depth {
    /// Their colour.
    pub color: Rgba,
    /// Which way they run back, in degrees: 90 straight down.
    pub angle: f64,
    /// How far back.
    pub distance: f64,
}

/// How a plate is cut.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct PlateCut {
    /// One for each line, as wide as its words, rather than one block.
    pub by_line: bool,
    /// How far its sides lean, as a share of its height.
    pub slant: f64,
    /// How far down its line it starts, 0 to 0.95: a marker's stroke.
    pub top: f64,
    /// An edge round it.
    pub edge: Option<Rgba>,
    /// The edge's thickness.
    pub edge_width: f64,
}

/// Some of a title's letters, placed: one look, one turn, and one line
/// where the fill runs line by line.
pub(crate) struct Piece {
    pub row: usize,
    pub look: usize,
    pub turn: usize,
    pub path: Path,
    /// What its blend runs across.
    pub across: Rect,
}

/// A title's letters and what every step of painting them needs.
pub(crate) struct Letters<'a> {
    pub pieces: &'a [Piece],
    pub looks: &'a [Look],
    pub em: f32,
    /// The title's own outline, in pixels.
    pub stroke: f32,
    /// From the frame's pixels to the canvas's.
    pub shift: (f32, f32),
}

fn colour([r, g, b, a]: Rgba) -> Color {
    Color::from_rgba8(r, g, b, a)
}

fn length(value: f64, em: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 8.0) as f32 * em
    } else {
        0.0
    }
}

/// A distance along an angle, down being 90.
fn along(angle: f64, distance: f32) -> (f32, f32) {
    let angle = if angle.is_finite() { angle } else { 90.0 };
    let (sin, cos) = (angle as f32).to_radians().sin_cos();
    (cos * distance, sin * distance)
}

fn solid(color: Color) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color);
    paint
}

fn round(width: f32) -> Stroke {
    Stroke {
        width,
        line_join: LineJoin::Round,
        line_cap: LineCap::Round,
        ..Stroke::default()
    }
}

impl Finish {
    /// How far the outlines reach past the letters, in pixels, the title's
    /// own included.
    fn outer(&self, stroke: f32, em: f32) -> f32 {
        stroke
            + self
                .outlines
                .iter()
                .map(|line| length(line.width, em))
                .sum::<f32>()
    }

    /// Where the finish puts ink past the letters: each an offset and how
    /// far round it, for the canvas to be grown by.
    pub(crate) fn reaches(&self, stroke: f32, em: f32) -> Vec<((f32, f32), f32)> {
        let outer = self.outer(stroke, em);
        let mut reaches = vec![((0.0, 0.0), outer)];
        if let Some(depth) = &self.depth {
            let by = along(depth.angle, length(depth.distance, em));
            reaches.push((by, outer + 1.0));
        }
        for shadow in &self.shadows {
            let by = along(shadow.angle, length(shadow.distance, em));
            let soft = 2.0 * shadow.radius(em) as f32;
            reaches.push((by, outer + length(shadow.spread, em) + soft));
        }
        reaches
    }
}

impl Shadow {
    /// The radius its two runs of blur take, in pixels.
    fn radius(&self, em: f32) -> usize {
        (length(self.blur, em) / 2.0).round() as usize
    }
}

/// A layer as large as what is painted on it, and where it lies.
struct Layer {
    pixels: Pixmap,
    at: (i32, i32),
}

impl Layer {
    /// A clear one for ink within `bounds` of the canvas, held to the
    /// canvas; none when no ink is on it.
    fn over(canvas: &Pixmap, bounds: Rect) -> Option<Layer> {
        let left = bounds.left().floor().max(0.0) as i32;
        let top = bounds.top().floor().max(0.0) as i32;
        let right = bounds.right().ceil().min(canvas.width() as f32) as i32;
        let bottom = bounds.bottom().ceil().min(canvas.height() as f32) as i32;
        if right <= left || bottom <= top {
            return None;
        }
        Some(Layer {
            pixels: Pixmap::new((right - left) as u32, (bottom - top) as u32)?,
            at: (left, top),
        })
    }

    fn lay(&self, canvas: &mut Pixmap, opacity: f32) {
        canvas.draw_pixmap(
            self.at.0,
            self.at.1,
            self.pixels.as_ref(),
            &PixmapPaint {
                opacity,
                ..PixmapPaint::default()
            },
            Transform::identity(),
            None,
        );
    }
}

impl Letters<'_> {
    /// The letters' bounds on the canvas, moved by `by` and grown by
    /// `reach`.
    fn bounds(&self, by: (f32, f32), reach: f32) -> Option<Rect> {
        let mut edges: Option<[f32; 4]> = None;
        for piece in self.pieces {
            let b = piece.path.bounds();
            let [l, t, r, m] = edges.unwrap_or([f32::MAX, f32::MAX, f32::MIN, f32::MIN]);
            edges = Some([
                l.min(b.left()),
                t.min(b.top()),
                r.max(b.right()),
                m.max(b.bottom()),
            ]);
        }
        let [left, top, right, bottom] = edges?;
        let (x, y) = (self.shift.0 + by.0, self.shift.1 + by.1);
        Rect::from_ltrb(
            left + x - reach,
            top + y - reach,
            right + x + reach,
            bottom + y + reach,
        )
    }

    /// The letters' shape in one colour, `grow` pixels fatter than their
    /// outlines leave them: open in the middle where the letters are.
    fn shape(&self, finish: &Finish, layer: &mut Layer, by: (f32, f32), grow: f32, color: Color) {
        let place = Transform::from_translate(
            self.shift.0 + by.0 - layer.at.0 as f32,
            self.shift.1 + by.1 - layer.at.1 as f32,
        );
        let edge = round(grow * 2.0);
        for piece in self.pieces {
            let mut color = color;
            color.apply_opacity(self.looks[piece.look].opacity);
            if color.alpha() <= 0.0 {
                continue;
            }
            let paint = solid(color);
            if grow > 0.0 {
                layer
                    .pixels
                    .stroke_path(&piece.path, &paint, &edge, place, None);
            }
            if !finish.hollow {
                layer
                    .pixels
                    .fill_path(&piece.path, &paint, FillRule::Winding, place, None);
            }
        }
        if finish.hollow {
            self.open(layer, place);
        }
    }

    /// Takes the letters' insides out of `layer`.
    fn open(&self, layer: &mut Layer, place: Transform) {
        let mut paint = solid(Color::BLACK);
        paint.blend_mode = BlendMode::DestinationOut;
        for piece in self.pieces {
            layer
                .pixels
                .fill_path(&piece.path, &paint, FillRule::Winding, place, None);
        }
    }

    /// The shadows and glows, in the order given.
    pub(crate) fn shadows(&self, finish: &Finish, canvas: &mut Pixmap) {
        let outer = finish.outer(self.stroke, self.em);
        for shadow in &finish.shadows {
            let by = along(shadow.angle, length(shadow.distance, self.em));
            let radius = shadow.radius(self.em);
            let grow = outer + length(shadow.spread, self.em);
            let reach = grow + 2.0 * radius as f32 + 2.0;
            let Some(mut layer) = self
                .bounds(by, reach)
                .and_then(|bounds| Layer::over(canvas, bounds))
            else {
                continue;
            };
            let [r, g, b, alpha] = shadow.color;
            // Opaque, and as strong as its colour says once it is whole:
            // the edge and the fill of a half-clear shape would be twice
            // as strong where they overlap.
            self.shape(
                finish,
                &mut layer,
                by,
                grow,
                Color::from_rgba8(r, g, b, 255),
            );
            let whole = (
                0,
                0,
                layer.pixels.width() as usize,
                layer.pixels.height() as usize,
            );
            blur_within(&mut layer.pixels, radius, whole);
            layer.lay(canvas, f32::from(alpha) / 255.0);
        }
    }

    /// The letters' sides, from the far end up.
    pub(crate) fn depth(&self, finish: &Finish, canvas: &mut Pixmap) {
        let Some(depth) = &finish.depth else {
            return;
        };
        let (dx, dy) = along(depth.angle, length(depth.distance, self.em));
        let outer = finish.outer(self.stroke, self.em);
        let far = dx.abs().max(dy.abs()).ceil();
        let [r, g, b, alpha] = depth.color;
        let (Some(face), Some(whole)) = (
            self.bounds((0.0, 0.0), outer + 2.0),
            self.bounds((0.0, 0.0), outer + far + 2.0),
        ) else {
            return;
        };
        let (Some(mut stamp), Some(mut sides)) =
            (Layer::over(canvas, face), Layer::over(canvas, whole))
        else {
            return;
        };
        self.shape(
            finish,
            &mut stamp,
            (0.0, 0.0),
            outer,
            Color::from_rgba8(r, g, b, 255),
        );
        // The shape once, then laid down a pixel further along each time.
        let steps = far.clamp(1.0, DEPTH_STEPS);
        for step in (0..=steps as usize).rev() {
            let share = step as f32 / steps;
            sides.pixels.draw_pixmap(
                stamp.at.0 - sides.at.0 + (dx * share).round() as i32,
                stamp.at.1 - sides.at.1 + (dy * share).round() as i32,
                stamp.pixels.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        sides.lay(canvas, f32::from(alpha) / 255.0);
    }

    /// Every outline, the widest first, the title's own last; with the
    /// insides taken out of them where the letters are open.
    pub(crate) fn outlines(&self, finish: &Finish, canvas: &mut Pixmap) {
        let outer = finish.outer(self.stroke, self.em);
        if outer <= 0.0 {
            return;
        }
        let Some(mut layer) = self
            .bounds((0.0, 0.0), outer + 2.0)
            .and_then(|bounds| Layer::over(canvas, bounds))
        else {
            return;
        };
        let place = Transform::from_translate(
            self.shift.0 - layer.at.0 as f32,
            self.shift.1 - layer.at.1 as f32,
        );
        let mut reach = outer;
        for line in finish.outlines.iter().rev() {
            let width = length(line.width, self.em);
            if width > 0.0 {
                let edge = round(reach * 2.0);
                for piece in self.pieces {
                    let mut color = colour(line.color);
                    color.apply_opacity(self.looks[piece.look].opacity);
                    layer
                        .pixels
                        .stroke_path(&piece.path, &solid(color), &edge, place, None);
                }
            }
            reach -= width;
        }
        if self.stroke > 0.0 {
            let edge = round(self.stroke * 2.0);
            for piece in self.pieces {
                if let Some(color) = self.looks[piece.look].edge {
                    layer
                        .pixels
                        .stroke_path(&piece.path, &solid(color), &edge, place, None);
                }
            }
        }
        if finish.hollow {
            self.open(&mut layer, place);
        }
        layer.lay(canvas, 1.0);
    }

    /// The letters themselves.
    pub(crate) fn fill(&self, finish: &Finish, canvas: &mut Pixmap) {
        if finish.hollow {
            return;
        }
        let place = Transform::from_translate(self.shift.0, self.shift.1);
        for piece in self.pieces {
            let look = &self.looks[piece.look];
            let paint = if look.own_fill {
                solid(look.fill)
            } else if let Some(turn) = finish.turns.get(piece.turn) {
                let mut color = colour(*turn);
                color.apply_opacity(look.opacity);
                solid(color)
            } else {
                finish
                    .blend
                    .as_ref()
                    .and_then(|blend| blend.shader(piece.across, look.opacity))
                    .map_or_else(
                        || solid(look.fill),
                        |shader| Paint {
                            shader,
                            anti_alias: true,
                            ..Paint::default()
                        },
                    )
            };
            canvas.fill_path(&piece.path, &paint, FillRule::Winding, place, None);
        }
    }
}

impl Blend {
    /// Across `bounds` along its angle, edge to edge.
    fn shader(&self, bounds: Rect, opacity: f32) -> Option<Shader<'static>> {
        let mut last = 0.0_f32;
        let stops: Vec<GradientStop> = self
            .stops
            .iter()
            .filter(|(at, _)| at.is_finite())
            .map(|&(at, color)| {
                last = (at as f32).clamp(last, 1.0);
                let mut color = colour(color);
                color.apply_opacity(opacity);
                GradientStop::new(last, color)
            })
            .collect();
        if stops.is_empty() {
            return None;
        }
        let (cos, sin) = along(self.angle, 1.0);
        let reach = (bounds.width() * cos.abs() + bounds.height() * sin.abs()) / 2.0;
        let (x, y) = (
            bounds.left() + bounds.width() / 2.0,
            bounds.top() + bounds.height() / 2.0,
        );
        LinearGradient::new(
            Point::from_xy(x - cos * reach, y - sin * reach),
            Point::from_xy(x + cos * reach, y + sin * reach),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        )
    }
}

impl PlateCut {
    fn lean(&self) -> f32 {
        if self.slant.is_finite() {
            self.slant.clamp(-2.0, 2.0) as f32
        } else {
            0.0
        }
    }

    fn edge(&self, em: f32) -> f32 {
        self.edge.map_or(0.0, |_| length(self.edge_width, em))
    }

    /// `rect` as this cut leaves it, before it leans.
    pub(crate) fn cut(&self, rect: Rect) -> Rect {
        let top = if self.top.is_finite() {
            self.top.clamp(0.0, 0.95) as f32
        } else {
            0.0
        };
        Rect::from_ltrb(
            rect.left(),
            rect.top() + rect.height() * top,
            rect.right(),
            rect.bottom(),
        )
        .unwrap_or(rect)
    }

    /// How far past `rect` it reaches.
    pub(crate) fn reach(&self, rect: Rect, em: f32) -> f32 {
        self.lean().abs() * rect.height() / 2.0 + self.edge(em) + 1.0
    }

    /// Paints the plate at `rect`, already cut.
    pub(crate) fn paint(
        &self,
        canvas: &mut Pixmap,
        rect: Rect,
        fill: Color,
        radius: f32,
        em: f32,
        (x, y): (f32, f32),
    ) {
        let mut builder = PathBuilder::new();
        push_rounded_rect(&mut builder, rect, radius);
        let Some(path) = builder.finish() else {
            return;
        };
        let lean = self.lean();
        let middle = rect.top() + rect.height() / 2.0;
        let place = Transform::from_row(1.0, 0.0, -lean, 1.0, lean * middle + x, y);
        let edge = self.edge(em);
        if let Some(color) = self.edge
            && edge > 0.0
        {
            canvas.stroke_path(
                &path,
                &solid(colour(color)),
                &round(edge * 2.0),
                place,
                None,
            );
        }
        canvas.fill_path(&path, &solid(fill), FillRule::Winding, place, None);
    }
}

#[cfg(test)]
mod tests;
