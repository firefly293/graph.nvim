//! Core graph data structures, JSON configuration schemas, and IPC events.
//!
//! Defines input/output schemas for communicating with host editors, runtime
//! [`Graph`], [`Node`], and [`Edge`] types, recursive JSON merging, and a
//! built-in multi-cluster [`demo_graph`] for standalone previews.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use ratatui::style::Color;
use ratatui::symbols::Marker;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::theme::{ThemeConfig, parse_hex_color};

/// Controls which node labels are displayed on the canvas.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum LabelMode {
    /// Show focused/hovered/hub labels, plus all labels when zoomed in.
    #[default]
    Auto,
    /// Show labels for all visible nodes.
    All,
    /// Show labels only for the active node and its immediate neighbors.
    #[serde(alias = "focus")]
    FocusOnly,
}

impl LabelMode {
    /// Cycles to the next label visibility mode (`Auto -> All -> FocusOnly`).
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::All,
            Self::All => Self::FocusOnly,
            Self::FocusOnly => Self::Auto,
        }
    }

    /// Returns the short status-bar name for this label mode.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::All => "all",
            Self::FocusOnly => "focus",
        }
    }
}

/// Terminal sub-cell marker style used by the ratatui canvas.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CanvasMarker {
    /// 2x4 Unicode Braille dots (highest sub-cell resolution).
    #[default]
    Braille,
    /// Single dot marker per cell.
    Dot,
    /// Upper/lower half-block marker.
    HalfBlock,
    /// Full cell block marker.
    Block,
    /// Vertical bar marker.
    Bar,
}

impl CanvasMarker {
    /// Converts this configuration enum into a [`ratatui::symbols::Marker`].
    pub fn to_ratatui(self) -> Marker {
        match self {
            Self::Braille => Marker::Braille,
            Self::Dot => Marker::Dot,
            Self::HalfBlock => Marker::HalfBlock,
            Self::Block => Marker::Block,
            Self::Bar => Marker::Bar,
        }
    }

    /// Returns the `(columns, rows)` of addressable sub-cell points per
    /// terminal cell for this marker.
    pub fn sub_cells(self) -> (u16, u16) {
        match self {
            Self::Braille => (2, 4),
            Self::HalfBlock => (1, 2),
            Self::Dot | Self::Block | Self::Bar => (1, 1),
        }
    }
}

/// Visual drawing style for graph nodes on the Braille canvas.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum NodeStyle {
    /// Compact dot-exact filled disc with edges stopping short of the node,
    /// thin same-color selection rings, hollow orphans, and hollow-centered
    /// pinned nodes.
    #[default]
    Disc,
    /// Filled circular Braille orb drawn with concentric rings.
    Solid,
    /// Hollow outer circle with a single center dot.
    Ring,
}

/// Where directed-edge arrowheads are drawn along each edge.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ArrowPosition {
    /// At the target end, clear of the target node.
    #[default]
    End,
    /// At the midpoint, never occluded by nodes.
    Middle,
    /// At both the midpoint and the target end.
    Both,
}

impl ArrowPosition {
    /// Returns the `snake_case` config name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::End => "end",
            Self::Middle => "middle",
            Self::Both => "both",
        }
    }
}

/// How path finding treats directed edges.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PathDirection {
    /// Follow edge direction, falling back to ignoring it when no directed
    /// path exists.
    #[default]
    Auto,
    /// Only follow directed edges from source to target.
    Directed,
    /// Ignore edge direction.
    Any,
}

impl PathDirection {
    /// Config/drawer name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Directed => "directed",
            Self::Any => "any",
        }
    }
}

/// Which directed edges show animated flow particles.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EdgeFlow {
    /// No flow animation.
    #[default]
    Off,
    /// Only directed edges incident to the focused node.
    Focus,
    /// Every visible directed edge.
    All,
}

impl EdgeFlow {
    /// Returns the `snake_case` config name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Focus => "focus",
            Self::All => "all",
        }
    }
}

/// Placement of node labels relative to the node circle.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum LabelPosition {
    /// Centered directly underneath the node circle.
    #[default]
    Below,
    /// Placed immediately to the right of the node circle.
    Right,
}

/// Outer viewport frame border style.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BorderStyle {
    /// Hairline rounded box border with embedded header and footer chrome.
    #[default]
    Rounded,
    /// Square hairline box border with embedded header and footer chrome.
    Plain,
    /// Borderless layout with top and bottom status bars.
    None,
}

/// Tuning parameters for the force-directed physics simulation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct PhysicsConfig {
    /// Target resting length for spring edges in world units.
    pub link_length: f32,
    /// Repulsive Coulomb-like force constant between node pairs.
    pub repulsion: f32,
    /// Hooke spring stiffness pulling connected nodes toward `link_length`.
    pub spring: f32,
    /// Central gravity strength pulling disconnected components together.
    pub gravity: f32,
    /// Velocity damping multiplier applied each simulation step (`0.0..1.0`).
    pub damping: f32,
    /// Maximum node speed per simulation step in world units.
    pub max_speed: f32,
    /// Multiplicative temperature decay factor per simulation step.
    pub cooling: f32,
    /// Temperature threshold below which the simulation is considered settled.
    pub settled_threshold: f32,
    /// Number of physics integration steps executed per rendered frame.
    pub steps_per_frame: usize,
    /// Number of warm-up steps run before presenting the initial frame.
    pub pre_settle_steps: usize,
    /// Wall-clock cap in milliseconds on warm-up steps (`0` = unlimited);
    /// large graphs show their first frame quickly and keep settling live.
    pub pre_settle_budget_ms: u64,
    /// Worker threads for Barnes-Hut repulsion on large graphs (`0` = all
    /// available cores, `1` = single-threaded).
    pub threads: usize,
    /// Temperature target when a node is actively dragged.
    pub reheat_on_drag: f32,
    /// Minimum temperature maintained while dragging a node.
    pub drag_min_temperature: f32,
    /// Temperature boost applied when toggling a node's pin state.
    pub reheat_on_pin: f32,
    /// Temperature boost applied on reheat/scatter key actions.
    pub reheat_on_key: f32,
    /// Temperature boost applied after live graph mutations.
    pub reheat_on_update: f32,
    /// Number of settling steps executed immediately after scattering.
    pub scatter_settle_steps: usize,
    /// Minimum squared distance clamp to avoid singular repulsion forces.
    pub min_repulsion_dist_sq: f32,
    /// Multiplier controlling initial node placement radius.
    pub initial_spread_factor: f32,
    /// Optional deterministic PRNG seed (`None` uses wall-clock time).
    pub seed: Option<u64>,
    /// Barnes-Hut opening threshold (`0.0` forces exact all-pairs repulsion).
    pub barnes_hut_theta: f32,
    /// Minimum node count at which Barnes-Hut quadtree repulsion activates.
    pub barnes_hut_threshold: usize,
}

impl Default for PhysicsConfig {
    fn default() -> Self {
        Self {
            link_length: 9.0,
            repulsion: 120.0,
            spring: 0.08,
            gravity: 0.015,
            damping: 0.82,
            max_speed: 4.0,
            cooling: 0.992,
            settled_threshold: 0.02,
            steps_per_frame: 3,
            pre_settle_steps: 80,
            pre_settle_budget_ms: 150,
            threads: 0,
            reheat_on_drag: 0.4,
            drag_min_temperature: 0.25,
            reheat_on_pin: 0.3,
            reheat_on_key: 0.8,
            reheat_on_update: 0.35,
            scatter_settle_steps: 30,
            min_repulsion_dist_sq: 0.25,
            initial_spread_factor: 0.6,
            seed: None,
            barnes_hut_theta: 0.7,
            barnes_hut_threshold: 128,
        }
    }
}

