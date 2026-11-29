//! Force-directed physics simulation for 2D graph layout.

use std::sync::OnceLock;

use crate::data::{Graph, PhysicsConfig};
use crate::rng::Rng;

/// Maximum quadtree subdivision depth before coincident bodies share a leaf.
const MAX_QUAD_DEPTH: usize = 32;

/// Axis-aligned quadtree node stored in a flat contiguous arena.
#[derive(Debug, Clone)]
struct QuadNode {
    /// Horizontal cell center in world units.
    cx: f32,
    /// Vertical cell center in world units.
    cy: f32,
    /// Half side length of this square cell.
    half: f32,
    /// Total number of bodies inside this cell and its descendants.
    mass: usize,
    /// Horizontal center of mass coordinate in world units.
    com_x: f32,
    /// Vertical center of mass coordinate in world units.
    com_y: f32,
    /// Primary body index when this node is a populated leaf.
    body: Option<usize>,
    /// Additional coincident body indices when max tree depth is reached.
    extra: Vec<usize>,
    /// Child arena indices ordered as `[SW, SE, NW, NE]`.
    children: [Option<usize>; 4],
}

impl QuadNode {
    /// Creates an empty quadtree cell centered at `(cx, cy)` with `half`.
    fn empty(cx: f32, cy: f32, half: f32) -> Self {
        Self {
            cx,
            cy,
            half,
            mass: 0,
            com_x: 0.0,
            com_y: 0.0,
            body: None,
            extra: Vec::new(),
            children: [None; 4],
        }
    }

    /// Returns `true` when `(px, py)` lies inside this cell's closed bounds.
    fn contains(&self, px: f32, py: f32) -> bool {
        (px - self.cx).abs() <= self.half && (py - self.cy).abs() <= self.half
    }

    /// Returns the child quadrant index (`0=SW`, `1=SE`, `2=NW`, `3=NE`).
    fn quadrant(&self, px: f32, py: f32) -> usize {
        let east = usize::from(px >= self.cx);
        let north = usize::from(py >= self.cy);
        (north << 1) | east
    }

    /// Returns the center and half-extent for child quadrant `q`.
    fn child_bounds(&self, q: usize) -> (f32, f32, f32) {
        let child_half = self.half * 0.5;
        let dx = if q & 1 == 1 { child_half } else { -child_half };
        let dy = if q & 2 == 2 { child_half } else { -child_half };
        (self.cx + dx, self.cy + dy, child_half)
    }
}

/// Minimum bodies per repulsion worker thread; smaller graphs stay
/// single-threaded since spawning would cost more than it saves.
const BODIES_PER_THREAD: usize = 2048;

/// Returns how many threads to split Barnes-Hut repulsion for `n` bodies
/// across, honoring `configured` (`0` = all available cores).
fn repulsion_threads(n: usize, configured: usize) -> usize {
    worker_threads(configured, n / BODIES_PER_THREAD)
}

/// Threads to use for `chunks` independent chunks of work: `configured`
/// (`0` = all available cores), never more than `chunks`, at least one.
pub fn worker_threads(configured: usize, chunks: usize) -> usize {
    static CORES: OnceLock<usize> = OnceLock::new();
    let cores = if configured == 0 {
        *CORES.get_or_init(|| {
            std::thread::available_parallelism().map_or(1, usize::from)
        })
    } else {
        configured
    };
    cores.min(chunks).max(1)
}

/// 2D Barnes-Hut spatial quadtree accelerating long-range repulsion forces.
struct QuadTree {
    /// Contiguous node arena; index `0` is always the root cell.
    nodes: Vec<QuadNode>,
}

