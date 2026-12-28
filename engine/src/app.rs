//! Application state, input handling, and simulation/camera orchestration.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton,
    MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use crate::camera::Camera;
use crate::data::{
    Edge, EdgeFlow, EngineCommand, EngineEvent, FilterConfig, Graph,
    GraphConfig, GraphInput, GroupRule, LabelMode, NodeAction, NodeStyle,
    PathActionHop, PathActionNode, PathDirection, ProviderMeta, UiConfig,
    merge_json,
};
use crate::drawer::{self, DrawerState};
use crate::path::{Path, impact_path, shortest_path};
use crate::physics::Simulation;
use crate::query::compute_visibility;
use crate::rng::Rng;
use crate::search::search_nodes;
use crate::theme::{Theme, ThemeConfig, parse_hex_color};

/// Maximum distance in cells from the cursor to an edge for hovering it.
const EDGE_HIT_CELLS: f32 = 0.75;

/// Minimum [`App::zoom_detail`] at which edges can be hovered.
const EDGE_HOVER_MIN_DETAIL: f32 = 0.25;

/// Frame-rate cap while only edge flow particles (not physics) animate.
const FLOW_MAX_FPS: u32 = 30;

/// On-screen rest edge length (columns) at and above which LOD is full.
const LOD_FULL_COLS: f32 = 5.0;

/// On-screen rest edge length (columns) at and below which LOD is minimal.
const LOD_MIN_COLS: f32 = 1.0;

/// Level of detail below which `solid`/`ring` nodes use the disc geometry.
const CLASSIC_LOD_START: f32 = 0.75;

/// Disc node size multiplier at minimum level of detail.
const LOD_MIN_NODE_SCALE: f32 = 0.3;

/// Fraction of [`App::node_radius`] used when drawing [`NodeStyle::Disc`].
pub(crate) const DISC_RADIUS_SCALE: f32 = 0.75;

/// Start of a [`PathView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathAnchor {
    /// A node by ID (stable across graph rebuilds).
    Node(String),
    /// Whichever git-changed node is nearest to the target.
    Changes,
}

impl Default for PathAnchor {
    fn default() -> Self {
        Self::Node(String::new())
    }
}

impl PathView {
    /// Whether this shows how changes reach the target.
    pub fn is_impact(&self) -> bool {
        self.anchor == PathAnchor::Changes
    }
}

/// Active `P` path view: a shortest path from an anchor node to the last
/// hovered or selected node.
#[derive(Debug, Clone, Default)]
pub struct PathView {
    /// Where the path starts.
    anchor: PathAnchor,
    /// Target node ID, once one has been hovered or selected.
    to_id: Option<String>,
    /// First node of the path: the anchor, or the nearest changed node.
    pub from: Option<usize>,
    /// Visible changed nodes, for [`PathAnchor::Changes`].
    pub changed: Vec<usize>,
    /// Resolved, visible target index.
    pub to: Option<usize>,
    /// Shortest path from `from` to `to`, `None` when unreachable.
    pub path: Option<Path>,
    /// Selection seen at the last refresh, so a new selection retargets.
    last_selected: Option<usize>,
    /// Whether to fit the camera once a path is first found.
    fit: bool,
    /// Target and direction of the cached `path`.
    key: Option<(usize, PathDirection)>,
    /// Whether the graph or visibility changed since `path` was computed.
    dirty: bool,
}

/// Active keyboard input mode for the interactive graph viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputMode {
    /// Standard navigation, zoom, pinning, and node activation bindings.
    #[default]
    Normal,
    /// Incremental fuzzy search prompt for locating and focusing nodes.
    Search,
}

/// Top-level interactive viewer state coordinating graph data, physics,
/// camera, theming, and pending host events.
#[derive(Debug)]
pub struct App {
    /// Resolved immutable graph topology and node metadata.
    pub graph: Graph,
    /// Stateful force-directed physics simulation.
    pub sim: Simulation,
    /// World-to-terminal viewport camera.
    pub camera: Camera,
    /// Resolved color palette.
    pub theme: Theme,
    /// UI sizing, Chrome visibility, and frame-pacing settings.
    pub ui: UiConfig,
    /// Non-destructive view filter configuration.
    pub filters: FilterConfig,
    /// Ordered query-to-color group rules.
    pub groups: Vec<GroupRule>,
    /// Active and available provider metadata from host wrapper.
    pub provider_meta: ProviderMeta,
    /// Non-destructive visibility mask indexed by node index.
    pub visible: Vec<bool>,
    /// Node index currently under the mouse cursor.
    pub hovered: Option<usize>,
    /// Currently selected node index.
    pub selected: Option<usize>,
    /// Edge `(a, b)` under the mouse cursor when no node is hovered.
    pub hovered_edge: Option<(usize, usize)>,
    /// Edge pressed with the left button, activated on release unless the
    /// press turns into a pan.
    press_edge: Option<(usize, usize)>,
    /// Whether [`Self::selected`] was chosen by the user (click, keys, search,
    /// or an explicit `focus_node`) rather than following the host's active
    /// buffer. Only user selections spotlight the graph.
    pub selection_spotlit: bool,
    /// Active node drag `(node_idx, moved_since_press)`.
    pub dragging: Option<(usize, bool)>,
    /// Active background pan anchor `(column, row)`.
    pub panning: Option<(u16, u16)>,
    /// Current keyboard input mode.
    pub mode: InputMode,
    /// Current search query string.
    pub query: String,
    /// Ranked node indices matching [`Self::query`].
    pub search_matches: Vec<usize>,
    /// Index into [`Self::search_matches`] for `Tab`/`BackTab` cycling.
    pub search_cursor: usize,
    /// Active node label visibility mode.
    pub label_mode: LabelMode,
    /// Whether the help overlay is currently visible.
    pub show_help: bool,
    /// Collapsible right-side live settings drawer state.
    pub drawer: DrawerState,
    /// Last known canvas rectangle in terminal coordinates.
    pub canvas_area: Rect,
    /// Whether the camera should auto-fit once a non-empty canvas is set.
    pub needs_initial_fit: bool,
    /// Camera `(x, y, scale)` as last fitted while the layout was moving.
    /// The fit is renewed until the layout settles or the view is moved.
    following: Option<(f32, f32, f32)>,
    /// Flag indicating the event loop should exit.
    pub should_quit: bool,
    /// When `true`, activating a node keeps the viewer open.
    pub keep_open: bool,
    /// Whether an inbound live command stream is attached.
    pub live_connected: bool,
    /// Raw theme config retained so partial `UpdateConfig` merges compose.
    theme_config: ThemeConfig,
    /// Deterministic/clock-seeded PRNG for scatter and layout initialization.
    rng: Rng,
    /// Outbound events queued for emission to the host editor.
    pending_events: Vec<EngineEvent>,
    /// Reference instant driving edge flow particle animation.
    flow_epoch: Instant,
    /// World offset from the cursor to the dragged node at grab time.
    drag_offset: (f32, f32),
    /// World position the dragged node eases toward.
    drag_target: Option<(f32, f32)>,
    /// Camera center the view eases toward after background drags.
    pan_target: Option<(f32, f32)>,
    /// Instant of the previous [`Self::tick`], for frame-rate independent
    /// easing.
    last_tick: Instant,
    /// Whether anything on screen may have changed since the last frame.
    redraw: bool,
    /// Whether nodes moved or were pinned since the last reported layout.
    layout_changed: bool,
    /// Mean world length of visible edges, refreshed after physics steps and
    /// graph changes; drives [`Self::zoom_detail`].
    pub(crate) edge_len: f32,
    /// Active `P` path view.
    pub path: Option<PathView>,
}

/// Returns `true` if `(column, row)` lies strictly within `area`.
fn rect_contains(area: Rect, column: u16, row: u16) -> bool {
    !area.is_empty()
        && column >= area.x
        && column < area.x.saturating_add(area.width)
        && row >= area.y
        && row < area.y.saturating_add(area.height)
}

impl App {
    /// Initializes application state from `input`, running initial physics
    /// pre-settling and configuring camera, theme, and selection.
    pub fn new(input: GraphInput, keep_open: bool) -> Self {
        let input_temperature = input.temperature;
        let (graph, config) = Graph::from_input(input);
        let mut rng = config
            .physics
            .seed
            .map(Rng::seeded)
            .unwrap_or_else(Rng::from_clock);
        let mut sim = Simulation::new(&graph, config.physics, &mut rng);
        if let Some(temperature) = input_temperature {
            sim.set_temperature(temperature);
        }
        let budget_ms = sim.config().pre_settle_budget_ms;
        let started = Instant::now();
        for _ in 0..sim.config().pre_settle_steps {
            if sim.is_settled()
                || (budget_ms > 0
                    && started.elapsed() >= Duration::from_millis(budget_ms))
            {
                break;
            }
            sim.step(&graph, None);
        }

        let camera = Camera::from_config(config.camera);
        let theme = Theme::from_config(&config.theme);
        let theme_config = config.theme;
        let label_mode = config.ui.label_mode;
        let needs_initial_fit = !camera.has_explicit_view();
        let selected = graph.active_node();
        let visible = compute_visibility(&graph, &config.filters, selected);

        let mut app = Self {
            graph,
            sim,
            camera,
            theme,
            ui: config.ui,
            filters: config.filters,
            groups: config.groups,
            provider_meta: config.provider,
            visible,
            hovered: None,
            selected,
            selection_spotlit: false,
            hovered_edge: None,
            press_edge: None,
            dragging: None,
            panning: None,
            mode: InputMode::Normal,
            query: String::new(),
            search_matches: Vec::new(),
            search_cursor: 0,
            label_mode,
            show_help: false,
            drawer: DrawerState::default(),
            canvas_area: Rect::default(),
            needs_initial_fit,
            following: None,
            should_quit: false,
            keep_open,
            live_connected: false,
            theme_config,
            rng,
            pending_events: Vec::new(),
            flow_epoch: Instant::now(),
            drag_offset: (0.0, 0.0),
            drag_target: None,
            pan_target: None,
            last_tick: Instant::now(),
            redraw: true,
            // A restored layout is already known to the host.
            layout_changed: input_temperature.is_none(),
            edge_len: 0.0,
            path: None,
        };
        app.clear_start_positions();
        app.refresh_edge_len();
        app
    }

    /// Returns `true` when node `idx` passes current view filters.
    pub fn is_visible(&self, idx: usize) -> bool {
        self.visible.get(idx).copied().unwrap_or(true)
    }

    /// Recomputes [`Self::visible`] non-destructively from [`Self::filters`]
    /// and the current anchor node, clearing hover if hidden.
    pub fn recompute_visibility(&mut self) {
        let anchor = self.selected.or_else(|| self.graph.active_node());
        self.visible = compute_visibility(&self.graph, &self.filters, anchor);
        self.refresh_edge_len();
        if let Some(view) = &mut self.path {
            view.dirty = true;
        }
        self.refresh_path();
        if let Some(h) = self.hovered
            && !self.is_visible(h)
        {
            self.hovered = None;
        }
        if !self.query.is_empty() {
            self.search_matches = search_nodes(&self.graph, &self.query)
                .into_iter()
                .filter(|&i| self.is_visible(i))
                .collect();
            self.search_cursor = self
                .search_cursor
                .min(self.search_matches.len().saturating_sub(1));
        }
    }

    /// Returns the number of currently visible nodes.
    pub fn visible_count(&self) -> usize {
        self.visible.iter().filter(|&&v| v).count()
    }

    /// Returns the currently focused node, preferring hovered over selected.
    pub fn focus_node(&self) -> Option<usize> {
        self.hovered.or(self.selected)
    }

    /// Returns the node whose neighborhood is emphasized (everything else
    /// dims): the hovered or dragged node, else a keyboard/search/host
    /// `focus_node` selection. Following the host's active buffer, or having
    /// clicked/dragged a node, does not keep the graph dimmed.
    pub fn spotlight_node(&self) -> Option<usize> {
        self.hovered
            .or(self.dragging.map(|(idx, _)| idx))
            .or(self.selected.filter(|_| self.selection_spotlit))
    }

    /// Selects `idx` as an explicit user choice that spotlights the graph.
    fn select_spotlit(&mut self, idx: usize) {
        self.selected = Some(idx);
        self.selection_spotlit = true;
    }

    /// Computes the world-space visual radius of node `idx`.
    pub fn node_radius(&self, idx: usize) -> f32 {
        let node = &self.graph.nodes[idx];
        let min_scale = self.ui.node_min_visual_scale.max(0.05);
        let visual_scale = self.camera.scale.max(min_scale);
        let orphan_scale = if node.degree == 0 {
            self.ui.orphan_size_scale.clamp(0.3, 1.5)
        } else {
            1.0
        };
        (self.ui.node_base_radius
            + (node.degree as f32).sqrt() * self.ui.node_degree_scale)
            * node.size
            * orphan_scale
            * visual_scale
    }

    /// Computes the world-space radius node `idx` is actually drawn at:
    /// tighter than [`Self::node_radius`] for [`NodeStyle::Disc`], and for
    /// every style shrunk with [`Self::zoom_detail`] when `ui.lod` is on.
    pub fn node_visual_radius(&self, idx: usize) -> f32 {
        self.node_radius(idx) * self.visual_radius_factor()
    }

    /// Factor from [`Self::node_radius`] to [`Self::node_visual_radius`],
    /// shared by every node in a frame.
    pub fn visual_radius_factor(&self) -> f32 {
        let detail = self.zoom_detail();
        let disc = DISC_RADIUS_SCALE
            * (LOD_MIN_NODE_SCALE + (1.0 - LOD_MIN_NODE_SCALE) * detail);
        match self.ui.node_style {
            NodeStyle::Disc => disc,
            // Classic styles use the disc geometry once zoomed out, easing
            // back to their full size over the last stretch of detail.
            NodeStyle::Solid | NodeStyle::Ring => {
                disc + (1.0 - disc) * self.classic_blend()
            }
        }
    }

    /// How far classic (`solid`/`ring`) geometry is from the disc's: `0.0`
    /// at or below [`CLASSIC_LOD_START`] detail (identical sizes and edge
    /// gaps), `1.0` at full detail.
    pub fn classic_blend(&self) -> f32 {
        ((self.zoom_detail() - CLASSIC_LOD_START) / (1.0 - CLASSIC_LOD_START))
            .clamp(0.0, 1.0)
    }