/// Camera viewport, zoom, pan, and hit-testing configuration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraConfig {
    /// Minimum allowed zoom scale (cells per world unit).
    pub min_scale: f32,
    /// Maximum allowed zoom scale (cells per world unit).
    pub max_scale: f32,
    /// Minimum zoom scale chosen automatically by fit-to-graph.
    pub fit_min_scale: f32,
    /// Multiplicative zoom step per scroll tick or zoom keypress.
    pub zoom_step: f32,
    /// Pan distance in terminal columns per keyboard pan keypress.
    pub pan_step_cols: f32,
    /// Terminal character height-to-width aspect ratio compensation.
    pub aspect_ratio: f32,
    /// Horizontal margin in columns reserved when fitting the graph.
    pub fit_padding_cols: u16,
    /// Vertical margin in rows reserved when fitting the graph.
    pub fit_padding_rows: u16,
    /// Pointer hit-test radius in terminal cells around a node center.
    pub hit_radius_cells: f32,
    /// Optional initial camera center X coordinate in world units.
    pub initial_x: Option<f32>,
    /// Optional initial camera center Y coordinate in world units.
    pub initial_y: Option<f32>,
    /// Optional initial camera zoom scale.
    pub initial_scale: Option<f32>,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self {
            min_scale: 0.04,
            max_scale: 50.0,
            fit_min_scale: 0.2,
            zoom_step: 1.2,
            pan_step_cols: 4.0,
            aspect_ratio: 2.0,
            fit_padding_cols: 4,
            fit_padding_rows: 4,
            hit_radius_cells: 2.5,
            initial_x: None,
            initial_y: None,
            initial_scale: None,
        }
    }
}

/// User interface chrome, visual sizing, and frame-pacing configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// Title text displayed in the header bar.
    pub title: String,
    /// Icon prefix shown in the mode badge.
    pub badge_icon: String,
    /// Whether to render the top header bar.
    pub show_header: bool,
    /// Whether to render the bottom footer bar.
    pub show_footer: bool,
    /// Whether to render keybinding hints in the header/footer.
    pub show_hints: bool,
    /// Whether to display the settling indicator while physics is active.
    pub show_settling: bool,
    /// Whether to show the active [`LabelMode`] badge.
    pub show_label_mode_badge: bool,
    /// Text shown while the physics simulation is still settling.
    pub settling_text: String,
    /// Centered message shown when the graph contains no nodes.
    pub empty_message: String,
    /// Optional custom hint string overriding the default header hints.
    pub header_hints: Option<String>,
    /// Initial label visibility mode.
    pub label_mode: LabelMode,
    /// Zoom scale above which `LabelMode::Auto` reveals all node labels.
    pub label_zoom_threshold: f32,
    /// Minimum incident edge degree for a node to be treated as a hub.
    pub hub_min_degree: usize,
    /// Base node circle radius in world units.
    pub node_base_radius: f32,
    /// Extra radius scaling applied per node degree/weight.
    pub node_degree_scale: f32,
    /// Minimum visual radius scale in world units when zoomed out.
    pub node_min_visual_scale: f32,
    /// Ratio of outer ring radius used to draw pinned-node markers.
    pub pinned_ring_ratio: f32,
    /// Multiplier for vertical/horizontal label offset from node center.
    pub label_offset_scale: f32,
    /// Sub-cell canvas marker style.
    pub marker: CanvasMarker,
    /// Target frames per second while animating or interacting.
    pub active_fps: u32,
    /// Event poll timeout in milliseconds when the simulation is idle.
    pub idle_poll_ms: u64,
    /// Whether to frame the canvas with an outer border.
    pub show_border: bool,
    /// Border style used when `show_border` is true.
    pub border_style: BorderStyle,
    /// Whether to render the subtle world-space background dot grid.
    pub show_grid: bool,
    /// World-unit spacing between background grid dots.
    pub grid_spacing: f32,
    /// Node drawing style (`disc`, `solid` orb, or `ring` outline).
    pub node_style: NodeStyle,
    /// Label anchor position relative to each node.
    pub label_position: LabelPosition,
    /// Whether to display the zoom percentage badge in the footer.
    pub show_zoom_badge: bool,
    /// Outer halo radius multiplier for active nodes.
    pub active_halo_ratio: f32,
    /// Outer halo radius multiplier for the focused/hovered node.
    pub focus_halo_ratio: f32,
    /// Visual radius multiplier applied to orphan (`degree == 0`) nodes.
    pub orphan_size_scale: f32,
    /// Poll interval in milliseconds for live inbound command channels.
    pub command_poll_ms: u64,
    /// Whether to draw directional arrowheads on directed edges.
    pub show_arrows: bool,
    /// Width in columns of the collapsible right-side control drawer.
    pub drawer_width: u16,
    /// Whether to skip overlapping screen-space node labels by priority.
    pub label_decollide: bool,
    /// Blank rows kept above/below each label (and twice as many columns
    /// beside it) when de-colliding (`0..=4`).
    pub label_spacing: u16,
    /// Maximum fraction of the canvas labels may cover, also enforced per
    /// region so no area is buried in text (`>= 1.0` = unlimited).
    pub label_density: f32,
    /// Smoothing for mouse drags and pans (`0.0..=0.95`): the fraction of the
    /// remaining distance left after each 60 Hz frame. Terminals report the
    /// mouse in whole cells, so easing lets nodes and the view glide through
    /// sub-cell positions. `0` moves instantly (cell-by-cell).
    pub drag_smoothing: f32,
    /// Where arrowheads are drawn along directed edges.
    pub arrow_position: ArrowPosition,
    /// Arrowhead size multiplier (`0.5..=3.0`).
    pub arrow_size: f32,
    /// Color the focused node's outgoing and incoming directed edges with
    /// `theme.edge_out` / `theme.edge_in`.
    pub edge_direction_colors: bool,
    /// Fade directed edges from dim at the source to bright at the target.
    pub edge_taper: bool,
    /// Which directed edges show animated flow particles.
    pub edge_flow: EdgeFlow,
    /// Flow particle speed in terminal columns per second.
    pub flow_speed: f32,
    /// Show host diagnostics as error/warning rings and footer counts.
    pub show_diagnostics: bool,
    /// Show host git status badges beside nodes and in the footer.
    pub show_git_status: bool,
    /// Show autocomplete suggestions and live match counts while editing
    /// drawer queries.
    pub query_hints: bool,
    /// Threads painting large edge layers (`0` = all available cores,
    /// `1` = single-threaded).
    pub render_threads: usize,
    /// How `P` path finding treats directed edges.
    pub path_direction: PathDirection,
    /// Report settled layouts to the host so it can restore them.
    pub remember_layout: bool,
    /// Zoom level of detail: when zoomed out, shrink `disc` nodes toward dots
    /// and fade resting edges so dense graphs stay legible.
    pub lod: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            title: "graph.nvim".to_string(),
            badge_icon: "\u{25c8}".to_string(),
            show_header: true,
            show_footer: true,
            show_hints: true,
            show_settling: true,
            show_label_mode_badge: true,
            settling_text: "settling...".to_string(),
            empty_message: "no nodes to graph".to_string(),
            header_hints: None,
            label_mode: LabelMode::Auto,
            label_zoom_threshold: 0.45,
            hub_min_degree: 4,
            node_base_radius: 0.6,
            node_degree_scale: 0.45,
            node_min_visual_scale: 0.35,
            pinned_ring_ratio: 0.55,
            label_offset_scale: 1.0,
            marker: CanvasMarker::Braille,
            active_fps: 60,
            idle_poll_ms: 100,
            show_border: true,
            border_style: BorderStyle::Rounded,
            show_grid: true,
            grid_spacing: 16.0,
            node_style: NodeStyle::Disc,
            label_position: LabelPosition::Below,
            show_zoom_badge: true,
            active_halo_ratio: 1.45,
            focus_halo_ratio: 1.38,
            orphan_size_scale: 0.78,
            command_poll_ms: 25,
            show_arrows: false,
            drawer_width: 34,
            label_decollide: true,
            label_spacing: 1,
            label_density: 0.08,
            drag_smoothing: 0.55,
            arrow_position: ArrowPosition::End,
            arrow_size: 1.0,
            edge_direction_colors: false,
            edge_taper: false,
            edge_flow: EdgeFlow::Off,
            flow_speed: 8.0,
            lod: true,
            show_diagnostics: true,
            show_git_status: true,
            query_hints: true,
            render_threads: 0,
            path_direction: PathDirection::Auto,
            remember_layout: true,
        }
    }
}