impl QuadTree {
    /// Builds a quadtree indexing all positions in `pos`.
    fn build(pos: &[(f32, f32)]) -> Self {
        let (mut min_x, mut min_y, mut max_x, mut max_y) =
            (pos[0].0, pos[0].1, pos[0].0, pos[0].1);
        for &(x, y) in &pos[1..] {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        let cx = (min_x + max_x) * 0.5;
        let cy = (min_y + max_y) * 0.5;
        let span = (max_x - min_x).max(max_y - min_y) * 0.5;
        let half = span.max(1.0) + 1e-3;

        let mut tree = Self {
            nodes: Vec::with_capacity(pos.len().saturating_mul(2).max(4)),
        };
        tree.nodes.push(QuadNode::empty(cx, cy, half));
        for body in 0..pos.len() {
            tree.insert(0, body, pos, 0);
        }
        tree.finalize_com(pos);
        tree
    }

    /// Returns child index for quadrant `q`, allocating it if absent.
    fn get_or_create_child(&mut self, node_idx: usize, q: usize) -> usize {
        if let Some(child) = self.nodes[node_idx].children[q] {
            return child;
        }
        let (cx, cy, half) = self.nodes[node_idx].child_bounds(q);
        let child_idx = self.nodes.len();
        self.nodes.push(QuadNode::empty(cx, cy, half));
        self.nodes[node_idx].children[q] = Some(child_idx);
        child_idx
    }

    /// Inserts `body` into `node_idx` recursively up to `MAX_QUAD_DEPTH`.
    fn insert(
        &mut self,
        node_idx: usize,
        body: usize,
        pos: &[(f32, f32)],
        depth: usize,
    ) {
        if self.nodes[node_idx].mass == 0 {
            self.nodes[node_idx].body = Some(body);
            self.nodes[node_idx].mass = 1;
            return;
        }

        let is_leaf = self.nodes[node_idx].children.iter().all(Option::is_none);
        if is_leaf {
            if depth >= MAX_QUAD_DEPTH {
                self.nodes[node_idx].extra.push(body);
                self.nodes[node_idx].mass += 1;
                return;
            }
            if let Some(existing) = self.nodes[node_idx].body.take() {
                let (ex, ey) = pos[existing];
                let q_old = self.nodes[node_idx].quadrant(ex, ey);
                let c_old = self.get_or_create_child(node_idx, q_old);
                self.insert(c_old, existing, pos, depth + 1);
            }
        }

        let q_new = self.nodes[node_idx].quadrant(pos[body].0, pos[body].1);
        let c_new = self.get_or_create_child(node_idx, q_new);
        self.insert(c_new, body, pos, depth + 1);
        self.nodes[node_idx].mass += 1;
    }

    /// Computes exact masses and centers of mass bottom-up across the arena.
    fn finalize_com(&mut self, pos: &[(f32, f32)]) {
        for idx in (0..self.nodes.len()).rev() {
            let children = self.nodes[idx].children;
            if children.iter().any(Option::is_some) {
                let mut total_mass = 0usize;
                let mut sx = 0.0_f32;
                let mut sy = 0.0_f32;
                for c in children.into_iter().flatten() {
                    let m = self.nodes[c].mass;
                    if m > 0 {
                        total_mass += m;
                        sx += self.nodes[c].com_x * m as f32;
                        sy += self.nodes[c].com_y * m as f32;
                    }
                }
                self.nodes[idx].mass = total_mass;
                if total_mass > 0 {
                    let inv = 1.0 / total_mass as f32;
                    self.nodes[idx].com_x = sx * inv;
                    self.nodes[idx].com_y = sy * inv;
                }
            } else if let Some(first) = self.nodes[idx].body {
                let total_mass = 1usize + self.nodes[idx].extra.len();
                let mut sx = pos[first].0;
                let mut sy = pos[first].1;
                for &b in &self.nodes[idx].extra {
                    sx += pos[b].0;
                    sy += pos[b].1;
                }
                let inv = 1.0 / total_mass as f32;
                self.nodes[idx].mass = total_mass;
                self.nodes[idx].com_x = sx * inv;
                self.nodes[idx].com_y = sy * inv;
            }
        }
    }

    /// Evaluates Barnes-Hut repulsion on body `i` using reusable DFS `stack`.
    fn accumulate_repulsion(
        &self,
        i: usize,
        pos: &[(f32, f32)],
        repulsion: f32,
        min_dist2: f32,
        theta2: f32,
        stack: &mut Vec<usize>,
    ) -> (f32, f32) {
        let (px, py) = pos[i];
        let mut fx = 0.0_f32;
        let mut fy = 0.0_f32;
        stack.clear();
        stack.push(0);

        while let Some(idx) = stack.pop() {
            let node = &self.nodes[idx];
            if node.mass == 0 {
                continue;
            }
            let is_leaf = node.children.iter().all(Option::is_none);
            if is_leaf {
                let bodies =
                    node.body.into_iter().chain(node.extra.iter().copied());
                for b in bodies {
                    if b == i {
                        continue;
                    }
                    let (ux, uy, eff2) = pair_dir_and_dist2(i, b, pos);
                    let push = repulsion / eff2.max(min_dist2);
                    fx += ux * push;
                    fy += uy * push;
                }
                continue;
            }

            let dx = px - node.com_x;
            let dy = py - node.com_y;
            let dist2 = dx * dx + dy * dy;
            let size = node.half * 2.0;
            if dist2 > 1e-8
                && size * size < theta2 * dist2
                && !node.contains(px, py)
            {
                let dist = dist2.sqrt();
                let push =
                    (node.mass as f32) * repulsion / dist2.max(min_dist2);
                fx += (dx / dist) * push;
                fy += (dy / dist) * push;
            } else {
                for c in node.children.into_iter().flatten() {
                    if self.nodes[c].mass > 0 {
                        stack.push(c);
                    }
                }
            }
        }
        (fx, fy)
    }
}

/// Computes unit repulsion vector `(ux, uy)` from `j` to `i` and squared
/// distance, breaking zero-distance overlaps deterministically and
/// symmetrically.
fn pair_dir_and_dist2(
    i: usize,
    j: usize,
    pos: &[(f32, f32)],
) -> (f32, f32, f32) {
    let dx = pos[i].0 - pos[j].0;
    let dy = pos[i].1 - pos[j].1;
    let raw_dist2 = dx * dx + dy * dy;
    if raw_dist2 < 1e-4 {
        let (lo, hi, sign) = if i < j {
            (i, j, 1.0_f32)
        } else {
            (j, i, -1.0_f32)
        };
        let angle = ((lo * 7 + hi * 13 + 1) as f32) * 2.399_963_2;
        (angle.cos() * sign, angle.sin() * sign, 1e-4_f32)
    } else {
        let dist = raw_dist2.sqrt();
        (dx / dist, dy / dist, raw_dist2)
    }
}

/// Computes the initial/scatter half-extent from node count and config.
fn spread_for(count: usize, config: PhysicsConfig) -> f32 {
    (count as f32).sqrt()
        * config.link_length.max(1.0)
        * config.initial_spread_factor.max(0.1)
        + 1.0
}

/// Stateful velocity-Verlet-style force-directed layout simulation.
#[derive(Debug, Clone)]
pub struct Simulation {
    /// World-space `(x, y)` positions indexed by node index.
    pos: Vec<(f32, f32)>,
    /// Velocity vectors `(vx, vy)` indexed by node index.
    vel: Vec<(f32, f32)>,
    /// Pin flags preventing simulation forces from moving a node.
    pinned: Vec<bool>,
    /// Current cooling temperature in `[0.0, 1.0]`.
    temperature: f32,
    /// Physics parameters governing forces, damping, and cooling.
    config: PhysicsConfig,
}

impl Simulation {
    /// Initializes a simulation for `graph` using `config` and `rng` for any
    /// node lacking an explicit `initial_pos`.
    pub fn new(graph: &Graph, config: PhysicsConfig, rng: &mut Rng) -> Self {
        let count = graph.nodes.len();
        let spread = spread_for(count, config);
        let pos = graph
            .nodes
            .iter()
            .map(|node| {
                node.initial_pos.unwrap_or_else(|| {
                    (rng.range(-spread, spread), rng.range(-spread, spread))
                })
            })
            .collect();
        let vel = vec![(0.0, 0.0); count];
        let pinned = graph.nodes.iter().map(|n| n.initial_pinned).collect();
        Self {
            pos,
            vel,
            pinned,
            temperature: 1.0,
            config,
        }
    }