    /// Recomputes the mean world length of visible edges (falling back to
    /// the physics rest length when there are none). Settled dense graphs
    /// compress edges far below the rest length, so detail must come from
    /// the actual layout.
    pub fn refresh_edge_len(&mut self) {
        let mut total = 0.0_f64;
        let mut count = 0usize;
        for edge in &self.graph.edges {
            if self.is_visible(edge.a) && self.is_visible(edge.b) {
                let (ax, ay) = self.sim.pos(edge.a);
                let (bx, by) = self.sim.pos(edge.b);
                let (dx, dy) = (bx - ax, by - ay);
                total += f64::from((dx * dx + dy * dy).sqrt());
                count += 1;
            }
        }
        self.edge_len = if count > 0 {
            (total / count as f64) as f32
        } else {
            self.sim.config().link_length.max(0.1)
        };
    }

    /// Level of detail in `0.0..=1.0` from how long a typical edge is on
    /// screen: `1.0` at [`LOD_FULL_COLS`] columns or more (or with `ui.lod`
    /// off), `0.0` at [`LOD_MIN_COLS`] or less.
    pub fn zoom_detail(&self) -> f32 {
        if !self.ui.lod {
            return 1.0;
        }
        let cols = self.edge_len.max(1e-3) / self.camera.scale.max(1e-4);
        ((cols - LOD_MIN_COLS) / (LOD_FULL_COLS - LOD_MIN_COLS)).clamp(0.0, 1.0)
    }

    /// Finds the nearest node within pointer hit-test reach at terminal cell
    /// `(column, row)`, or `None` if the canvas is empty or out of bounds.
    pub fn node_at(&self, column: u16, row: u16) -> Option<usize> {
        if !rect_contains(self.canvas_area, column, row) {
            return None;
        }
        let reach =
            self.camera.config.hit_radius_cells.max(0.5) * self.camera.scale;
        let aspect = self.camera.aspect_ratio().max(0.01);
        let (wx, wy) = self.camera.to_world(self.canvas_area, column, row);

        let mut best: Option<(usize, f32)> = None;
        for idx in 0..self.graph.nodes.len() {
            if !self.is_visible(idx) {
                continue;
            }
            let (x, y) = self.sim.pos(idx);
            let dx = x - wx;
            let dy = (y - wy) / aspect;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= reach && best.is_none_or(|(_, d)| dist < d) {
                best = Some((idx, dist));
            }
        }
        best.map(|(idx, _)| idx)
    }

    /// Updates the cached canvas rectangle and performs initial auto-fit when a
    /// non-empty area becomes available for the first time.
    pub fn set_canvas_area(&mut self, area: Rect) {
        self.canvas_area = area;
        if !area.is_empty() && self.needs_initial_fit {
            self.fit();
            self.needs_initial_fit = false;
        }
    }

    /// Fits the camera viewport to the bounding box of currently visible nodes,
    /// and keeps them in view while the layout is still settling.
    pub fn fit(&mut self) {
        let visible: Vec<usize> = (0..self.graph.nodes.len())
            .filter(|&i| self.is_visible(i))
            .collect();
        self.fit_nodes(&visible);
        self.following = self.physics_active().then(|| self.view());
    }

    /// Returns the camera's `(x, y, scale)`.
    fn view(&self) -> (f32, f32, f32) {
        (self.camera.x, self.camera.y, self.camera.scale)
    }

    /// Renews the last [`Self::fit`] after the layout moved, unless the user
    /// has since moved the view or grabbed a node.
    fn follow_layout(&mut self) {
        let Some(fitted) = self.following else {
            return;
        };
        if self.dragging.is_some()
            || self.pan_target.is_some()
            || fitted != self.view()
        {
            self.following = None;
        } else {
            self.fit();
        }
    }