/// Non-destructive view filter settings applied by the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilterConfig {
    /// Whether isolated (`degree == 0`) orphan nodes are shown.
    pub show_orphans: bool,
    /// Node `kind` values hidden from the canvas (case-insensitive).
    pub hidden_kinds: Vec<String>,
    /// Obsidian-style filter query (`path:`, `tag:`, `group:`, `kind:`, `-`).
    pub query: String,
    /// Restrict view to the N-hop neighborhood around the anchor node.
    pub local_graph: bool,
    /// Maximum hop distance when `local_graph` is enabled (`1..=6`).
    pub local_depth: usize,
}

impl Default for FilterConfig {
    fn default() -> Self {
        Self {
            show_orphans: true,
            hidden_kinds: Vec::new(),
            query: String::new(),
            local_graph: false,
            local_depth: 1,
        }
    }
}

/// Ordered query-to-color rule for custom node color-coding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupRule {
    /// Query matched against nodes (`path:`, `tag:`, `kind:`, bare text).
    pub query: String,
    /// Hex color applied to matching nodes (`#RRGGBB`).
    pub color: String,
    /// Optional human-readable label for the rule.
    pub label: Option<String>,
    /// Whether this rule is currently active.
    pub enabled: bool,
}

impl Default for GroupRule {
    fn default() -> Self {
        Self {
            query: String::new(),
            color: "#7aa2f7".to_string(),
            label: None,
            enabled: true,
        }
    }
}

/// Value specification for a construction-time Lua provider option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProviderOptionKind {
    /// Boolean checkbox option.
    Bool {
        /// Current boolean value.
        value: bool,
    },
    /// Enumerated string choice option.
    Choice {
        /// Currently selected value.
        value: String,
        /// Allowed choices to cycle through.
        choices: Vec<String>,
    },
}

/// Construction-time option advertised by the active Lua data provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderOption {
    /// Option key sent back in [`EngineEvent::ProviderOption`].
    pub key: String,
    /// Display label rendered in the TUI drawer.
    pub label: String,
    /// Option type and current value.
    #[serde(flatten)]
    pub kind: ProviderOptionKind,
}

/// Active and available provider metadata supplied by the host wrapper.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderMeta {
    /// Name of the currently active provider.
    pub active: String,
    /// Names of all registered providers available to switch to.
    pub available: Vec<String>,
    /// Construction-time options exposed by the active provider.
    pub options: Vec<ProviderOption>,
}

/// Top-level configuration container combining physics, camera, UI, theme,
/// view filters, color-code group rules, and provider metadata.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphConfig {
    /// Physics simulation parameters.
    pub physics: PhysicsConfig,
    /// Camera and hit-testing parameters.
    pub camera: CameraConfig,
    /// Visual and UI parameters.
    pub ui: UiConfig,
    /// Color theme overrides.
    pub theme: ThemeConfig,
    /// Non-destructive view filter settings.
    pub filters: FilterConfig,
    /// Ordered query-to-color group rules.
    pub groups: Vec<GroupRule>,
    /// Active provider metadata and options.
    pub provider: ProviderMeta,
}

/// Raw JSON node definition supplied by a caller.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeInput {
    /// Unique identifier for the node (for example a path or note ID).
    pub id: String,
    /// Optional human-readable label (defaults to `id` if omitted or blank).
    pub label: Option<String>,
    /// Optional secondary detail shown in the footer (defaults to `id`).
    pub subtitle: Option<String>,
    /// Optional semantic group or file extension for color assignment.
    pub group: Option<String>,
    /// Domain-agnostic node kind (e.g. `"source"`, `"note"`, `"attachment"`).
    pub kind: Option<String>,
    /// Optional parent node ID for sub-file/hierarchical granularity.
    pub parent: Option<String>,
    /// Optional explicit hex color override (`#RRGGBB` / `#RGB`).
    pub color: Option<String>,
    /// Optional visual radius multiplier (default `1.0`, clamped `0.4..=3.0`).
    #[serde(alias = "weight")]
    pub size: Option<f32>,
    /// Whether this node represents the currently active item in the host.
    pub active: bool,
    /// Whether the node starts pinned in place.
    pub pinned: bool,
    /// Optional initial world X coordinate.
    pub x: Option<f32>,
    /// Optional initial world Y coordinate.
    pub y: Option<f32>,
    /// Extra tags included in fuzzy node searches.
    pub tags: Vec<String>,
    /// Arbitrary JSON metadata echoed back in [`EngineEvent::NodeAction`].
    pub metadata: Value,
}

/// Raw JSON edge definition connecting two node IDs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EdgeInput {
    /// Source node identifier.
    #[serde(alias = "from")]
    pub source: String,
    /// Target node identifier.
    #[serde(alias = "to")]
    pub target: String,
    /// Optional spring weight multiplier (default `1.0`, clamped `0.1..=10.0`).
    pub weight: Option<f32>,
    /// Optional explicit hex color override (`#RRGGBB` / `#RGB`).
    pub color: Option<String>,
    /// Optional edge label reserved for caller metadata.
    pub label: Option<String>,
    /// Optional semantic edge kind (e.g. `"import"`, `"wikilink"`, `"embed"`).
    pub kind: Option<String>,
    /// Whether this edge carries direction from `source` to `target`.
    pub directed: bool,
}

/// Top-level JSON input document passed to the engine on stdin or from file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphInput {
    /// Input node list.
    pub nodes: Vec<NodeInput>,
    /// Input edge list.
    pub edges: Vec<EdgeInput>,
    /// Optional configuration overrides.
    pub config: GraphConfig,
    /// Optional ID of the node that should begin active if none sets `active`.
    #[serde(alias = "active_id", alias = "focus")]
    pub initial_focus: Option<String>,
    /// Starting simulation temperature of a restored layout (`0.0` = at
    /// rest). Without it, the layout is computed from scratch.
    pub temperature: Option<f32>,
}

/// Runtime graph node with resolved display properties and initial placement.
#[derive(Debug, Clone)]
pub struct Node {
    /// Unique node identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Secondary subtitle shown in the footer.
    pub subtitle: String,
    /// Optional group/category name.
    pub group: Option<String>,
    /// Normalized lowercase node kind (defaults to `"node"`).
    pub kind: String,
    /// Optional parent node ID for sub-file granularity.
    pub parent: Option<String>,
    /// Optional explicit parsed RGB color.
    pub color: Option<Color>,
    /// Clamped visual radius multiplier (`0.4..=3.0`).
    pub size: f32,
    /// Whether this node represents the active host item.
    pub active: bool,
    /// Whether the node starts pinned against physics forces.
    pub initial_pinned: bool,
    /// Optional explicit initial world position `(x, y)`.
    pub initial_pos: Option<(f32, f32)>,
    /// Extra searchable tags.
    pub tags: Vec<String>,
    /// Arbitrary metadata preserved from input.
    pub metadata: Value,
    /// Number of incident deduplicated edges.
    pub degree: usize,
    /// Incoming directed edges plus incident undirected edges.
    pub in_degree: usize,
    /// Outgoing directed edges plus incident undirected edges.
    pub out_degree: usize,
    /// 1-based connected component rank (1 = largest component).
    pub component: usize,
    /// Distinct non-empty semantic kinds of incident edges on this node
    /// (shared between nodes with the same set).
    pub edge_kinds: Arc<[String]>,
    /// Host-reported diagnostics for this node (see `set_diagnostics`).
    pub diagnostics: DiagnosticCounts,
    /// Host-reported git working-tree status (see `set_git_status`).
    pub git_status: GitStatus,
}

/// Error and warning counts attached to a node by the host.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(default)]
pub struct DiagnosticCounts {
    /// Number of error diagnostics.
    pub errors: u32,
    /// Number of warning diagnostics.
    pub warnings: u32,
}

impl Node {
    /// Whether the node's file changed: by git status, or tagged by the
    /// host (e.g. compared with a base branch in `:GraphDiff`).
    pub fn is_changed(&self) -> bool {
        self.git_status.is_changed()
            || self.tags.iter().any(|tag| tag == "git:changed")
    }
}