    /// Returns a copy of the simulation's active [`PhysicsConfig`].
    pub fn config(&self) -> PhysicsConfig {
        self.config
    }

    /// Replaces the simulation's [`PhysicsConfig`] live.
    pub fn set_config(&mut self, config: PhysicsConfig) {
        self.config = config;
    }

    /// Returns the slice of current node `(x, y)` world positions.
    pub fn positions(&self) -> &[(f32, f32)] {
        &self.pos
    }

    /// Returns the `(x, y)` world position of node `idx`.
    pub fn pos(&self, idx: usize) -> (f32, f32) {
        self.pos[idx]
    }

    /// Returns the `(vx, vy)` velocity of node `idx`.
    pub fn vel(&self, idx: usize) -> (f32, f32) {
        self.vel[idx]
    }

    /// Sets the `(x, y)` world position of node `idx`.
    pub fn set_pos(&mut self, idx: usize, pos: (f32, f32)) {
        self.pos[idx] = pos;
    }

    /// Returns `true` if node `idx` is currently pinned.
    pub fn is_pinned(&self, idx: usize) -> bool {
        self.pinned[idx]
    }

    /// Sets the pinned state of node `idx`.
    pub fn set_pinned(&mut self, idx: usize, pinned: bool) {
        self.pinned[idx] = pinned;
    }

    /// Toggles the pinned state of node `idx` and returns the new state.
    pub fn toggle_pin(&mut self, idx: usize) -> bool {
        let next = !self.pinned[idx];
        self.pinned[idx] = next;
        next
    }

    /// Returns `true` when the temperature has cooled below
    /// `settled_threshold`.
    pub fn is_settled(&self) -> bool {
        self.temperature < self.config.settled_threshold
    }

    /// Returns the current simulation temperature.
    pub fn temperature(&self) -> f32 {
        self.temperature
    }

    /// Raises temperature to at least `min_temp` (clamped to `[0.0, 1.0]`).
    pub fn reheat(&mut self, min_temp: f32) {
        self.temperature = self.temperature.max(min_temp.clamp(0.0, 1.0));
    }