    /// Fits the camera around `nodes` (the whole layout when empty).
    fn fit_nodes(&mut self, nodes: &[usize]) {
        self.pan_target = None;
        let mut bounds: Option<(f32, f32, f32, f32)> = None;
        for &idx in nodes {
            let (x, y) = self.sim.pos(idx);
            bounds = Some(match bounds {
                Some((min_x, min_y, max_x, max_y)) => {
                    (min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y))
                }
                None => (x, y, x, y),
            });
        }
        self.camera
            .fit_bounds(self.canvas_area, bounds.or_else(|| self.sim.bounds()));
    }

    /// Advances the physics simulation for up to `steps_per_frame` iterations
    /// while settling or dragging, stopping early (after at least one step)
    /// once half the frame budget is spent so large graphs stay responsive.
    pub fn tick(&mut self) {
        // Checked before advancing, so the final state is drawn too.
        self.redraw |= self.is_animating();
        self.ease_pointer();
        let fps = u64::from(self.ui.active_fps.clamp(1, 240));
        let budget = Duration::from_micros(500_000 / fps);
        let started = Instant::now();
        let mut stepped = false;
        for step in 0..self.sim.config().steps_per_frame {
            if !self.physics_active()
                || (step > 0 && started.elapsed() >= budget)
            {
                break;
            }
            let dragged = self.dragging.map(|(idx, _)| idx);
            self.sim.step(&self.graph, dragged);
            stepped = true;
        }
        if stepped {
            self.refresh_edge_len();
            self.layout_changed = true;
        }
        self.follow_layout();
        if self.layout_changed && !self.physics_active() {
            self.report_layout();
        }
    }

    /// Finds the visible edge nearest terminal cell `(column, row)` within
    /// [`EDGE_HIT_CELLS`], measured in cell units so rows and columns count
    /// alike. Disabled when zoomed far out (`ui.lod`), where edges overlap
    /// too densely to target.
    pub fn edge_at(&self, column: u16, row: u16) -> Option<(usize, usize)> {
        if !rect_contains(self.canvas_area, column, row)
            || self.zoom_detail() < EDGE_HOVER_MIN_DETAIL
        {
            return None;
        }
        let (px, py) = self.camera.to_world(self.canvas_area, column, row);
        let sx = self.camera.scale.max(1e-6);
        let sy = sx * self.camera.aspect_ratio().max(0.01);
        let mut best: Option<((usize, usize), f32)> = None;
        for edge in &self.graph.edges {
            if !self.is_visible(edge.a) || !self.is_visible(edge.b) {
                continue;
            }
            let (ax, ay) = self.sim.pos(edge.a);
            let (bx, by) = self.sim.pos(edge.b);
            // Cell-space vectors relative to the cursor.
            let (ax, ay) = ((ax - px) / sx, (ay - py) / sy);
            let (bx, by) = ((bx - px) / sx, (by - py) / sy);
            let (dx, dy) = (bx - ax, by - ay);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 1e-9 {
                (-(ax * dx + ay * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let dist = (ax + dx * t).hypot(ay + dy * t);
            if dist <= EDGE_HIT_CELLS && best.is_none_or(|(_, d)| dist < d) {
                best = Some(((edge.a, edge.b), dist));
            }
        }
        best.map(|(key, _)| key)
    }

    /// Fraction of the remaining distance to cover this frame for
    /// `ui.drag_smoothing`, scaled to the time since the last tick.
    fn ease_factor(&mut self) -> f32 {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().min(0.1);
        self.last_tick = now;
        let keep = self.ui.drag_smoothing.clamp(0.0, 0.95);
        1.0 - keep.powf(dt * 60.0)
    }

    /// Moves the dragged node and the camera part of the way toward their
    /// pointer targets, snapping once within a fraction of a dot.
    fn ease_pointer(&mut self) {
        let k = self.ease_factor();
        let snap = self.camera.scale * 0.05;
        let approach = |cur: (f32, f32), target: (f32, f32)| {
            let (dx, dy) = (target.0 - cur.0, target.1 - cur.1);
            if dx.hypot(dy) <= snap {
                (target, true)
            } else {
                ((cur.0 + dx * k, cur.1 + dy * k), false)
            }
        };
        if let (Some((idx, _)), Some(target)) =
            (self.dragging, self.drag_target)
        {
            let (next, _) = approach(self.sim.pos(idx), target);
            self.sim.set_pos(idx, next);
        }
        if let Some(target) = self.pan_target {
            let (next, done) = approach((self.camera.x, self.camera.y), target);
            (self.camera.x, self.camera.y) = next;
            if done {
                self.pan_target = None;
            }
        }
    }

    /// Jumps a pending eased pan to its target so other camera moves (keys,
    /// zoom, fit, centering) start from where the user was heading.
    fn settle_pan(&mut self) {
        if let Some((x, y)) = self.pan_target.take() {
            self.camera.x = x;
            self.camera.y = y;
        }
    }

    /// Returns `true` when physics is still settling or a node is dragged.
    pub fn physics_active(&self) -> bool {
        !self.sim.is_settled() || self.dragging.is_some()
    }

    /// Returns `true` while frames must keep redrawing: physics is active or
    /// edge flow particles are animating.
    pub fn is_animating(&self) -> bool {
        self.physics_active() || self.flow_active() || self.pan_target.is_some()
    }

    /// Returns `true` when `ui.edge_flow` has at least one visible directed
    /// edge to animate.
    pub fn flow_active(&self) -> bool {
        let focus = match self.ui.edge_flow {
            EdgeFlow::Off => return false,
            EdgeFlow::Focus => match self.focus_node() {
                Some(f) => Some(f),
                None => return false,
            },
            EdgeFlow::All => None,
        };
        self.graph.edges.iter().any(|e| {
            e.directed
                && self.is_visible(e.a)
                && self.is_visible(e.b)
                && focus.is_none_or(|f| e.a == f || e.b == f)
        })
    }

    /// Seconds elapsed on the edge flow animation clock.
    pub fn flow_seconds(&self) -> f64 {
        self.flow_epoch.elapsed().as_secs_f64()
    }

    /// Returns the target poll/render interval based on animation activity.
    pub fn frame_interval(&self) -> Duration {
        if self.is_animating() {
            let mut fps = self.ui.active_fps.clamp(1, 240);
            if !self.physics_active() && self.pan_target.is_none() {
                fps = fps.min(FLOW_MAX_FPS);
            }
            Duration::from_millis((1000 / u64::from(fps)).max(1))
        } else {
            let idle_ms = if self.live_connected {
                self.ui.idle_poll_ms.min(self.ui.command_poll_ms)
            } else {
                self.ui.idle_poll_ms
            };
            Duration::from_millis(idle_ms.max(10))
        }
    }

    /// Drains and returns all queued [`EngineEvent`] values.
    pub fn take_events(&mut self) -> Vec<EngineEvent> {
        std::mem::take(&mut self.pending_events)
    }

    /// Dispatches a raw crossterm terminal event to key or mouse handlers.
    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Key(key) => self.handle_key(key),
            Event::Mouse(mouse) => {
                // Moving the pointer only shows through what it hovers.
                let hover = (self.hovered, self.hovered_edge);
                self.handle_mouse(mouse);
                if mouse.kind == MouseEventKind::Moved
                    && hover == (self.hovered, self.hovered_edge)
                {
                    return;
                }
            }
            _ => {}
        }
        self.redraw = true;
    }

    /// Returns whether a new frame is needed, i.e. anything on screen may
    /// have changed since the last call that returned `true`.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.redraw)
    }

    /// Starts a path view anchored at the focused node, or clears the
    /// active one.
    pub fn toggle_path(&mut self) {
        if self.path.take().is_some_and(|view| !view.is_impact()) {
            return;
        }
        let Some(from) = self.focus_node() else {
            return;
        };
        self.path = Some(PathView {
            anchor: PathAnchor::Node(self.graph.nodes[from].id.clone()),
            last_selected: self.selected,
            dirty: true,
            ..PathView::default()
        });
        self.refresh_path();
    }

    /// Starts an impact view showing how the nearest git-changed node
    /// reaches the focused node (then whatever is hovered or selected), or
    /// clears the active one.
    pub fn toggle_impact(&mut self) {
        if self.path.take().is_some_and(|view| view.is_impact()) {
            return;
        }
        self.path = Some(PathView {
            anchor: PathAnchor::Changes,
            to_id: self.focus_node().map(|i| self.graph.nodes[i].id.clone()),
            last_selected: self.selected,
            dirty: true,
            ..PathView::default()
        });
        self.refresh_path();
    }

    /// Shows the path view from `anchor` to node `to` (ID), fitting the
    /// camera to the path when `fit`. A missing or unknown anchor node
    /// clears the view.
    pub fn show_path(
        &mut self,
        anchor: Option<PathAnchor>,
        to: Option<&str>,
        fit: bool,
    ) {
        let Some(anchor) = anchor.filter(|anchor| match anchor {
            PathAnchor::Node(id) => self.graph.id_to_index.contains_key(id),
            PathAnchor::Changes => true,
        }) else {
            self.path = None;
            return;
        };
        // A stale hover (the pointer left the graph) must not retarget.
        self.hovered = None;
        self.hovered_edge = None;
        self.path = Some(PathView {
            anchor,
            to_id: to.map(str::to_string),
            last_selected: self.selected,
            fit,
            dirty: true,
            ..PathView::default()
        });
        self.refresh_path();
    }

    /// Sends the shown path to the host as [`EngineEvent::PathAction`]
    /// (quitting unless kept open). No-op without a path.
    pub fn emit_path_action(&mut self) {
        let Some(path) = self.path.as_ref().and_then(|v| v.path.as_ref())
        else {
            return;
        };
        let nodes = path
            .nodes
            .iter()
            .map(|&i| {
                let node = &self.graph.nodes[i];
                PathActionNode {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    metadata: node.metadata.clone(),
                }
            })
            .collect();
        let hops = path
            .nodes
            .windows(2)
            .zip(&path.hops)
            .map(|(w, &direction)| {
                let key = (w[0].min(w[1]), w[0].max(w[1]));
                let kind = self
                    .graph
                    .edges
                    .binary_search_by_key(&key, |e| (e.a, e.b))
                    .ok()
                    .and_then(|pos| self.graph.edges[pos].kind.clone());
                PathActionHop { kind, direction }
            })
            .collect();
        self.push_action(EngineEvent::PathAction { nodes, hops });
    }

    /// Queues an event handing over to the host, which ends the viewer
    /// unless [`Self::keep_open`] is set.
    fn push_action(&mut self, event: EngineEvent) {
        if !self.keep_open {
            // First, since hosts stop listening once they act.
            self.report_layout();
            self.should_quit = true;
        }
        self.pending_events.push(event);
    }

    /// Queues the current layout for the host if it changed since the last
    /// report.
    fn report_layout(&mut self) {
        if !std::mem::take(&mut self.layout_changed)
            || !self.ui.remember_layout
            || self.graph.nodes.is_empty()
        {
            return;
        }
        // Tenths of a dot at any useful zoom; keeps saved files small.
        let round = |v: f32| (v * 100.0).round() / 100.0;
        let mut positions = BTreeMap::new();
        let mut pinned = Vec::new();
        for (i, node) in self.graph.nodes.iter().enumerate() {
            let (x, y) = self.sim.pos(i);
            if x.is_finite() && y.is_finite() {
                positions.insert(node.id.clone(), (round(x), round(y)));
            }
            if self.sim.is_pinned(i) {
                pinned.push(node.id.clone());
            }
        }
        self.pending_events.push(EngineEvent::Layout {
            positions,
            pinned,
            temperature: self.sim.temperature(),
        });
    }

    /// Forgets explicit start positions once the simulation has used them,
    /// so later graph updates don't move nodes back.
    fn clear_start_positions(&mut self) {
        for node in &mut self.graph.nodes {
            node.initial_pos = None;
        }
    }

    /// Retargets the path view at a newly hovered or selected node and
    /// recomputes the path when its inputs change.
    pub fn refresh_path(&mut self) {
        let Some(view) = self.path.as_mut() else {
            return;
        };
        let visible = &self.visible;
        let shown = |i: usize| visible.get(i).copied().unwrap_or(true);
        let index = &self.graph.id_to_index;
        let from = match &view.anchor {
            PathAnchor::Changes => None,
            PathAnchor::Node(id) => {
                let from = index.get(id).copied().filter(|&i| shown(i));
                if from.is_none() {
                    self.path = None;
                    return;
                }
                from
            }
        };
        // While a requested target is still loading, selections come from
        // the graph appearing, not from someone picking another target.
        let waiting = view.to_id.is_some() && view.to.is_none();
        let picked = if self.selected != view.last_selected {
            view.last_selected = self.selected;
            self.selected.filter(|_| !waiting)
        } else {
            None
        };
        if let Some(target) = self
            .hovered
            .or(picked)
            .filter(|&i| Some(i) != from && shown(i))
        {
            view.to_id = Some(self.graph.nodes[target].id.clone());
        }
        view.to = view
            .to_id
            .as_deref()
            .and_then(|id| index.get(id).copied())
            .filter(|&i| Some(i) != from && shown(i));
        let direction = self.ui.path_direction;
        let key = view.to.map(|to| (to, direction));
        if key == view.key && !view.dirty {
            return;
        }
        view.key = key;
        view.dirty = false;
        let (graph, visible) = (&self.graph, &self.visible);
        if let Some(from) = from {
            view.path = view.to.and_then(|to| {
                shortest_path(graph, visible, from, to, direction)
            });
            view.from = Some(from);
        } else {
            view.changed = (0..graph.nodes.len())
                .filter(|&i| shown(i) && graph.nodes[i].is_changed())
                .collect();
            view.path = view.to.and_then(|to| {
                impact_path(graph, visible, &view.changed, to, direction)
            });
            view.from = view.path.as_ref().map(|p| p.nodes[0]);
        }
        // The graph or its git status may still be loading, so an outside
        // request can take a while to find its path.
        if view.fit
            && let Some(path) = &view.path
        {
            view.fit = false;
            let nodes = path.nodes.clone();
            self.fit_nodes(&nodes);
        }
    }

    /// Processes a terminal key event according to the active [`InputMode`].
    pub fn handle_key(&mut self, key: KeyEvent) {
        self.handle_key_inner(key);
        self.refresh_path();
    }

    /// Handles `key` (see [`Self::handle_key`]).
    fn handle_key_inner(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.settle_pan();

        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            self.quit();
            return;
        }

        if self.show_help {
            if matches!(
                key.code,
                KeyCode::Esc
                    | KeyCode::Char('q')
                    | KeyCode::Char('?')
                    | KeyCode::Enter
            ) {
                self.show_help = false;
            }
            return;
        }

        if self.drawer.open && drawer::handle_key(self, key) {
            return;
        }

        match self.mode {
            InputMode::Search => self.handle_search_key(key),
            InputMode::Normal => self.handle_normal_key(key),
        }
    }

    /// Processes a terminal mouse event for drawer, hover, drag, pan, and zoom.
    pub fn handle_mouse(&mut self, event: MouseEvent) {
        self.handle_mouse_inner(event);
        self.refresh_path();
    }

    /// Handles `event` (see [`Self::handle_mouse`]).
    fn handle_mouse_inner(&mut self, event: MouseEvent) {
        if drawer::handle_mouse(self, event) {
            return;
        }
        match event.kind {
            MouseEventKind::Moved => {
                self.hovered = self.node_at(event.column, event.row);
                self.hovered_edge = if self.hovered.is_none() {
                    self.edge_at(event.column, event.row)
                } else {
                    None
                };
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(idx) = self.node_at(event.column, event.row) {
                    self.dragging = Some((idx, false));
                    // Keep the grab point under the cursor instead of snapping
                    // the node to the cell center.
                    let (cx, cy) = self.camera.to_world(
                        self.canvas_area,
                        event.column,
                        event.row,
                    );
                    let (nx, ny) = self.sim.pos(idx);
                    self.drag_offset = (nx - cx, ny - cy);
                    self.drag_target = None;
                    // Selected for the footer/keys, but only spotlit while the
                    // drag lasts (see `spotlight_node`).
                    self.selected = Some(idx);
                    self.selection_spotlit = false;
                } else if rect_contains(
                    self.canvas_area,
                    event.column,
                    event.row,
                ) {
                    // An edge press opens it on release unless it turns into
                    // a background pan.
                    self.press_edge = self.edge_at(event.column, event.row);
                    self.panning = Some((event.column, event.row));
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((idx, _)) = self.dragging {
                    let (cx, cy) = self.camera.to_world(
                        self.canvas_area,
                        event.column,
                        event.row,
                    );
                    let target =
                        (cx + self.drag_offset.0, cy + self.drag_offset.1);
                    if self.ui.drag_smoothing > 0.0 {
                        self.drag_target = Some(target);
                    } else {
                        self.sim.set_pos(idx, target);
                    }
                    self.dragging = Some((idx, true));
                    self.sim.reheat(self.sim.config().reheat_on_drag);
                } else if let Some((pc, pr)) = self.panning {
                    self.press_edge = None;
                    self.hovered_edge = None;
                    let dx = f32::from(event.column) - f32::from(pc);
                    let dy = f32::from(event.row) - f32::from(pr);
                    if self.ui.drag_smoothing > 0.0 {
                        // Pan a target copy; the view eases toward it.
                        let mut target = self.camera;
                        if let Some((x, y)) = self.pan_target {
                            (target.x, target.y) = (x, y);
                        }
                        target.pan_cells(dx, dy);
                        self.pan_target = Some((target.x, target.y));
                    } else {
                        self.camera.pan_cells(dx, dy);
                    }
                    self.panning = Some((event.column, event.row));
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some((idx, false)) = self.dragging {
                    self.activate_node(idx, NodeAction::Open);
                } else if let Some(edge) = self.press_edge.take() {
                    self.activate_edge(edge, NodeAction::Open);
                }
                // Land the node where the cursor left it; a pending pan keeps
                // easing to a smooth stop.
                if let (Some((idx, _)), Some(target)) =
                    (self.dragging, self.drag_target.take())
                {
                    self.sim.set_pos(idx, target);
                }
                self.dragging = None;
                self.panning = None;
                // Drag events don't refresh hover; resync from the release
                // position so the spotlight ends once the pointer leaves.
                self.hovered = self.node_at(event.column, event.row);
            }
            MouseEventKind::Down(MouseButton::Right) => {
                if let Some(idx) = self.node_at(event.column, event.row) {
                    self.sim.toggle_pin(idx);
                    self.layout_changed = true;
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                if rect_contains(self.canvas_area, event.column, event.row) =>
            {
                self.settle_pan();
                let zoom_step = self.camera.config.zoom_step.max(1.01);
                let factor = if event.kind == MouseEventKind::ScrollUp {
                    1.0 / zoom_step
                } else {
                    zoom_step
                };
                self.camera.zoom_at(
                    self.canvas_area,
                    event.column,
                    event.row,
                    factor,
                );
            }
            _ => {}
        }
    }

    /// Handles a key event while in [`InputMode::Search`].
    fn handle_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.mode = InputMode::Normal;
                self.clear_search();
            }
            KeyCode::Enter => {
                self.mode = InputMode::Normal;
                if let Some(idx) = self.selected.or_else(|| self.focus_node()) {
                    self.activate_node(idx, NodeAction::Open);
                }
            }
            KeyCode::Tab => self.cycle_search(true),
            KeyCode::BackTab => self.cycle_search(false),
            KeyCode::Backspace => {
                self.query.pop();
                self.update_search();
            }
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.query.push(ch);
                self.update_search();
            }
            _ => {}
        }
    }

    /// Handles a key event while in [`InputMode::Normal`].
    fn handle_normal_key(&mut self, key: KeyEvent) {
        let pan = self.camera.config.pan_step_cols * self.camera.scale;
        let zoom_step = self.camera.config.zoom_step.max(1.01);

        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => {
                if !self.query.is_empty() {
                    self.clear_search();
                } else if self.path.is_some() {
                    self.path = None;
                } else {
                    self.quit();
                }
            }
            KeyCode::Char('P') => self.toggle_path(),
            KeyCode::Char('I') => self.toggle_impact(),
            KeyCode::Char('Q') => self.emit_path_action(),
            KeyCode::Char('/') => {
                self.mode = InputMode::Search;
                self.clear_search();
            }
            KeyCode::Char('?') => {
                self.show_help = !self.show_help;
            }
            KeyCode::Enter => self.activate_focused(NodeAction::Open),
            KeyCode::Char('v') => self.activate_focused(NodeAction::Vsplit),
            KeyCode::Char('s') => self.activate_focused(NodeAction::Split),
            KeyCode::Char('t') => self.activate_focused(NodeAction::Tab),
            KeyCode::Tab => self.cycle_by_degree(true),
            KeyCode::BackTab => self.cycle_by_degree(false),
            KeyCode::Left | KeyCode::Char('h') => {
                self.camera.x -= pan;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.camera.x += pan;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.camera.y += pan * self.camera.aspect_ratio();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.camera.y -= pan * self.camera.aspect_ratio();
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                self.camera.zoom_center(1.0 / zoom_step);
            }
            KeyCode::Char('-') => {
                self.camera.zoom_center(zoom_step);
            }
            KeyCode::Char('0') | KeyCode::Char('f') => {
                self.fit();
            }
            KeyCode::Char('p') => {
                if let Some(idx) = self.focus_node() {
                    self.sim.toggle_pin(idx);
                    self.layout_changed = true;
                    self.sim.reheat(self.sim.config().reheat_on_pin);
                }
            }
            KeyCode::Char('r') => {
                self.sim.reheat(self.sim.config().reheat_on_key);
            }
            KeyCode::Char('R') => {
                self.sim.scatter(&self.graph, &mut self.rng);
                for _ in 0..self.sim.config().scatter_settle_steps {
                    if self.sim.is_settled() {
                        break;
                    }
                    self.sim.step(&self.graph, None);
                }
                self.fit();
            }
            KeyCode::Char('L') => {
                self.label_mode = self.label_mode.next();
            }
            KeyCode::Char('g') => {
                self.ui.show_grid = !self.ui.show_grid;
            }
            KeyCode::Char('c') => {
                self.drawer.open = !self.drawer.open;
                self.drawer.editing = None;
                drawer::clamp_selection(self);
            }
            _ => {}
        }
    }

    /// Enqueues an outbound [`EngineEvent`] for emission by the CLI loop.
    pub fn emit_event(&mut self, event: EngineEvent) {
        self.pending_events.push(event);
    }

    /// Emits [`EngineEvent::SaveConfig`] containing all user-tunable settings.
    pub fn emit_save_config(&mut self, scope: &str) {
        let mut cfg = self.current_graph_config();
        cfg.ui.label_mode = self.label_mode;
        let payload = serde_json::json!({
            "filters": cfg.filters,
            "groups": cfg.groups,
            "physics": cfg.physics,
            "camera": cfg.camera,
            "ui": cfg.ui,
            "theme": cfg.theme,
        });
        self.pending_events.push(EngineEvent::SaveConfig {
            scope: scope.to_string(),
            config: payload,
        });
    }

    /// Applies an inbound live [`EngineCommand`] while preserving layout
    /// positions, velocities, and pin states for surviving nodes.
    pub fn apply_command(&mut self, cmd: EngineCommand) {
        self.apply_command_inner(cmd);
        self.clear_start_positions();
        self.redraw = true;
        self.refresh_edge_len();
        if let Some(view) = &mut self.path {
            view.dirty = true;
        }
        self.refresh_path();
    }

    /// Applies `cmd` (see [`Self::apply_command`]).
    fn apply_command_inner(&mut self, cmd: EngineCommand) {
        let default_reheat = self.sim.config().reheat_on_update;
        match cmd {
            EngineCommand::SetActive { id, center } => {
                for node in &mut self.graph.nodes {
                    node.active = false;
                }
                if let Some(target_id) = id.as_deref()
                    && let Some(&idx) = self.graph.id_to_index.get(target_id)
                {
                    self.graph.nodes[idx].active = true;
                    self.selected = Some(idx);
                    self.selection_spotlit = false;
                    if center {
                        self.center_on(idx);
                    }
                }
                self.recompute_visibility();
            }
            EngineCommand::ShowPath {
                from,
                changes,
                to,
                fit,
            } => {
                let anchor = if changes {
                    Some(PathAnchor::Changes)
                } else {
                    from.map(PathAnchor::Node)
                };
                self.show_path(anchor, to.as_deref(), fit);
            }
            EngineCommand::FocusNode { id, center } => {
                if let Some(&idx) = self.graph.id_to_index.get(&id) {
                    self.select_spotlit(idx);
                    if center {
                        self.center_on(idx);
                    }
                    self.recompute_visibility();
                }
            }
            EngineCommand::UpsertNodes { nodes, reheat } => {
                let ids = self.snapshot_focus_ids();
                let old_len = self.graph.nodes.len();
                let has_new_active = nodes.iter().any(|n| n.active);
                if has_new_active {
                    for node in &mut self.graph.nodes {
                        node.active = false;
                    }
                }
                for raw in nodes {
                    if raw.id.is_empty() {
                        continue;
                    }
                    let parsed = Graph::node_from_input(raw);
                    if let Some(&idx) = self.graph.id_to_index.get(&parsed.id) {
                        self.graph.nodes[idx] = parsed;
                    } else {
                        let idx = self.graph.nodes.len();
                        self.graph.id_to_index.insert(parsed.id.clone(), idx);
                        self.graph.nodes.push(parsed);
                    }
                }
                // Existing nodes keep their index; new ones are appended and
                // already indexed above, so only kinds/adjacency change.
                self.graph.rebuild_kinds();
                self.graph.rebuild_adjacency(self.ui.hub_min_degree);
                let prev: Vec<Option<usize>> = (0..self.graph.nodes.len())
                    .map(|i| (i < old_len).then_some(i))
                    .collect();
                self.sim.reconcile_mapped(
                    &self.graph,
                    &prev,
                    &mut self.rng,
                    reheat.unwrap_or(default_reheat),
                );
                self.restore_focus_ids(ids);
            }
            EngineCommand::RemoveNodes { ids, reheat } => {
                let focus_ids = self.snapshot_focus_ids();
                let remove_set: HashSet<&str> =
                    ids.iter().map(String::as_str).collect();
                let mut remap = vec![None; self.graph.nodes.len()];
                let mut prev = Vec::with_capacity(self.graph.nodes.len());
                let mut next_nodes = Vec::with_capacity(self.graph.nodes.len());
                for (old_idx, node) in self.graph.nodes.drain(..).enumerate() {
                    if remove_set.contains(node.id.as_str()) {
                        self.graph.id_to_index.remove(&node.id);
                    } else {
                        let new_idx = next_nodes.len();
                        remap[old_idx] = Some(new_idx);
                        prev.push(Some(old_idx));
                        // Shifted survivors update in place; no re-hashing
                        // or ID cloning for the whole graph.
                        if new_idx != old_idx
                            && let Some(slot) =
                                self.graph.id_to_index.get_mut(&node.id)
                        {
                            *slot = new_idx;
                        }
                        next_nodes.push(node);
                    }
                }
                let mut next_edges = Vec::with_capacity(self.graph.edges.len());
                for mut edge in self.graph.edges.drain(..) {
                    if let (Some(na), Some(nb)) = (remap[edge.a], remap[edge.b])
                        && na != nb
                    {
                        edge.a = na.min(nb);
                        edge.b = na.max(nb);
                        edge.dir_from = edge.dir_from.and_then(|d| remap[d]);
                        next_edges.push(edge);
                    }
                }
                self.graph.nodes = next_nodes;
                self.graph.edges = next_edges;
                self.graph.rebuild_kinds();
                self.graph.rebuild_adjacency(self.ui.hub_min_degree);
                self.sim.reconcile_mapped(
                    &self.graph,
                    &prev,
                    &mut self.rng,
                    reheat.unwrap_or(default_reheat),
                );
                self.restore_focus_ids(focus_ids);
            }
            EngineCommand::UpsertEdges { edges, reheat } => {
                // Existing edges are sorted by `(a, b)` (every rebuild sorts),
                // so look them up by binary search over that prefix; only
                // edges appended in this batch need a hash map.
                let sorted_len = self.graph.edges.len();
                let mut added: HashMap<(usize, usize), usize> = HashMap::new();
                let mut changed = false;
                for raw in edges {
                    let (Some(&src), Some(&dst)) = (
                        self.graph.id_to_index.get(&raw.source),
                        self.graph.id_to_index.get(&raw.target),
                    ) else {
                        continue;
                    };
                    if src == dst {
                        continue;
                    }
                    let key = (src.min(dst), src.max(dst));
                    let weight = raw
                        .weight
                        .filter(|w| w.is_finite())
                        .unwrap_or(1.0)
                        .clamp(0.1, 10.0);
                    let color = raw.color.as_deref().and_then(parse_hex_color);
                    let dir_from = raw.directed.then_some(src);
                    let found = self.graph.edges[..sorted_len]
                        .binary_search_by_key(&key, |e| (e.a, e.b))
                        .ok()
                        .or_else(|| added.get(&key).copied());
                    if let Some(idx) = found {
                        let existing = &mut self.graph.edges[idx];
                        existing.weight = weight;
                        if color.is_some() {
                            existing.color = color;
                        }
                        if raw.label.is_some() {
                            existing.label = raw.label;
                        }
                        existing.kind = raw.kind;
                        existing.directed = raw.directed;
                        existing.dir_from = dir_from;
                    } else {
                        let idx = self.graph.edges.len();
                        added.insert(key, idx);
                        self.graph.edges.push(Edge {
                            a: key.0,
                            b: key.1,
                            weight,
                            color,
                            label: raw.label,
                            kind: raw.kind,
                            directed: raw.directed,
                            dir_from,
                        });
                    }
                    changed = true;
                }
                if changed {
                    self.graph.rebuild_adjacency(self.ui.hub_min_degree);
                    self.recompute_visibility();
                    self.sim.reheat(reheat.unwrap_or(default_reheat));
                }
            }
            EngineCommand::RemoveEdges { edges, reheat } => {
                let mut remove_keys = HashSet::new();
                for raw in edges {
                    if let (Some(&src), Some(&dst)) = (
                        self.graph.id_to_index.get(&raw.source),
                        self.graph.id_to_index.get(&raw.target),
                    ) && src != dst
                    {
                        remove_keys.insert((src.min(dst), src.max(dst)));
                    }
                }
                let before = self.graph.edges.len();
                self.graph
                    .edges
                    .retain(|e| !remove_keys.contains(&(e.a, e.b)));
                if self.graph.edges.len() != before {
                    self.graph.rebuild_adjacency(self.ui.hub_min_degree);
                    self.recompute_visibility();
                    self.sim.reheat(reheat.unwrap_or(default_reheat));
                }
            }
            EngineCommand::ReplaceGraph {
                nodes,
                edges,
                initial_focus,
                reheat,
                fit,
                temperature,
            } => {
                let focus_ids = self.snapshot_focus_ids();
                let mut config = self.current_graph_config();
                config.ui = self.ui.clone();
                let (new_graph, _) = Graph::from_input(GraphInput {
                    nodes,
                    edges,
                    config,
                    initial_focus,
                    temperature,
                });
                self.sim.reconcile(
                    &self.graph,
                    &new_graph,
                    &mut self.rng,
                    reheat.unwrap_or(default_reheat),
                );
                if let Some(temperature) = temperature {
                    self.sim.set_temperature(temperature);
                    self.layout_changed = false;
                }
                self.graph = new_graph;
                self.restore_focus_ids(focus_ids);
                if fit {
                    self.fit();
                }
            }
            EngineCommand::UpdateConfig { config } => {
                if let Ok(mut current) =
                    serde_json::to_value(self.current_graph_config())
                {
                    merge_json(&mut current, config);
                    if let Ok(updated) =
                        serde_json::from_value::<GraphConfig>(current)
                    {
                        let old_label_mode = self.ui.label_mode;
                        self.sim.set_config(updated.physics);
                        self.camera.config = updated.camera;
                        if updated.ui.label_mode != old_label_mode {
                            self.label_mode = updated.ui.label_mode;
                        }
                        self.ui = updated.ui;
                        self.theme_config = updated.theme;
                        self.theme = Theme::from_config(&self.theme_config);
                        self.filters = updated.filters;
                        self.groups = updated.groups;
                        self.provider_meta = updated.provider;
                        self.graph.rebuild_adjacency(self.ui.hub_min_degree);
                        self.recompute_visibility();
                    }
                }
            }
            EngineCommand::Fit => self.fit(),
            EngineCommand::SetDiagnostics { counts } => {
                for node in &mut self.graph.nodes {
                    node.diagnostics =
                        counts.get(&node.id).copied().unwrap_or_default();
                }
                // `has:` filters depend on diagnostics.
                self.recompute_visibility();
            }
            EngineCommand::SetGitStatus { statuses } => {
                for node in &mut self.graph.nodes {
                    node.git_status =
                        statuses.get(&node.id).copied().unwrap_or_default();
                }
                // `has:` filters depend on git status.
                self.recompute_visibility();
            }
            EngineCommand::Quit => self.quit(),
        }
    }

    /// Captures the current [`GraphConfig`] snapshot for live config merging.
    pub fn current_graph_config(&self) -> GraphConfig {
        GraphConfig {
            physics: self.sim.config(),
            camera: self.camera.config,
            ui: self.ui.clone(),
            theme: self.theme_config.clone(),
            filters: self.filters.clone(),
            groups: self.groups.clone(),
            provider: self.provider_meta.clone(),
        }
    }

    /// Snapshots hovered, selected, and dragged node IDs before graph mutation.
    fn snapshot_focus_ids(
        &self,
    ) -> (Option<String>, Option<String>, Option<(String, bool)>) {
        let hovered = self
            .hovered
            .and_then(|i| self.graph.nodes.get(i))
            .map(|n| n.id.clone());
        let selected = self
            .selected
            .and_then(|i| self.graph.nodes.get(i))
            .map(|n| n.id.clone());
        let dragging = self.dragging.and_then(|(i, moved)| {
            self.graph.nodes.get(i).map(|n| (n.id.clone(), moved))
        });
        (hovered, selected, dragging)
    }

    /// Restores hovered, selected, dragging, and search matches after a
    /// topology rebuild.
    fn restore_focus_ids(
        &mut self,
        ids: (Option<String>, Option<String>, Option<(String, bool)>),
    ) {
        let (hovered_id, selected_id, dragging_id) = ids;
        // Edge keys are node indices, which a rebuild may shift.
        self.hovered_edge = None;
        self.press_edge = None;
        self.hovered = hovered_id
            .as_deref()
            .and_then(|id| self.graph.id_to_index.get(id).copied());
        let restored = selected_id
            .as_deref()
            .and_then(|id| self.graph.id_to_index.get(id).copied());
        if restored.is_none() {
            self.selection_spotlit = false;
        }
        self.selected = restored.or_else(|| self.graph.active_node());
        self.dragging = dragging_id.and_then(|(id, moved)| {
            self.graph
                .id_to_index
                .get(&id)
                .copied()
                .map(|idx| (idx, moved))
        });
        // Also refreshes search matches against the new graph.
        self.recompute_visibility();
    }

    /// Emits [`EngineEvent::Quit`] and marks the application for exit.
    fn quit(&mut self) {
        self.report_layout();
        self.pending_events.push(EngineEvent::Quit);
        self.should_quit = true;
    }

    /// Emits an activation event for node `idx` and closes unless
    /// [`Self::keep_open`] is set.
    fn activate_node(&mut self, idx: usize, action: NodeAction) {
        let Some(node) = self.graph.nodes.get(idx) else {
            return;
        };
        self.selected = Some(idx);
        self.push_action(EngineEvent::NodeAction {
            action,
            id: node.id.clone(),
            label: node.label.clone(),
            metadata: node.metadata.clone(),
        });
    }

    /// Activates the hovered edge when no node is hovered, otherwise the
    /// focused node.
    fn activate_focused(&mut self, action: NodeAction) {
        if self.hovered.is_none()
            && let Some(edge) = self.hovered_edge
        {
            self.activate_edge(edge, action);
        } else if let Some(idx) = self.focus_node() {
            self.activate_node(idx, action);
        }
    }

    /// Emits [`EngineEvent::EdgeAction`] for edge `(a, b)`, oriented
    /// source -> target when the edge is directed, and closes unless
    /// [`Self::keep_open`] is set.
    fn activate_edge(&mut self, (a, b): (usize, usize), action: NodeAction) {
        let key = (a.min(b), a.max(b));
        let Ok(pos) =
            self.graph.edges.binary_search_by_key(&key, |e| (e.a, e.b))
        else {
            return;
        };
        let edge = &self.graph.edges[pos];
        let directed = edge.directed && edge.dir_from.is_some();
        let (src, dst) = match edge.dir_from {
            Some(from) if directed => {
                (from, if from == edge.a { edge.b } else { edge.a })
            }
            _ => (edge.a, edge.b),
        };
        let (Some(s), Some(t)) =
            (self.graph.nodes.get(src), self.graph.nodes.get(dst))
        else {
            return;
        };
        self.push_action(EngineEvent::EdgeAction {
            action,
            source: s.id.clone(),
            target: t.id.clone(),
            kind: edge.kind.clone(),
            directed,
            source_metadata: s.metadata.clone(),
            target_metadata: t.metadata.clone(),
        });
    }

    /// Clears active search query, match list, and cursor.
    fn clear_search(&mut self) {
        self.query.clear();
        self.search_matches.clear();
        self.search_cursor = 0;
    }

    /// Recomputes search matches for [`Self::query`] and focuses the top match.
    fn update_search(&mut self) {
        self.search_matches = search_nodes(&self.graph, &self.query)
            .into_iter()
            .filter(|&i| self.is_visible(i))
            .collect();
        self.search_cursor = 0;
        if let Some(&idx) = self.search_matches.first() {
            self.select_spotlit(idx);
            self.center_on(idx);
        }
    }

    /// Cycles [`Self::search_cursor`] forward or backward through
    /// [`Self::search_matches`], selecting and centering on the match.
    fn cycle_search(&mut self, forward: bool) {
        let len = self.search_matches.len();
        if len == 0 {
            return;
        }
        self.search_cursor = if forward {
            (self.search_cursor + 1) % len
        } else if self.search_cursor == 0 {
            len - 1
        } else {
            self.search_cursor - 1
        };
        let idx = self.search_matches[self.search_cursor];
        self.select_spotlit(idx);
        self.center_on(idx);
    }

    /// Cycles [`Self::selected`] through visible nodes ordered by descending
    /// degree (breaking ties by ascending index) and centers the camera.
    fn cycle_by_degree(&mut self, forward: bool) {
        let mut order: Vec<usize> = (0..self.graph.nodes.len())
            .filter(|&i| self.is_visible(i))
            .collect();
        let len = order.len();
        if len == 0 {
            return;
        }
        order.sort_by(|&a, &b| {
            self.graph.nodes[b]
                .degree
                .cmp(&self.graph.nodes[a].degree)
                .then_with(|| a.cmp(&b))
        });

        let next_pos = match self
            .selected
            .and_then(|cur| order.iter().position(|&idx| idx == cur))
        {
            Some(pos) if forward => (pos + 1) % len,
            Some(pos) => {
                if pos == 0 {
                    len - 1
                } else {
                    pos - 1
                }
            }
            None if forward => 0,
            None => len - 1,
        };

        let next = order[next_pos];
        self.select_spotlit(next);
        self.center_on(next);
        if self.filters.local_graph {
            self.recompute_visibility();
        }
    }

    /// Centers the camera on node `idx`'s current simulation coordinates.
    fn center_on(&mut self, idx: usize) {
        self.pan_target = None;
        let (wx, wy) = self.sim.pos(idx);
        self.camera.x = wx;
        self.camera.y = wy;
    }
}

