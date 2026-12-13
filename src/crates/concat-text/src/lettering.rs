// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah
//! Where a title's letters stand, for typing on the picture itself: the
//! caret between any two characters, the character under a point, the boxes
//! over a selection, and the lines Up, Down, Home and End move by. All of
//! it off the same shaping and placing the painter uses, so a caret stands
//! exactly where the letters are painted, whatever the face, the wrapping,
//! the sizes of single words or the direction the script runs in.
//!
//! Offsets are bytes into the words; points are the frame's pixels, from
//! its centre, before the clip is moved, scaled or turned.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::perspective::Map;
use crate::{Error, Fonts, Laid, Line, Paragraph, ParagraphBidiInfo, Setter, TitleStyle};

/// One character as a person counts them - an emoji of several code points
/// is one, a letter with its accents is one - and the span it stands on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cell {
    /// Its first byte.
    pub start: usize,
    /// One past its last.
    pub end: usize,
    /// Its left edge.
    pub left: f32,
    /// Its right edge.
    pub right: f32,
    /// Read right to left: its start is its right edge.
    pub rtl: bool,
}

impl Cell {
    /// Where the caret stands before it, as it is read.
    fn leading(&self) -> f32 {
        if self.rtl { self.right } else { self.left }
    }

    /// Where the caret stands after it.
    fn trailing(&self) -> f32 {
        if self.rtl { self.left } else { self.right }
    }
}

/// One line as it is painted.
#[derive(Clone, PartialEq, Debug)]
pub struct LetterLine {
    /// The first byte it stands for.
    pub start: usize,
    /// One past the last, before its line break; for a line the box
    /// wrapped, where the next one starts.
    pub end: usize,
    /// The line's top edge.
    pub top: f32,
    /// The line's bottom edge.
    pub bottom: f32,
    /// Where the caret stands on a line with no characters.
    pub rest: f32,
    /// Its characters, in the order they are read.
    pub cells: Vec<Cell>,
}

impl LetterLine {
    /// Where the caret stands at `at`, across.
    fn across(&self, at: usize) -> f32 {
        for cell in &self.cells {
            if at <= cell.start {
                return cell.leading();
            }
            if at < cell.end {
                return cell.trailing();
            }
        }
        self.cells.last().map_or(self.rest, Cell::trailing)
    }

    /// The offset nearest to `x`: before a character on its near half,
    /// after it on its far one.
    fn nearest(&self, x: f32) -> usize {
        let away = |cell: &Cell| (cell.left - x).max(x - cell.right).max(0.0);
        let Some(cell) = self.cells.iter().min_by(|a, b| away(a).total_cmp(&away(b))) else {
            return self.start;
        };
        let right_half = x > (cell.left + cell.right) / 2.0;
        if right_half == cell.rtl {
            cell.start
        } else {
            cell.end
        }
    }
}

/// Where every letter of a title stands; see the module's docs. Never
/// without a line: a title with no words has one, where the first would go.
#[derive(Clone, PartialEq, Debug)]
pub struct Lettering {
    /// The lines, from the top.
    pub lines: Vec<LetterLine>,
    /// The same map and rounded block dimensions as the painted frame.
    projection: Option<(Map, f64, f64)>,
}

impl Lettering {
    /// From a caret or selection corner to its place on the painted title.
    pub fn project(&self, point: (f64, f64)) -> (f64, f64) {
        self.map_point(point, false)
    }

    /// From a press on the painted title back to the lines used by `hit`.
    pub fn unproject(&self, point: (f64, f64)) -> (f64, f64) {
        self.map_point(point, true)
    }

    fn map_point(&self, (x, y): (f64, f64), reverse: bool) -> (f64, f64) {
        let Some((map, w, h)) = self.projection else {
            return (x, y);
        };
        let map = if reverse { map.inverse() } else { map };
        map.project(x / w + 0.5, y / h + 0.5)
            .map_or((x, y), |[u, v]| ((u - 0.5) * w, (v - 0.5) * h))
    }

    /// The line the caret is on at `at`: at a place the box wrapped, the
    /// line that starts there.
    fn line_at(&self, at: usize) -> usize {
        self.lines
            .iter()
            .rposition(|line| line.start <= at)
            .unwrap_or(0)
    }

    /// The last place on line `row` the caret can stand and still be on
    /// it: its end, or for a line the box wrapped, before the space it
    /// hangs.
    fn end_of(&self, row: usize) -> usize {
        let line = &self.lines[row];
        let wrapped = self
            .lines
            .get(row + 1)
            .is_some_and(|next| next.start == line.end);
        match line.cells.last() {
            Some(last) if wrapped && last.end == line.end => last.start,
            _ => line.end,
        }
    }