    /// Re-scatters all non-pinned nodes randomly, zeroes their velocities, and
    /// resets temperature to `1.0`.
    pub fn scatter(&mut self, graph: &Graph, rng: &mut Rng) {
        let count = graph.nodes.len().max(self.pos.len());
        let spread = spread_for(count, self.config);
        for i in 0..self.pos.len() {
            if !self.pinned[i] {
                self.pos[i] =
                    (rng.range(-spread, spread), rng.range(-spread, spread));
                self.vel[i] = (0.0, 0.0);
            }
        }
        self.temperature = 1.0;
    }

    /// Reconciles simulation state smoothly from `old_graph` to `new_graph`,
    /// matching nodes by ID. See [`Self::reconcile_mapped`].
    pub fn reconcile(
        &mut self,
        old_graph: &Graph,
        new_graph: &Graph,
        rng: &mut Rng,
        reheat_temp: f32,
    ) {
        let prev: Vec<Option<usize>> = new_graph
            .nodes
            .iter()
            .map(|node| old_graph.id_to_index.get(&node.id).copied())
            .collect();
        self.reconcile_mapped(new_graph, &prev, rng, reheat_temp);
    }

    /// Reconciles simulation state to `new_graph`, where `prev[i]` is the
    /// pre-change simulation index of new node `i` (`None` for additions).
    ///
    /// Surviving nodes keep their existing coordinates, velocities, and pin
    /// states (unless `initial_pos` is explicitly provided). Newly added nodes
    /// connected to surviving neighbors spawn near their neighbor centroid;
    /// disconnected additions spawn on a ring around existing bounds.
    pub fn reconcile_mapped(
        &mut self,
        new_graph: &Graph,
        prev: &[Option<usize>],
        rng: &mut Rng,
        reheat_temp: f32,
    ) {
        let old_len = self.pos.len();
        let prev_of =
            |i: usize| prev.get(i).copied().flatten().filter(|&o| o < old_len);

        let old_bounds = self.bounds();
        let new_len = new_graph.nodes.len();
        let spread = spread_for(new_len, self.config);
        let jitter = (self.config.link_length.max(1.0) * 0.35).max(0.5);

        let mut next_pos = Vec::with_capacity(new_len);
        let mut next_vel = Vec::with_capacity(new_len);
        let mut next_pinned = Vec::with_capacity(new_len);

        for (i, node) in new_graph.nodes.iter().enumerate() {
            if let Some(old) = prev_of(i) {
                if let Some(explicit) = node.initial_pos {
                    next_pos.push(explicit);
                    next_vel.push((0.0, 0.0));
                } else {
                    next_pos.push(self.pos[old]);
                    next_vel.push(self.vel[old]);
                }
                next_pinned.push(self.pinned[old]);
                continue;
            }

            let spawn = if let Some(explicit) = node.initial_pos {
                explicit
            } else {
                // Average the previous positions of surviving neighbors.
                let mut sum_x = 0.0_f32;
                let mut sum_y = 0.0_f32;
                let mut nb_count = 0usize;
                for &nb_idx in &new_graph.neighbors[i] {
                    if let Some(old) = prev_of(nb_idx) {
                        sum_x += self.pos[old].0;
                        sum_y += self.pos[old].1;
                        nb_count += 1;
                    }
                }

                if nb_count > 0 {
                    let cx = sum_x / nb_count as f32;
                    let cy = sum_y / nb_count as f32;
                    (
                        cx + rng.range(-jitter, jitter),
                        cy + rng.range(-jitter, jitter),
                    )
                } else if let Some((min_x, min_y, max_x, max_y)) = old_bounds {
                    let cx = (min_x + max_x) * 0.5;
                    let cy = (min_y + max_y) * 0.5;
                    let half_diag = (max_x - min_x).hypot(max_y - min_y) * 0.5;
                    let ring_r =
                        half_diag + self.config.link_length.max(1.0) * 0.8;
                    let angle = rng.range(0.0, std::f32::consts::TAU);
                    (cx + angle.cos() * ring_r, cy + angle.sin() * ring_r)
                } else {
                    (rng.range(-spread, spread), rng.range(-spread, spread))
                }
            };

            next_pos.push(spawn);
            next_vel.push((0.0, 0.0));
            next_pinned.push(node.initial_pinned);
        }

        self.pos = next_pos;
        self.vel = next_vel;
        self.pinned = next_pinned;
        self.reheat(reheat_temp);
    }

