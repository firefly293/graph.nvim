//! Barnes-Hut repulsion over a Morton-ordered linear quadtree.
//!
//! Bodies are sorted along a Z-order curve, so every quadtree cell is a
//! contiguous range and nearby bodies are nearby in memory. Up to [`LANES`]
//! neighboring bodies walk the tree together, sharing one traversal, and
//! each accepted cell or body is applied to all of them in a fixed-width
//! loop the compiler turns into SIMD.

/// Bodies evaluated together per traversal, and the leaf capacity.
pub const LANES: usize = 8;

/// Quadtree levels encoded in a Morton key (bits per axis).
const MAX_DEPTH: u32 = 32;

/// Squared distance below which two bodies count as overlapping and are
/// pushed apart along a deterministic direction instead.
const OVERLAP_DIST2: f32 = 1e-4;

/// One value per body of a group.
type Lanes = [f32; LANES];

/// Quadtree cell in depth-first preorder.
#[derive(Debug, Clone, Copy)]
struct Cell {
    /// Horizontal center of mass.
    com_x: f32,
    /// Vertical center of mass.
    com_y: f32,
    /// Number of bodies in the cell.
    mass: f32,
    /// Squared side length.
    size2: f32,
    /// First body of the cell in Morton order.
    start: u32,
    /// One past the last body of the cell in Morton order.
    end: u32,
    /// Index of the next cell once this subtree is skipped. A leaf's is the
    /// cell right after it.
    skip: u32,
}

/// Force parameters shared by every evaluation.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// Repulsion strength.
    pub repulsion: f32,
    /// Squared distance floor limiting the force between close bodies.
    pub min_dist2: f32,
    /// Squared opening angle: cells with `size² < theta² · distance²` act as
    /// one body.
    pub theta2: f32,
}

/// Linear quadtree over a snapshot of body positions.
pub struct Tree {
    /// Cells in depth-first preorder; the root is first.
    cells: Vec<Cell>,
    /// Original body index by Morton rank.
    order: Vec<u32>,
    /// Horizontal positions by Morton rank.
    xs: Vec<f32>,
    /// Vertical positions by Morton rank.
    ys: Vec<f32>,
    /// Start ranks of the groups evaluated together (ends at the next one).
    groups: Vec<u32>,
}

/// Spreads the bits of `v` to the even bits of the result.
fn spread_bits(v: u32) -> u64 {
    let mut x = u64::from(v);
    x = (x | (x << 16)) & 0x0000_ffff_0000_ffff;
    x = (x | (x << 8)) & 0x00ff_00ff_00ff_00ff;
    x = (x | (x << 4)) & 0x0f0f_0f0f_0f0f_0f0f;
    x = (x | (x << 2)) & 0x3333_3333_3333_3333;
    (x | (x << 1)) & 0x5555_5555_5555_5555
}

impl Tree {
    /// Builds the tree over `pos`.
    pub fn build(pos: &[(f32, f32)]) -> Self {
        let n = pos.len();
        let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
        let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for &(x, y) in pos {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        let side = (max_x - min_x).max(max_y - min_y).max(2.0) + 2e-3;
        let scale = f64::from(u32::MAX) / f64::from(side);
        let quantize = |v: f32, min: f32| (f64::from(v - min) * scale) as u32;

        let mut keyed: Vec<(u64, u32)> = pos
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| {
                let key = spread_bits(quantize(x, min_x))
                    | (spread_bits(quantize(y, min_y)) << 1);
                (key, i as u32)
            })
            .collect();
        keyed.sort_unstable();

        let mut tree = Self {
            cells: Vec::with_capacity(n),
            order: keyed.iter().map(|&(_, i)| i).collect(),
            xs: keyed.iter().map(|&(_, i)| pos[i as usize].0).collect(),
            ys: keyed.iter().map(|&(_, i)| pos[i as usize].1).collect(),
            groups: Vec::with_capacity(n / 2),
        };
        if n > 0 {
            tree.add_cell(&keyed, 0, n, side);
        }
        tree
    }