/// Git working-tree status flags attached to a node by the host.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize,
)]
#[serde(default)]
pub struct GitStatus {
    /// File has staged changes in the git index.
    pub staged: bool,
    /// File has unstaged modifications in the working tree.
    pub modified: bool,
    /// File is untracked by git.
    pub untracked: bool,
    /// File has unresolved merge conflicts.
    pub conflict: bool,
}

impl GitStatus {
    /// Returns `true` when any git status flag is set.
    pub fn is_changed(self) -> bool {
        self.staged || self.modified || self.untracked || self.conflict
    }
}

/// Runtime edge referencing node indices in [`Graph::nodes`].
#[derive(Debug, Clone)]
pub struct Edge {
    /// Smaller endpoint index in [`Graph::nodes`].
    pub a: usize,
    /// Larger endpoint index in [`Graph::nodes`].
    pub b: usize,
    /// Clamped spring weight (`0.1..=10.0`).
    pub weight: f32,
    /// Optional explicit edge color override.
    pub color: Option<Color>,
    /// Optional edge label.
    pub label: Option<String>,
    /// Optional semantic edge kind.
    pub kind: Option<String>,
    /// Whether this edge is directed.
    pub directed: bool,
    /// Originating endpoint index (`a` or `b`) when `directed` is true.
    pub dir_from: Option<usize>,
}

/// Runtime graph topology, adjacency lists, and degree metrics.
#[derive(Debug, Clone, Default)]
pub struct Graph {
    /// All unique nodes in insertion order.
    pub nodes: Vec<Node>,
    /// Deduplicated, validated edges sorted by `(a, b)`.
    pub edges: Vec<Edge>,
    /// Adjacency list mapping each node index to its neighbor indices.
    pub neighbors: Vec<Vec<usize>>,
    /// Lookup table mapping node IDs to their index in `nodes`.
    pub id_to_index: HashMap<String, usize>,
    /// Sorted unique node `kind` values present in [`Self::nodes`].
    pub kinds: Vec<String>,
    /// Sorted unique non-empty edge `kind` values present in [`Self::edges`].
    pub edge_kinds: Vec<String>,
    /// Number of connected components in the graph.
    pub component_count: usize,
    /// Maximum incident degree across all nodes.
    pub max_degree: usize,
    /// Degree threshold at or above which a node is treated as a label hub.
    pub hub_threshold: usize,
}

impl Graph {
    /// Constructs a validated [`Graph`] and extracts its [`GraphConfig`].
    ///
    /// - Duplicate or empty node IDs are skipped (first occurrence wins).
    /// - Dangling edges (unknown endpoints) and self-loops are filtered out.
    /// - Duplicate undirected edges `(a, b)` / `(b, a)` are merged by keeping
    ///   the strongest spring weight and first color/label.
    pub fn from_input(input: GraphInput) -> (Self, GraphConfig) {
        let mut nodes = Vec::with_capacity(input.nodes.len());
        let mut id_to_index = HashMap::with_capacity(input.nodes.len());

        for raw in input.nodes {
            if raw.id.is_empty() || id_to_index.contains_key(&raw.id) {
                continue;
            }
            let idx = nodes.len();
            let node = Self::node_from_input(raw);
            id_to_index.insert(node.id.clone(), idx);
            nodes.push(node);
        }

        // Fall back to `initial_focus` if no node explicitly set `active`.
        if !nodes.iter().any(|n| n.active)
            && let Some(focus_id) = input.initial_focus.as_deref()
            && let Some(&idx) = id_to_index.get(focus_id)
        {
            nodes[idx].active = true;
        }

        // Order links by endpoints through small keys (ties keep input
        // order), so duplicates are adjacent and full records move once.
        let mut keys: Vec<((usize, usize), usize)> = input
            .edges
            .iter()
            .enumerate()
            .filter_map(|(i, raw)| {
                let src = *id_to_index.get(&raw.source)?;
                let dst = *id_to_index.get(&raw.target)?;
                (src != dst).then_some(((src.min(dst), src.max(dst)), i))
            })
            .collect();
        keys.sort_unstable();
        let mut raw_edges: Vec<Option<EdgeInput>> =
            input.edges.into_iter().map(Some).collect();

        let mut edges: Vec<Edge> = Vec::with_capacity(keys.len());
        for ((a, b), i) in keys {
            let Some(raw) = raw_edges[i].take() else {
                continue;
            };
            let weight = raw
                .weight
                .filter(|w| w.is_finite())
                .unwrap_or(1.0)
                .clamp(0.1, 10.0);
            let color = raw.color.as_deref().and_then(parse_hex_color);
            let dir_from = raw.directed.then(|| {
                let from_a = nodes[a].id == raw.source;
                if from_a { a } else { b }
            });

            if let Some(existing) =
                edges.last_mut().filter(|e| (e.a, e.b) == (a, b))
            {
                existing.weight = existing.weight.max(weight);
                existing.color = existing.color.or(color);
                if existing.label.is_none() {
                    existing.label = raw.label;
                }
                if existing.kind.is_none() {
                    existing.kind = raw.kind;
                }
                if !existing.directed && raw.directed {
                    existing.directed = true;
                    existing.dir_from = dir_from;
                }
            } else {
                edges.push(Edge {
                    a,
                    b,
                    weight,
                    color,
                    label: raw.label,
                    kind: raw.kind,
                    directed: raw.directed,
                    dir_from,
                });
            }
        }

        let mut graph = Self {
            nodes,
            edges,
            neighbors: Vec::new(),
            id_to_index,
            kinds: Vec::new(),
            edge_kinds: Vec::new(),
            component_count: 0,
            max_degree: 0,
            hub_threshold: 0,
        };
        graph.rebuild_kinds();
        graph.rebuild_adjacency(input.config.ui.hub_min_degree);
        (graph, input.config)
    }