#[cfg(test)]
/// Unit tests for [`App`] interaction, camera, search, and configuration.
mod tests {
    use super::*;
    use crossterm::event::KeyEventState;
    use serde_json::json;

    /// Builds a deterministic [`App`] from a JSON [`GraphInput`] value.
    fn app_from_json(value: serde_json::Value, keep_open: bool) -> App {
        let input: GraphInput =
            serde_json::from_value(value).expect("valid graph input json");
        let mut app = App::new(input, keep_open);
        app.set_canvas_area(Rect::new(0, 0, 80, 24));
        app
    }

    /// Constructs a press [`KeyEvent`] with no extra modifiers.
    fn key_press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Verifies that everything stays in view while a new layout spreads
    /// out, and that moving the view or grabbing a node stops that.
    #[test]
    fn fit_follows_the_layout_until_the_view_is_moved() {
        let open = || {
            let nodes: Vec<_> = (0..40)
                .map(|i| {
                    serde_json::json!({ "id": format!("n{i}"),
                        "x": i % 7, "y": i / 7 })
                })
                .collect();
            let edges: Vec<_> = (1..40)
                .map(|i| {
                    serde_json::json!({ "source": format!("n{i}"),
                        "target": format!("n{}", i / 3) })
                })
                .collect();
            let input = serde_json::json!({ "nodes": nodes, "edges": edges,
                "config": { "physics": { "pre_settle_steps": 0 } } });
            let mut app =
                App::new(serde_json::from_value(input).unwrap(), true);
            app.set_canvas_area(Rect::new(0, 0, 80, 30));
            app
        };
        let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let all_in_view = |app: &App| {
            let ([x0, x1], [y0, y1]) =
                app.camera.viewport_bounds(app.canvas_area);
            (0..app.graph.nodes.len()).all(|i| {
                let (x, y) = app.sim.pos(i);
                (x0..=x1).contains(&f64::from(x))
                    && (y0..=y1).contains(&f64::from(y))
            })
        };

        let mut app = open();
        let opened = app.view();
        while app.physics_active() {
            app.tick();
            assert!(all_in_view(&app));
        }
        assert_ne!(app.view(), opened, "the layout did spread");
        assert!(app.following.is_none(), "done once settled");
        let settled = app.view();
        app.handle_event(key(KeyCode::Char('r')));
        app.tick();
        assert_eq!(app.view(), settled, "later movement leaves the view");

        for code in [KeyCode::Char('l'), KeyCode::Char('+')] {
            let mut app = open();
            app.tick();
            app.handle_event(key(code));
            let moved = app.view();
            app.tick();
            app.tick();
            assert_eq!(app.view(), moved, "{code:?} takes over");
        }

        let mut app = open();
        app.tick();
        app.dragging = Some((0, app.sim.is_pinned(0)));
        app.tick();
        app.dragging = None;
        let dropped = app.view();
        app.tick();
        assert_eq!(app.view(), dropped, "grabbing a node takes over");
    }

