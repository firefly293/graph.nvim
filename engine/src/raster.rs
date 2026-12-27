//! Dot painting shared by ratatui's canvas and a fast Braille rasterizer.
//!
//! Dense frames paint millions of sub-cell dots. Ratatui's canvas routes
//! every dot through a boxed grid trait object, so [`BrailleRaster`] paints
//! the dense layers (grid, edges, disc nodes) into a plain cell array
//! instead, with the same projection, clipping, line rasterization, and
//! layer semantics, and writes the result straight into the buffer.

use std::collections::HashMap;

use line_clipping::{LineSegment, Point, Window, cohen_sutherland};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::symbols::braille::BRAILLE;
use ratatui::widgets::canvas::{Line as Segment, Painter, Shape};

/// Sub-cell dot painting surface in canvas world coordinates.
pub trait DotPainter {
    /// World-space `(x_bounds, y_bounds)` of the surface.
    fn bounds(&self) -> ([f64; 2], [f64; 2]);

    /// Projects a world point to dot coordinates, `None` when outside.
    fn get_point(&self, x: f64, y: f64) -> Option<(usize, usize)>;

    /// Paints dot `(x, y)` with `color`.
    fn paint(&mut self, x: usize, y: usize, color: Color);

    /// Draws a world-space line, clipped to the bounds.
    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, color: Color);

    /// Paints `stamp` around dot `(cx, cy)` on a surface of `res` dots.
    /// Returns `false` when all of it falls outside.
    fn stamp(
        &mut self,
        (cx, cy): (i64, i64),
        stamp: &Stamp,
        color: Color,
        res: (f64, f64),
    ) -> bool {
        let (width, height) = (res.0 as i64, res.1 as i64);
        let mut painted = false;
        for &(dx, dy) in &stamp.dots {
            let (x, y) = (cx + dx, cy + dy);
            if (0..width).contains(&x) && (0..height).contains(&y) {
                self.paint(x as usize, y as usize, color);
                painted = true;
            }
        }
        painted
    }
}

/// Dots of a disc or ring relative to its center, reusable for every node
/// of the same size.
#[derive(Default)]
pub struct Stamp {
    /// Dot offsets `(dx, dy)`.
    dots: Vec<(i64, i64)>,
    /// The same dots as Braille cells `(column, row, pattern)`, for each
    /// position of the center within its cell (see [`phase_of`]). Filled in
    /// on first use.
    cells: [Vec<(i64, i64, u8)>; 8],
}

impl Stamp {
    /// Dots whose distance from the center lies in `inner..=outer`, with
    /// dots `step` world units apart.
    fn ring(outer: f64, inner: f64, step: (f64, f64)) -> Self {
        let mut stamp = Self::default();
        let reach_x = (outer / step.0).ceil() as i64;
        let reach_y = (outer / step.1).ceil() as i64;
        let (outer2, inner2) = (outer * outer, inner.max(0.0).powi(2));
        for dy in -reach_y..=reach_y {
            let wy = dy as f64 * step.1;
            for dx in -reach_x..=reach_x {
                let wx = dx as f64 * step.0;
                let d2 = wx * wx + wy * wy;
                if d2 <= outer2 && d2 >= inner2 {
                    stamp.dots.push((dx, dy));
                }
            }
        }
        stamp
    }

    /// Groups the dots into cells for a center at `phase`, unless done.
    fn prepare(&mut self, phase: usize) {
        let cells = &mut self.cells[phase];
        if !cells.is_empty() {
            return;
        }
        let (px, py) = ((phase % 2) as i64, (phase / 2) as i64);
        for &(dx, dy) in &self.dots {
            let (x, y) = (px + dx, py + dy);
            let (col, row) = (x >> 1, y >> 2);
            let bit = 1u8 << ((x & 1) | ((y & 3) << 1));
            match cells.iter_mut().find(|c| (c.0, c.1) == (col, row)) {
                Some(cell) => cell.2 |= bit,
                None => cells.push((col, row, bit)),
            }
        }
    }
}

/// Position of dot `(x, y)` within its Braille cell: `x % 2 + 2 * (y % 4)`.
fn phase_of((x, y): (i64, i64)) -> usize {
    ((x & 1) | ((y & 3) << 1)) as usize
}

/// Stamps already built for one canvas, by size.
#[derive(Default)]
pub struct Stamps {
    /// Built stamps.
    built: Vec<Stamp>,
    /// Index into `built` by the bits of `(outer, inner)`.
    by_size: HashMap<(u64, u64), usize>,
    /// Size and index of the last stamp used.
    last: Option<((u64, u64), usize)>,
}