    /// Advances the simulation by one integration step with optional `dragged`
    /// node kept stationary.
    pub fn step(&mut self, graph: &Graph, dragged: Option<usize>) {
        let n = self.pos.len();
        let mut forces = vec![(0.0_f32, 0.0_f32); n];
        let min_dist2 = self.config.min_repulsion_dist_sq.max(1e-4);

        // Repulsion: quadtree approximation at scale, exact pairwise below.
        let use_bh = n > 1
            && n >= self.config.barnes_hut_threshold
            && self.config.barnes_hut_theta > 0.0;
        if use_bh {
            let tree = QuadTree::build(&self.pos);
            let theta2 =
                self.config.barnes_hut_theta * self.config.barnes_hut_theta;
            let repulsion = self.config.repulsion;
            let pos = &self.pos;
            // Each body's force only reads the shared tree, so chunks run
            // independently and results don't depend on the thread count.
            let fill = |start: usize, out: &mut [(f32, f32)]| {
                let mut stack = Vec::with_capacity(64);
                for (k, force) in out.iter_mut().enumerate() {
                    *force = tree.accumulate_repulsion(
                        start + k,
                        pos,
                        repulsion,
                        min_dist2,
                        theta2,
                        &mut stack,
                    );
                }
            };
            let threads = repulsion_threads(n, self.config.threads);
            if threads > 1 {
                let chunk = n.div_ceil(threads);
                std::thread::scope(|scope| {
                    for (ci, out) in forces.chunks_mut(chunk).enumerate() {
                        let fill = &fill;
                        scope.spawn(move || fill(ci * chunk, out));
                    }
                });
            } else {
                fill(0, &mut forces);
            }
        } else {
            for i in 0..n {
                for j in (i + 1)..n {
                    let (ux, uy, effective_dist2) =
                        pair_dir_and_dist2(i, j, &self.pos);
                    let dist2 = effective_dist2.max(min_dist2);
                    let push = self.config.repulsion / dist2;
                    let fx = ux * push;
                    let fy = uy * push;
                    forces[i].0 += fx;
                    forces[i].1 += fy;
                    forces[j].0 -= fx;
                    forces[j].1 -= fy;
                }
            }
        }

        // Hooke springs along graph edges.
        for edge in &graph.edges {
            if edge.a >= n || edge.b >= n || edge.a == edge.b {
                continue;
            }
            let dx = self.pos[edge.b].0 - self.pos[edge.a].0;
            let dy = self.pos[edge.b].1 - self.pos[edge.a].1;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist < 1e-6 {
                continue;
            }
            let pull = (dist - self.config.link_length)
                * self.config.spring
                * edge.weight;
            let fx = (dx / dist) * pull;
            let fy = (dy / dist) * pull;
            forces[edge.a].0 += fx;
            forces[edge.a].1 += fy;
            forces[edge.b].0 -= fx;
            forces[edge.b].1 -= fy;
        }

        // Center gravity, damping, speed clamping, and position integration.
        let damping = self.config.damping.clamp(0.0, 0.999);
        let max_speed = self.config.max_speed.max(0.01);
        for i in 0..n {
            if self.pinned[i] || Some(i) == dragged {
                self.vel[i] = (0.0, 0.0);
                continue;
            }
            let (x, y) = self.pos[i];
            let fx = forces[i].0 - x * self.config.gravity;
            let fy = forces[i].1 - y * self.config.gravity;

            let mut vx = (self.vel[i].0 + fx * self.temperature) * damping;
            let mut vy = (self.vel[i].1 + fy * self.temperature) * damping;
            let speed = vx.hypot(vy);
            if speed > max_speed {
                let scale = max_speed / speed;
                vx *= scale;
                vy *= scale;
            }
            self.vel[i] = (vx, vy);
            self.pos[i] = (x + vx, y + vy);
        }

        // Cooling with drag temperature floor.
        self.temperature *= self.config.cooling.clamp(0.5, 1.0);
        if dragged.is_some() {
            let floor = self.config.drag_min_temperature.clamp(0.0, 1.0);
            self.temperature = self.temperature.max(floor);
        }
    }

    /// Returns the axis-aligned bounding box `(min_x, min_y, max_x, max_y)` of
    /// all node positions, or `None` when the simulation has no nodes.
    pub fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let first = *self.pos.first()?;
        let (mut min_x, mut min_y, mut max_x, mut max_y) =
            (first.0, first.1, first.0, first.1);
        for &(x, y) in &self.pos[1..] {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        Some((min_x, min_y, max_x, max_y))
    }
}

#[cfg(test)]
/// Unit tests for [`Simulation`].
mod tests {
    use super::*;
    use crate::data::GraphInput;
    use serde_json::json;

    /// Builds a [`Graph`] from a JSON literal using `Graph::from_input`.
    fn graph_from_json(value: serde_json::Value) -> Graph {
        let input: GraphInput =
            serde_json::from_value(value).expect("valid graph input json");
        Graph::from_input(input).0
    }