    /// The caret at `at`: how far across it stands, its top and its bottom.
    pub fn caret(&self, at: usize) -> (f32, f32, f32) {
        let line = &self.lines[self.line_at(at)];
        (line.across(at), line.top, line.bottom)
    }

    /// The offset nearest the point: on the nearest line, the nearest edge
    /// of the nearest character.
    pub fn hit(&self, x: f32, y: f32) -> usize {
        let row = self
            .lines
            .windows(2)
            .position(|pair| y < (pair[0].bottom + pair[1].top) / 2.0)
            .unwrap_or(self.lines.len() - 1);
        self.on_line(row, x)
    }

    fn on_line(&self, row: usize, x: f32) -> usize {
        self.lines[row].nearest(x).min(self.end_of(row))
    }

    /// The boxes over the characters from `from` to `to`, `(left, top,
    /// right, bottom)`: one a line, or more where a line runs both ways. A
    /// line with nothing on it that the selection runs through shows a
    /// sliver, so it reads as selected too.
    pub fn boxes(&self, from: usize, to: usize) -> Vec<(f32, f32, f32, f32)> {
        let mut out = Vec::new();
        for line in &self.lines {
            if line.cells.is_empty() {
                if from <= line.start && line.start < to {
                    let sliver = (line.bottom - line.top) * 0.2;
                    out.push((line.rest, line.top, line.rest + sliver, line.bottom));
                }
                continue;
            }
            let mut seen: Vec<&Cell> = line.cells.iter().collect();
            seen.sort_by(|a, b| a.left.total_cmp(&b.left));
            let mut open: Option<(f32, f32)> = None;
            for cell in seen {
                if cell.start < to && cell.end > from {
                    let (left, right) = open.unwrap_or((cell.left, cell.right));
                    open = Some((left, right.max(cell.right)));
                } else if let Some((left, right)) = open.take() {
                    out.push((left, line.top, right, line.bottom));
                }
            }
            if let Some((left, right)) = open {
                out.push((left, line.top, right, line.bottom));
            }
        }
        out
    }

    /// The caret moved `by` lines from `at`, staying as near to `column`
    /// across as the line lets it: past the first line, the words' start;
    /// past the last, their end.
    pub fn moved(&self, at: usize, by: i32, column: f32) -> usize {
        let row = self.line_at(at) as i64 + i64::from(by);
        match usize::try_from(row) {
            Err(_) => self.lines[0].start,
            Ok(row) if row >= self.lines.len() => self.lines[self.lines.len() - 1].end,
            Ok(row) => self.on_line(row, column),
        }
    }

    /// The start and the end of the line the caret is on.
    pub fn line_ends(&self, at: usize) -> (usize, usize) {
        let row = self.line_at(at);
        (self.lines[row].start, self.end_of(row))
    }

    /// The same letters with every offset put through `to`, for words
    /// painted in another case than they were typed in. Characters that
    /// came of one typed character - a sharp s painted as two letters -
    /// become one.
    pub fn told_in(mut self, to: impl Fn(usize) -> usize) -> Lettering {
        for line in &mut self.lines {
            line.start = to(line.start);
            line.end = to(line.end);
            let mut cells: Vec<Cell> = Vec::with_capacity(line.cells.len());
            let mut held: Option<Cell> = None;
            for cell in line.cells.drain(..) {
                let mut cell = Cell {
                    start: to(cell.start),
                    end: to(cell.end),
                    ..cell
                };
                if let Some(part) = held.take() {
                    cell.start = part.start;
                    cell.left = cell.left.min(part.left);
                    cell.right = cell.right.max(part.right);
                }
                if cell.end > cell.start {
                    cells.push(cell);
                } else {
                    held = Some(cell);
                }
            }
            line.cells = cells;
        }
        self
    }
}

/// The word at `at` in `text`, as a double-click takes it: the word, the
/// space or the mark the byte is in, or the last when it is past the end.
pub fn word_at(text: &str, at: usize) -> Range<usize> {
    text.split_word_bound_indices()
        .take_while(|(start, _)| *start <= at)
        .last()
        .map_or(0..0, |(start, word)| start..start + word.len())
}