    /// Converts a raw [`NodeInput`] into a validated [`Node`].
    pub fn node_from_input(raw: NodeInput) -> Node {
        let label = raw
            .label
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| raw.id.clone());
        let subtitle = raw
            .subtitle
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| raw.id.clone());
        let kind = raw
            .kind
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "node".to_string());
        let color = raw.color.as_deref().and_then(parse_hex_color);
        let size = raw
            .size
            .filter(|v| v.is_finite())
            .unwrap_or(1.0)
            .clamp(0.4, 3.0);
        let initial_pos = match (raw.x, raw.y) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => {
                Some((x, y))
            }
            _ => None,
        };

        Node {
            id: raw.id,
            label,
            subtitle,
            group: raw.group,
            kind,
            parent: raw.parent,
            color,
            size,
            active: raw.active,
            initial_pinned: raw.pinned,
            initial_pos,
            tags: raw.tags,
            metadata: raw.metadata,
            degree: 0,
            in_degree: 0,
            out_degree: 0,
            component: 0,
            edge_kinds: Arc::default(),
            diagnostics: DiagnosticCounts::default(),
            git_status: GitStatus::default(),
        }
    }

    /// Recomputes the sorted distinct node kinds.
    pub fn rebuild_kinds(&mut self) {
        let mut kinds: BTreeSet<&str> = BTreeSet::new();
        let mut last = None;
        for node in &self.nodes {
            // Neighboring nodes usually share a kind.
            if last != Some(node.kind.as_str()) {
                last = Some(node.kind.as_str());
                kinds.insert(&node.kind);
            }
        }
        self.kinds = kinds.into_iter().map(str::to_owned).collect();
    }

    /// Re-sorts edges by `(a, b)` and recomputes adjacency lists, degrees,
    /// incident edge kinds, connected components, and the hub threshold,
    /// reusing existing allocations. Use when only edges changed, or nodes
    /// were appended with [`Self::id_to_index`] already updated.
    pub fn rebuild_adjacency(&mut self, hub_min_degree: usize) {
        let len = self.nodes.len();
        // Stable sorting merges the already sorted runs live updates leave.
        self.edges.sort_by_key(|edge| (edge.a, edge.b));
        self.neighbors.truncate(len);
        for list in &mut self.neighbors {
            list.clear();
        }
        self.neighbors.resize_with(len, Vec::new);

        // Per-edge work happens in this compact table, so the much larger
        // nodes are only visited once at the end.
        let mut table: Vec<Topology> =
            (0..len).map(Topology::isolated).collect();
        let mut kinds = KindSets::new();
        for edge in &self.edges {
            let (a, b) = (edge.a, edge.b);
            if a >= len || b >= len || a == b {
                continue;
            }
            let from = edge.dir_from.filter(|_| edge.directed);
            table[a].degree += 1;
            table[b].degree += 1;
            table[a].outgoing += usize::from(from != Some(b));
            table[a].incoming += usize::from(from != Some(a));
            table[b].outgoing += usize::from(from != Some(a));
            table[b].incoming += usize::from(from != Some(b));
            if let Some(kind) =
                edge.kind.as_deref().and_then(|k| kinds.kind_id(k))
            {
                table[a].kinds = kinds.with(table[a].kinds, kind);
                table[b].kinds = kinds.with(table[b].kinds, kind);
            }
            join_components(&mut table, a, b);
            self.neighbors[a].push(b);
            self.neighbors[b].push(a);
        }

        // Rank components 1-based by descending size. Roots are always the
        // lowest index of their component, which breaks ties.
        let mut sizes = vec![0usize; len];
        for i in 0..len {
            let root = find_root(&mut table, i);
            table[i].root = root;
            sizes[root] += 1;
        }
        let mut roots: Vec<usize> =
            (0..len).filter(|&i| table[i].root == i).collect();
        roots.sort_by_key(|&r| Reverse(sizes[r]));
        self.component_count = roots.len();
        let mut ranks = sizes;
        for (i, &root) in roots.iter().enumerate() {
            ranks[root] = i + 1;
        }

        let kind_sets = kinds.shared_sets();
        self.max_degree = 0;
        for (node, row) in self.nodes.iter_mut().zip(&table) {
            node.degree = row.degree;
            node.in_degree = row.incoming;
            node.out_degree = row.outgoing;
            node.component = ranks[row.root];
            node.edge_kinds = Arc::clone(&kind_sets[row.kinds]);
            self.max_degree = self.max_degree.max(row.degree);
        }
        self.edge_kinds = kinds.sorted_names();
        let hub_min = hub_min_degree.max(1);
        self.hub_threshold = self.max_degree.max(hub_min) / 2;
    }

    /// Returns the index of the first node marked `active`, if any.
    pub fn active_node(&self) -> Option<usize> {
        self.nodes.iter().position(|node| node.active)
    }

    /// Returns `true` if nodes `a` and `b` share an edge.
    pub fn are_neighbors(&self, a: usize, b: usize) -> bool {
        let (Some(la), Some(lb)) =
            (self.neighbors.get(a), self.neighbors.get(b))
        else {
            return false;
        };
        // Adjacency is symmetric: scan the shorter list so checks against a
        // hub cost the other node's degree, not the hub's.
        if la.len() <= lb.len() {
            la.contains(&b)
        } else {
            lb.contains(&a)
        }
    }
}

/// Per-node counters gathered while [`Graph::rebuild_adjacency`] walks edges.
#[derive(Debug, Clone, Copy)]
struct Topology {
    /// Incident edges.
    degree: usize,
    /// Incoming directed plus undirected edges.
    incoming: usize,
    /// Outgoing directed plus undirected edges.
    outgoing: usize,
    /// Incident edge kinds as a [`KindSets`] set index.
    kinds: usize,
    /// Union-find parent; a component's root is its lowest node index.
    root: usize,
}

impl Topology {
    /// A node without edges, alone in its component.
    fn isolated(idx: usize) -> Self {
        Self {
            degree: 0,
            incoming: 0,
            outgoing: 0,
            kinds: 0,
            root: idx,
        }
    }
}

/// Finds the root of `i`'s component, shortening the path on the way.
fn find_root(table: &mut [Topology], mut i: usize) -> usize {
    while table[i].root != i {
        table[i].root = table[table[i].root].root;
        i = table[i].root;
    }
    i
}

/// Merges the components of `a` and `b` under the lower root.
fn join_components(table: &mut [Topology], a: usize, b: usize) {
    let (ra, rb) = (find_root(table, a), find_root(table, b));
    table[ra.max(rb)].root = ra.min(rb);
}

/// Interned sets of edge kinds. Graphs have few distinct sets, so nodes
/// share them instead of owning a list of strings each.
struct KindSets<'a> {
    /// Lowercased kind names by kind ID.
    names: Vec<String>,
    /// Kind IDs by lowercased name.
    ids: HashMap<String, usize>,
    /// Last raw kind looked up, since runs of equal kinds are common.
    last: Option<(&'a str, Option<usize>)>,
    /// Kind IDs in each set; set `0` is empty.
    sets: Vec<Vec<usize>>,
    /// Set reached by adding a kind to a set, by `(set, kind)`.
    unions: HashMap<(usize, usize), usize>,
    /// Set index by sorted kind IDs.
    by_members: HashMap<Vec<usize>, usize>,
}

impl<'a> KindSets<'a> {
    /// Starts with only the empty set.
    fn new() -> Self {
        Self {
            names: Vec::new(),
            ids: HashMap::new(),
            last: None,
            sets: vec![Vec::new()],
            unions: HashMap::new(),
            by_members: HashMap::from([(Vec::new(), 0)]),
        }
    }

    /// Returns the ID of `raw` (trimmed, ASCII case-insensitive), or `None`
    /// when blank.
    fn kind_id(&mut self, raw: &'a str) -> Option<usize> {
        if let Some((last, id)) = self.last
            && last == raw
        {
            return id;
        }
        let name = raw.trim().to_ascii_lowercase();
        let id = if name.is_empty() {
            None
        } else if let Some(&id) = self.ids.get(&name) {
            Some(id)
        } else {
            let id = self.names.len();
            self.names.push(name.clone());
            self.ids.insert(name, id);
            Some(id)
        };
        self.last = Some((raw, id));
        id
    }

    /// Returns the set holding `set`'s kinds plus `kind`.
    fn with(&mut self, set: usize, kind: usize) -> usize {
        if self.sets[set].contains(&kind) {
            return set;
        }
        if let Some(&next) = self.unions.get(&(set, kind)) {
            return next;
        }
        let mut members = self.sets[set].clone();
        members.push(kind);
        members.sort_unstable();
        let next = match self.by_members.get(&members) {
            Some(&existing) => existing,
            None => {
                self.sets.push(members.clone());
                self.by_members.insert(members, self.sets.len() - 1);
                self.sets.len() - 1
            }
        };
        self.unions.insert((set, kind), next);
        next
    }

    /// Kind names of every set, ready to share between nodes.
    fn shared_sets(&self) -> Vec<Arc<[String]>> {
        self.sets
            .iter()
            .map(|set| set.iter().map(|&k| self.names[k].clone()).collect())
            .collect()
    }

    /// Every kind name, sorted.
    fn sorted_names(self) -> Vec<String> {
        let mut names = self.names;
        names.sort_unstable();
        names
    }
}

/// Recursively merges `overlay` into `base`.
///
/// When both `base` and `overlay` are JSON objects, keys from `overlay` are
/// merged recursively into `base`; otherwise `base` is replaced by `overlay`.
pub fn merge_json(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                match base_map.get_mut(&key) {
                    Some(existing)
                        if existing.is_object() && value.is_object() =>
                    {
                        merge_json(existing, value);
                    }
                    _ => {
                        base_map.insert(key, value);
                    }
                }
            }
        }
        (base_slot, overlay_val) => {
            *base_slot = overlay_val;
        }
    }
}

/// Host editor action requested when activating a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeAction {
    /// Open the target in the current window.
    Open,
    /// Open the target in a vertical split.
    Vsplit,
    /// Open the target in a horizontal split.
    Split,
    /// Open the target in a new tab.
    Tab,
    /// Select/highlight the node without navigating away.
    Select,
}