    /// Verifies multi-threaded Barnes-Hut repulsion is bit-identical to the
    /// single-threaded result.
    #[test]
    fn parallel_repulsion_matches_single_thread() {
        let n = BODIES_PER_THREAD * 3;
        let nodes: Vec<_> =
            (0..n).map(|i| json!({ "id": i.to_string() })).collect();
        let edges: Vec<_> = (1..n)
            .map(|i| {
                let (src, dst) = ((i / 2).to_string(), i.to_string());
                json!({ "source": src, "target": dst })
            })
            .collect();
        let graph = graph_from_json(json!({ "nodes": nodes, "edges": edges }));
        let run = |threads: usize| {
            let config = PhysicsConfig {
                seed: Some(7),
                threads,
                ..PhysicsConfig::default()
            };
            let mut sim = Simulation::new(&graph, config, &mut Rng::seeded(7));
            for _ in 0..3 {
                sim.step(&graph, None);
            }
            sim.positions().to_vec()
        };
        assert_eq!(repulsion_threads(n, 4), 3);
        assert_eq!(repulsion_threads(100, 0), 1);
        assert_eq!(run(1), run(4));
    }

    /// Computes Euclidean distance between two 2D points.
    fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
        (a.0 - b.0).hypot(a.1 - b.1)
    }

    /// Verifies that linked nodes pull closer together than unlinked nodes
    /// starting from identical positions.
    #[test]
    fn linked_nodes_pull_closer_than_unlinked_nodes() {
        let linked = graph_from_json(json!({
            "nodes": [
                { "id": "a", "label": "A" },
                { "id": "b", "label": "B" }
            ],
            "edges": [
                { "source": "a", "target": "b" }
            ]
        }));
        let unlinked = graph_from_json(json!({
            "nodes": [
                { "id": "a", "label": "A" },
                { "id": "b", "label": "B" }
            ],
            "edges": []
        }));

        let config = PhysicsConfig::default();
        let mut sim_linked =
            Simulation::new(&linked, config, &mut Rng::seeded(1));
        let mut sim_unlinked =
            Simulation::new(&unlinked, config, &mut Rng::seeded(1));

        sim_linked.set_pos(0, (-50.0, 0.0));
        sim_linked.set_pos(1, (50.0, 0.0));
        sim_unlinked.set_pos(0, (-50.0, 0.0));
        sim_unlinked.set_pos(1, (50.0, 0.0));

        for _ in 0..40 {
            sim_linked.step(&linked, None);
            sim_unlinked.step(&unlinked, None);
        }

        let d_linked = distance(sim_linked.pos(0), sim_linked.pos(1));
        let d_unlinked = distance(sim_unlinked.pos(0), sim_unlinked.pos(1));
        assert!(
            d_linked < d_unlinked,
            "expected linked {d_linked} < unlinked {d_unlinked}"
        );
    }

    /// Verifies that coincident overlapping nodes separate deterministically
    /// without producing NaN or infinite coordinates.
    #[test]
    fn overlapping_nodes_separate_without_nan() {
        let graph = graph_from_json(json!({
            "nodes": [
                { "id": "n0", "label": "N0" },
                { "id": "n1", "label": "N1" },
                { "id": "n2", "label": "N2" }
            ],
            "edges": []
        }));
        let mut sim = Simulation::new(
            &graph,
            PhysicsConfig::default(),
            &mut Rng::seeded(7),
        );
        for idx in 0..3 {
            sim.set_pos(idx, (0.0, 0.0));
        }

        for _ in 0..25 {
            sim.step(&graph, None);
        }

        for &(x, y) in sim.positions() {
            assert!(x.is_finite() && y.is_finite());
        }
        assert!(distance(sim.pos(0), sim.pos(1)) > 0.1);
        assert!(distance(sim.pos(0), sim.pos(2)) > 0.1);
        assert!(distance(sim.pos(1), sim.pos(2)) > 0.1);
    }

    /// Verifies that pinned and dragged nodes stay fixed across steps and that
    /// scatter preserves pinned nodes while resetting temperature.
    #[test]
    fn pinned_and_dragged_nodes_stay_fixed() {
        let graph = graph_from_json(json!({
            "nodes": [
                { "id": "p", "label": "Pinned" },
                { "id": "d", "label": "Dragged" },
                { "id": "f", "label": "Free" }
            ],
            "edges": [
                { "source": "p", "target": "f" },
                { "source": "d", "target": "f" }
            ]
        }));
        let config = PhysicsConfig {
            drag_min_temperature: 0.4,
            cooling: 0.5,
            ..PhysicsConfig::default()
        };
        let mut rng = Rng::seeded(99);
        let mut sim = Simulation::new(&graph, config, &mut rng);

        sim.set_pos(0, (-20.0, 0.0));
        sim.set_pos(1, (20.0, 0.0));
        sim.set_pos(2, (0.0, 15.0));
        assert!(!sim.is_pinned(0));
        assert!(sim.toggle_pin(0));
        assert!(sim.is_pinned(0));

        for _ in 0..10 {
            sim.step(&graph, Some(1));
        }

        assert_eq!(sim.pos(0), (-20.0, 0.0));
        assert_eq!(sim.pos(1), (20.0, 0.0));
        assert_ne!(sim.pos(2), (0.0, 15.0));
        assert!(sim.temperature() >= 0.4 - 1e-6);

        sim.scatter(&graph, &mut rng);
        assert_eq!(sim.pos(0), (-20.0, 0.0));
        assert_eq!(sim.temperature(), 1.0);
        assert!(!sim.toggle_pin(0));
    }