    /// Appends the cell covering ranks `start..end` and its subtree,
    /// returning its `(sum_x, sum_y)`. `side` is the root's side length.
    fn add_cell(
        &mut self,
        keyed: &[(u64, u32)],
        start: usize,
        end: usize,
        side: f32,
    ) -> (f64, f64) {
        // The smallest cell holding all of these bodies: levels where they
        // share a quadrant are skipped rather than chained.
        let diff = keyed[start].0 ^ keyed[end - 1].0;
        let depth = (diff.leading_zeros() / 2).min(MAX_DEPTH);
        let size = side * (-(depth as f32)).exp2();
        let id = self.cells.len();
        self.cells.push(Cell {
            com_x: 0.0,
            com_y: 0.0,
            mass: (end - start) as f32,
            size2: size * size,
            start: start as u32,
            end: end as u32,
            skip: 0,
        });

        let (mut sx, mut sy) = (0.0_f64, 0.0_f64);
        // Bodies sharing one key can't be separated further.
        if end - start <= LANES || depth == MAX_DEPTH {
            for rank in start..end {
                sx += f64::from(self.xs[rank]);
                sy += f64::from(self.ys[rank]);
            }
            self.groups
                .extend((start..end).step_by(LANES).map(|r| r as u32));
        } else {
            let shift = 62 - 2 * depth;
            let mut from = start;
            for quadrant in 0..4 {
                let len = keyed[from..end]
                    .partition_point(|&(k, _)| (k >> shift) & 3 <= quadrant);
                if len > 0 {
                    let (cx, cy) = self.add_cell(keyed, from, from + len, side);
                    sx += cx;
                    sy += cy;
                    from += len;
                }
            }
        }
        let inv = 1.0 / (end - start) as f64;
        let skip = self.cells.len() as u32;
        let cell = &mut self.cells[id];
        cell.com_x = (sx * inv) as f32;
        cell.com_y = (sy * inv) as f32;
        cell.skip = skip;
        (sx, sy)
    }

    /// Number of body groups, the unit of parallel work.
    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// First Morton rank of group `g` (the body count past the last group).
    pub fn group_start(&self, g: usize) -> usize {
        self.groups
            .get(g)
            .map_or(self.order.len(), |&rank| rank as usize)
    }

    /// Original body index by Morton rank.
    pub fn order(&self) -> &[u32] {
        &self.order
    }

    /// Writes the repulsion on every body of `groups` to `out`, in Morton
    /// order starting at the first group's first body. Groups never depend
    /// on each other, so any split gives identical results.
    pub fn forces(
        &self,
        groups: std::ops::Range<usize>,
        params: Params,
        out: &mut [(f32, f32)],
    ) {
        let base = self.group_start(groups.start);
        for g in groups {
            let (start, end) = (self.group_start(g), self.group_start(g + 1));
            self.group_forces(
                start,
                end,
                params,
                &mut out[start - base..end - base],
            );
        }
    }

    /// Computes the repulsion on the bodies at ranks `start..end` (at most
    /// [`LANES`]).
    fn group_forces(
        &self,
        start: usize,
        end: usize,
        params: Params,
        out: &mut [(f32, f32)],
    ) {
        let len = end - start;
        // Unused lanes sit at infinity: never overlapping, never read back.
        let mut px = [f32::INFINITY; LANES];
        let mut py = [f32::INFINITY; LANES];
        px[..len].copy_from_slice(&self.xs[start..end]);
        py[..len].copy_from_slice(&self.ys[start..end]);
        let bounds = |v: &[f32]| {
            v.iter()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &x| {
                    (lo.min(x), hi.max(x))
                })
        };
        let (min_x, max_x) = bounds(&px[..len]);
        let (min_y, max_y) = bounds(&py[..len]);
        let mut fx = [0.0_f32; LANES];
        let mut fy = [0.0_f32; LANES];