impl Stamps {
    /// Returns the stamp for a ring (see [`Stamp::ring`]) around `center`,
    /// building it on first use. `step` must not change between calls.
    pub fn ring(
        &mut self,
        center: (i64, i64),
        (outer, inner): (f64, f64),
        step: (f64, f64),
    ) -> &Stamp {
        let size = (outer.to_bits(), inner.to_bits());
        let index = match self.last {
            Some((last, index)) if last == size => index,
            _ => *self.by_size.entry(size).or_insert_with(|| {
                self.built.push(Stamp::ring(outer, inner, step));
                self.built.len() - 1
            }),
        };
        self.last = Some((size, index));
        self.built[index].prepare(phase_of(center));
        &self.built[index]
    }
}

impl DotPainter for Painter<'_, '_> {
    fn bounds(&self) -> ([f64; 2], [f64; 2]) {
        let (x, y) = Painter::bounds(self);
        (*x, *y)
    }

    fn get_point(&self, x: f64, y: f64) -> Option<(usize, usize)> {
        Painter::get_point(self, x, y)
    }

    fn paint(&mut self, x: usize, y: usize, color: Color) {
        Painter::paint(self, x, y, color);
    }

    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, color: Color) {
        Segment {
            x1,
            y1,
            x2,
            y2,
            color,
        }
        .draw(self);
    }
}

/// Dot coordinates `(x, y)` from the top left.
pub type Dot = (usize, usize);

/// Set of dots, for layers where everything has one color. With no colors
/// or bits to combine, painting a dot is a single byte store, which matters
/// when dense graphs paint every dot a hundred times over.
pub struct DotMask {
    /// Width in dots.
    width: usize,
    /// `1` per painted dot, row by row.
    dots: Vec<u8>,
}

impl DotMask {
    /// Adds the Bresenham line from `a` to `b`: the same dots as
    /// [`for_each_line_point`], computed without branching per dot.
    #[inline]
    pub fn line(&mut self, (x1, y1): Dot, (x2, y2): Dot) {
        let (dx, dy) = (x2.abs_diff(x1), y2.abs_diff(y1));
        let shallow = dy < dx;
        // Walk along the longer axis in increasing order, stepping sideways
        // by wrapping addition so it can go either way.
        let swap = if shallow { x1 > x2 } else { y1 > y2 };
        let ((x1, y1), (x2, y2)) = if swap {
            ((x2, y2), (x1, y1))
        } else {
            ((x1, y1), (x2, y2))
        };
        let (long, short, ahead, aside) = if shallow {
            let down = y2 >= y1;
            let row = self.width;
            (dx, dy, 1, if down { row } else { row.wrapping_neg() })
        } else {
            let right = x2 >= x1;
            (dy, dx, self.width, if right { 1 } else { usize::MAX })
        };
        let (add, sub) = (2 * short as isize, 2 * long as isize);
        let mut d = add - long as isize;
        let mut at = y1 * self.width + x1;
        for _ in 0..=long {
            if let Some(dot) = self.dots.get_mut(at) {
                *dot = 1;
            }
            let sideways = -isize::from(d > 0);
            at = at
                .wrapping_add(ahead)
                .wrapping_add(aside & sideways as usize);
            d += add - (sub & sideways);
        }
    }

    /// Adds every dot of `other`.
    pub fn merge(&mut self, other: &Self) {
        for (dot, &more) in self.dots.iter_mut().zip(&other.dots) {
            *dot |= more;
        }
    }
}

/// One Braille cell: row-major 2x4 dot bits and the last painted color.
#[derive(Clone, Copy)]
struct DotCell {
    /// Dot bits (`0` = empty, lets lower layers show through).
    pattern: u8,
    /// Foreground color of the last painted dot.
    color: Color,
}

/// An empty cell.
const EMPTY: DotCell = DotCell {
    pattern: 0,
    color: Color::Reset,
};

/// Layered 2x4 Braille dot grid matching ratatui's `Marker::Braille`
/// canvas: same projection and line rasterization, and each layer replaces
/// whole cells it paints in the layers below.
pub struct BrailleRaster {
    /// Width in terminal cells.
    width: usize,
    /// World-space horizontal bounds.
    x_bounds: [f64; 2],
    /// World-space vertical bounds.
    y_bounds: [f64; 2],
    /// Resolution in dots `(width * 2, height * 4)`.
    res: (f64, f64),
    /// Layer being painted.
    current: Vec<DotCell>,
    /// Composite of all finished layers.
    composite: Vec<DotCell>,
    /// Whether `current` holds any paint.
    dirty: bool,
}