    /// Verifies that custom `PhysicsConfig` settings (speed limit, cooling,
    /// and settled threshold) are respected.
    #[test]
    fn custom_physics_config_respected() {
        let graph = graph_from_json(json!({
            "nodes": [
                { "id": "a", "label": "A" },
                { "id": "b", "label": "B" }
            ],
            "edges": [
                { "source": "a", "target": "b" }
            ]
        }));
        let config = PhysicsConfig {
            max_speed: 0.25,
            cooling: 0.5,
            settled_threshold: 0.3,
            repulsion: 5_000.0,
            ..PhysicsConfig::default()
        };
        let mut sim = Simulation::new(&graph, config, &mut Rng::seeded(11));
        assert_eq!(sim.config().max_speed, 0.25);

        sim.set_pos(0, (-0.5, 0.0));
        sim.set_pos(1, (0.5, 0.0));
        sim.step(&graph, None);

        assert!(distance(sim.pos(0), (-0.5, 0.0)) <= 0.25 + 1e-5);
        assert!(distance(sim.pos(1), (0.5, 0.0)) <= 0.25 + 1e-5);
        assert!((sim.temperature() - 0.5).abs() < 1e-6);
        assert!(!sim.is_settled());

        sim.step(&graph, None);
        assert!((sim.temperature() - 0.25).abs() < 1e-6);
        assert!(sim.is_settled());
    }

    /// Verifies safe handling of empty and single-node graphs.
    #[test]
    fn empty_and_single_node_safety() {
        let empty = graph_from_json(json!({ "nodes": [], "edges": [] }));
        let mut rng = Rng::seeded(5);
        let mut sim_empty =
            Simulation::new(&empty, PhysicsConfig::default(), &mut rng);
        assert!(sim_empty.positions().is_empty());
        assert_eq!(sim_empty.bounds(), None);
        sim_empty.step(&empty, None);
        sim_empty.scatter(&empty, &mut rng);
        assert_eq!(sim_empty.bounds(), None);

        let single = graph_from_json(json!({
            "nodes": [{ "id": "only", "label": "Only" }],
            "edges": []
        }));
        let mut sim_single =
            Simulation::new(&single, PhysicsConfig::default(), &mut rng);
        sim_single.set_pos(0, (3.0, -4.0));
        assert_eq!(sim_single.bounds(), Some((3.0, -4.0, 3.0, -4.0)));
        sim_single.step(&single, None);
        let (x, y) = sim_single.pos(0);
        assert!(x.is_finite() && y.is_finite());
        assert!(sim_single.bounds().is_some());
    }

    /// Verifies that the simulation cools to a settled state and can reheat.
    #[test]
    fn simulation_cools_to_settled() {
        let graph = graph_from_json(json!({
            "nodes": [
                { "id": "a", "label": "A" },
                { "id": "b", "label": "B" }
            ],
            "edges": [
                { "source": "a", "target": "b" }
            ]
        }));
        let config = PhysicsConfig::default();
        let mut sim = Simulation::new(&graph, config, &mut Rng::seeded(3));
        assert!(!sim.is_settled());

        for _ in 0..10_000 {
            if sim.is_settled() {
                break;
            }
            sim.step(&graph, None);
        }

        assert!(sim.is_settled());
        assert!(sim.temperature() < config.settled_threshold);

        sim.reheat(0.8);
        assert!(sim.temperature() >= 0.8 - 1e-6);
        assert!(!sim.is_settled());
    }