/// One node of a [`EngineEvent::PathAction`] path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathActionNode {
    /// Node identifier.
    pub id: String,
    /// Node display label.
    pub label: String,
    /// Metadata attached to the node.
    pub metadata: Value,
}

/// How one hop of a path relates to its edge's direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hop {
    /// Undirected edge.
    Undirected,
    /// Traversed along the edge's direction.
    Forward,
    /// Traversed against the edge's direction.
    Backward,
}

/// One hop of a [`EngineEvent::PathAction`] path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathActionHop {
    /// Semantic kind of the hop's edge, if any.
    pub kind: Option<String>,
    /// How the hop follows its edge's direction.
    pub direction: Hop,
}

/// Structured JSON event emitted by the engine on stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EngineEvent {
    /// Emitted when the user activates a node via keyboard or pointer.
    NodeAction {
        /// Action requested for the node.
        action: NodeAction,
        /// Node identifier.
        id: String,
        /// Node display label.
        label: String,
        /// Metadata attached to the node.
        metadata: Value,
    },
    /// Emitted when the user activates a hovered edge, so the host can jump
    /// to where `source` references `target`.
    EdgeAction {
        /// Action requested (`open`, `vsplit`, `split`, or `tab`).
        action: NodeAction,
        /// Referencing node ID (the edge's origin when directed).
        source: String,
        /// Referenced node ID.
        target: String,
        /// Semantic edge kind, if any (e.g. `"import"`, `"wikilink"`).
        kind: Option<String>,
        /// Whether `source -> target` is a known direction.
        directed: bool,
        /// Metadata of the source node.
        source_metadata: Value,
        /// Metadata of the target node.
        target_metadata: Value,
    },
    /// Emitted when the user sends the `P` path view to the host (`Q`), so
    /// it can list where each node on the path references the next.
    PathAction {
        /// Path nodes from anchor to target.
        nodes: Vec<PathActionNode>,
        /// Hops `nodes[i] -> nodes[i + 1]`.
        hops: Vec<PathActionHop>,
    },
    /// Emitted when the layout has settled after moving (or on exit), so the
    /// host can restore it next time.
    Layout {
        /// `[x, y]` position by node ID.
        positions: BTreeMap<String, (f32, f32)>,
        /// IDs of pinned nodes.
        pinned: Vec<String>,
        /// Simulation temperature; above the settled threshold when the
        /// viewer closed before settling.
        temperature: f32,
    },
    /// Emitted when the user requests persisting config changes.
    SaveConfig {
        /// Persistence scope (`"project"` or `"global"`).
        scope: String,
        /// Partial config JSON payload to save.
        config: Value,
    },
    /// Emitted when the user picks a different data provider in the drawer.
    SwitchProvider {
        /// Target provider name.
        provider: String,
    },
    /// Emitted when the user toggles a construction-time provider option.
    ProviderOption {
        /// Option key name.
        key: String,
        /// Updated option value.
        value: Value,
    },
    /// Emitted when the user exits the engine cleanly.
    Quit,
}

/// Edge endpoints to remove via [`EngineCommand::RemoveEdges`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeRemoval {
    /// Source node identifier.
    #[serde(alias = "from")]
    pub source: String,
    /// Target node identifier.
    #[serde(alias = "to")]
    pub target: String,
}

/// Serde default returning `true` for command fields that default enabled.
fn default_true() -> bool {
    true
}

/// Live inbound command read as NDJSON from `--commands <PATH>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum EngineCommand {
    /// Updates which node is marked `active` (for example the current buffer).
    SetActive {
        /// Node ID to mark active, or `None` to clear active state.
        id: Option<String>,
        /// Whether to pan the camera onto the active node.
        #[serde(default)]
        center: bool,
    },
    /// Shows the `P` path view from `from` to `to` (node IDs). A missing or
    /// unknown `from` clears it; without `to` it waits for a hover or
    /// selection.
    ShowPath {
        /// Anchor node ID.
        #[serde(default)]
        from: Option<String>,
        /// Start from the nearest git-changed node instead of `from`.
        #[serde(default)]
        changes: bool,
        /// Target node ID.
        #[serde(default)]
        to: Option<String>,
        /// Whether to fit the camera to the path once found.
        #[serde(default = "default_true")]
        fit: bool,
    },
    /// Selects a node by ID and optionally centers the camera on it.
    FocusNode {
        /// Node ID to focus.
        id: String,
        /// Whether to pan the camera onto the focused node.
        #[serde(default = "default_true")]
        center: bool,
    },
    /// Inserts new nodes or updates existing ones while preserving layout.
    UpsertNodes {
        /// Nodes to add or update by `id`.
        nodes: Vec<NodeInput>,
        /// Optional simulation reheat temperature override.
        #[serde(default)]
        reheat: Option<f32>,
    },
    /// Removes nodes by ID along with any incident edges.
    RemoveNodes {
        /// Node IDs to remove.
        ids: Vec<String>,
        /// Optional simulation reheat temperature override.
        #[serde(default)]
        reheat: Option<f32>,
    },
    /// Inserts or updates undirected edges by node ID.
    UpsertEdges {
        /// Edges to insert or update.
        edges: Vec<EdgeInput>,
        /// Optional simulation reheat temperature override.
        #[serde(default)]
        reheat: Option<f32>,
    },
    /// Removes undirected edges matching `(source, target)`.
    RemoveEdges {
        /// Edges to remove.
        edges: Vec<EdgeRemoval>,
        /// Optional simulation reheat temperature override.
        #[serde(default)]
        reheat: Option<f32>,
    },
    /// Replaces the entire graph topology while smoothly keeping positions of
    /// any nodes whose IDs survive.
    ReplaceGraph {
        /// Replacement node list.
        nodes: Vec<NodeInput>,
        /// Replacement edge list.
        edges: Vec<EdgeInput>,
        /// Optional fallback active node ID.
        #[serde(default)]
        initial_focus: Option<String>,
        /// Optional simulation reheat temperature override.
        #[serde(default)]
        reheat: Option<f32>,
        /// Whether to refit the viewport after replacing the graph.
        #[serde(default)]
        fit: bool,
        /// Exact simulation temperature to continue at, for restored
        /// layouts (overrides `reheat`).
        #[serde(default)]
        temperature: Option<f32>,
    },
    /// Deep-merges partial `GraphConfig` JSON into live engine settings.
    UpdateConfig {
        /// Partial `GraphConfig` JSON object.
        config: Value,
    },
    /// Fits the camera viewport to the current graph bounds.
    Fit,
    /// Replaces every node's diagnostic counts; nodes not listed are cleared.
    SetDiagnostics {
        /// Counts keyed by node ID.
        counts: HashMap<String, DiagnosticCounts>,
    },
    /// Replaces every node's git working-tree status; unlisted nodes clear.
    SetGitStatus {
        /// Git status flags keyed by node ID.
        statuses: HashMap<String, GitStatus>,
    },
    /// Requests a clean engine shutdown.
    Quit,
}