        let mut idx = 0;
        while let Some(cell) = self.cells.get(idx) {
            // Distance from the group's box, so a cell is only approximated
            // when it is far enough for every body in the group.
            let dx = (min_x - cell.com_x).max(cell.com_x - max_x).max(0.0);
            let dy = (min_y - cell.com_y).max(cell.com_y - max_y).max(0.0);
            let dist2 = dx * dx + dy * dy;
            let (first, last) = (cell.start as usize, cell.end as usize);
            // Wide opening angles could accept a cell from inside it.
            let outside = last <= start || first >= end;
            if outside
                && dist2 >= OVERLAP_DIST2
                && cell.size2 < params.theta2 * dist2
            {
                let source = (cell.com_x, cell.com_y, cell.mass);
                push_from(source, &px, &py, params, &mut fx, &mut fy);
                idx = cell.skip as usize;
            } else if cell.skip as usize == idx + 1 {
                for rank in first..last {
                    let source = (self.xs[rank], self.ys[rank], 1.0);
                    let near =
                        push_from(source, &px, &py, params, &mut fx, &mut fy);
                    // Every body overlaps itself.
                    if near > u32::from((start..end).contains(&rank)) {
                        self.separate(
                            rank, start, end, params, &mut fx, &mut fy,
                        );
                    }
                }
                idx += 1;
            } else {
                idx += 1;
            }
        }
        for (k, force) in out.iter_mut().enumerate() {
            *force = (fx[k], fy[k]);
        }
    }

    /// Pushes group bodies overlapping the body at `rank` away from it.
    #[cold]
    fn separate(
        &self,
        rank: usize,
        start: usize,
        end: usize,
        params: Params,
        fx: &mut Lanes,
        fy: &mut Lanes,
    ) {
        for me in start..end {
            let dx = self.xs[me] - self.xs[rank];
            let dy = self.ys[me] - self.ys[rank];
            if me != rank && dx * dx + dy * dy < OVERLAP_DIST2 {
                let (ux, uy) = overlap_dir(
                    self.order[me] as usize,
                    self.order[rank] as usize,
                );
                let push =
                    params.repulsion / params.min_dist2.max(OVERLAP_DIST2);
                fx[me - start] += ux * push;
                fy[me - start] += uy * push;
            }
        }
    }
}

/// Adds the push from a `(x, y, mass)` source to every lane, skipping lanes
/// that overlap it. Returns how many lanes were skipped.
#[inline(always)]
fn push_from(
    (sx, sy, mass): (f32, f32, f32),
    px: &Lanes,
    py: &Lanes,
    params: Params,
    fx: &mut Lanes,
    fy: &mut Lanes,
) -> u32 {
    let strength = mass * params.repulsion;
    let mut near = 0;
    for k in 0..LANES {
        let dx = px[k] - sx;
        let dy = py[k] - sy;
        let raw = dx * dx + dy * dy;
        let overlap = raw < OVERLAP_DIST2;
        near += u32::from(overlap);
        // Branch-free selects keep this loop vectorizable.
        let dist2 = if overlap { 1.0 } else { raw };
        let strength = if overlap { 0.0 } else { strength };
        let floor = if dist2 > params.min_dist2 {
            dist2
        } else {
            params.min_dist2
        };
        let scale = strength / (dist2.sqrt() * floor);
        fx[k] += dx * scale;
        fy[k] += dy * scale;
    }
    near
}