impl BrailleRaster {
    /// Creates an empty raster covering `area` cells and the given world
    /// bounds.
    pub fn new(area: Rect, x_bounds: [f64; 2], y_bounds: [f64; 2]) -> Self {
        let width = usize::from(area.width);
        let len = width * usize::from(area.height);
        Self {
            width,
            x_bounds,
            y_bounds,
            res: (f64::from(area.width) * 2.0, f64::from(area.height) * 4.0),
            current: vec![EMPTY; len],
            composite: vec![EMPTY; len],
            dirty: false,
        }
    }

    /// An empty raster with the same size and bounds, for painting part of
    /// a layer on another thread.
    pub fn blank(&self) -> Self {
        Self {
            width: self.width,
            x_bounds: self.x_bounds,
            y_bounds: self.y_bounds,
            res: self.res,
            current: vec![EMPTY; self.current.len()],
            composite: Vec::new(),
            dirty: false,
        }
    }

    /// Clips and projects a world-space line to its end dots, or `None`
    /// when it misses the view.
    #[inline]
    pub fn project_line(
        &self,
        (x1, y1): (f64, f64),
        (x2, y2): (f64, f64),
    ) -> Option<(Dot, Dot)> {
        let [xmin, xmax] = self.x_bounds;
        let [ymin, ymax] = self.y_bounds;
        let inside = |x: f64, y: f64| {
            (xmin..=xmax).contains(&x) && (ymin..=ymax).contains(&y)
        };
        let mut line = LineSegment::new(Point::new(x1, y1), Point::new(x2, y2));
        // Most lines need no clipping when the whole graph is in view.
        if !(inside(x1, y1) && inside(x2, y2)) {
            line = cohen_sutherland::clip_line(
                line,
                Window::new(xmin, xmax, ymin, ymax),
            )?;
        }
        Some((
            self.get_point(line.p1.x, line.p1.y)?,
            self.get_point(line.p2.x, line.p2.y)?,
        ))
    }

    /// An empty mask covering this raster's dots.
    pub fn mask(&self) -> DotMask {
        DotMask {
            width: self.width * 2,
            dots: vec![0; self.current.len() * 8],
        }
    }

    /// Paints every dot of `mask` with `color`.
    pub fn paint_mask(&mut self, mask: &DotMask, color: Color) {
        if self.width == 0 {
            return;
        }
        let mut patterns = vec![0u8; self.width];
        let cell_rows = self.current.chunks_exact_mut(self.width);
        for (cells, rows) in
            cell_rows.zip(mask.dots.chunks_exact(self.width * 8))
        {
            patterns.fill(0);
            for (r, row) in rows.chunks_exact(self.width * 2).enumerate() {
                for (p, pair) in patterns.iter_mut().zip(row.as_chunks::<2>().0)
                {
                    *p |= (pair[0] | (pair[1] << 1)) << (2 * r);
                }
            }
            for (cell, &pattern) in cells.iter_mut().zip(&patterns) {
                if pattern != 0 {
                    cell.pattern |= pattern;
                    cell.color = color;
                    self.dirty = true;
                }
            }
        }
    }

    /// Paints `part`'s current layer over this one as if its dots had been
    /// painted here afterwards: patterns combine and `part`'s color wins
    /// where it painted. Merging chunk rasters in order therefore matches
    /// painting the chunks sequentially.
    pub fn merge(&mut self, part: &Self) {
        if !part.dirty {
            return;
        }
        for (cell, other) in self.current.iter_mut().zip(&part.current) {
            if other.pattern != 0 {
                cell.pattern |= other.pattern;
                cell.color = other.color;
            }
        }
        self.dirty = true;
    }

    /// Finishes the current layer: its painted cells replace the cells
    /// below.
    pub fn layer(&mut self) {
        if !self.dirty {
            return;
        }
        for (below, cell) in self.composite.iter_mut().zip(&mut self.current) {
            if cell.pattern != 0 {
                *below = *cell;
                *cell = EMPTY;
            }
        }
        self.dirty = false;
    }

