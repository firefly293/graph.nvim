//! Dot painting shared by ratatui's canvas and a fast Braille rasterizer.
//!
//! Dense frames paint millions of sub-cell dots. Ratatui's canvas routes
//! every dot through a boxed grid trait object, so [`BrailleRaster`] paints
//! the dense layers (grid, edges, disc nodes) into a plain cell array
//! instead, with the same projection, clipping, line rasterization, and
//! layer semantics, and writes the result straight into the buffer.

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

    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, color: Color) {
        let [xmin, xmax] = self.x_bounds;
        let [ymin, ymax] = self.y_bounds;
        let inside = |x: f64, y: f64| {
            (xmin..=xmax).contains(&x) && (ymin..=ymax).contains(&y)
        };
        let whole = LineSegment::new(Point::new(x1, y1), Point::new(x2, y2));
        // Most lines need no clipping when the whole graph is in view.
        let segment = if inside(x1, y1) && inside(x2, y2) {
            whole
        } else if let Some(clipped) = cohen_sutherland::clip_line(
            whole,
            Window::new(xmin, xmax, ymin, ymax),
        ) {
            clipped
        } else {
            return;
        };
        let (p, q) = (segment.p1, segment.p2);
        let (Some(a), Some(b)) =
            (self.get_point(p.x, p.y), self.get_point(q.x, q.y))
        else {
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