/// Unit direction pushing body `i` away from an overlapping body `j`,
/// deterministic and opposite for the reversed pair.
pub fn overlap_dir(i: usize, j: usize) -> (f32, f32) {
    let (lo, hi, sign) = if i < j {
        (i, j, 1.0_f32)
    } else {
        (j, i, -1.0_f32)
    };
    let angle = ((lo * 7 + hi * 13 + 1) as f32) * 2.399_963_2;
    (angle.cos() * sign, angle.sin() * sign)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    const PARAMS: Params = Params {
        repulsion: 120.0,
        min_dist2: 0.5,
        theta2: 0.49,
    };

    /// Tree forces in original body order.
    fn tree_forces(pos: &[(f32, f32)], params: Params) -> Vec<(f32, f32)> {
        let tree = Tree::build(pos);
        let mut sorted = vec![(0.0, 0.0); pos.len()];
        tree.forces(0..tree.group_count(), params, &mut sorted);
        let mut out = vec![(f32::NAN, f32::NAN); pos.len()];
        for (&body, force) in tree.order().iter().zip(sorted) {
            out[body as usize] = force;
        }
        out
    }

    /// Exact pairwise forces.
    fn exact_forces(pos: &[(f32, f32)], params: Params) -> Vec<(f32, f32)> {
        (0..pos.len())
            .map(|i| {
                let (mut fx, mut fy) = (0.0_f64, 0.0_f64);
                for j in (0..pos.len()).filter(|&j| j != i) {
                    let dx = pos[i].0 - pos[j].0;
                    let dy = pos[i].1 - pos[j].1;
                    let raw = dx * dx + dy * dy;
                    let ((ux, uy), dist2) = if raw < OVERLAP_DIST2 {
                        (overlap_dir(i, j), OVERLAP_DIST2)
                    } else {
                        let dist = raw.sqrt();
                        ((dx / dist, dy / dist), raw)
                    };
                    let push = params.repulsion / dist2.max(params.min_dist2);
                    fx += f64::from(ux * push);
                    fy += f64::from(uy * push);
                }
                (fx as f32, fy as f32)
            })
            .collect()
    }

    /// Error of `got` relative to `want`, root-mean-square over all bodies.
    fn rms_error(got: &[(f32, f32)], want: &[(f32, f32)]) -> f64 {
        let (mut err, mut norm) = (0.0_f64, 0.0_f64);
        for (g, w) in got.iter().zip(want) {
            err += f64::from((g.0 - w.0).powi(2) + (g.1 - w.1).powi(2));
            norm += f64::from(w.0.powi(2) + w.1.powi(2));
        }
        (err / norm.max(1e-12)).sqrt()
    }

    /// Clustered bodies: dense blobs scattered over a wide area.
    fn clusters(n: usize) -> Vec<(f32, f32)> {
        let mut rng = Rng::seeded(3);
        let centers: Vec<_> = (0..12)
            .map(|_| (rng.range(-300.0, 300.0), rng.range(-300.0, 300.0)))
            .collect();
        (0..n)
            .map(|i| {
                let (cx, cy) = centers[i % centers.len()];
                (cx + rng.range(-15.0, 15.0), cy + rng.range(-15.0, 15.0))
            })
            .collect()
    }

    /// Verifies approximated forces stay close to exact ones, and that a
    /// zero opening angle reproduces them.
    #[test]
    fn approximates_exact_forces() {
        let pos = clusters(1500);
        let exact = exact_forces(&pos, PARAMS);
        let err = rms_error(&tree_forces(&pos, PARAMS), &exact);
        assert!(err < 0.01, "relative error {err}");
        let strict = Params {
            theta2: 0.0,
            ..PARAMS
        };
        let err = rms_error(&tree_forces(&pos, strict), &exact);
        assert!(err < 1e-4, "relative error without approximation {err}");
    }

    /// Verifies overlapping, coincident, collinear, distant, and very few
    /// bodies all match exact forces.
    #[test]
    fn handles_degenerate_layouts() {
        let mut far = clusters(200);
        far.push((1.0e6, -1.0e6));
        let layouts: Vec<Vec<(f32, f32)>> = vec![
            vec![],
            vec![(3.0, 4.0)],
            vec![(0.0, 0.0), (0.0, 0.0)],
            vec![(5.0, 5.0); 45],
            (0..100).map(|i| (i as f32 * 0.7, 2.0)).collect(),
            (0..60).map(|i| ((i % 3) as f32 * 1e-3, 0.0)).collect(),
            far,
        ];
        for (k, pos) in layouts.iter().enumerate() {
            let got = tree_forces(pos, PARAMS);
            assert!(
                got.iter().all(|f| f.0.is_finite() && f.1.is_finite()),
                "layout {k}"
            );
            let err = rms_error(&got, &exact_forces(pos, PARAMS));
            // A line is the worst case for opening angles.
            assert!(err < 0.03, "layout {k}: relative error {err}");
        }
    }
}