/// Returns a multi-cluster project demo graph with four disconnected connected
/// components and five orphan nodes for testing layout, focus, and search.
pub fn demo_graph() -> GraphInput {
    let raw_nodes: [(&str, &str, Option<&str>); 33] = [
        // Component 1 (17 nodes): core Neovim Lua plugin + Rust engine.
        ("plugin/graph.lua", "graph.lua", Some("lua")),
        ("lua/graph/init.lua", "init.lua", Some("lua")),
        ("lua/graph/config.lua", "config.lua", Some("lua")),
        ("lua/graph/collector.lua", "collector.lua", Some("lua")),
        ("lua/graph/engine.lua", "engine.lua", Some("lua")),
        ("lua/graph/actions.lua", "actions.lua", Some("lua")),
        ("engine/Cargo.toml", "Cargo.toml", Some("toml")),
        ("engine/src/lib.rs", "lib.rs", Some("rs")),
        ("engine/src/main.rs", "main.rs", Some("rs")),
        ("engine/src/data.rs", "data.rs", Some("rs")),
        ("engine/src/physics.rs", "physics.rs", Some("rs")),
        ("engine/src/camera.rs", "camera.rs", Some("rs")),
        ("engine/src/theme.rs", "theme.rs", Some("rs")),
        ("engine/src/render.rs", "render.rs", Some("rs")),
        ("engine/src/search.rs", "search.rs", Some("rs")),
        ("engine/src/app.rs", "app.rs", Some("rs")),
        ("engine/src/rng.rs", "rng.rs", Some("rs")),
        // Component 2 (5 nodes): disconnected Obsidian-style notes island.
        ("notes/index.md", "notes/index", Some("note")),
        ("notes/physics-ideas.md", "physics-ideas", Some("note")),
        ("notes/braille-canvas.md", "braille-canvas", Some("note")),
        ("notes/keymaps.md", "keymaps", Some("note")),
        ("notes/roadmap.md", "roadmap", Some("note")),
        // Component 3 (4 nodes): disconnected web preview island.
        ("web/index.html", "index.html", Some("html")),
        ("web/preview.tsx", "preview.tsx", Some("tsx")),
        ("web/graph.ts", "graph.ts", Some("ts")),
        ("web/styles.css", "styles.css", Some("css")),
        // Component 4 (2 nodes): disconnected CI and release pair.
        ("scripts/release.sh", "release.sh", Some("sh")),
        (".github/workflows/ci.yml", "ci.yml", Some("yml")),
        // Orphan nodes (5 isolated 0-degree nodes).
        ("LICENSE", "LICENSE", None),
        (".prettierrc", ".prettierrc", Some("json")),
        ("rustfmt.toml", "rustfmt.toml", Some("toml")),
        ("CHANGELOG.md", "CHANGELOG.md", Some("md")),
        ("scratch/experiment.py", "experiment.py", Some("py")),
    ];

    let nodes = raw_nodes
        .into_iter()
        .map(|(id, label, group)| {
            let kind = match group {
                Some("note") => "note",
                Some("md") => "doc",
                Some("toml" | "json" | "yml" | "yaml") => "config",
                _ => "source",
            };
            NodeInput {
                id: id.to_string(),
                label: Some(label.to_string()),
                subtitle: Some(id.to_string()),
                group: group.map(str::to_string),
                kind: Some(kind.to_string()),
                active: id == "engine/src/lib.rs",
                tags: group.into_iter().map(str::to_string).collect(),
                metadata: json!({ "path": id }),
                ..NodeInput::default()
            }
        })
        .collect();

    let raw_edges: [(&str, &str); 44] = [
        // Component 1: Lua plugin <-> Rust engine.
        ("plugin/graph.lua", "lua/graph/init.lua"),
        ("lua/graph/init.lua", "lua/graph/config.lua"),
        ("lua/graph/init.lua", "lua/graph/collector.lua"),
        ("lua/graph/init.lua", "lua/graph/engine.lua"),
        ("lua/graph/init.lua", "lua/graph/actions.lua"),
        ("lua/graph/collector.lua", "lua/graph/config.lua"),
        ("lua/graph/engine.lua", "lua/graph/config.lua"),
        ("lua/graph/engine.lua", "lua/graph/actions.lua"),
        ("lua/graph/engine.lua", "engine/src/main.rs"),
        ("engine/Cargo.toml", "engine/src/lib.rs"),
        ("engine/Cargo.toml", "engine/src/main.rs"),
        ("engine/src/main.rs", "engine/src/lib.rs"),
        ("engine/src/main.rs", "engine/src/app.rs"),
        ("engine/src/main.rs", "engine/src/data.rs"),
        ("engine/src/lib.rs", "engine/src/app.rs"),
        ("engine/src/lib.rs", "engine/src/data.rs"),
        ("engine/src/lib.rs", "engine/src/physics.rs"),
        ("engine/src/lib.rs", "engine/src/camera.rs"),
        ("engine/src/lib.rs", "engine/src/theme.rs"),
        ("engine/src/lib.rs", "engine/src/render.rs"),
        ("engine/src/lib.rs", "engine/src/search.rs"),
        ("engine/src/lib.rs", "engine/src/rng.rs"),
        ("engine/src/app.rs", "engine/src/physics.rs"),
        ("engine/src/app.rs", "engine/src/camera.rs"),
        ("engine/src/app.rs", "engine/src/render.rs"),
        ("engine/src/app.rs", "engine/src/search.rs"),
        ("engine/src/app.rs", "engine/src/theme.rs"),
        ("engine/src/app.rs", "engine/src/data.rs"),
        ("engine/src/physics.rs", "engine/src/data.rs"),
        ("engine/src/physics.rs", "engine/src/rng.rs"),
        ("engine/src/render.rs", "engine/src/data.rs"),
        ("engine/src/render.rs", "engine/src/camera.rs"),
        ("engine/src/render.rs", "engine/src/theme.rs"),
        ("engine/src/theme.rs", "engine/src/data.rs"),
        ("engine/src/search.rs", "engine/src/data.rs"),
        // Component 2: Notes island.
        ("notes/index.md", "notes/physics-ideas.md"),
        ("notes/index.md", "notes/braille-canvas.md"),
        ("notes/index.md", "notes/keymaps.md"),
        ("notes/index.md", "notes/roadmap.md"),
        ("notes/physics-ideas.md", "notes/braille-canvas.md"),
        ("notes/keymaps.md", "notes/roadmap.md"),
        // Component 3: Web preview island.
        ("web/index.html", "web/preview.tsx"),
        ("web/preview.tsx", "web/graph.ts"),
        ("web/preview.tsx", "web/styles.css"),
    ];

    let mut edges: Vec<EdgeInput> = raw_edges
        .into_iter()
        .map(|(source, target)| EdgeInput {
            source: source.to_string(),
            target: target.to_string(),
            directed: true,
            ..EdgeInput::default()
        })
        .collect();
    edges.push(EdgeInput {
        source: "web/index.html".to_string(),
        target: "web/styles.css".to_string(),
        directed: true,
        ..EdgeInput::default()
    });
    // Component 4: CI and release pair.
    edges.push(EdgeInput {
        source: "scripts/release.sh".to_string(),
        target: ".github/workflows/ci.yml".to_string(),
        directed: true,
        ..EdgeInput::default()
    });

    GraphInput {
        nodes,
        edges,
        config: GraphConfig::default(),
        initial_focus: Some("engine/src/lib.rs".to_string()),
        temperature: None,
    }
}

#[cfg(test)]
/// Unit tests for graph parsing, configuration defaults, merging, and events.
mod tests {
    use super::*;

    /// Verifies minimal JSON parsing fills default labels, weights, and config.
    #[test]
    fn minimal_json_parsing() {
        let raw = r#"{
            "nodes": [
                {"id": "alpha"},
                {"id": "beta", "group": "rs"}
            ],
            "edges": [
                {"source": "alpha", "target": "beta"}
            ]
        }"#;
        let input: GraphInput = serde_json::from_str(raw).unwrap();
        let (graph, config) = Graph::from_input(input);