    /// Verifies `reconcile` preserves surviving positions and spawns new
    /// connected nodes near their neighbors while keeping orphans finite.
    #[test]
    fn reconcile_preserves_existing_and_places_new_smartly() {
        let g1 = graph_from_json(json!({
            "nodes": [
                { "id": "a" },
                { "id": "b" }
            ],
            "edges": [
                { "source": "a", "target": "b" }
            ]
        }));
        let mut rng = Rng::seeded(9);
        let mut sim = Simulation::new(&g1, PhysicsConfig::default(), &mut rng);
        sim.set_pos(0, (10.0, 20.0));
        sim.set_pos(1, (-10.0, -20.0));
        sim.set_pinned(0, true);

        let g2 = graph_from_json(json!({
            "nodes": [
                { "id": "b" },
                { "id": "a" },
                { "id": "c" },
                { "id": "orphan" }
            ],
            "edges": [
                { "source": "a", "target": "b" },
                { "source": "a", "target": "c" }
            ]
        }));
        sim.reconcile(&g1, &g2, &mut rng, 0.35);

        // Surviving nodes (even reordered) retain coordinates and pin state.
        assert_eq!(sim.pos(0), (-10.0, -20.0));
        assert_eq!(sim.pos(1), (10.0, 20.0));
        assert!(!sim.is_pinned(0));
        assert!(sim.is_pinned(1));

        // New node `c` connected to `a` spawns near `a` `(10, 20)`.
        assert!(distance(sim.pos(2), (10.0, 20.0)) < 9.0);
        // New orphan node spawns cleanly with finite coordinates.
        let (ox, oy) = sim.pos(3);
        assert!(ox.is_finite() && oy.is_finite());
        assert!(sim.temperature() >= 0.35 - 1e-6);
    }

    /// Verifies Barnes-Hut quadtree approximation closely tracks exact
    /// all-pairs repulsion on well-separated nodes.
    #[test]
    fn barnes_hut_matches_exact_repulsion_closely() {
        let raw_nodes: Vec<_> =
            (0..64).map(|i| json!({ "id": format!("n{i}") })).collect();
        let graph = graph_from_json(json!({ "nodes": raw_nodes, "edges": [] }));

        let exact_cfg = PhysicsConfig {
            barnes_hut_theta: 0.0,
            barnes_hut_threshold: 1000,
            ..PhysicsConfig::default()
        };
        let bh_cfg = PhysicsConfig {
            barnes_hut_theta: 0.5,
            barnes_hut_threshold: 1,
            ..PhysicsConfig::default()
        };

        let mut rng_a = Rng::seeded(42);
        let mut rng_b = Rng::seeded(42);
        let mut sim_exact = Simulation::new(&graph, exact_cfg, &mut rng_a);
        let mut sim_bh = Simulation::new(&graph, bh_cfg, &mut rng_b);

        for _ in 0..5 {
            sim_exact.step(&graph, None);
            sim_bh.step(&graph, None);
        }

        let total_err: f32 = (0..graph.nodes.len())
            .map(|i| distance(sim_exact.pos(i), sim_bh.pos(i)))
            .sum();
        let mean_err = total_err / graph.nodes.len() as f32;
        assert!(mean_err < 0.25, "mean position error too high: {mean_err}");
    }

    /// Verifies coincident nodes hit max quadtree depth cleanly without
    /// infinite recursion and separate with finite coordinates.
    #[test]
    fn barnes_hut_separates_coincident_nodes_cleanly() {
        let raw_nodes: Vec<_> = (0..16)
            .map(|i| json!({ "id": format!("c{i}"), "x": 5.0, "y": -3.0 }))
            .collect();
        let graph = graph_from_json(json!({ "nodes": raw_nodes, "edges": [] }));
        let cfg = PhysicsConfig {
            barnes_hut_theta: 0.7,
            barnes_hut_threshold: 1,
            ..PhysicsConfig::default()
        };
        let mut rng = Rng::seeded(1);
        let mut sim = Simulation::new(&graph, cfg, &mut rng);
        sim.step(&graph, None);

        for i in 0..graph.nodes.len() {
            let (x, y) = sim.pos(i);
            assert!(x.is_finite() && y.is_finite());
        }
        assert!(distance(sim.pos(0), sim.pos(1)) > 0.05);
    }

    /// Verifies Barnes-Hut handles a large 500-node graph rapidly and finitely.
    #[test]
    fn barnes_hut_handles_large_graph_cleanly() {
        let raw_nodes: Vec<_> = (0..500)
            .map(|i| json!({ "id": format!("big{i}") }))
            .collect();
        let raw_edges: Vec<_> = (0..499)
            .map(|i| {
                json!({
                    "source": format!("big{i}"),
                    "target": format!("big{}", i + 1),
                })
            })
            .collect();
        let graph =
            graph_from_json(json!({ "nodes": raw_nodes, "edges": raw_edges }));
        let mut rng = Rng::seeded(77);
        let mut sim =
            Simulation::new(&graph, PhysicsConfig::default(), &mut rng);
        for _ in 0..10 {
            sim.step(&graph, None);
        }
        for &(x, y) in sim.positions() {
            assert!(x.is_finite() && y.is_finite());
        }
    }
}