    /// Verifies `P` anchors a path at the focused node, follows hover and
    /// new selections, keeps its target when hover leaves, recomputes on
    /// direction changes and hidden nodes, and clears with `P` or `Esc`.
    #[test]
    fn path_view_follows_hover_and_selection() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a" }, { "id": "b" }, { "id": "c" }, { "id": "d" }
                ],
                "edges": [
                    { "source": "a", "target": "b", "directed": true },
                    { "source": "b", "target": "c", "directed": true },
                    { "source": "d", "target": "c", "directed": true }
                ]
            }),
            true,
        );
        let ids = |app: &App| -> Option<Vec<String>> {
            let path = app.path.as_ref()?.path.as_ref()?;
            Some(
                path.nodes
                    .iter()
                    .map(|&i| app.graph.nodes[i].id.clone())
                    .collect(),
            )
        };
        app.hovered = Some(0);
        app.handle_key(key_press(KeyCode::Char('P')));
        assert!(app.path.is_some() && ids(&app).is_none());

        app.hovered = Some(2);
        app.refresh_path();
        assert_eq!(ids(&app).expect("a reaches c"), ["a", "b", "c"]);
        app.hovered = None;
        app.refresh_path();
        assert!(ids(&app).is_some(), "target sticks after hover leaves");

        // A new selection retargets: a -> d needs to go against c <- d.
        app.selected = Some(3);
        app.refresh_path();
        let view = app.path.as_ref().expect("view");
        let path = view.path.as_ref().expect("auto falls back");
        assert!(path.ignored_direction);
        app.ui.path_direction = PathDirection::Directed;
        app.handle_key(key_press(KeyCode::Char('x')));
        assert!(app.path.as_ref().expect("view").path.is_none());

        app.ui.path_direction = PathDirection::Any;
        app.filters.query = "-b".into();
        app.recompute_visibility();
        assert!(ids(&app).is_none(), "hidden b disconnects a");

        app.handle_key(key_press(KeyCode::Esc));
        assert!(app.path.is_none());
        assert!(!app.should_quit, "Esc clears the path before quitting");
        app.hovered = Some(1);
        app.handle_key(key_press(KeyCode::Char('P')));
        app.handle_key(key_press(KeyCode::Char('P')));
        assert!(app.path.is_none());
    }

    /// Verifies `Q` sends the shown path with per-hop edge kinds and
    /// directions, serialized as a `path_action` event, and does nothing
    /// without a path.
    #[test]
    fn path_action_emits_hops_in_walk_order() {
        let graph = json!({
            "nodes": [
                { "id": "a", "label": "A", "metadata": { "path": "/r/a" } },
                { "id": "b", "label": "B" },
                { "id": "c", "label": "C", "metadata": { "line": 3 } }
            ],
            "edges": [
                { "source": "a", "target": "b", "directed": true,
                  "kind": "import" },
                { "source": "c", "target": "b", "directed": true }
            ]
        });
        let mut app = app_from_json(graph.clone(), true);
        app.handle_key(key_press(KeyCode::Char('Q')));
        assert!(app.take_events().is_empty(), "no path, no event");

        app.hovered = Some(0);
        app.handle_key(key_press(KeyCode::Char('P')));
        app.hovered = Some(2);
        app.refresh_path();
        app.handle_key(key_press(KeyCode::Char('Q')));
        let events = app.take_events();
        assert_eq!(events.len(), 1);
        let value = serde_json::to_value(&events[0]).expect("serializes");
        assert_eq!(
            value,
            json!({
                "event": "path_action",
                "nodes": [
                    { "id": "a", "label": "A", "metadata": { "path": "/r/a" } },
                    { "id": "b", "label": "B", "metadata": null },
                    { "id": "c", "label": "C", "metadata": { "line": 3 } }
                ],
                "hops": [
                    { "kind": "import", "direction": "forward" },
                    { "kind": null, "direction": "backward" }
                ]
            })
        );
        assert!(!app.should_quit, "kept open");

        let mut once = app_from_json(graph, false);
        once.hovered = Some(0);
        once.handle_key(key_press(KeyCode::Char('P')));
        once.hovered = Some(1);
        once.refresh_path();
        once.handle_key(key_press(KeyCode::Char('Q')));
        assert!(once.should_quit, "a one-shot viewer exits after Q");
    }

    /// Verifies the `show_path` command anchors and targets by ID (ignoring
    /// a stale hover), fits the camera to the path, waits for a target
    /// without `to`, and clears on a missing or unknown `from`.
    #[test]
    fn show_path_command_sets_and_clears_the_view() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a" }, { "id": "b" }, { "id": "c" }, { "id": "d" }
                ],
                "edges": [
                    { "source": "a", "target": "b" },
                    { "source": "b", "target": "c" },
                    { "source": "c", "target": "d" }
                ]
            }),
            true,
        );
        // Fixed positions: a, b, c close together, d far away, so fitting
        // the a-b path must zoom in relative to fitting everything.
        for (i, x) in [0.0, 4.0, 8.0, 400.0].into_iter().enumerate() {
            app.sim.set_pos(i, (x, 0.0));
        }
        app.fit();
        let fit_all = app.camera.scale;
        let cmd = |raw: &str| -> EngineCommand {
            serde_json::from_str(raw).expect("valid command")
        };
        let ids = |app: &App| -> Option<Vec<String>> {
            let path = app.path.as_ref()?.path.as_ref()?;
            Some(
                path.nodes
                    .iter()
                    .map(|&i| app.graph.nodes[i].id.clone())
                    .collect(),
            )
        };

        app.hovered = Some(3);
        app.apply_command(cmd(r#"{"cmd":"show_path","from":"a","to":"b"}"#));
        assert_eq!(ids(&app).expect("path"), ["a", "b"]);
        assert!(app.hovered.is_none(), "stale hover cleared");
        assert!(app.camera.scale < fit_all, "zoomed onto the short path");

        let before = (app.camera.x, app.camera.y, app.camera.scale);
        app.apply_command(cmd(
            r#"{"cmd":"show_path","from":"d","to":"a","fit":false}"#,
        ));
        assert_eq!(ids(&app).expect("path"), ["d", "c", "b", "a"]);
        assert_eq!((app.camera.x, app.camera.y, app.camera.scale), before);

        app.apply_command(cmd(r#"{"cmd":"show_path","from":"b"}"#));
        let view = app.path.as_ref().expect("anchored");
        assert!(view.to.is_none() && view.path.is_none());
        app.hovered = Some(3);
        app.refresh_path();
        assert_eq!(ids(&app).expect("hover targets"), ["b", "c", "d"]);

        app.apply_command(cmd(r#"{"cmd":"show_path","from":"zzz","to":"a"}"#));
        assert!(app.path.is_none(), "unknown anchor clears");
        app.apply_command(cmd(r#"{"cmd":"show_path","from":"a","to":"d"}"#));
        app.apply_command(cmd(r#"{"cmd":"show_path"}"#));
        assert!(app.path.is_none(), "no anchor clears");
    }

    /// Verifies frames are requested for input, commands, and animation
    /// (including its last step), but not while idle or for pointer moves
    /// that change nothing.
    #[test]
    fn redraws_only_when_something_changed() {
        let mut app = app_from_json(
            json!({
                "nodes": [{ "id": "a" }, { "id": "b" }],
                "edges": [{ "source": "a", "target": "b" }],
                "config": { "physics": { "pre_settle_steps": 0 } }
            }),
            true,
        );
        app.fit();
        assert!(app.take_redraw(), "first frame");
        let mut frames = 0;
        while app.is_animating() {
            app.tick();
            assert!(app.take_redraw(), "every animated frame");
            frames += 1;
            assert!(frames < 10_000, "settles");
        }
        assert!(frames > 1);
        app.tick();
        assert!(!app.take_redraw(), "idle once settled");

        let moved = |c, r| Event::Mouse(mouse_ev(MouseEventKind::Moved, c, r));
        app.fit();
        let (x, y) = app.sim.pos(0);
        let on_node = (0..80)
            .flat_map(|c| (0..24).map(move |r| (c, r)))
            .find(|&(c, r)| app.node_at(c, r) == Some(0))
            .unwrap_or_else(|| panic!("node visible at {x},{y}"));
        app.handle_event(moved(0, 0));
        app.take_redraw();
        app.handle_event(moved(1, 0));
        assert!(!app.take_redraw(), "nothing hovered before or after");
        app.handle_event(moved(on_node.0, on_node.1));
        assert!(app.take_redraw(), "hover starts");
        app.handle_event(moved(0, 0));
        assert!(app.take_redraw(), "hover ends");

        app.handle_event(Event::Resize(80, 24));
        assert!(app.take_redraw(), "resize");
        app.handle_event(Event::Key(key_press(KeyCode::Char('g'))));
        assert!(app.take_redraw(), "key");
        app.apply_command(EngineCommand::FocusNode {
            id: "a".to_string(),
            center: false,
        });
        assert!(app.take_redraw(), "command");
        app.tick();
        assert!(!app.take_redraw(), "idle again");
    }

    /// Runs the simulation to rest and returns the layout reported.
    fn settle(app: &mut App) -> Vec<EngineEvent> {
        for _ in 0..5_000 {
            app.tick();
            if !app.is_animating() {
                return app.take_events();
            }
        }
        panic!("never settled");
    }

    /// Verifies layouts are reported once when they settle, after pins and
    /// on early exits, but not when unchanged, restored, or turned off.
    #[test]
    fn layout_is_reported_when_it_settles() {
        let graph = json!({
            "nodes": [{ "id": "a" }, { "id": "b" }, { "id": "c" }],
            "edges": [{ "source": "a", "target": "b" }],
        });
        let mut app = app_from_json(graph.clone(), true);
        let events = settle(&mut app);
        let [
            EngineEvent::Layout {
                positions,
                pinned,
                temperature,
            },
        ] = events.as_slice()
        else {
            panic!("one layout expected: {events:?}");
        };
        assert_eq!(positions.len(), 3);
        let (x, y) = positions["b"];
        let (bx, by) = app.sim.pos(app.graph.id_to_index["b"]);
        assert!((x - bx).abs() < 0.01 && (y - by).abs() < 0.01);
        assert!(pinned.is_empty());
        assert!(*temperature < app.sim.config().settled_threshold);

        app.tick();
        assert!(app.take_events().is_empty(), "nothing moved since");
        app.hovered = Some(0);
        app.handle_key(key_press(KeyCode::Char('p')));
        let events = settle(&mut app);
        assert!(matches!(
            events.as_slice(),
            [EngineEvent::Layout { pinned, .. }] if pinned == &["a"]
        ));

        // Leaving mid-way reports first, with the heat left to continue.
        app.handle_key(key_press(KeyCode::Char('R')));
        app.sim.reheat(1.0);
        app.tick();
        app.handle_key(key_press(KeyCode::Char('q')));
        let events = app.take_events();
        assert!(matches!(
            events.as_slice(),
            [EngineEvent::Layout { temperature, .. }, EngineEvent::Quit]
                if *temperature > app.sim.config().settled_threshold
        ));

        let mut off = graph.clone();
        off["config"] = json!({ "ui": { "remember_layout": false } });
        assert!(settle(&mut app_from_json(off, true)).is_empty());
    }

    /// Verifies a restored layout opens exactly as saved and at rest, with
    /// pins, puts unknown nodes near their neighbors, and does not pull
    /// nodes back on later updates.
    #[test]
    fn restored_layouts_open_as_saved() {
        let nodes = json!([
            { "id": "a", "x": 10.0, "y": -4.0, "pinned": true },
            { "id": "b", "x": 30.5, "y": 8.0 },
            { "id": "c", "x": -20.0, "y": 6.0 },
        ]);
        let edges = json!([{ "source": "a", "target": "b" }]);
        let saved = [(10.0, -4.0), (30.5, 8.0), (-20.0, 6.0)];
        let mut opened = app_from_json(
            json!({ "nodes": nodes, "edges": edges, "temperature": 0.0 }),
            true,
        );
        // The same through an empty viewer filled in later, as with
        // asynchronous scans; it is still hot from starting up.
        let mut filled = app_from_json(json!({ "nodes": [] }), true);
        filled.sim.reheat(1.0);
        filled.apply_command(
            serde_json::from_value(json!({
                "cmd": "replace_graph", "nodes": nodes, "edges": edges,
                "temperature": 0.0, "fit": true
            }))
            .expect("command"),
        );
        for app in [&mut opened, &mut filled] {
            for _ in 0..5 {
                app.tick();
            }
            assert_eq!(app.sim.positions(), saved);
            assert!(app.sim.is_pinned(0) && !app.sim.is_pinned(1));
            assert!(app.take_events().is_empty(), "nothing new to save");
        }

        // Moved by hand, then the host sends an unrelated update.
        let app = &mut opened;
        app.sim.set_pos(1, (50.0, 50.0));
        app.apply_command(
            serde_json::from_value(json!({
                "cmd": "upsert_nodes", "nodes": [{ "id": "d" }], "reheat": 0.0
            }))
            .expect("command"),
        );
        assert_eq!(app.sim.pos(1), (50.0, 50.0));

        let app = app_from_json(
            json!({
                "nodes": [
                    { "id": "new" }, { "id": "far" },
                    { "id": "a", "x": 500.0, "y": 500.0 },
                    { "id": "b", "x": 520.0, "y": 500.0 }
                ],
                "edges": [
                    { "source": "new", "target": "a" },
                    { "source": "new", "target": "b" }
                ],
                "temperature": 0.0
            }),
            true,
        );
        let (x, y) = app.sim.pos(0);
        assert!((x - 510.0).abs() < 10.0 && (y - 500.0).abs() < 10.0);
        let (x, y) = app.sim.pos(1);
        assert!((x - 510.0).hypot(y - 500.0) < 60.0, "beside the rest");
    }

    /// Verifies the impact view follows git status and hover, starts from
    /// the nearest change, swaps with the path view, and fits once its path
    /// appears even when the graph loads after the request.
    #[test]
    fn impact_view_starts_at_the_nearest_change() {
        // app -> lib -> util, and other -> util.
        let nodes = json!([
            { "id": "app", "x": 20.0, "y": 0.0 },
            { "id": "lib", "x": 10.0, "y": 0.0 },
            { "id": "util", "x": 0.0, "y": 0.0 },
            { "id": "other", "x": 0.0, "y": 30.0 },
            { "id": "alone", "x": 400.0, "y": 0.0, "active": true }
        ]);
        let edges = json!([
            { "source": "app", "target": "lib", "directed": true },
            { "source": "lib", "target": "util", "directed": true },
            { "source": "other", "target": "util", "directed": true }
        ]);
        let cmd = |raw: serde_json::Value| -> EngineCommand {
            serde_json::from_value(raw).expect("valid command")
        };
        let ids = |app: &App| -> Vec<String> {
            let path = app.path.as_ref().and_then(|v| v.path.as_ref());
            path.map_or_else(Vec::new, |p| {
                p.nodes
                    .iter()
                    .map(|&i| app.graph.nodes[i].id.clone())
                    .collect()
            })
        };
        let changed = |ids: &[&str]| {
            let statuses: serde_json::Map<_, _> = ids
                .iter()
                .map(|id| (id.to_string(), json!({ "modified": true })))
                .collect();
            cmd(json!({ "cmd": "set_git_status", "statuses": statuses }))
        };

        let mut app = app_from_json(json!({ "nodes": [] }), true);
        app.apply_command(cmd(
            json!({ "cmd": "show_path", "changes": true, "to": "app" }),
        ));
        app.apply_command(cmd(
            json!({ "cmd": "replace_graph", "nodes": nodes, "edges": edges,
                    "fit": true, "temperature": 0.0 }),
        ));
        let view = app.path.as_ref().expect("waits for the graph");
        assert!(view.changed.is_empty() && view.path.is_none());
        let wide = app.camera.scale;
        app.apply_command(changed(&["util"]));
        assert_eq!(ids(&app), ["util", "lib", "app"]);
        let hops = &app.path.as_ref().unwrap().path.as_ref().unwrap().hops;
        assert_eq!(hops, &[crate::data::Hop::Backward; 2]);
        assert!(app.camera.scale < wide, "fits once found");

        app.apply_command(changed(&["util", "lib"]));
        assert_eq!(ids(&app), ["lib", "app"], "nearest change");
        app.hovered = Some(3);
        app.refresh_path();
        assert_eq!(ids(&app), ["util", "other"]);
        app.hovered = Some(1);
        app.refresh_path();
        assert_eq!(ids(&app), ["lib"], "changed itself");
        app.apply_command(changed(&["app"]));
        assert!(ids(&app).is_empty(), "what a change uses is not affected");
        app.apply_command(changed(&["util", "lib"]));
        app.hovered = Some(4);
        app.refresh_path();
        assert!(ids(&app).is_empty(), "unaffected");

        app.handle_key(key_press(KeyCode::Char('P')));
        let view = app.path.as_ref().expect("swapped to a path from `alone`");
        assert!(!view.is_impact() && view.from == Some(4));
        app.hovered = Some(0);
        app.handle_key(key_press(KeyCode::Char('I')));
        assert_eq!(ids(&app), ["lib", "app"], "swapped back, to the hovered");
        app.handle_key(key_press(KeyCode::Char('I')));
        assert!(app.path.is_none());

        // Files changed against a base branch are tagged, not modified.
        app.apply_command(changed(&[]));
        app.apply_command(cmd(json!({
            "cmd": "upsert_nodes",
            "nodes": [{ "id": "other", "tags": ["git:changed"] }]
        })));
        app.hovered = Some(3);
        app.handle_key(key_press(KeyCode::Char('I')));
        assert_eq!(ids(&app), ["other"]);
    }

    /// Constructs a [`MouseEvent`] with empty modifiers.
    fn mouse_ev(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// Maps world `(wx, wy)` back to the terminal cell center nearest to it
    /// inside `area` for hit-testing in tests.
    fn world_to_cell(app: &App, wx: f32, wy: f32) -> (u16, u16) {
        let area = app.canvas_area;
        let dx = (wx - app.camera.x) / app.camera.scale;
        let dy = (app.camera.y - wy)
            / (app.camera.scale * app.camera.aspect_ratio());
        let col = (f32::from(area.x) + f32::from(area.width) / 2.0 + dx - 0.5)
            .round()
            .clamp(
                f32::from(area.x),
                f32::from(area.x + area.width.saturating_sub(1)),
            ) as u16;
        let row = (f32::from(area.y) + f32::from(area.height) / 2.0 + dy - 0.5)
            .round()
            .clamp(
                f32::from(area.y),
                f32::from(area.y + area.height.saturating_sub(1)),
            ) as u16;
        (col, row)
    }

    /// Verifies edge flow keeps frames animating only for its configured scope
    /// without driving physics steps.
    #[test]
    fn edge_flow_animates_without_stepping_physics() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "x": 0.0, "y": 0.0, "pinned": true },
                    { "id": "b", "x": 10.0, "y": 0.0, "pinned": true },
                    { "id": "c", "x": 0.0, "y": 10.0, "pinned": true }
                ],
                "edges": [
                    { "source": "a", "target": "b", "directed": true },
                    { "source": "a", "target": "c" }
                ]
            }),
            false,
        );
        for _ in 0..2000 {
            if app.sim.is_settled() {
                break;
            }
            app.tick();
        }
        assert!(!app.physics_active());
        assert!(!app.is_animating());

        app.ui.edge_flow = EdgeFlow::All;
        assert!(app.is_animating());
        let idle_ms = app.frame_interval().as_millis();
        assert!(idle_ms >= u128::from(1000 / FLOW_MAX_FPS));
        let temp = app.sim.temperature();
        app.tick();
        assert_eq!(app.sim.temperature(), temp, "flow must not step physics");

        app.ui.edge_flow = EdgeFlow::Focus;
        assert!(!app.is_animating(), "no focus means nothing to animate");
        app.selected = Some(2);
        assert!(!app.is_animating(), "c has no directed edges");
        app.selected = Some(0);
        assert!(app.is_animating());
    }

    /// Verifies incremental node/edge updates keep the ID index, adjacency,
    /// and surviving positions consistent without full rebuilds.
    #[test]
    fn incremental_updates_keep_index_and_layout_consistent() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "x": 0.0, "y": 0.0 },
                    { "id": "b", "x": 5.0, "y": 0.0 },
                    { "id": "c", "x": 10.0, "y": 0.0 },
                    { "id": "d", "x": 15.0, "y": 0.0 }
                ],
                "edges": [
                    { "source": "a", "target": "b" },
                    { "source": "c", "target": "d" }
                ],
                "config": { "physics": { "pre_settle_steps": 0 } }
            }),
            true,
        );
        let pos_of =
            |app: &App, id: &str| app.sim.pos(app.graph.id_to_index[id]);
        let (c_pos, d_pos) = (pos_of(&app, "c"), pos_of(&app, "d"));

        app.apply_command(EngineCommand::RemoveNodes {
            ids: vec!["b".to_string()],
            reheat: None,
        });
        assert_eq!(app.graph.nodes.len(), 3);
        for (idx, node) in app.graph.nodes.iter().enumerate() {
            assert_eq!(app.graph.id_to_index[&node.id], idx);
        }
        assert!(!app.graph.id_to_index.contains_key("b"));
        assert_eq!(pos_of(&app, "c"), c_pos, "shifted node keeps position");
        assert_eq!(pos_of(&app, "d"), d_pos);
        assert_eq!(app.graph.nodes[0].degree, 0, "a lost its only edge");

        // Batch repeats a new edge and updates an existing one.
        let edge = |s: &str, t: &str, w: f32| crate::data::EdgeInput {
            source: s.to_string(),
            target: t.to_string(),
            weight: Some(w),
            ..crate::data::EdgeInput::default()
        };
        app.apply_command(EngineCommand::UpsertEdges {
            edges: vec![
                edge("a", "c", 1.0),
                edge("c", "a", 2.0),
                edge("d", "c", 3.0),
            ],
            reheat: None,
        });
        assert_eq!(app.graph.edges.len(), 2, "no duplicate edges");
        let a = app.graph.id_to_index["a"];
        let c = app.graph.id_to_index["c"];
        let d = app.graph.id_to_index["d"];
        assert!(app.graph.are_neighbors(a, c) && app.graph.are_neighbors(c, d));
        let w = |x: usize, y: usize| {
            app.graph
                .edges
                .iter()
                .find(|e| (e.a, e.b) == (x.min(y), x.max(y)))
                .map(|e| e.weight)
        };
        assert_eq!(w(a, c), Some(2.0));
        assert_eq!(w(c, d), Some(3.0));

        app.apply_command(EngineCommand::UpsertNodes {
            nodes: vec![
                serde_json::from_value(json!({ "id": "a", "label": "A" }))
                    .unwrap(),
                serde_json::from_value(json!({ "id": "e" })).unwrap(),
            ],
            reheat: None,
        });
        assert_eq!(app.graph.nodes[a].label, "A");
        assert_eq!(app.graph.id_to_index["e"], 3);
        assert_eq!(app.graph.nodes[a].degree, 1, "degrees survive upsert");
        assert_eq!(pos_of(&app, "c"), c_pos);
    }

    /// Verifies degrees, edge kinds, and component ranks against a naive
    /// recount on random graphs, and that adding then removing nodes and
    /// edges live leaves the same topology as loading the graph fresh.
    #[test]
    fn topology_matches_naive_recount_and_survives_live_updates() {
        let mut rng = Rng::seeded(21);
        let mut pick = |n: usize| rng.range(0.0, n as f32) as usize % n;
        let kinds = [Some("import"), Some(" Calls "), Some("import"), None];
        for round in 0..20 {
            let n = 2 + pick(60);
            let nodes: Vec<_> =
                (0..n).map(|i| json!({ "id": format!("n{i}") })).collect();
            let edges: Vec<_> = (0..pick(90))
                .map(|_| {
                    json!({
                        "source": format!("n{}", pick(n)),
                        "target": format!("n{}", pick(n)),
                        "directed": pick(2) == 0,
                        "kind": kinds[pick(kinds.len())],
                    })
                })
                .collect();
            let mut app =
                app_from_json(json!({ "nodes": nodes, "edges": edges }), true);
            let g = &app.graph;
            assert!(
                g.edges
                    .windows(2)
                    .all(|w| (w[0].a, w[0].b) < (w[1].a, w[1].b)),
                "round {round}: edges sorted and unique"
            );

            // Label propagation: slow but obviously correct components.
            let mut label: Vec<usize> = (0..n).collect();
            for _ in 0..n {
                for e in &g.edges {
                    let low = label[e.a].min(label[e.b]);
                    (label[e.a], label[e.b]) = (low, low);
                }
            }
            let size = |l: usize| label.iter().filter(|&&x| x == l).count();
            let mut roots: Vec<usize> =
                (0..n).filter(|&i| label[i] == i).collect();
            roots.sort_by_key(|&r| (n - size(r), r));
            assert_eq!(g.component_count, roots.len());

            for (i, node) in g.nodes.iter().enumerate() {
                let touching: Vec<&Edge> =
                    g.edges.iter().filter(|e| e.a == i || e.b == i).collect();
                let count = |skip_from_me: bool| {
                    touching
                        .iter()
                        .filter(|e| {
                            !e.directed
                                || (e.dir_from == Some(i)) != skip_from_me
                        })
                        .count()
                };
                assert_eq!(node.degree, touching.len());
                assert_eq!(node.in_degree, count(true));
                assert_eq!(node.out_degree, count(false));
                let want: std::collections::BTreeSet<String> = touching
                    .iter()
                    .filter_map(|e| e.kind.as_deref())
                    .map(|k| k.trim().to_lowercase())
                    .collect();
                let got = node.edge_kinds.iter().cloned().collect();
                assert_eq!(want, got, "round {round} node {i}");
                assert_eq!(node.edge_kinds.len(), want.len());
                let rank = roots.iter().position(|&r| r == label[i]);
                assert_eq!(Some(node.component), rank.map(|r| r + 1));
            }

            let topology = |app: &App| {
                let rows: Vec<_> = app
                    .graph
                    .nodes
                    .iter()
                    .map(|v| {
                        (
                            v.id.clone(),
                            (v.degree, v.in_degree, v.out_degree),
                            v.component,
                            v.edge_kinds.clone(),
                        )
                    })
                    .collect();
                (rows, app.graph.neighbors.clone(), app.graph.kinds.clone())
            };
            let before = topology(&app);
            for raw in [
                json!({ "cmd": "upsert_nodes", "nodes": [{ "id": "new" }] }),
                json!({ "cmd": "upsert_edges", "edges": [
                    { "source": "new", "target": "n0", "kind": "extra" },
                    { "source": "n1", "target": "new", "directed": true },
                ] }),
                json!({ "cmd": "remove_nodes", "ids": ["new"] }),
            ] {
                app.apply_command(serde_json::from_value(raw).expect("cmd"));
            }
            assert_eq!(topology(&app), before, "round {round}");
        }
    }

    /// Advances `app` one simulated 60 Hz frame of pointer easing.
    fn ease_frame(app: &mut App) {
        app.last_tick = Instant::now() - Duration::from_millis(16);
        app.tick();
    }

    /// Verifies smoothed drags and pans glide toward the cursor over frames
    /// instead of jumping whole cells, and land exactly on release.
    #[test]
    fn smoothed_drag_and_pan_ease_toward_cursor() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "x": 0.0, "y": 0.0, "pinned": true },
                    { "id": "b", "x": 40.0, "y": 0.0, "pinned": true }
                ],
                "edges": [],
                "config": {
                    "camera": {
                        "initial_x": 0.0,
                        "initial_y": 0.0,
                        "initial_scale": 1.0
                    }
                }
            }),
            true,
        );
        assert!(app.ui.drag_smoothing > 0.0);
        let start = app.sim.pos(0);
        let (col, row) = world_to_cell(&app, start.0, start.1);
        app.handle_mouse(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            col,
            row,
        ));
        app.handle_mouse(mouse_ev(
            MouseEventKind::Drag(MouseButton::Left),
            col + 6,
            row,
        ));
        assert_eq!(app.sim.pos(0), start, "no jump on the drag event itself");
        let target = app.drag_target.expect("drag target set");
        let dist = |p: (f32, f32)| (target.0 - p.0).hypot(target.1 - p.1);

        ease_frame(&mut app);
        let first = dist(app.sim.pos(0));
        assert!(first > 0.0 && first < dist(start), "partial first step");
        for _ in 0..60 {
            ease_frame(&mut app);
        }
        assert!(dist(app.sim.pos(0)) < 1e-3, "converges to the cursor");
        app.handle_mouse(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            col + 6,
            row,
        ));
        assert_eq!(app.sim.pos(0), target);

        // Background pan eases the camera and keeps animating after release.
        let (bx, by) = world_to_cell(&app, 20.0, 10.0);
        app.handle_mouse(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            bx,
            by,
        ));
        app.handle_mouse(mouse_ev(
            MouseEventKind::Drag(MouseButton::Left),
            bx + 5,
            by,
        ));
        app.handle_mouse(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            bx + 5,
            by,
        ));
        assert_eq!(app.camera.x, 0.0, "camera waits for frames");
        assert!(app.is_animating());
        for _ in 0..60 {
            ease_frame(&mut app);
        }
        assert!((app.camera.x + 5.0).abs() < 1e-4, "pan lands 5 cells over");
        assert!(app.pan_target.is_none(), "pan easing finished");
    }

    /// Verifies edges can be hovered between nodes (nodes win), clicking one
    /// emits a directed `EdgeAction`, and dragging from it pans instead.
    #[test]
    fn hovering_and_clicking_edges() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "x": -20.0, "y": 0.0, "pinned": true,
                      "metadata": { "path": "/a" } },
                    { "id": "b", "x": 20.0, "y": 0.0, "pinned": true,
                      "metadata": { "path": "/b" } }
                ],
                "edges": [
                    { "source": "b", "target": "a", "kind": "import",
                      "directed": true }
                ],
                "config": {
                    "camera": {
                        "initial_x": 0.0,
                        "initial_y": 0.0,
                        "initial_scale": 1.0
                    }
                }
            }),
            true,
        );
        let (mid_col, mid_row) = world_to_cell(&app, 0.0, 0.0);
        let key = (0, 1);
        assert_eq!(app.edge_at(mid_col, mid_row), Some(key));
        assert_eq!(app.edge_at(mid_col, mid_row + 3), None, "too far away");

        app.handle_mouse(mouse_ev(MouseEventKind::Moved, mid_col, mid_row));
        assert_eq!(app.hovered_edge, Some(key));
        let (a_col, a_row) = world_to_cell(&app, -20.0, 0.0);
        app.handle_mouse(mouse_ev(MouseEventKind::Moved, a_col, a_row));
        assert_eq!(app.hovered, Some(0));
        assert_eq!(app.hovered_edge, None, "nodes take priority");

        // Click: directed edge reports b -> a with both nodes' metadata.
        app.handle_mouse(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            mid_col,
            mid_row,
        ));
        app.handle_mouse(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            mid_col,
            mid_row,
        ));
        let events = app.take_events();
        assert!(matches!(
            events.as_slice(),
            [EngineEvent::EdgeAction { action: NodeAction::Open, source,
                target, kind: Some(kind), directed: true, source_metadata, .. }]
                if source == "b" && target == "a" && kind == "import"
                    && source_metadata["path"] == "/b"
        ));

        // Press on the edge then drag: pan, no activation.
        app.handle_mouse(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            mid_col,
            mid_row,
        ));
        app.handle_mouse(mouse_ev(
            MouseEventKind::Drag(MouseButton::Left),
            mid_col + 3,
            mid_row,
        ));
        app.handle_mouse(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            mid_col + 3,
            mid_row,
        ));
        assert!(app.take_events().is_empty());

        // Keyboard activates the hovered edge in a split.
        app.settle_pan();
        let (mid_col, mid_row) = world_to_cell(&app, 0.0, 0.0);
        app.handle_mouse(mouse_ev(MouseEventKind::Moved, mid_col, mid_row));
        app.handle_key(key_press(KeyCode::Char('v')));
        assert!(matches!(
            app.take_events().as_slice(),
            [EngineEvent::EdgeAction {
                action: NodeAction::Vsplit,
                ..
            }]
        ));

        // Zoomed far out, edges are too dense to target.
        app.camera.scale = 40.0;
        assert_eq!(app.edge_at(mid_col, mid_row), None);
    }

    /// Verifies a `has:error` filter re-applies when diagnostics change.
    #[test]
    fn has_error_filter_tracks_diagnostics() {
        let mut app = app_from_json(
            json!({
                "nodes": [{ "id": "a" }, { "id": "b" }],
                "edges": [{ "source": "a", "target": "b" }],
                "config": { "filters": { "query": "has:error" } }
            }),
            true,
        );
        assert_eq!(app.visible_count(), 0);
        let counts = |e: u32| crate::data::DiagnosticCounts {
            errors: e,
            warnings: 0,
        };
        app.apply_command(EngineCommand::SetDiagnostics {
            counts: [("b".to_string(), counts(1))].into_iter().collect(),
        });
        assert_eq!(app.visible_count(), 1);
        assert!(app.is_visible(app.graph.id_to_index["b"]));
        app.apply_command(EngineCommand::SetDiagnostics {
            counts: HashMap::new(),
        });
        assert_eq!(app.visible_count(), 0);
    }

    /// Verifies a `has:changed` filter re-applies when git status changes.
    #[test]
    fn has_changed_filter_tracks_git_status() {
        let mut app = app_from_json(
            json!({
                "nodes": [{ "id": "a" }, { "id": "b" }],
                "edges": [{ "source": "a", "target": "b" }],
                "config": { "filters": { "query": "has:changed" } }
            }),
            true,
        );
        assert_eq!(app.visible_count(), 0);
        let modified = crate::data::GitStatus {
            modified: true,
            ..Default::default()
        };
        app.apply_command(EngineCommand::SetGitStatus {
            statuses: [("a".to_string(), modified)].into_iter().collect(),
        });
        assert_eq!(app.visible_count(), 1);
        assert!(app.is_visible(app.graph.id_to_index["a"]));
        app.apply_command(EngineCommand::SetGitStatus {
            statuses: HashMap::new(),
        });
        assert_eq!(app.visible_count(), 0);
    }

    /// Verifies zoom detail follows the measured layout, not the physics
    /// rest length: a compressed graph reads as zoomed out.
    #[test]
    fn zoom_detail_uses_actual_edge_lengths() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "x": 0.0, "y": 0.0, "pinned": true },
                    { "id": "b", "x": 1.0, "y": 0.0, "pinned": true },
                    { "id": "c", "x": 2.0, "y": 0.0, "pinned": true }
                ],
                "edges": [
                    { "source": "a", "target": "b" },
                    { "source": "b", "target": "c" }
                ],
                "config": {
                    "physics": { "link_length": 9.0 },
                    "camera": {
                        "initial_x": 1.0,
                        "initial_y": 0.0,
                        "initial_scale": 1.0
                    }
                }
            }),
            true,
        );
        assert!((app.edge_len - 1.0).abs() < 1e-4, "measured, not rest");
        // 1-unit edges at 1 world unit per column: minimum detail.
        assert_eq!(app.zoom_detail(), 0.0);
        app.camera.scale = 0.2;
        assert_eq!(app.zoom_detail(), 1.0, "5 columns per edge");
    }

    /// Verifies dragging spotlights a node only until release.
    #[test]
    fn drag_spotlight_ends_on_release() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "x": 0.0, "y": 0.0, "pinned": true },
                    { "id": "b", "x": 10.0, "y": 0.0, "pinned": true }
                ],
                "edges": [{ "source": "a", "target": "b" }]
            }),
            true,
        );
        let (nx, ny) = app.sim.pos(0);
        let (col, row) = world_to_cell(&app, nx, ny);
        let (far_col, far_row) = (col.saturating_sub(15), row);
        app.handle_mouse(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            col,
            row,
        ));
        app.handle_mouse(mouse_ev(
            MouseEventKind::Drag(MouseButton::Left),
            far_col,
            far_row,
        ));
        assert_eq!(app.spotlight_node(), Some(0), "spotlit while dragging");

        // Release away from where the node now sits, then move elsewhere.
        app.handle_mouse(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            far_col,
            far_row.saturating_add(8),
        ));
        assert_eq!(app.spotlight_node(), None, "no spotlight after release");
        assert_eq!(app.selected, Some(0), "drag still selects the node");
    }

    /// Verifies left-click activates a node while left-drag moves and reheats
    /// without activating on mouse-up.
    #[test]
    fn click_activates_but_drag_moves_and_reheats() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "label": "Alpha", "x": 0.0, "y": 0.0 }
                ],
                "edges": [],
                "config": {
                    "physics": { "seed": 7, "pre_settle_steps": 120 },
                    "camera": {
                        "initial_x": 0.0,
                        "initial_y": 0.0,
                        "initial_scale": 1.0
                    }
                }
            }),
            false,
        );
        app.ui.remember_layout = false;
        let (col, row) = world_to_cell(&app, 0.0, 0.0);

        // Plain click: Down + Up on same node activates Open.
        app.handle_mouse(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            col,
            row,
        ));
        app.handle_mouse(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            col,
            row,
        ));
        assert!(app.should_quit);
        let events = app.take_events();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            EngineEvent::NodeAction {
                action: NodeAction::Open,
                ..
            }
        ));

        // Reset quit state and verify drag moves position & reheats without
        // activating on release (instant, unsmoothed drag).
        app.should_quit = false;
        app.ui.drag_smoothing = 0.0;
        let start = app.sim.pos(0);
        let (col, row) = world_to_cell(&app, start.0, start.1);
        let grab = app.camera.to_world(app.canvas_area, col, row);
        app.handle_mouse(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            col,
            row,
        ));
        let drag_col = col.saturating_add(6);
        let drag_row = row.saturating_add(2);
        app.handle_mouse(mouse_ev(
            MouseEventKind::Drag(MouseButton::Left),
            drag_col,
            drag_row,
        ));
        assert!(app.is_animating());
        assert!(
            app.sim.temperature() >= app.sim.config().reheat_on_drag - 1e-4
        );
        // The grab offset is preserved: no snap to the cell center.
        let cursor = app.camera.to_world(app.canvas_area, drag_col, drag_row);
        let expected_pos =
            (cursor.0 + start.0 - grab.0, cursor.1 + start.1 - grab.1);
        let actual_pos = app.sim.pos(0);
        assert!((actual_pos.0 - expected_pos.0).abs() < 1e-4);
        assert!((actual_pos.1 - expected_pos.1).abs() < 1e-4);

        app.handle_mouse(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            drag_col,
            drag_row,
        ));
        assert!(!app.should_quit);
        assert!(app.take_events().is_empty());
        assert!(app.dragging.is_none());
    }

    /// Verifies background drag panning and cursor-anchored scroll zooming.
    #[test]
    fn panning_and_cursor_zoom() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "label": "Alpha", "x": 100.0, "y": 100.0 }
                ],
                "edges": [],
                "config": {
                    "physics": { "seed": 1 },
                    "camera": {
                        "initial_x": 0.0,
                        "initial_y": 0.0,
                        "initial_scale": 2.0,
                        "zoom_step": 1.25
                    }
                }
            }),
            false,
        );

        // Background mouse pan (instant, unsmoothed).
        app.ui.drag_smoothing = 0.0;
        app.handle_mouse(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            10,
            10,
        ));
        assert_eq!(app.panning, Some((10, 10)));
        app.handle_mouse(mouse_ev(
            MouseEventKind::Drag(MouseButton::Left),
            14,
            12,
        ));
        assert!((app.camera.x - (-8.0)).abs() < 1e-4);
        assert!(
            (app.camera.y - (4.0 * app.camera.aspect_ratio())).abs() < 1e-4
        );
        app.handle_mouse(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            14,
            12,
        ));
        assert!(app.panning.is_none());

        // Cursor-anchored scroll zoom keeps world point under cursor steady.
        let cursor_col = 25;
        let cursor_row = 7;
        let before =
            app.camera.to_world(app.canvas_area, cursor_col, cursor_row);
        app.handle_mouse(mouse_ev(
            MouseEventKind::ScrollUp,
            cursor_col,
            cursor_row,
        ));
        let after_in =
            app.camera.to_world(app.canvas_area, cursor_col, cursor_row);
        assert!((before.0 - after_in.0).abs() < 1e-3);
        assert!((before.1 - after_in.1).abs() < 1e-3);

        let scale_after_in = app.camera.scale;
        app.handle_mouse(mouse_ev(
            MouseEventKind::ScrollDown,
            cursor_col,
            cursor_row,
        ));
        assert!(app.camera.scale > scale_after_in);
    }

    /// Verifies `/` search mode typing, cycling, backspace, and `Enter` open.
    #[test]
    fn search_mode_and_enter_activates_match() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "alpha", "label": "Alpha", "x": -10.0, "y": 5.0 },
                    { "id": "beta", "label": "Beta", "x": 15.0, "y": -8.0 }
                ],
                "edges": [],
                "config": { "physics": { "seed": 3, "pre_settle_steps": 0 } }
            }),
            false,
        );
        app.ui.remember_layout = false;

        app.handle_key(key_press(KeyCode::Char('/')));
        assert_eq!(app.mode, InputMode::Search);

        for ch in ['b', 'e', 't'] {
            app.handle_key(key_press(KeyCode::Char(ch)));
        }
        assert_eq!(app.query, "bet");
        assert_eq!(app.search_matches, vec![1]);
        assert_eq!(app.selected, Some(1));
        let pos_1 = app.sim.pos(1);
        assert!((app.camera.x - pos_1.0).abs() < 1e-4);
        assert!((app.camera.y - pos_1.1).abs() < 1e-4);

        app.handle_key(key_press(KeyCode::Backspace));
        assert_eq!(app.query, "be");
        assert_eq!(app.selected, Some(1));

        app.handle_key(key_press(KeyCode::Enter));
        assert_eq!(app.mode, InputMode::Normal);
        assert!(app.should_quit);
        let events = app.take_events();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            EngineEvent::NodeAction {
                action: NodeAction::Open,
                id,
                ..
            } if id == "beta"
        ));
    }

    /// Verifies `hjkl`, `p`, `L`, `?`, and `q` keybindings including query
    /// clearing on first `q`/`Esc` and help overlay dismissal.
    #[test]
    fn normal_mode_keys_pan_pin_labels_help_and_quit() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "label": "Alpha", "x": 0.0, "y": 0.0 }
                ],
                "edges": [],
                "initial_focus": "a",
                "config": {
                    "physics": { "seed": 5, "pre_settle_steps": 120 },
                    "camera": {
                        "initial_x": 0.0,
                        "initial_y": 0.0,
                        "initial_scale": 1.0,
                        "pan_step_cols": 5.0
                    }
                }
            }),
            false,
        );
        app.ui.remember_layout = false;

        // Release events must be ignored.
        let mut release_q = key_press(KeyCode::Char('q'));
        release_q.kind = KeyEventKind::Release;
        release_q.state = KeyEventState::NONE;
        app.handle_key(release_q);
        assert!(!app.should_quit);

        // hjkl panning.
        app.handle_key(key_press(KeyCode::Char('l')));
        assert!((app.camera.x - 5.0).abs() < 1e-4);
        app.handle_key(key_press(KeyCode::Char('h')));
        assert!(app.camera.x.abs() < 1e-4);
        app.handle_key(key_press(KeyCode::Char('k')));
        assert!((app.camera.y - 5.0 * app.camera.aspect_ratio()).abs() < 1e-4);
        app.handle_key(key_press(KeyCode::Char('j')));
        assert!(app.camera.y.abs() < 1e-4);

        // Pin toggle + reheat.
        assert!(!app.sim.is_pinned(0));
        app.handle_key(key_press(KeyCode::Char('p')));
        assert!(app.sim.is_pinned(0));
        assert!(app.sim.temperature() >= app.sim.config().reheat_on_pin - 1e-4);

        // Label mode cycle.
        assert_eq!(app.label_mode, LabelMode::Auto);
        app.handle_key(key_press(KeyCode::Char('L')));
        assert_eq!(app.label_mode, LabelMode::All);

        // Help toggle and dismissal with 'q' without quitting app.
        app.handle_key(key_press(KeyCode::Char('?')));
        assert!(app.show_help);
        app.handle_key(key_press(KeyCode::Char('q')));
        assert!(!app.show_help);
        assert!(!app.should_quit);

        // Active query cleared on first 'q', then second 'q' quits.
        app.query = "al".to_string();
        app.search_matches = vec![0];
        app.handle_key(key_press(KeyCode::Char('q')));
        assert!(app.query.is_empty());
        assert!(!app.should_quit);

        app.handle_key(key_press(KeyCode::Char('q')));
        assert!(app.should_quit);
        assert_eq!(app.take_events(), vec![EngineEvent::Quit]);
    }

    /// Verifies `keep_open = true` leaves `should_quit == false` on activation.
    #[test]
    fn keep_open_prevents_quit_on_activation() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "label": "Alpha" }
                ],
                "edges": [],
                "initial_focus": "a"
            }),
            true,
        );

        app.handle_key(key_press(KeyCode::Char('v')));
        assert!(!app.should_quit);
        let events = app.take_events();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            EngineEvent::NodeAction {
                action: NodeAction::Vsplit,
                ..
            }
        ));
    }

    /// Verifies external `UiConfig`, `CameraConfig`, and `PhysicsConfig`
    /// overrides flow into `App`, `node_radius`, `frame_interval`, and `sim`.
    #[test]
    fn external_config_overrides_are_applied() {
        let app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "label": "Alpha", "size": 2.0 },
                    { "id": "b", "label": "Beta" }
                ],
                "edges": [
                    { "source": "a", "target": "b" }
                ],
                "config": {
                    "physics": {
                        "seed": 99,
                        "pre_settle_steps": 5,
                        "steps_per_frame": 7,
                        "reheat_on_key": 0.9
                    },
                    "camera": {
                        "initial_x": 3.0,
                        "initial_y": -4.0,
                        "initial_scale": 2.5,
                        "hit_radius_cells": 4.0
                    },
                    "ui": {
                        "label_mode": "focus_only",
                        "node_base_radius": 1.0,
                        "node_degree_scale": 0.5,
                        "node_min_visual_scale": 0.5,
                        "active_fps": 50,
                        "idle_poll_ms": 250
                    }
                }
            }),
            false,
        );

        assert!(!app.needs_initial_fit);
        assert_eq!(app.label_mode, LabelMode::FocusOnly);
        assert_eq!(app.sim.config().steps_per_frame, 7);
        assert!((app.sim.config().reheat_on_key - 0.9).abs() < 1e-5);
        assert!((app.camera.x - 3.0).abs() < 1e-5);
        assert!((app.camera.y - (-4.0)).abs() < 1e-5);
        assert!((app.camera.scale - 2.5).abs() < 1e-5);

        // Radius = (1.0 + sqrt(1) * 0.5) * size * scale = 1.5 * 2.0 * 2.5 = 7.5
        assert!((app.node_radius(0) - 7.5).abs() < 1e-4);

        let interval = app.frame_interval();
        if app.is_animating() {
            assert_eq!(interval, Duration::from_millis(20));
        } else {
            assert_eq!(interval, Duration::from_millis(250));
        }
    }

    /// Verifies live `EngineCommand` mutations preserve positions, update
    /// focus, mutate topology, merge config, and toggle grid cleanly.
    #[test]
    fn live_commands_mutate_graph_smoothly() {
        let mut app = app_from_json(
            json!({
                "nodes": [
                    { "id": "a", "label": "Alpha", "x": 4.0, "y": 8.0 },
                    { "id": "b", "label": "Beta", "x": -4.0, "y": -8.0 }
                ],
                "edges": [
                    { "source": "a", "target": "b" }
                ],
                "config": {
                    "physics": { "pre_settle_steps": 0, "seed": 7 }
                }
            }),
            true,
        );

        // Toggle grid with 'g'.
        assert!(app.ui.show_grid);
        app.handle_key(key_press(KeyCode::Char('g')));
        assert!(!app.ui.show_grid);

        // SetActive marks node active and selects it.
        app.apply_command(EngineCommand::SetActive {
            id: Some("b".into()),
            center: true,
        });
        assert!(app.graph.nodes[1].active);
        assert_eq!(app.selected, Some(1));
        assert!((app.camera.x - (-4.0)).abs() < 1e-4);

        // UpsertNodes adds node `c` without moving `a` or `b`.
        app.apply_command(
            serde_json::from_value(json!({
                "cmd": "upsert_nodes",
                "nodes": [{ "id": "c", "label": "Gamma" }]
            }))
            .unwrap(),
        );
        assert_eq!(app.graph.nodes.len(), 3);
        assert_eq!(app.sim.pos(0), (4.0, 8.0));
        assert_eq!(app.sim.pos(1), (-4.0, -8.0));

        // UpsertEdges and RemoveEdges update node degrees.
        app.apply_command(
            serde_json::from_value(json!({
                "cmd": "upsert_edges",
                "edges": [{ "source": "a", "target": "c" }]
            }))
            .unwrap(),
        );
        assert_eq!(app.graph.nodes[0].degree, 2);
        assert_eq!(app.graph.nodes[2].degree, 1);

        app.apply_command(
            serde_json::from_value(json!({
                "cmd": "remove_edges",
                "edges": [{ "source": "a", "target": "c" }]
            }))
            .unwrap(),
        );
        assert_eq!(app.graph.nodes[2].degree, 0);

        // RemoveNodes drops `c` cleanly.
        app.apply_command(EngineCommand::RemoveNodes {
            ids: vec!["c".into()],
            reheat: None,
        });
        assert_eq!(app.graph.nodes.len(), 2);

        // ReplaceGraph preserves `a` position & spawns `d` near `a`.
        app.apply_command(
            serde_json::from_value(json!({
                "cmd": "replace_graph",
                "nodes": [
                    { "id": "a" },
                    { "id": "d" }
                ],
                "edges": [
                    { "source": "a", "target": "d" }
                ]
            }))
            .unwrap(),
        );
        assert_eq!(app.sim.pos(0), (4.0, 8.0));
        let (dx, dy) = (app.sim.pos(1).0 - 4.0, app.sim.pos(1).1 - 8.0);
        assert!(dx.hypot(dy) < 9.0);

        // UpdateConfig merges live UI & theme changes.
        app.apply_command(EngineCommand::UpdateConfig {
            config: json!({
                "ui": { "title": "live-title", "show_grid": true },
                "theme": { "accent": "#112233" }
            }),
        });
        assert_eq!(app.ui.title, "live-title");
        assert!(app.ui.show_grid);
        assert_eq!(
            app.theme.accent,
            ratatui::style::Color::Rgb(0x11, 0x22, 0x33),
        );

        app.apply_command(EngineCommand::Quit);
        assert!(app.should_quit);
    }

    /// Verifies `UpsertNodes`, `UpsertEdges`, and `RemoveNodes` recompute
    /// visibility bitmasks and remap directed `dir_from` indices cleanly.
    #[test]
    fn incremental_commands_refresh_visibility_and_dir_from() {
        let input: GraphInput = serde_json::from_value(json!({
            "nodes": [
                { "id": "a" },
                { "id": "b" },
                { "id": "c" }
            ],
            "edges": [
                { "source": "a", "target": "b" },
                { "source": "b", "target": "c", "directed": true }
            ],
            "config": {
                "filters": { "show_orphans": false }
            }
        }))
        .unwrap();
        let mut app = App::new(input, false);
        assert_eq!(app.visible_count(), 3);

        // Removing `a` makes `b` -> `c` keep valid `dir_from` after reindex.
        app.apply_command(EngineCommand::RemoveNodes {
            ids: vec!["a".into()],
            reheat: None,
        });
        assert_eq!(app.graph.nodes.len(), 2);
        assert_eq!(app.graph.edges[0].dir_from, Some(0));
        assert!(app.is_visible(0) && app.is_visible(1));

        // UpsertNodes adds an orphan `z` which must be hidden immediately.
        app.apply_command(
            serde_json::from_value(json!({
                "cmd": "upsert_nodes",
                "nodes": [{ "id": "z" }]
            }))
            .unwrap(),
        );
        assert_eq!(app.graph.nodes.len(), 3);
        assert!(!app.is_visible(2));

        // UpsertEdges can turn edge directedness on/off on existing pair.
        app.apply_command(
            serde_json::from_value(json!({
                "cmd": "upsert_edges",
                "edges": [{ "source": "c", "target": "b", "directed": false }]
            }))
            .unwrap(),
        );
        assert!(!app.graph.edges[0].directed);
        assert_eq!(app.graph.edges[0].dir_from, None);
    }
}