        assert_eq!(graph.nodes.len(), 2);
        assert_eq!(graph.nodes[0].label, "alpha");
        assert_eq!(graph.nodes[0].subtitle, "alpha");
        assert_eq!(graph.nodes[1].group.as_deref(), Some("rs"));
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.nodes[0].degree, 1);
        assert_eq!(graph.nodes[1].degree, 1);
        assert!(graph.are_neighbors(0, 1));
        assert!(graph.are_neighbors(1, 0));
        assert_eq!(config.physics.link_length, 9.0);
        assert_eq!(config.ui.title, "graph.nvim");
    }

    /// Verifies partial config overrides preserve unspecified default fields.
    #[test]
    fn partial_config_overrides_preserve_defaults() {
        let raw = r#"{
            "nodes": [],
            "edges": [],
            "config": {
                "physics": { "gravity": 0.05, "seed": 7 },
                "camera": { "zoom_step": 1.5 },
                "ui": { "title": "custom", "label_mode": "all" }
            }
        }"#;
        let input: GraphInput = serde_json::from_str(raw).unwrap();
        let (_, cfg) = Graph::from_input(input);

        assert_eq!(cfg.physics.gravity, 0.05);
        assert_eq!(cfg.physics.seed, Some(7));
        assert_eq!(cfg.physics.repulsion, 120.0);
        assert_eq!(cfg.camera.zoom_step, 1.5);
        assert_eq!(cfg.camera.aspect_ratio, 2.0);
        assert_eq!(cfg.ui.title, "custom");
        assert_eq!(cfg.ui.label_mode, LabelMode::All);
        assert_eq!(cfg.ui.marker, CanvasMarker::Braille);
    }

    /// Verifies recursive JSON object merging and non-object replacement.
    #[test]
    fn merge_json_recursive() {
        let mut base = json!({
            "physics": { "link_length": 9.0, "gravity": 0.015 },
            "ui": { "title": "graph.nvim", "show_hints": true },
            "tags": [1, 2]
        });
        let overlay = json!({
            "physics": { "gravity": 0.04, "seed": 99 },
            "ui": { "title": "notes" },
            "tags": [3]
        });
        merge_json(&mut base, overlay);

        assert_eq!(base["physics"]["link_length"], json!(9.0));
        assert_eq!(base["physics"]["gravity"], json!(0.04));
        assert_eq!(base["physics"]["seed"], json!(99));
        assert_eq!(base["ui"]["title"], json!("notes"));
        assert_eq!(base["ui"]["show_hints"], json!(true));
        assert_eq!(base["tags"], json!([3]));
    }

    /// Verifies deduplication, dangling edge removal, and self-loop filtering.
    #[test]
    fn edge_dedup_dangling_and_self_loop_filtering() {
        let input = GraphInput {
            nodes: vec![
                NodeInput {
                    id: "a".into(),
                    ..NodeInput::default()
                },
                NodeInput {
                    id: "b".into(),
                    ..NodeInput::default()
                },
                NodeInput {
                    id: "a".into(),
                    label: Some("dup".into()),
                    ..NodeInput::default()
                },
            ],
            edges: vec![
                EdgeInput {
                    source: "a".into(),
                    target: "b".into(),
                    weight: Some(0.5),
                    ..EdgeInput::default()
                },
                EdgeInput {
                    source: "b".into(),
                    target: "a".into(),
                    weight: Some(2.0),
                    ..EdgeInput::default()
                },
                EdgeInput {
                    source: "a".into(),
                    target: "a".into(),
                    ..EdgeInput::default()
                },
                EdgeInput {
                    source: "a".into(),
                    target: "missing".into(),
                    ..EdgeInput::default()
                },
            ],
            config: GraphConfig::default(),
            initial_focus: Some("b".into()),
            temperature: None,
        };

        let (graph, _) = Graph::from_input(input);
        assert_eq!(graph.nodes.len(), 2);
        assert_eq!(graph.nodes[0].label, "a");
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.edges[0].weight, 2.0);
        assert_eq!(graph.nodes[0].degree, 1);
        assert_eq!(graph.nodes[1].degree, 1);
        assert_eq!(graph.active_node(), Some(1));
        assert!(!graph.are_neighbors(0, 99));
    }

    /// Verifies JSON serialization and round-tripping of [`EngineEvent`].
    #[test]
    fn event_json_serialization() {
        let ev = EngineEvent::NodeAction {
            action: NodeAction::Vsplit,
            id: "src/lib.rs".into(),
            label: "lib.rs".into(),
            metadata: json!({ "line": 42 }),
        };
        let encoded = serde_json::to_string(&ev).unwrap();
        let parsed: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(parsed["event"], json!("node_action"));
        assert_eq!(parsed["action"], json!("vsplit"));
        assert_eq!(parsed["id"], json!("src/lib.rs"));
        assert_eq!(parsed["metadata"]["line"], json!(42));

        let decoded: EngineEvent = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, ev);

        let quit_json = serde_json::to_string(&EngineEvent::Quit).unwrap();
        assert_eq!(quit_json, r#"{"event":"quit"}"#);
    }

    /// Verifies `LabelMode` cycling and `CanvasMarker` conversion.
    #[test]
    fn label_mode_and_marker_helpers() {
        let mut mode = LabelMode::default();
        assert_eq!(mode.as_str(), "auto");
        mode = mode.next();
        assert_eq!(mode, LabelMode::All);
        assert_eq!(mode.as_str(), "all");
        mode = mode.next();
        assert_eq!(mode, LabelMode::FocusOnly);
        assert_eq!(mode.as_str(), "focus");
        mode = mode.next();
        assert_eq!(mode, LabelMode::Auto);

        assert_eq!(CanvasMarker::Braille.to_ratatui(), Marker::Braille);
        assert_eq!(CanvasMarker::Dot.to_ratatui(), Marker::Dot);
        assert_eq!(CanvasMarker::HalfBlock.to_ratatui(), Marker::HalfBlock);
        assert_eq!(CanvasMarker::Block.to_ratatui(), Marker::Block);
        assert_eq!(CanvasMarker::Bar.to_ratatui(), Marker::Bar);
    }

    /// Verifies `demo_graph` produces 4 connected components and 5 orphans.
    #[test]
    fn demo_graph_integrity() {
        let input = demo_graph();
        let expected_edges = input.edges.len();
        assert_eq!(input.nodes.len(), 33);
        let (graph, _) = Graph::from_input(input);
        assert_eq!(graph.nodes.len(), 33);
        assert_eq!(graph.edges.len(), expected_edges);
        assert!(graph.active_node().is_some());

        // Partition nodes via BFS to confirm component sizes and orphans.
        let mut visited = vec![false; graph.nodes.len()];
        let mut component_sizes = Vec::new();
        for start in 0..graph.nodes.len() {
            if visited[start] {
                continue;
            }
            let mut stack = vec![start];
            visited[start] = true;
            let mut size = 0usize;
            while let Some(u) = stack.pop() {
                size += 1;
                for &v in &graph.neighbors[u] {
                    if !visited[v] {
                        visited[v] = true;
                        stack.push(v);
                    }
                }
            }
            component_sizes.push(size);
        }
        component_sizes.sort_unstable();
        assert_eq!(component_sizes, vec![1, 1, 1, 1, 1, 2, 4, 5, 17]);
    }

    /// Verifies `examples/sample_graph.json` parses cleanly into a valid graph.
    #[test]
    fn sample_graph_json_parses() {
        let raw = include_str!("../../examples/sample_graph.json");
        let input: GraphInput =
            serde_json::from_str(raw).expect("valid sample_graph.json");
        let (graph, config) = Graph::from_input(input);
        assert!(!graph.nodes.is_empty());
        assert!(!graph.edges.is_empty());
        assert!(graph.active_node().is_some());
        assert!(!config.ui.title.is_empty());
    }

    /// Verifies `EngineCommand` NDJSON serialization and deserialization.
    #[test]
    fn engine_command_round_trip() {
        let cmds = [
            r#"{"cmd":"set_active","id":"a.rs","center":true}"#,
            r#"{"cmd":"focus_node","id":"b.rs"}"#,
            r#"{"cmd":"upsert_nodes","nodes":[{"id":"c.rs","group":"rs"}]}"#,
            r#"{"cmd":"remove_nodes","ids":["c.rs"]}"#,
            r#"{"cmd":"upsert_edges","edges":[{"source":"a","target":"b"}]}"#,
            r#"{"cmd":"remove_edges","edges":[{"source":"a","target":"b"}]}"#,
            r#"{"cmd":"replace_graph","nodes":[],"edges":[],"fit":true}"#,
            r#"{"cmd":"update_config","config":{"ui":{"show_grid":false}}}"#,
            r#"{"cmd":"fit"}"#,
            r#"{"cmd":"quit"}"#,
        ];

        for raw in cmds {
            let parsed: EngineCommand =
                serde_json::from_str(raw).expect("valid command json");
            let encoded = serde_json::to_string(&parsed).expect("serialize");
            assert!(encoded.contains("\"cmd\":"));
        }

        let ui = UiConfig::default();
        assert_eq!(ui.node_style, NodeStyle::Disc);
        assert_eq!(ui.label_position, LabelPosition::Below);
        assert_eq!(ui.border_style, BorderStyle::Rounded);
        assert!(ui.show_border);
        assert!(ui.show_grid);
    }
}