    /// Finishes the current layer and writes every painted cell into
    /// `buf` at `area` (symbol and foreground only, like ratatui's canvas).
    pub fn flush(&mut self, area: Rect, buf: &mut Buffer) {
        self.layer();
        if self.width == 0 {
            return;
        }
        for (i, cell) in self.composite.iter().enumerate() {
            if cell.pattern == 0 {
                continue;
            }
            let x = area.x + (i % self.width) as u16;
            let y = area.y + (i / self.width) as u16;
            buf[(x, y)]
                .set_char(BRAILLE[usize::from(cell.pattern)])
                .set_fg(cell.color);
        }
    }
}

impl DotPainter for BrailleRaster {
    fn bounds(&self) -> ([f64; 2], [f64; 2]) {
        (self.x_bounds, self.y_bounds)
    }

    #[inline]
    fn get_point(&self, x: f64, y: f64) -> Option<(usize, usize)> {
        let [left, right] = self.x_bounds;
        let [bottom, top] = self.y_bounds;
        if x < left || x > right || y < bottom || y > top {
            return None;
        }
        let width = right - left;
        let height = top - bottom;
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        // Neither is negative here, so adding a half rounds like `round`,
        // which is a library call on baseline x86-64.
        let x = ((x - left) * (self.res.0 - 1.0) / width + 0.5) as usize;
        let y = ((top - y) * (self.res.1 - 1.0) / height + 0.5) as usize;
        Some((x, y))
    }

    #[inline]
    fn paint(&mut self, x: usize, y: usize, color: Color) {
        let index = (y / 4) * self.width + x / 2;
        if let Some(cell) = self.current.get_mut(index) {
            cell.pattern |= 1 << ((x % 2) + 2 * (y % 4));
            cell.color = color;
            self.dirty = true;
        }
    }

    fn stamp(
        &mut self,
        (cx, cy): (i64, i64),
        stamp: &Stamp,
        color: Color,
        _res: (f64, f64),
    ) -> bool {
        let width = self.width as i64;
        let height = (self.current.len() / self.width.max(1)) as i64;
        let (col, row) = (cx >> 1, cy >> 2);
        let mut painted = false;
        for &(dc, dr, pattern) in &stamp.cells[phase_of((cx, cy))] {
            let (c, r) = (col + dc, row + dr);
            if (0..width).contains(&c) && (0..height).contains(&r) {
                let cell = &mut self.current[(r * width + c) as usize];
                cell.pattern |= pattern;
                cell.color = color;
                painted = true;
            }
        }
        self.dirty |= painted;
        painted
    }

    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, color: Color) {
        let Some((a, b)) = self.project_line((x1, y1), (x2, y2)) else {
            return;
        };
        let width = self.width;
        let cells = &mut self.current;
        for_each_line_point(a, b, |x, y| {
            if let Some(cell) = cells.get_mut((y >> 2) * width + (x >> 1)) {
                cell.pattern |= 1 << ((x & 1) | ((y & 3) << 1));
                cell.color = color;
            }
        });
        self.dirty = true;
    }
}