/// Where the letters of `style` stand in a `width` by `height` frame.
pub fn lettering(
    fonts: &Fonts,
    style: &TitleStyle,
    width: u32,
    height: u32,
) -> Result<Lettering, Error> {
    crate::laid(fonts, style, (width, height), true, |mut laid| {
        // A line break at the very end paints nothing, and neither does a
        // title with no words; the caret still has a line to stand on.
        let content = &style.content;
        let last = (content.is_empty() || content.ends_with('\n')).then(|| {
            let mut line = laid.setter.set(
                &Paragraph {
                    text: "",
                    bidi: ParagraphBidiInfo::new("", None),
                    face_of: &[],
                    look_of: &[],
                    turn_of: &[],
                },
                0..0,
                false,
            );
            line.span = content.len()..content.len();
            line
        });
        // Placed by the painted lines alone, which do not move for it.
        let mut placing = if laid.lines.is_empty() {
            laid.lines.extend(last);
            crate::placing(style, width, &laid)
        } else {
            let mut placing = crate::placing(style, width, &laid);
            if let Some(line) = last {
                let pitch = laid.lines[laid.lines.len() - 1].em.max(line.em);
                let drop = placing.drops[placing.drops.len() - 1];
                placing.drops.push(drop + laid.line_height * pitch);
                laid.lines.push(line);
            }
            placing
        };
        let (mid_x, mid_y) = (width as f32 / 2.0, height as f32 / 2.0);
        placing.left -= mid_x;
        placing.first -= mid_y;
        let Laid { lines, .. } = laid;
        Lettering {
            projection: style.corners.and_then(Map::to_quad).map(|map| {
                (
                    map,
                    f64::from(placing.outer_w.round().max(1.0)),
                    f64::from(placing.outer_h.round().max(1.0)),
                )
            }),
            lines: lines
                .into_iter()
                .enumerate()
                .map(|(row, line)| {
                    let from = placing.left + placing.indent(&line);
                    let baseline = placing.baseline(row);
                    LetterLine {
                        start: line.span.start,
                        end: line.span.end,
                        top: baseline - line.ascent,
                        bottom: baseline + line.descent,
                        rest: from,
                        cells: line
                            .cells
                            .into_iter()
                            .map(|cell| Cell {
                                left: cell.left + from,
                                right: cell.right + from,
                                ..cell
                            })
                            .collect(),
                    }
                })
                .collect(),
        }
    })
}

impl Line {
    /// Its offsets moved `by`, from the paragraph's to the content's.
    pub(crate) fn settle(&mut self, by: usize) {
        self.span = self.span.start + by..self.span.end + by;
        for cell in &mut self.cells {
            cell.start += by;
            cell.end += by;
        }
    }
}

impl Setter<'_> {
    /// Where each character of a line stands, from the line's left edge:
    /// the line is set from `start` to `end`, and hangs space as far as
    /// `until`, which a caret can be typed along though it is not painted.
    pub(crate) fn cells(
        &self,
        para: &Paragraph<'_>,
        start: usize,
        end: usize,
        until: usize,
    ) -> Vec<Cell> {
        let (_, spans, _, _) = self.shape(para, start..until, false);
        // The clusters in reading order, each over the bytes up to the next.
        let mut clusters: Vec<(usize, f32, f32)> = Vec::new();
        let mut spans: Vec<(usize, f32, f32)> = spans
            .into_iter()
            .map(|(at, left, right, _)| (at, left, right))
            .collect();
        spans.sort_by_key(|(at, _, _)| *at);
        for (at, left, right) in spans {
            match clusters.last_mut() {
                Some(held) if held.0 == at => {
                    held.1 = held.1.min(left);
                    held.2 = held.2.max(right);
                }
                _ => clusters.push((at, left, right)),
            }
        }
        let characters: Vec<(usize, usize)> = para.text[start..until]
            .grapheme_indices(true)
            .map(|(at, piece)| (start + at, start + at + piece.len()))
            .collect();
        let mut cells: Vec<Cell> = Vec::with_capacity(characters.len());
        for (index, &(at, left, right)) in clusters.iter().enumerate() {
            let next = clusters.get(index + 1).map_or(until, |next| next.0);
            let rtl = para.bidi.levels.get(at).is_some_and(|level| level.is_rtl());
            let begun = characters.partition_point(|(from, _)| *from < at);
            let ended = characters.partition_point(|(from, _)| *from < next);
            // A mark set apart from its letter is the letter's still.
            if begun == ended {
                if let Some(cell) = cells.last_mut() {
                    cell.left = cell.left.min(left);
                    cell.right = cell.right.max(right);
                }
                continue;
            }
            // Letters drawn as one share its width between them.
            let share = (right - left) / (ended - begun) as f32;
            for (place, &(from, to)) in characters[begun..ended].iter().enumerate() {
                let near = share * place as f32;
                let (left, right) = if rtl {
                    (right - near - share, right - near)
                } else {
                    (left + near, left + near + share)
                };
                cells.push(Cell {
                    start: from,
                    end: to,
                    left,
                    right,
                    rtl,
                });
            }
        }
        // Read right to left, the space a line hangs is on its left, and
        // the painted line starts past it.
        let edge = cells
            .iter()
            .filter(|cell| cell.start < end)
            .map(|cell| cell.left)
            .fold(f32::INFINITY, f32::min);
        if edge.is_finite() && edge != 0.0 {
            for cell in &mut cells {
                cell.left -= edge;
                cell.right -= edge;
            }
        }
        cells
    }
}