/// Calls `f` for every dot on the Bresenham line from `a` to `b`, in the
/// same order and with the same dots as ratatui's canvas `Line`.
#[inline]
fn for_each_line_point(
    (x1, y1): (usize, usize),
    (x2, y2): (usize, usize),
    mut f: impl FnMut(usize, usize),
) {
    let dx = x2.abs_diff(x1);
    let dy = y2.abs_diff(y1);
    if dx == 0 {
        for y in y1.min(y2)..=y1.max(y2) {
            f(x1, y);
        }
    } else if dy == 0 {
        for x in x1.min(x2)..=x1.max(x2) {
            f(x, y1);
        }
    } else if dy < dx {
        let ((x1, y1), (x2, y2)) = if x1 > x2 {
            ((x2, y2), (x1, y1))
        } else {
            ((x1, y1), (x2, y2))
        };
        let (dx, dy) = ((x2 - x1) as isize, y2.abs_diff(y1) as isize);
        let mut d = 2 * dy - dx;
        let mut y = y1;
        for x in x1..=x2 {
            f(x, y);
            if d > 0 {
                y = if y1 > y2 {
                    y.saturating_sub(1)
                } else {
                    y.saturating_add(1)
                };
                d -= 2 * dx;
            }
            d += 2 * dy;
        }
    } else {
        let ((x1, y1), (x2, y2)) = if y1 > y2 {
            ((x2, y2), (x1, y1))
        } else {
            ((x1, y1), (x2, y2))
        };
        let (dx, dy) = (x2.abs_diff(x1) as isize, (y2 - y1) as isize);
        let mut d = 2 * dx - dy;
        let mut x = x1;
        for y in y1..=y2 {
            f(x, y);
            if d > 0 {
                x = if x1 > x2 {
                    x.saturating_sub(1)
                } else {
                    x.saturating_add(1)
                };
                d -= 2 * dy;
            }
            d += 2 * dx;
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::symbols::Marker;
    use ratatui::widgets::Widget;
    use ratatui::widgets::canvas::Canvas;

    use super::*;

    /// Verifies single-color masks paint exactly the dots and colors of
    /// individually painted lines, in every direction and when clipped.
    #[test]
    fn mask_matches_painted_lines() {
        let area = Rect::new(0, 0, 31, 17);
        let (xb, yb) = ([0.0, 61.0], [0.0, 67.0]);
        let mut rng = crate::rng::Rng::seeded(9);
        let mut lines: Vec<_> = (0..400)
            .map(|_| {
                let mut p = || {
                    (
                        f64::from(rng.range(-8.0, 70.0)),
                        f64::from(rng.range(-8.0, 76.0)),
                    )
                };
                (p(), p())
            })
            .collect();
        // Every slope around a point, plus edges, corners, and single dots.
        for k in -12..=12 {
            let k = f64::from(k);
            for end in [(12.0, k), (-12.0, k), (k, 12.0), (k, -12.0)] {
                lines.push(((30.0, 33.0), (30.0 + end.0, 33.0 + end.1)));
            }
        }
        lines.push(((0.0, 0.0), (61.0, 67.0)));
        lines.push(((61.0, 0.0), (0.0, 67.0)));
        lines.push(((0.0, 67.0), (61.0, 67.0)));
        lines.push(((61.0, 0.0), (61.0, 0.0)));

        for batch in lines.chunks(1).chain(lines.chunks(60)) {
            let mut painted = BrailleRaster::new(area, xb, yb);
            let mut masked = BrailleRaster::new(area, xb, yb);
            let (mut mask, mut second) = (masked.mask(), masked.mask());
            for (i, &(p, q)) in batch.iter().enumerate() {
                painted.line(p.0, p.1, q.0, q.1, Color::Red);
                if let Some((a, b)) = masked.project_line(p, q) {
                    let half = if i % 2 == 0 { &mut mask } else { &mut second };
                    half.line(a, b);
                }
            }
            mask.merge(&second);
            masked.paint_mask(&mask, Color::Red);
            let mut expected = Buffer::empty(area);
            let mut actual = Buffer::empty(area);
            painted.flush(area, &mut expected);
            masked.flush(area, &mut actual);
            assert_eq!(actual, expected, "{batch:?}");
        }
    }

    /// Verifies lines, dots, and layer replacement match ratatui's Braille
    /// canvas cell for cell, including clipped and steep lines.
    #[test]
    fn raster_matches_ratatui_canvas() {
        let area = Rect::new(0, 0, 23, 9);
        let (xb, yb) = ([-3.0, 17.0], [-2.0, 7.5]);
        let lines = [
            (-5.0, -4.0, 20.0, 9.0, Color::Red),
            (1.0, 6.9, 1.2, -1.0, Color::Blue),
            (0.0, 0.0, 16.9, 0.3, Color::Green),
            (10.0, 10.0, 12.0, 12.0, Color::Yellow),
            (4.4, 2.2, 4.4, 2.2, Color::Cyan),
            (16.0, 7.0, -2.0, -1.5, Color::Magenta),
        ];
        let draw = |d: &mut dyn FnMut(usize, f64, f64, f64, f64, Color)| {
            for (i, &(x1, y1, x2, y2, c)) in lines.iter().enumerate() {
                d(i, x1, y1, x2, y2, c);
            }
        };

        let mut expected = Buffer::empty(area);
        Canvas::default()
            .marker(Marker::Braille)
            .x_bounds(xb)
            .y_bounds(yb)
            .paint(|ctx| {
                draw(&mut |i, x1, y1, x2, y2, color| {
                    ctx.draw(&Segment {
                        x1,
                        y1,
                        x2,
                        y2,
                        color,
                    });
                    if i == 2 {
                        ctx.layer();
                    }
                });
            })
            .render(area, &mut expected);

        let mut actual = Buffer::empty(area);
        let mut raster = BrailleRaster::new(area, xb, yb);
        draw(&mut |i, x1, y1, x2, y2, color| {
            raster.line(x1, y1, x2, y2, color);
            if i == 2 {
                raster.layer();
            }
        });
        raster.flush(area, &mut actual);
        assert_eq!(actual, expected);
    }
}
