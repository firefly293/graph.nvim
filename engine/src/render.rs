//! Terminal canvas and chrome renderer using Ratatui.
//!
//! Renders an optional hairline Neovim-style frame with embedded metadata,
//! layered canvas (dot grid, resting and focused edges, styled nodes/halos,
//! and labels), and a
//! centered help overlay.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::ops::Range;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::canvas::{
    Canvas, Circle, Context, Painter, Points, Shape,
};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Widget};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, InputMode};
use crate::data::{
    ArrowPosition, BorderStyle, CanvasMarker, Edge, EdgeFlow, LabelMode,
    LabelPosition, Node, NodeStyle, PathDirection,
};
use crate::drawer;
use crate::path::Hop;
use crate::physics::worker_threads;
use crate::query::{CompiledGroups, resolve_group_color};
use crate::raster::{BrailleRaster, DotPainter, Stamps};
use crate::search::search_nodes;
use crate::theme::mix;

/// Default header keybinding hint string used in borderless mode.
const DEFAULT_HEADER_HINTS: &str =
    "  / search · g grid · L labels · ? help · q quit";

/// Maximum grid points drawn per frame to keep zoomed-out rendering fast.
const MAX_GRID_POINTS: i64 = 1200;

/// Maximum concentric rings drawn when filling a solid Braille node orb.
const MAX_FILL_RINGS: usize = 8;

/// Label density multiplier at minimum level of detail.
const LOD_MIN_LABEL_DENSITY: f32 = 0.4;

/// Width in cells of the tiles used to spread labels evenly.
const LABEL_TILE_COLS: i32 = 24;

/// Height in cells of the tiles used to spread labels evenly.
const LABEL_TILE_ROWS: i32 = 8;

/// How far above the average density a single tile may go.
const LABEL_TILE_SLACK: f32 = 2.0;

/// Maximum fade of resting edges toward `bg` at minimum level of detail.
const LOD_EDGE_FADE: f32 = 0.5;

/// Distance in sub-cell points from a node's rim to its diagnostic badge.
const DIAG_BADGE_GAP_DOTS: f32 = 2.5;

/// Diagnostic badge radius in sub-cell points.
const DIAG_BADGE_RADIUS_DOTS: f32 = 1.0;

/// Gap in sub-cell points between a [`NodeStyle::Disc`] node and its edges.
const DISC_EDGE_GAP_DOTS: f32 = 1.5;

/// Distance in sub-cell points from a disc's rim to its selection ring.
const DISC_RING_GAP_DOTS: f64 = 2.0;

/// Gap in sub-cell points between an end arrowhead's tip and the target rim.
const ARROW_CLEARANCE_DOTS: f32 = 1.5;

/// Arrowhead length in sub-cell points at `ui.arrow_size = 1.0`.
const ARROW_LEN_DOTS: f32 = 4.0;

/// Arrowhead half-width as a fraction of its length.
const ARROW_WIDTH_RATIO: f32 = 0.28;

/// Arrowheads shorter than this many sub-cell points are skipped.
const MIN_ARROW_DOTS: f32 = 2.0;

/// Maximum fraction of an edge's visible length an arrowhead may cover, so
/// arrowheads shrink (and eventually hide) as edges shorten when zoomed out.
const ARROW_MAX_EDGE_FRACTION: f32 = 0.25;

/// Dimming toward `bg` at the source end of tapered edges.
const TAPER_START_DIM: f32 = 0.7;

/// Brightening toward `fg` at the target end of tapered edges.
const TAPER_END_BOOST: f32 = 0.25;

/// Approximate length in columns of each color step on tapered edges.
const TAPER_PIECE_COLS: f32 = 1.5;

/// Spacing in columns between flow particles along an edge.
const FLOW_SPACING_COLS: f32 = 6.0;

/// Flow particle radius in sub-cell points.
const FLOW_RADIUS_DOTS: f32 = 1.0;

/// Brightening toward `fg` applied to flow particles.
const FLOW_BOOST: f32 = 0.45;

/// Minimum edges per thread before an edge layer is painted in parallel.
const PAR_EDGES_PER_THREAD: usize = 4096;

/// Largest node radius in dots drawn from a reusable
/// [`Stamp`](crate::raster::Stamp).
const MAX_STAMP_DOTS: f64 = 16.0;

/// Dots painted, as a share of the canvas, before a
/// [`DotMask`](crate::raster::DotMask) is worth allocating and converting.
const MASK_MIN_FILL: f32 = 0.5;

/// Edge classification and disc nodes need this many times
/// [`PAR_EDGES_PER_THREAD`] items per thread before running in parallel:
/// their per-item work is small (and mostly culled when zoomed in), so
/// thread spawns only pay off on much larger frames.
const CHEAP_PAR_FACTOR: usize = 4;

/// Margin in sub-cell points around the viewport within which off-screen
/// edges and nodes are still drawn (arrowheads, rings, and badges reach
/// past the geometry they decorate).
const CULL_MARGIN_DOTS: f32 = 8.0;

/// FNV-1a hasher for the per-frame group color cache: short keys, no
/// untrusted input, and far cheaper than SipHash per node.
#[derive(Default)]
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        };
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        self.0 = h;
    }
}

/// FNV-hashed set for small per-frame lookups.
type FnvSet<T> = HashSet<T, BuildHasherDefault<Fnv>>;

/// Group name to theme color, resolved once per distinct group per frame.
type GroupCache<'n> = HashMap<Option<&'n str>, Color, BuildHasherDefault<Fnv>>;

/// Computed layout regions for borderless or framed rendering.
enum FrameMode {
    /// Outer hairline border wrapping the canvas with embedded border titles.
    Framed {
        /// Full area occupied by the outer border block.
        outer: Rect,
        /// Inner canvas area inside the border.
        canvas: Rect,
        /// Border line style (`Rounded` or `Plain`).
        border_type: BorderType,
    },
    /// Borderless layout with optional 1-row top header and bottom footer bars.
    Flat {
        /// Optional 1-row top header bar.
        header: Option<Rect>,
        /// Main graph canvas area.
        canvas: Rect,
        /// Optional 1-row bottom footer bar.
        footer: Option<Rect>,
    },
}

/// Computes framing geometry while guaranteeing at least 1 row for the canvas.
fn compute_layout(app: &App, area: Rect) -> Option<FrameMode> {
    let use_border = app.ui.show_border
        && app.ui.border_style != BorderStyle::None
        && area.width >= 6
        && area.height >= 4;

    if use_border {
        let border_type = match app.ui.border_style {
            BorderStyle::Plain => BorderType::Plain,
            BorderStyle::Rounded | BorderStyle::None => BorderType::Rounded,
        };
        let canvas = Rect::new(
            area.x + 1,
            area.y + 1,
            area.width.saturating_sub(2),
            area.height.saturating_sub(2),
        );
        return Some(FrameMode::Framed {
            outer: area,
            canvas,
            border_type,
        });
    }

    let has_header = app.ui.show_header && area.height >= 2;
    let header_rows = u16::from(has_header);
    let has_footer =
        app.ui.show_footer && area.height.saturating_sub(header_rows) >= 2;
    let footer_rows = u16::from(has_footer);
    let canvas_height = area.height.saturating_sub(header_rows + footer_rows);

    if area.width < 4 || canvas_height == 0 {
        return None;
    }

    let header = has_header.then(|| Rect::new(area.x, area.y, area.width, 1));
    let canvas =
        Rect::new(area.x, area.y + header_rows, area.width, canvas_height);
    let footer = has_footer.then(|| {
        Rect::new(area.x, area.y + header_rows + canvas_height, area.width, 1)
    });

    Some(FrameMode::Flat {
        header,
        canvas,
        footer,
    })
}

/// Renders the entire graph TUI (frame/bars, canvas, and optional help popup)
/// into `buf` within `area`.
pub fn render(app: &mut App, area: Rect, buf: &mut Buffer) {
    let Some(layout) = compute_layout(app, area) else {
        return;
    };

    Clear.render(area, buf);
    buf.set_style(area, Style::new().bg(app.theme.canvas_bg));

    match layout {
        FrameMode::Framed {
            outer,
            canvas,
            border_type,
        } => {
            let (graph_area, drawer_area) = split_drawer(app, canvas);
            app.set_canvas_area(graph_area);
            app.drawer.area = drawer_area;
            render_frame_border(app, outer, border_type, buf);
            render_canvas(app, graph_area, buf);
            if !drawer_area.is_empty() {
                drawer::render(app, drawer_area, buf);
            }
        }
        FrameMode::Flat {
            header,
            canvas,
            footer,
        } => {
            let (graph_area, drawer_area) = split_drawer(app, canvas);
            app.set_canvas_area(graph_area);
            app.drawer.area = drawer_area;
            render_canvas(app, graph_area, buf);
            if !drawer_area.is_empty() {
                drawer::render(app, drawer_area, buf);
            }
            if let Some(header_area) = header {
                render_flat_header(app, header_area, buf);
            }
            if let Some(footer_area) = footer {
                render_flat_footer(app, footer_area, buf);
            }
        }
    }

    if app.show_help {
        render_help_overlay(app, area, buf);
    }
}

/// Splits `canvas` into `(graph_area, drawer_area)` when the right-side
/// control drawer is open and enough terminal columns exist.
fn split_drawer(app: &App, canvas: Rect) -> (Rect, Rect) {
    if !app.drawer.open || canvas.width < 48 || canvas.height < 8 {
        return (canvas, Rect::default());
    }
    let dw = app.ui.drawer_width.clamp(28, canvas.width / 2);
    let gw = canvas.width.saturating_sub(dw);
    (
        Rect::new(canvas.x, canvas.y, gw, canvas.height),
        Rect::new(canvas.x + gw, canvas.y, dw, canvas.height),
    )
}

/// Renders the outer hairline border with embedded header and footer spans.
fn render_frame_border(
    app: &App,
    area: Rect,
    border_type: BorderType,
    buf: &mut Buffer,
) {
    let border_style =
        Style::new().fg(app.theme.border).bg(app.theme.canvas_bg);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(border_type)
        .border_style(border_style)
        .style(Style::new().bg(app.theme.canvas_bg));

    if app.ui.show_header {
        block = block.title_top(build_top_left_line(app, app.theme.canvas_bg));
        let top_right = build_top_right_line(app, app.theme.canvas_bg);
        if !top_right.spans.is_empty() {
            block = block.title_top(top_right.right_aligned());
        }
    }

    if app.ui.show_footer {
        let bottom_left = build_bottom_left_line(app, app.theme.canvas_bg);
        if !bottom_left.spans.is_empty() {
            block = block.title_bottom(bottom_left);
        }
        let bottom_right = build_bottom_right_line(app, app.theme.canvas_bg);
        if !bottom_right.spans.is_empty() {
            block = block.title_bottom(bottom_right.right_aligned());
        }
    }

    block.render(area, buf);
}

/// Builds the top-left title line with icon, title, and node/link counts.
fn build_top_left_line(app: &App, bg: ratatui::style::Color) -> Line<'static> {
    let icon = format!(" {} ", app.ui.badge_icon);
    let title = format!("{} ", app.ui.title);
    let total = app.graph.nodes.len();
    let vis = app.visible_count();
    let counts = if vis < total {
        format!(" {vis}/{total} nodes · {} links ", app.graph.edges.len())
    } else {
        format!(" {total} nodes · {} links ", app.graph.edges.len())
    };

    Line::from(vec![
        Span::styled(
            icon,
            Style::new()
                .fg(app.theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            title,
            Style::new()
                .fg(app.theme.fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(counts, Style::new().fg(app.theme.dim).bg(bg)),
    ])
}

/// Builds the top-right status line (search prompt, live indicator, settling).
fn build_top_right_line(app: &App, bg: ratatui::style::Color) -> Line<'static> {
    let mut spans = Vec::new();

    if app.mode == InputMode::Search || !app.query.is_empty() {
        let n = search_nodes(&app.graph, &app.query).len();
        let text = format!(
            " /{} ({} match{}) ",
            app.query,
            n,
            if n == 1 { "" } else { "es" },
        );
        let color = if n == 0 {
            app.theme.dim
        } else {
            app.theme.accent2
        };
        spans.push(Span::styled(
            text,
            Style::new().fg(color).bg(bg).add_modifier(Modifier::BOLD),
        ));
        return Line::from(spans);
    }

    if app.live_connected {
        spans.push(Span::styled(
            " ● live ",
            Style::new().fg(app.theme.accent).bg(bg),
        ));
    }

    if app.ui.show_settling && !app.sim.is_settled() {
        spans.push(Span::styled(
            format!(" ◌ {} ", app.ui.settling_text),
            Style::new().fg(app.theme.accent2).bg(bg),
        ));
    }

    Line::from(spans)
}

/// Builds the bottom-left focus subtitle or empty-graph message.
fn build_bottom_left_line(
    app: &App,
    bg: ratatui::style::Color,
) -> Line<'static> {
    if let Some(line) = hovered_edge_line(app, bg) {
        line
    } else if let Some(line) = path_line(app, bg) {
        line
    } else if let Some(idx) = app.focus_node() {
        let node = &app.graph.nodes[idx];
        let dot_color = if app.hover_or_selected_is_active(idx) {
            app.theme.accent2
        } else {
            resolve_group_color(node, &app.groups).unwrap_or_else(|| {
                app.theme.node_color(node.color, node.group.as_deref())
            })
        };
        let mut spans = vec![
            Span::styled(" ● ", Style::new().fg(dot_color).bg(bg)),
            Span::styled(
                format!("{} ", node.subtitle),
                Style::new().fg(app.theme.fg).bg(bg),
            ),
            Span::styled(
                format!(
                    "· {} link{} ",
                    node.degree,
                    if node.degree == 1 { "" } else { "s" },
                ),
                Style::new().fg(app.theme.dim).bg(bg),
            ),
        ];
        if app.sim.is_pinned(idx) {
            spans.push(Span::styled(
                "◈ pinned ",
                Style::new().fg(app.theme.accent).bg(bg),
            ));
        }
        let diag = node.diagnostics;
        if app.ui.show_diagnostics {
            let plural = |n: u32| if n == 1 { "" } else { "s" };
            if diag.errors > 0 {
                spans.push(Span::styled(
                    format!("● {} error{} ", diag.errors, plural(diag.errors)),
                    Style::new().fg(app.theme.error).bg(bg),
                ));
            }
            if diag.warnings > 0 {
                spans.push(Span::styled(
                    format!(
                        "● {} warning{} ",
                        diag.warnings,
                        plural(diag.warnings)
                    ),
                    Style::new().fg(app.theme.warn).bg(bg),
                ));
            }
        }
        let git = node.git_status;
        if app.ui.show_git_status && git.is_changed() {
            let (tag, color) = if git.conflict {
                ("conflict", app.theme.git_conflict)
            } else if git.staged && git.modified {
                ("staged+mod", app.theme.git_modified)
            } else if git.modified {
                ("modified", app.theme.git_modified)
            } else if git.staged {
                ("staged", app.theme.git_staged)
            } else {
                ("untracked", app.theme.git_untracked)
            };
            spans.push(Span::styled(
                format!("● {tag} "),
                Style::new().fg(color).bg(bg),
            ));
        }
        Line::from(spans)
    } else if app.graph.nodes.is_empty() {
        Line::from(Span::styled(
            format!(" {} ", app.ui.empty_message),
            Style::new().fg(app.theme.dim).bg(bg),
        ))
    } else {
        Line::default()
    }
}

/// Builds the bottom-right zoom, label mode, and help pills.
fn build_bottom_right_line(
    app: &App,
    bg: ratatui::style::Color,
) -> Line<'static> {
    let mut spans = Vec::new();
    let muted = Style::new().fg(app.theme.dim).bg(bg);

    if app.ui.show_zoom_badge {
        let zoom_pct = (100.0 / app.camera.scale.max(1e-4)).round() as u32;
        spans.push(Span::styled(format!(" {zoom_pct}% "), muted));
    }
    if app.ui.show_label_mode_badge {
        spans.push(Span::styled(
            format!(" labels:{} ", app.label_mode.as_str()),
            muted,
        ));
    }
    if app.ui.show_hints {
        spans.push(Span::styled(" c panel · ? help ", muted));
    }

    Line::from(spans)
}

/// Path nodes listed in full in the footer; longer paths elide the middle.
const PATH_FOOTER_NODES: usize = 6;

/// Describes the `P` path view for the footer: the hop chain, a missing
/// path, or the anchor awaiting a target. `None` without a path view.
fn path_line(app: &App, bg: Color) -> Option<Line<'static>> {
    let view = app.path.as_ref()?;
    let label = |i: usize| app.graph.nodes[i].label.clone();
    let color = Style::new().fg(app.theme.path).bg(bg);
    let text = Style::new().fg(app.theme.fg).bg(bg);
    let dim = Style::new().fg(app.theme.dim).bg(bg);
    let mut spans = vec![Span::styled(" ⤳ ", color)];
    let files = |n: usize| if n == 1 { "file" } else { "files" };
    match (view.to, &view.path) {
        _ if view.is_impact() && view.changed.is_empty() => {
            spans.push(Span::styled("no changed files in this graph", text));
        }
        (Some(to), Some(path)) if path.hops.is_empty() => {
            spans.push(Span::styled(label(to), text));
            spans.push(Span::styled(" · changed itself", dim));
        }
        (Some(_), Some(path)) => {
            let n = path.nodes.len();
            let elide = n > PATH_FOOTER_NODES;
            let half = PATH_FOOTER_NODES / 2;
            for (k, &node) in path.nodes.iter().enumerate() {
                if elide && k >= half && k < n - half {
                    if k == half {
                        spans.push(Span::styled(" … ", dim));
                    }
                    continue;
                }
                if k > 0 && !(elide && k == n - half) {
                    let arrow = match path.hops[k - 1] {
                        Hop::Forward => " → ",
                        Hop::Backward => " ← ",
                        Hop::Undirected => " — ",
                    };
                    spans.push(Span::styled(arrow, dim));
                }
                spans.push(Span::styled(label(node), text));
            }
            let hops = n - 1;
            let plural = if hops == 1 { "" } else { "s" };
            spans.push(Span::styled(format!(" · {hops} hop{plural}"), dim));
            if path.ignored_direction {
                spans.push(Span::styled(" · ignoring direction", dim));
            }
            spans.push(Span::styled(" · Q quickfix", dim));
        }
        (Some(to), None) => {
            let what = match view.from {
                Some(from) => {
                    format!("no path {} ⇢ {}", label(from), label(to))
                }
                None => format!("no change reaches {}", label(to)),
            };
            spans.push(Span::styled(what, text));
            if app.ui.path_direction == PathDirection::Directed {
                spans.push(Span::styled(" (directed)", dim));
            }
        }
        (None, _) => {
            let n = view.changed.len();
            let what = match view.from {
                Some(from) => format!("path from {}", label(from)),
                None => format!("impact of {n} changed {}", files(n)),
            };
            spans.push(Span::styled(what, text));
            spans.push(Span::styled(" · hover or select a target", dim));
        }
    }
    let key = if view.is_impact() { "I" } else { "P" };
    spans.push(Span::styled(format!(" · {key} clear "), dim));
    Some(Line::from(spans))
}

/// Describes the hovered edge (`source → target · kind`) for the footer, or
/// `None` when no edge is hovered.
fn hovered_edge_line(app: &App, bg: Color) -> Option<Line<'static>> {
    let (a, b) = app.hovered_edge?;
    let pos = app
        .graph
        .edges
        .binary_search_by_key(&(a, b), |e| (e.a, e.b))
        .ok()?;
    let edge = &app.graph.edges[pos];
    let (src, dst, arrow) = match edge.dir_from {
        Some(from) if edge.directed => {
            (from, if from == a { b } else { a }, "→")
        }
        _ => (a, b, "—"),
    };
    let label = |i: usize| app.graph.nodes[i].label.clone();
    let mut spans = vec![
        Span::styled(" ⟋ ", Style::new().fg(app.theme.edge_active).bg(bg)),
        Span::styled(
            format!("{} {arrow} {} ", label(src), label(dst)),
            Style::new().fg(app.theme.fg).bg(bg),
        ),
    ];
    if let Some(kind) = &edge.kind {
        spans.push(Span::styled(
            format!("· {kind} "),
            Style::new().fg(app.theme.dim).bg(bg),
        ));
    }
    spans.push(Span::styled(
        "· ⏎ jump ",
        Style::new().fg(app.theme.dim).bg(bg),
    ));
    Some(Line::from(spans))
}

/// Renders the layered graph [`Canvas`] (dot grid, resting edges, focused
/// edges, nodes, labels).
fn render_canvas(app: &App, canvas_area: Rect, buf: &mut Buffer) {
    let opts = CanvasOpts {
        fast: true,
        cull: true,
        flow_t: app.flow_seconds(),
        threads: app.ui.render_threads,
        par_min: PAR_EDGES_PER_THREAD,
        mask_min: MASK_MIN_FILL,
    };
    render_canvas_with(app, canvas_area, buf, opts);
}

/// Rendering strategy switches (tests compare every combination).
#[derive(Clone, Copy)]
struct CanvasOpts {
    /// Paint dense Braille layers with [`BrailleRaster`].
    fast: bool,
    /// Skip edges and nodes that cannot reach the viewport.
    cull: bool,
    /// Flow animation clock in seconds.
    flow_t: f64,
    /// Configured paint threads (`0` = all cores).
    threads: usize,
    /// Minimum edges per thread for parallel line painting.
    par_min: usize,
    /// Minimum share of the canvas's dots a single-color tier must paint
    /// (counting repeats) to go through a mask.
    mask_min: f32,
}

/// One dot-painted canvas layer, drawable on any [`DotPainter`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// World-space background dot grid.
    Grid,
    /// Edge lines of one tier.
    Lines(Tier),
    /// Arrowheads and flow particles of one tier.
    Markers(Tier),
    /// [`NodeStyle::Disc`] nodes.
    DiscNodes,
    /// Diagnostic badges beside nodes.
    Badges,
}

/// Edge draw tiers, bottom to top.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tier {
    /// Edges with no emphasis.
    Resting,
    /// Edges on the `P` path.
    Path,
    /// Edges touching the focused node, or hovered.
    Focused,
}

/// Edge draw items split by [`Tier`].
#[derive(Default)]
struct Tiers {
    /// [`Tier::Resting`] edges.
    resting: Vec<EdgeDraw>,
    /// [`Tier::Path`] edges.
    path: Vec<EdgeDraw>,
    /// [`Tier::Focused`] edges.
    focused: Vec<EdgeDraw>,
}

impl Tiers {
    /// Appends `other`'s edges after this one's, tier by tier.
    fn extend(&mut self, other: Tiers) {
        self.resting.extend(other.resting);
        self.path.extend(other.path);
        self.focused.extend(other.focused);
    }

    /// Edges of `tier`.
    fn get(&self, tier: Tier) -> &[EdgeDraw] {
        match tier {
            Tier::Resting => &self.resting,
            Tier::Path => &self.path,
            Tier::Focused => &self.focused,
        }
    }
}

/// Nodes and edges of the active `P` path view.
#[derive(Default)]
struct PathMarks {
    /// Anchor and (once chosen) target.
    ends: Option<(Option<usize>, Option<usize>)>,
    /// Path nodes, including both ends.
    nodes: FnvSet<usize>,
    /// Path edges as `(min, max)` node pairs.
    edges: FnvSet<(usize, usize)>,
    /// Whether a target is chosen, so the path takes over emphasis.
    shown: bool,
}

impl PathMarks {
    /// Collects the path view's nodes and edges.
    fn new(app: &App) -> Self {
        let mut marks = Self::default();
        let Some(view) = &app.path else {
            return marks;
        };
        marks.ends = Some((view.from, view.to));
        marks.nodes.extend(view.from);
        if view.from.is_none() {
            // An impact view without a path yet points out the changes.
            marks.nodes.extend(view.changed.iter().copied());
        }
        if let Some(to) = view.to {
            marks.nodes.insert(to);
            marks.shown = true;
        }
        if let Some(path) = &view.path {
            marks.nodes.extend(path.nodes.iter().copied());
            for w in path.nodes.windows(2) {
                marks.edges.insert((w[0].min(w[1]), w[0].max(w[1])));
            }
        }
        marks
    }

    /// Whether `i` is the path's anchor or target.
    fn is_end(&self, i: usize) -> bool {
        self.ends
            .is_some_and(|(from, to)| from == Some(i) || to == Some(i))
    }
}

/// Sorts visible, on-screen edges into resting, path, and focused tiers
/// with their trimmed geometry and colors.
struct EdgeClassifier<'a> {
    /// Application state being drawn.
    app: &'a App,
    /// Per-frame edge geometry constants.
    consts: EdgeConsts,
    /// Drawn radius of every node.
    radii: &'a [f32],
    /// Viewport `[left, right, bottom, top]` grown by the cull margin.
    cull: [f32; 4],
    /// Focused node.
    focus: Option<usize>,
    /// Hovered edge endpoints.
    edge_hover: Option<(usize, usize)>,
    /// Whether non-incident edges are dimmed.
    dim_others: bool,
    /// LOD fade of resting edges toward `bg`.
    edge_fade: f32,
    /// Active path view.
    marks: &'a PathMarks,
}

impl EdgeClassifier<'_> {
    /// Returns draw items for `edges` split by tier, in order.
    fn classify(&self, edges: &[Edge]) -> Tiers {
        let app = self.app;
        let node_count = app.graph.nodes.len();
        let [left, right, bottom, top] = self.cull;
        let mut tiers = Tiers {
            resting: Vec::with_capacity(edges.len()),
            ..Tiers::default()
        };
        let on_path = |edge: &Edge| {
            !self.marks.edges.is_empty()
                && self.marks.edges.contains(&(edge.a, edge.b))
        };
        for edge in edges {
            if edge.a >= node_count
                || edge.b >= node_count
                || !app.is_visible(edge.a)
                || !app.is_visible(edge.b)
            {
                continue;
            }
            // An edge never leaves its endpoints' bounding box.
            let (ax, ay) = app.sim.pos(edge.a);
            let (bx, by) = app.sim.pos(edge.b);
            if ax.max(bx) < left
                || ax.min(bx) > right
                || ay.max(by) < bottom
                || ay.min(by) > top
            {
                continue;
            }
            let Some(geom) = edge_geometry(app, &self.consts, self.radii, edge)
            else {
                continue;
            };
            let hovered = self.edge_hover == Some((edge.a, edge.b));
            if !hovered && on_path(edge) {
                tiers.path.push(EdgeDraw {
                    geom,
                    color: app.theme.path,
                    incident: true,
                });
                continue;
            }
            let incident = self.focus == Some(edge.a)
                || self.focus == Some(edge.b)
                || hovered;
            let mut color =
                edge_color(app, edge, self.focus, incident, self.dim_others);
            if !incident && self.edge_fade > 0.0 {
                color = mix(color, app.theme.bg, self.edge_fade);
            }
            let item = EdgeDraw {
                geom,
                color,
                incident,
            };
            if incident {
                tiers.focused.push(item);
            } else {
                tiers.resting.push(item);
            }
        }
        tiers
    }
}

/// Per-frame state shared by the canvas passes.
struct Frame<'a> {
    /// Application state being drawn.
    app: &'a App,
    /// Focused node (none while an edge is hovered).
    focus: Option<usize>,
    /// Hovered edge endpoints.
    edge_hover: Option<(usize, usize)>,
    /// Whether nodes outside the spotlight are dimmed.
    dim_others: bool,
    /// Canvas resolution in sub-cell points.
    dot_res: (f64, f64),
    /// Flow animation clock in seconds.
    flow_t: f64,
    /// Background grid points.
    grid_points: Vec<(f64, f64)>,
    /// Edge draw items by tier.
    tiers: Tiers,
    /// Active path view.
    marks: PathMarks,
    /// Enabled color-group rules.
    groups: CompiledGroups,
    /// Viewport `[left, right, bottom, top]` grown by the cull margin.
    cull: [f32; 4],
    /// Drawn radius of every node ([`App::node_visual_radius`]). Every link
    /// and pass needs these, and a dense list spares them the node records.
    radii: Vec<f32>,
}

impl<'a> Frame<'a> {
    /// Gathers per-frame state and classifies visible edges into tiers.
    fn new(app: &'a App, canvas_area: Rect, opts: CanvasOpts) -> Self {
        let (x_bounds, y_bounds) = app.camera.viewport_bounds(canvas_area);
        // A hovered edge takes over emphasis: just it and its two endpoints.
        let edge_hover = app.hovered_edge;
        // A shown path does too, highlighting just the path.
        let marks = PathMarks::new(app);
        let focus = if edge_hover.is_some() || marks.shown {
            None
        } else {
            app.focus_node()
        };
        // Only a hovered or user-picked node (or a hovered edge or path) dims
        // the rest of the graph; the host's active buffer is highlighted
        // without greying everything out.
        let dim_others = app.spotlight_node().is_some()
            || edge_hover.is_some()
            || marks.shown;
        let (sub_x, sub_y) = app.ui.marker.sub_cells();
        let dot_res = (
            f64::from(canvas_area.width) * f64::from(sub_x),
            f64::from(canvas_area.height) * f64::from(sub_y),
        );

        // Zoomed-out LOD: fade resting edges so dense regions read as
        // structure rather than a solid hairball.
        let edge_fade = (1.0 - app.zoom_detail()) * LOD_EDGE_FADE;
        let margin = if opts.cull {
            f64::from(dot_size(app) * CULL_MARGIN_DOTS)
        } else {
            f64::INFINITY
        };
        let cull = [
            (x_bounds[0] - margin) as f32,
            (x_bounds[1] + margin) as f32,
            (y_bounds[0] - margin) as f32,
            (y_bounds[1] + margin) as f32,
        ];
        let radius_factor = app.visual_radius_factor();
        let radii: Vec<f32> = (0..app.graph.nodes.len())
            .map(|i| app.node_radius(i) * radius_factor)
            .collect();
        let classifier = EdgeClassifier {
            app,
            consts: EdgeConsts::new(app),
            radii: &radii,
            cull,
            focus,
            edge_hover,
            dim_others,
            edge_fade,
            marks: &marks,
        };
        let edges = &app.graph.edges;
        // Classifying is cheap per edge (most are culled when zoomed in), so
        // it needs more work per thread than painting to beat spawn costs.
        let per_thread = opts.par_min.max(1) * CHEAP_PAR_FACTOR;
        let threads = worker_threads(opts.threads, edges.len() / per_thread);
        let tiers = if threads < 2 {
            classifier.classify(edges)
        } else {
            // Chunks concatenate in order, so tiers keep edge order.
            let parts: Vec<_> = std::thread::scope(|scope| {
                let handles: Vec<_> = edges
                    .chunks(edges.len().div_ceil(threads))
                    .map(|chunk| {
                        let classifier = &classifier;
                        scope.spawn(move || classifier.classify(chunk))
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("edge classify thread panicked"))
                    .collect()
            });
            let mut tiers = Tiers::default();
            for part in parts {
                tiers.extend(part);
            }
            tiers
        };

        Self {
            app,
            focus,
            edge_hover,
            dim_others,
            dot_res,
            flow_t: opts.flow_t,
            grid_points: compute_grid_points(app, x_bounds, y_bounds),
            tiers,
            marks,
            groups: CompiledGroups::new(&app.groups),
            cull,
            radii,
        }
    }

    /// Whether node `i`, drawn up to `reach` world units from its center,
    /// may touch the viewport (plus the cull margin).
    fn near_view(&self, i: usize, reach: f32) -> bool {
        let (x, y) = self.app.sim.pos(i);
        let [left, right, bottom, top] = self.cull;
        x + reach >= left
            && x - reach <= right
            && y + reach >= bottom
            && y - reach <= top
    }

    /// Layer passes in draw order, below classic nodes and labels.
    ///
    /// Edges render in three tiers (resting, path, then focused on top),
    /// each split into a line layer and a marker layer (arrowheads + flow
    /// particles). Braille cells carry one foreground color and later layers
    /// replace whole cells, so emphasized edges and markers stay crisp
    /// instead of tinting, or being recolored by, crossing lines.
    fn edge_passes() -> [Pass; 7] {
        [
            Pass::Grid,
            Pass::Lines(Tier::Resting),
            Pass::Markers(Tier::Resting),
            Pass::Lines(Tier::Path),
            Pass::Markers(Tier::Path),
            Pass::Lines(Tier::Focused),
            Pass::Markers(Tier::Focused),
        ]
    }

    /// Whether `i` is an endpoint of the hovered edge.
    fn is_edge_end(&self, i: usize) -> bool {
        self.edge_hover.is_some_and(|(a, b)| i == a || i == b)
    }

    /// Resolves node `i`'s draw color: group rule, own color, or theme
    /// group color, then focus/active accents or spotlight dimming. Theme
    /// colors depend only on the group name, so `cache` resolves each
    /// distinct group once per frame.
    fn node_color<'n>(
        &self,
        i: usize,
        node: &'n Node,
        cache: &mut GroupCache<'n>,
    ) -> Color {
        let app = self.app;
        let base =
            self.groups.resolve(node).or(node.color).unwrap_or_else(|| {
                *cache.entry(node.group.as_deref()).or_insert_with(|| {
                    app.theme.node_color(None, node.group.as_deref())
                })
            });
        if self.marks.nodes.contains(&i) {
            app.theme.path
        } else if Some(i) == self.focus {
            app.theme.accent2
        } else if node.active {
            app.theme.accent
        } else if self.dim_others
            && !self.is_edge_end(i)
            && self.focus.is_none_or(|f| !app.graph.are_neighbors(f, i))
        {
            mix(base, app.theme.bg, app.theme.node_dim_factor)
        } else {
            base
        }
    }

    /// Paints `pass` onto `d`, returning `true` if it may have drawn
    /// anything (so a layer is worth finishing).
    fn run<D: DotPainter>(&self, pass: Pass, d: &mut D) -> bool {
        let app = self.app;
        match pass {
            Pass::Grid => {
                for &(x, y) in &self.grid_points {
                    if let Some((gx, gy)) = d.get_point(x, y) {
                        d.paint(gx, gy, app.theme.grid);
                    }
                }
                !self.grid_points.is_empty()
            }
            Pass::Lines(tier) => {
                let items = self.tiers.get(tier);
                for item in items {
                    draw_edge_line(d, app, item);
                }
                !items.is_empty()
            }
            Pass::Markers(tier) => {
                let mut marked = false;
                let mut stamps = Stamps::default();
                for item in self.tiers.get(tier) {
                    marked |= draw_edge_markers(
                        d,
                        &mut stamps,
                        app,
                        item,
                        self.flow_t,
                        self.dot_res,
                    );
                }
                marked
            }
            Pass::DiscNodes => {
                self.disc_nodes(d, 0..app.graph.nodes.len());
                true
            }
            Pass::Badges => self.draw_badges(d),
        }
    }

    /// Draws [`NodeStyle::Disc`] nodes with indices in `range`.
    fn disc_nodes<D: DotPainter>(&self, d: &mut D, range: Range<usize>) {
        let app = self.app;
        let mut cache = GroupCache::default();
        let mut stamps = Stamps::default();
        for i in range {
            let radius = self.radii[i];
            if app.is_visible(i) && self.near_view(i, radius) {
                let node = &app.graph.nodes[i];
                let color = self.node_color(i, node, &mut cache);
                let ring = Some(i) == self.focus || self.marks.is_end(i);
                let (node, res) = ((i, radius), self.dot_res);
                draw_disc_node(d, &mut stamps, app, node, color, ring, res);
            }
        }
    }

    /// Runs `pass` on `raster`, splitting edge lines and disc nodes of
    /// large frames across up to `opts.threads` threads.
    fn run_fast(
        &self,
        pass: Pass,
        raster: &mut BrailleRaster,
        opts: CanvasOpts,
    ) -> bool {
        let app = self.app;
        let (len, per_thread) = match pass {
            Pass::Lines(tier) => (self.tiers.get(tier).len(), 1),
            Pass::DiscNodes => (app.graph.nodes.len(), CHEAP_PAR_FACTOR),
            _ => (0, 1),
        };
        let per_thread = opts.par_min.max(1) * per_thread;
        let threads = worker_threads(opts.threads, len / per_thread);
        if let Pass::Lines(tier) = pass
            && let Some(color) = self.mask_color(tier, opts.mask_min)
        {
            self.mask_lines(tier, color, raster, threads);
            return true;
        }
        if threads < 2 {
            return self.run(pass, raster);
        }
        let blank = || raster.blank();
        let parts =
            paint_chunks(len, threads, blank, |part, range| match pass {
                Pass::Lines(tier) => {
                    for item in &self.tiers.get(tier)[range] {
                        draw_edge_line(part, app, item);
                    }
                }
                _ => self.disc_nodes(part, range),
            });
        for part in &parts {
            raster.merge(part);
        }
        true
    }

    /// The color of `tier`'s lines, if they share one and paint at least
    /// `min_fill` of the canvas's dots.
    fn mask_color(&self, tier: Tier, min_fill: f32) -> Option<Color> {
        let items = self.tiers.get(tier);
        let color = items.first()?.color;
        let taper = self.app.ui.edge_taper;
        let mut length = 0.0;
        for item in items {
            if item.color != color || (taper && item.geom.directed) {
                return None;
            }
            length += item.geom.len;
        }
        let dots = length / dot_size(self.app).max(1e-6);
        let canvas = (self.dot_res.0 * self.dot_res.1) as f32;
        (dots >= min_fill * canvas).then_some(color)
    }

    /// Paints `tier`'s lines in `color` through a dot mask.
    fn mask_lines(
        &self,
        tier: Tier,
        color: Color,
        raster: &mut BrailleRaster,
        threads: usize,
    ) {
        let items = self.tiers.get(tier);
        let view = &*raster;
        let to64 = |(x, y): (f32, f32)| (f64::from(x), f64::from(y));
        let mut parts = paint_chunks(
            items.len(),
            threads,
            || view.mask(),
            |mask, range| {
                for item in &items[range] {
                    let (p, q) = (to64(item.geom.start), to64(item.geom.end));
                    if let Some((a, b)) = view.project_line(p, q) {
                        mask.line(a, b);
                    }
                }
            },
        );
        if let Some(mut mask) = parts.pop() {
            for part in &parts {
                mask.merge(part);
            }
            raster.paint_mask(&mask, color);
        }
    }

    /// Draws diagnostic (top-right) and git status (top-left) badges just
    /// outside each node. Returns `true` if any were drawn.
    fn draw_badges<D: DotPainter>(&self, d: &mut D) -> bool {
        let app = self.app;
        if !app.ui.show_diagnostics && !app.ui.show_git_status {
            return false;
        }
        let mut any = false;
        let stamps = &mut Stamps::default();
        let dot = dot_size(app);
        for (i, node) in app.graph.nodes.iter().enumerate() {
            if !app.is_visible(i) {
                continue;
            }
            let diag = node.diagnostics;
            let show_diag =
                app.ui.show_diagnostics && diag.errors + diag.warnings > 0;
            let git = node.git_status;
            let show_git = app.ui.show_git_status && git.is_changed();
            if !show_diag && !show_git {
                continue;
            }
            let r = self.radii[i];
            if !self.near_view(i, r) {
                continue;
            }
            let (x, y) = app.sim.pos(i);
            let off = r + dot * DIAG_BADGE_GAP_DOTS;
            if show_diag {
                let color = if diag.errors > 0 {
                    app.theme.error
                } else {
                    app.theme.warn
                };
                Disc {
                    x: f64::from(x + off * 0.8),
                    y: f64::from(y + off * 0.8),
                    outer: f64::from(dot * DIAG_BADGE_RADIUS_DOTS),
                    inner: 0.0,
                    color,
                    res: self.dot_res,
                }
                .raster(d, stamps);
                any = true;
            }
            if show_git {
                let color = if git.conflict {
                    app.theme.git_conflict
                } else if git.modified {
                    app.theme.git_modified
                } else if git.staged {
                    app.theme.git_staged
                } else {
                    app.theme.git_untracked
                };
                Disc {
                    x: f64::from(x - off * 0.8),
                    y: f64::from(y + off * 0.8),
                    outer: f64::from(dot * DIAG_BADGE_RADIUS_DOTS),
                    inner: 0.0,
                    color,
                    res: self.dot_res,
                }
                .raster(d, stamps);
                any = true;
            }
        }
        any
    }

    /// Draws classic (`solid`/`ring`) nodes with halos and pinned markers.
    fn draw_classic_nodes(&self, ctx: &mut Context<'_>) {
        let app = self.app;
        let focus = self.focus;
        let mut cache = GroupCache::default();
        let stamps = RefCell::new(Stamps::default());
        for (i, node) in app.graph.nodes.iter().enumerate() {
            if !app.is_visible(i) {
                continue;
            }
            let color = self.node_color(i, node, &mut cache);
            let (x, y) = app.sim.pos(i);
            let radius = self.radii[i];
            let xf = f64::from(x);
            let yf = f64::from(y);
            let rf = f64::from(radius);

            // Zoomed out (LOD), classic nodes use the disc geometry and its
            // dot-exact rasterizer: ratatui circles inflate small radii into
            // 3x3 blocks, which is what made them blobby.
            if app.classic_blend() < 1.0 {
                let dot = f64::from(dot_size(app));
                let ring =
                    app.ui.node_style == NodeStyle::Ring || node.degree == 0;
                let inner = if ring && rf > dot * 1.5 {
                    rf - dot * 0.6
                } else {
                    0.0
                };
                let disc = Disc {
                    x: xf,
                    y: yf,
                    outer: rf,
                    inner,
                    color,
                    res: self.dot_res,
                };
                ctx.draw(&CanvasDisc(disc, &stamps));
                continue;
            }

            if node.active {
                let halo_r = rf * f64::from(app.ui.active_halo_ratio.max(1.05));
                ctx.draw(&Circle {
                    x: xf,
                    y: yf,
                    radius: halo_r,
                    color: app.theme.halo,
                });
            }
            if Some(i) == focus || self.marks.is_end(i) {
                let halo_r = rf * f64::from(app.ui.focus_halo_ratio.max(1.05));
                ctx.draw(&Circle {
                    x: xf,
                    y: yf,
                    radius: halo_r,
                    color: mix(color, app.theme.bg, 0.35),
                });
            }

            // Connected nodes draw as filled orbs in Solid mode; orphans stay
            // hollow rings so hubs stand out immediately.
            if app.ui.node_style == NodeStyle::Solid && node.degree > 0 {
                let ring_step = (app.camera.scale * 0.45).max(0.12);
                let mut cur = radius;
                let mut rings = 0usize;
                while cur > 0.05 && rings < MAX_FILL_RINGS {
                    ctx.draw(&Circle {
                        x: xf,
                        y: yf,
                        radius: f64::from(cur),
                        color,
                    });
                    cur -= ring_step;
                    rings += 1;
                }
            } else {
                ctx.draw(&Circle {
                    x: xf,
                    y: yf,
                    radius: rf,
                    color,
                });
            }

            let center = [(xf, yf)];
            ctx.draw(&Points {
                coords: &center,
                color: if app.sim.is_pinned(i) {
                    app.theme.pinned
                } else {
                    color
                },
            });

            if app.sim.is_pinned(i) {
                ctx.draw(&Circle {
                    x: xf,
                    y: yf,
                    radius: f64::from(radius * app.ui.pinned_ring_ratio),
                    color: app.theme.pinned,
                });
            }
        }
    }
}

/// Paints `0..len` split into `threads` ordered chunks, each onto its own
/// `blank()` canvas on a scoped thread (the last on this one), and returns
/// the canvases in order.
fn paint_chunks<T, F>(
    len: usize,
    threads: usize,
    blank: impl Fn() -> T,
    paint: F,
) -> Vec<T>
where
    T: Send,
    F: Fn(&mut T, Range<usize>) + Sync,
{
    let threads = threads.max(1);
    let paint = &paint;
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        let mut last = blank();
        for t in 0..threads {
            let range = len * t / threads..len * (t + 1) / threads;
            if t + 1 == threads {
                paint(&mut last, range);
            } else {
                let mut part = blank();
                handles.push(scope.spawn(move || {
                    paint(&mut part, range);
                    part
                }));
            }
        }
        let mut parts: Vec<T> = handles
            .into_iter()
            .map(|h| h.join().expect("paint thread panicked"))
            .collect();
        parts.push(last);
        parts
    })
}

/// Adapts a closure to a ratatui [`Shape`] so a [`Pass`] can paint through
/// the canvas [`Painter`].
struct Batch<F>(F);

impl<F: Fn(&mut Painter<'_, '_>)> Shape for Batch<F> {
    fn draw(&self, painter: &mut Painter<'_, '_>) {
        (self.0)(painter);
    }
}

/// Runs `pass` on the canvas context, finishing a layer if it drew.
fn run_on_canvas(frame: &Frame<'_>, pass: Pass, ctx: &mut Context<'_>) {
    let drew = std::cell::Cell::new(false);
    ctx.draw(&Batch(|p: &mut Painter<'_, '_>| {
        drew.set(frame.run(pass, p))
    }));
    if drew.get() {
        ctx.layer();
    }
}

/// Renders the canvas. With `fast` and a Braille marker, the dense layers
/// (grid, edges, and disc nodes with their badges) are painted by a
/// [`BrailleRaster`] straight into `buf`, and ratatui's [`Canvas`] only
/// draws what remains on top (classic nodes, badges, labels). The output is
/// identical either way.
fn render_canvas_with(
    app: &App,
    canvas_area: Rect,
    buf: &mut Buffer,
    opts: CanvasOpts,
) {
    let (x_bounds, y_bounds) = app.camera.viewport_bounds(canvas_area);
    let frame = Frame::new(app, canvas_area, opts);
    let disc = app.ui.node_style == NodeStyle::Disc;
    let mut passes = Frame::edge_passes().to_vec();
    if disc {
        passes.push(Pass::DiscNodes);
        passes.push(Pass::Badges);
    }

    let fast = opts.fast && app.ui.marker == CanvasMarker::Braille;
    if fast {
        let mut raster = BrailleRaster::new(canvas_area, x_bounds, y_bounds);
        for &pass in &passes {
            let drew = frame.run_fast(pass, &mut raster, opts);
            if drew {
                raster.layer();
            }
        }
        raster.flush(canvas_area, buf);
        passes.clear();
    }

    let canvas = Canvas::default()
        .marker(app.ui.marker.to_ratatui())
        .background_color(app.theme.canvas_bg)
        .x_bounds(x_bounds)
        .y_bounds(y_bounds)
        .paint(|ctx| {
            for &pass in &passes {
                run_on_canvas(&frame, pass, ctx);
            }
            if !disc {
                // Halos, filled/ring nodes, and pinned markers, then
                // diagnostic badges on their own layer so they never recolor
                // the node's own cells.
                frame.draw_classic_nodes(ctx);
                ctx.layer();
                run_on_canvas(&frame, Pass::Badges, ctx);
            }
            // Labels (priority-ordered + optional de-collision).
            draw_labels_layer(ctx, &frame, canvas_area, (x_bounds, y_bounds));
        });

    canvas.render(canvas_area, buf);
}

/// Visible, trimmed portion of an edge oriented source -> target.
struct EdgeGeom {
    /// Visible segment start (source side).
    start: (f32, f32),
    /// Visible segment end (target side; the arrow tip for end arrows).
    end: (f32, f32),
    /// Unit direction from `start` to `end`.
    dir: (f32, f32),
    /// Visible segment length in world units.
    len: f32,
    /// Whether the edge has a resolved direction.
    directed: bool,
    /// Whether an arrowhead is drawn with its tip at `end`.
    end_arrow: bool,
}

/// One edge queued for tiered line + marker rendering.
struct EdgeDraw {
    /// Trimmed edge geometry.
    geom: EdgeGeom,
    /// Resolved base line color.
    color: Color,
    /// Whether the edge touches the focused node.
    incident: bool,
}

/// World units per sub-cell point (horizontal) at the current zoom.
fn dot_size(app: &App) -> f32 {
    let (sub_x, _) = app.ui.marker.sub_cells();
    app.camera.scale / f32::from(sub_x)
}

/// Per-frame constants for [`edge_geometry`].
struct EdgeConsts {
    /// World units per sub-cell point.
    dot: f32,
    /// Edges shorter than this are skipped.
    min_len: f32,
    /// Whether nodes use [`NodeStyle::Disc`].
    disc: bool,
    /// How far classic styles have adopted the disc edge gap (LOD).
    lod_gap: f32,
    /// World-space gap between a disc node and its edges.
    gap: f32,
    /// Whether directed edges get an arrowhead at their target end.
    end_arrows: bool,
}

impl EdgeConsts {
    /// Captures the current zoom, style, and arrow settings.
    fn new(app: &App) -> Self {
        let dot = dot_size(app);
        Self {
            dot,
            // Sub-dot edges paint nothing meaningful; with LOD on, skip them.
            min_len: if app.ui.lod { dot } else { 1e-4 },
            // Disc edges stop short of their nodes. Classic styles do too
            // once LOD kicks in (the trim starts hidden under the node and
            // reaches the disc gap as detail drops), so dense zoomed-out
            // graphs thin out the same.
            disc: app.ui.node_style == NodeStyle::Disc,
            lod_gap: 1.0 - app.classic_blend(),
            gap: disc_edge_gap(app),
            end_arrows: app.ui.show_arrows
                && app.ui.arrow_position != ArrowPosition::Middle,
        }
    }
}

/// Computes the visible segment of `edge`, oriented source -> target for
/// directed edges, trimmed clear of disc nodes and of end arrowheads.
fn edge_geometry(
    app: &App,
    k: &EdgeConsts,
    radii: &[f32],
    edge: &Edge,
) -> Option<EdgeGeom> {
    let directed = edge.directed && edge.dir_from.is_some();
    let (src, dst) = match edge.dir_from {
        Some(from) if directed => {
            (from, if from == edge.a { edge.b } else { edge.a })
        }
        _ => (edge.a, edge.b),
    };
    let (x1, y1) = app.sim.pos(src);
    let (x2, y2) = app.sim.pos(dst);
    let (dx, dy) = (x2 - x1, y2 - y1);
    let full = (dx * dx + dy * dy).sqrt();
    if full < k.min_len {
        return None;
    }
    let dir = (dx / full, dy / full);

    let radius = |idx: usize| radii[idx];
    let node_trim = |idx: usize| {
        if k.disc {
            radius(idx) + k.gap
        } else if k.lod_gap > 0.0 {
            radius(idx) + k.gap * k.lod_gap
        } else {
            0.0
        }
    };
    let trim_src = node_trim(src);
    let mut trim_dst = node_trim(dst);
    let mut end_arrow = directed && k.end_arrows;
    if end_arrow {
        let arrow_trim = radius(dst) + k.dot * ARROW_CLEARANCE_DOTS;
        if full - trim_src - arrow_trim >= k.dot * MIN_ARROW_DOTS {
            trim_dst = arrow_trim;
        } else {
            end_arrow = false;
        }
    }
    let len = full - trim_src - trim_dst;
    if len <= 0.0 {
        return None;
    }
    Some(EdgeGeom {
        start: (x1 + dir.0 * trim_src, y1 + dir.1 * trim_src),
        end: (x2 - dir.0 * trim_dst, y2 - dir.1 * trim_dst),
        dir,
        len,
        directed,
        end_arrow,
    })
}

/// Resolves an edge's base color: direction-aware accents when incident to
/// the focused node, otherwise its own/theme color (dimmed while a node is
/// spotlit).
fn edge_color(
    app: &App,
    edge: &Edge,
    focus: Option<usize>,
    incident: bool,
    dim_others: bool,
) -> Color {
    if incident {
        if edge.directed && app.ui.edge_direction_colors {
            return match edge.dir_from {
                Some(from) if Some(from) == focus => app.theme.edge_out,
                Some(_) => app.theme.edge_in,
                None => app.theme.edge_active,
            };
        }
        return app.theme.edge_active;
    }
    let base = edge.color.unwrap_or(app.theme.edge);
    if dim_others {
        mix(base, app.theme.bg, app.theme.edge_dim_factor)
    } else {
        base
    }
}

/// Color along a tapered directed edge at `t` (`0.0` source, `1.0` target).
fn taper_color(app: &App, color: Color, t: f32) -> Color {
    let start = mix(color, app.theme.bg, TAPER_START_DIM);
    let end = mix(color, app.theme.fg, TAPER_END_BOOST);
    mix(start, end, t)
}

/// Draws an edge's line, split into color-graded pieces when tapered.
fn draw_edge_line<D: DotPainter>(d: &mut D, app: &App, item: &EdgeDraw) {
    let g = &item.geom;
    let mut segment = |x1: f32, y1: f32, x2: f32, y2: f32, color: Color| {
        d.line(
            f64::from(x1),
            f64::from(y1),
            f64::from(x2),
            f64::from(y2),
            color,
        );
    };
    if !(g.directed && app.ui.edge_taper) {
        segment(g.start.0, g.start.1, g.end.0, g.end.1, item.color);
        return;
    }
    let cols = g.len / app.camera.scale.max(1e-4);
    let pieces = ((cols / TAPER_PIECE_COLS).ceil() as usize).clamp(2, 48);
    for i in 0..pieces {
        let t0 = i as f32 / pieces as f32;
        let t1 = (i + 1) as f32 / pieces as f32;
        let mid = (t0 + t1) * 0.5;
        segment(
            g.start.0 + g.dir.0 * g.len * t0,
            g.start.1 + g.dir.1 * g.len * t0,
            g.start.0 + g.dir.0 * g.len * t1,
            g.start.1 + g.dir.1 * g.len * t1,
            taper_color(app, item.color, mid),
        );
    }
}

/// Draws arrowheads and flow particles for a directed edge. Returns `true`
/// if anything was painted.
fn draw_edge_markers<D: DotPainter>(
    d: &mut D,
    stamps: &mut Stamps,
    app: &App,
    item: &EdgeDraw,
    flow_t: f64,
    dot_res: (f64, f64),
) -> bool {
    let g = &item.geom;
    if !g.directed {
        return false;
    }
    let mut painted = false;
    let dot = dot_size(app);
    let head_color = if app.ui.edge_taper && !item.incident {
        taper_color(app, item.color, 1.0)
    } else {
        item.color
    };

    let flow_on = match app.ui.edge_flow {
        EdgeFlow::Off => false,
        EdgeFlow::Focus => item.incident,
        EdgeFlow::All => true,
    };
    if flow_on {
        let spacing = FLOW_SPACING_COLS * app.camera.scale;
        let speed = f64::from(app.ui.flow_speed.clamp(0.5, 60.0))
            * f64::from(app.camera.scale);
        let offset = (flow_t * speed).rem_euclid(f64::from(spacing)) as f32;
        let color = mix(item.color, app.theme.fg, FLOW_BOOST);
        let mut s = offset;
        while s <= g.len {
            Disc {
                x: f64::from(g.start.0 + g.dir.0 * s),
                y: f64::from(g.start.1 + g.dir.1 * s),
                outer: f64::from(dot * FLOW_RADIUS_DOTS),
                inner: 0.0,
                color,
                res: dot_res,
            }
            .raster(d, stamps);
            painted = true;
            s += spacing;
        }
    }

    if app.ui.show_arrows {
        let size = app.ui.arrow_size.clamp(0.5, 3.0);
        let len =
            (dot * ARROW_LEN_DOTS * size).min(g.len * ARROW_MAX_EDGE_FRACTION);
        let mut tips = Vec::with_capacity(2);
        if g.end_arrow {
            tips.push((g.end, len));
        }
        if app.ui.arrow_position != ArrowPosition::End {
            let half = g.len * 0.5 + len * 0.5;
            let tip = (g.start.0 + g.dir.0 * half, g.start.1 + g.dir.1 * half);
            tips.push((tip, len));
        }
        for (tip, len) in tips {
            if len < dot * MIN_ARROW_DOTS {
                continue;
            }
            let half_w = len * ARROW_WIDTH_RATIO;
            let base = (tip.0 - g.dir.0 * len, tip.1 - g.dir.1 * len);
            let (nx, ny) = (-g.dir.1 * half_w, g.dir.0 * half_w);
            let to64 = |(x, y): (f32, f32)| (f64::from(x), f64::from(y));
            Triangle {
                pts: [
                    to64(tip),
                    to64((base.0 + nx, base.1 + ny)),
                    to64((base.0 - nx, base.1 - ny)),
                ],
                color: head_color,
                res: dot_res,
            }
            .raster(d);
            painted = true;
        }
    }
    painted
}

/// Filled triangle rasterized at sub-cell resolution, with its outline
/// stroked so even thin or tiny triangles render without gaps.
struct Triangle {
    /// World-space vertices.
    pts: [(f64, f64); 3],
    /// Point color.
    color: Color,
    /// Canvas grid resolution in sub-cell points `(width, height)`.
    res: (f64, f64),
}

impl Triangle {
    /// Paints the triangle onto `painter`.
    fn raster<D: DotPainter>(&self, painter: &mut D) {
        let ([left, right], [bottom, top]) = painter.bounds();
        let (res_x, res_y) = self.res;
        if res_x < 2.0 || res_y < 2.0 || right <= left || top <= bottom {
            return;
        }
        let step_x = (right - left) / (res_x - 1.0);
        let step_y = (top - bottom) / (res_y - 1.0);
        let [a, b, c] = self.pts;
        let area = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        if area.abs() > 1e-12 {
            let sign = area.signum();
            let tol = 0.3 * step_x.min(step_y);
            let edges = [(a, b), (b, c), (c, a)];
            let xs = [a.0, b.0, c.0];
            let ys = [a.1, b.1, c.1];
            let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
            let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let min_y = ys.iter().copied().fold(f64::INFINITY, f64::min);
            let max_y = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let gx0 = ((min_x - left) / step_x).floor().max(0.0);
            let gx1 = ((max_x - left) / step_x).ceil().min(res_x - 1.0);
            let gy0 = ((top - max_y) / step_y).floor().max(0.0);
            let gy1 = ((top - min_y) / step_y).ceil().min(res_y - 1.0);
            if gx0 <= gx1 && gy0 <= gy1 {
                for gy in gy0 as usize..=gy1 as usize {
                    let wy = top - gy as f64 * step_y;
                    for gx in gx0 as usize..=gx1 as usize {
                        let wx = left + gx as f64 * step_x;
                        let inside = edges.iter().all(|&(p, q)| {
                            let (ex, ey) = (q.0 - p.0, q.1 - p.1);
                            let cross = ex * (wy - p.1) - ey * (wx - p.0);
                            sign * cross / ex.hypot(ey).max(1e-12) >= -tol
                        });
                        if inside {
                            painter.paint(gx, gy, self.color);
                        }
                    }
                }
            }
        }
        for (p, q) in [(a, b), (b, c), (c, a)] {
            painter.line(p.0, p.1, q.0, q.1, self.color);
        }
    }
}

/// World-space gap left between a [`NodeStyle::Disc`] node and its edges.
fn disc_edge_gap(app: &App) -> f32 {
    dot_size(app) * DISC_EDGE_GAP_DOTS
}

/// Draws node `idx` in [`NodeStyle::Disc`]: a filled disc (hollow ring for
/// orphans, hollow center when pinned) plus a thin same-color selection ring
/// when focused or active, so no cell mixes two node colors.
fn draw_disc_node<D: DotPainter>(
    d: &mut D,
    stamps: &mut Stamps,
    app: &App,
    (idx, radius): (usize, f32),
    color: Color,
    ring: bool,
    dot_res: (f64, f64),
) {
    let node = &app.graph.nodes[idx];
    let (x, y) = app.sim.pos(idx);
    let (x, y) = (f64::from(x), f64::from(y));
    let r = f64::from(radius);
    let (sub_x, _) = app.ui.marker.sub_cells();
    let dot = f64::from(app.camera.scale) / f64::from(sub_x);
    let half_line = dot * 0.5;

    let (outer, inner) = if node.degree == 0 {
        (r + half_line, (r - half_line).max(0.0))
    } else if app.sim.is_pinned(idx) {
        (r, (r * 0.45).max(dot * 0.6))
    } else {
        (r, 0.0)
    };
    Disc {
        x,
        y,
        outer,
        inner,
        color,
        res: dot_res,
    }
    .raster(d, stamps);

    if ring || node.active {
        let ring = r + dot * DISC_RING_GAP_DOTS;
        Disc {
            x,
            y,
            outer: ring + half_line,
            inner: ring - half_line,
            color,
            res: dot_res,
        }
        .raster(d, stamps);
    }
}

/// Filled disc or annulus rasterized point-by-point in world space at the
/// canvas marker's sub-cell resolution, so it stays round and hole-free at any
/// zoom or cell aspect ratio.
struct Disc {
    /// World-space center x.
    x: f64,
    /// World-space center y.
    y: f64,
    /// Outer radius in world units (inclusive).
    outer: f64,
    /// Inner radius in world units (`0.0` for a solid disc).
    inner: f64,
    /// Point color.
    color: Color,
    /// Canvas grid resolution in sub-cell points `(width, height)`.
    res: (f64, f64),
}

impl Disc {
    /// Paints the disc onto `painter`, taking its shape from `stamps`.
    fn raster<D: DotPainter>(&self, painter: &mut D, stamps: &mut Stamps) {
        let ([left, right], [bottom, top]) = painter.bounds();
        let (res_x, res_y) = self.res;
        if res_x < 2.0 || res_y < 2.0 || right <= left || top <= bottom {
            return;
        }
        // World units per grid point, matching `Painter::get_point`.
        let step_x = (right - left) / (res_x - 1.0);
        let step_y = (top - bottom) / (res_y - 1.0);
        // Sub-point discs (common when zoomed out) are a single dot.
        let tiny = self.inner <= 0.0 && self.outer < 0.5 * step_x.min(step_y);
        if !tiny {
            // Snap the center to the nearest grid point so a moving node
            // keeps a stable, symmetric dot pattern instead of shimmering
            // between shapes.
            let center = (
                ((self.x - left) / step_x).round() as i64,
                ((top - self.y) / step_y).round() as i64,
            );
            let step = (step_x, step_y);
            // Few nodes are large, so their shape is not worth keeping.
            let painted = if self.outer <= MAX_STAMP_DOTS * step_x.min(step_y) {
                let size = (self.outer, self.inner);
                let shape = stamps.ring(center, size, step);
                painter.stamp(center, shape, self.color, self.res)
            } else {
                self.fill(painter, center, step)
            };
            if painted {
                return;
            }
        }
        // Sub-point radii still mark the node with its nearest point.
        if let Some((gx, gy)) = painter.get_point(self.x, self.y) {
            painter.paint(gx, gy, self.color);
        }
    }

    /// Paints the disc's on-screen dots around dot `center`, with dots
    /// `step` world units apart. Returns `false` when there are none.
    fn fill<D: DotPainter>(
        &self,
        painter: &mut D,
        (cx, cy): (i64, i64),
        step: (f64, f64),
    ) -> bool {
        let reach = |step: f64| (self.outer / step).ceil() as i64;
        let (reach_x, reach_y) = (reach(step.0), reach(step.1));
        let (width, height) = (self.res.0 as i64, self.res.1 as i64);
        let (outer2, inner2) =
            (self.outer * self.outer, self.inner.max(0.0).powi(2));
        let mut painted = false;
        for y in (cy - reach_y).max(0)..=(cy + reach_y).min(height - 1) {
            let wy = (y - cy) as f64 * step.1;
            for x in (cx - reach_x).max(0)..=(cx + reach_x).min(width - 1) {
                let wx = (x - cx) as f64 * step.0;
                let d2 = wx * wx + wy * wy;
                if d2 <= outer2 && d2 >= inner2 {
                    painter.paint(x as usize, y as usize, self.color);
                    painted = true;
                }
            }
        }
        painted
    }
}

/// A [`Disc`] drawable on ratatui's canvas.
struct CanvasDisc<'a>(Disc, &'a RefCell<Stamps>);

impl Shape for CanvasDisc<'_> {
    fn draw(&self, painter: &mut Painter<'_, '_>) {
        self.0.raster(painter, &mut self.1.borrow_mut());
    }
}

/// Canvas size and crowding limits for [`place_labels`].
#[derive(Clone, Copy)]
struct LabelLimits {
    /// Canvas width in cells.
    width: u16,
    /// Canvas height in cells.
    height: u16,
    /// Blank rows kept above/below each label (twice as many columns).
    spacing: u16,
    /// Maximum fraction of canvas cells covered by labels (`>= 1` = no cap).
    density: f32,
}

/// Selects which labels to draw from `slots` (sorted best-first, each with
/// its tier): no overlap, a `spacing` halo between labels, a global coverage
/// budget, and a per-tile budget so no region is buried in text. Focus and
/// active labels (tier >= 3) ignore halo and budgets; neighbor labels
/// (tier 2) ignore only the global budget. Every tile admits at least one
/// label so sparse regions stay named.
fn place_labels(slots: &[(LabelBox, u8)], limits: LabelLimits) -> Vec<bool> {
    let w = i32::from(limits.width);
    let h = i32::from(limits.height);
    let tiles_x = (w + LABEL_TILE_COLS - 1) / LABEL_TILE_COLS;
    let tiles_y = (h + LABEL_TILE_ROWS - 1) / LABEL_TILE_ROWS;
    let unlimited = limits.density >= 1.0;
    let density = limits.density.max(0.0);
    let global_budget = density * (w * h) as f32;
    let tile_budget =
        LABEL_TILE_SLACK * density * (LABEL_TILE_COLS * LABEL_TILE_ROWS) as f32;
    let pad_rows = i32::from(limits.spacing);
    let pad_cols = pad_rows * 2;

    let mut occupied = vec![false; (w * h).max(0) as usize];
    let mut tile_cover = vec![0i32; (tiles_x * tiles_y).max(0) as usize];
    let mut covered = 0i32;
    let any_occupied = |occ: &[bool], rows: (i32, i32), cols: (i32, i32)| {
        (rows.0.max(0)..=rows.1.min(h - 1)).any(|r| {
            let lo = (r * w + cols.0.max(0)) as usize;
            let hi = (r * w + cols.1.min(w)) as usize;
            lo < hi && occ[lo..hi].iter().any(|&o| o)
        })
    };

    slots
        .iter()
        .map(|&(b, tier)| {
            let (c0, c1) = (b.col_start.max(0), b.col_end.min(w));
            if c0 >= c1 || b.row < 0 || b.row >= h {
                return false;
            }
            let important = tier >= 3;
            let halo = if important {
                (0, 0)
            } else {
                (pad_rows, pad_cols)
            };
            if any_occupied(
                &occupied,
                (b.row - halo.0, b.row + halo.0),
                (c0 - halo.1, c1 + halo.1),
            ) {
                return false;
            }
            let span = c1 - c0;
            let ty = b.row / LABEL_TILE_ROWS;
            let tiles = (c0 / LABEL_TILE_COLS)..=((c1 - 1) / LABEL_TILE_COLS);
            let part = |tx: i32| {
                let lo = c0.max(tx * LABEL_TILE_COLS);
                let hi = c1.min((tx + 1) * LABEL_TILE_COLS);
                hi - lo
            };
            if !important && !unlimited {
                if tier < 2 && (covered + span) as f32 > global_budget {
                    return false;
                }
                let crowded = tiles.clone().any(|tx| {
                    let cur = tile_cover[(ty * tiles_x + tx) as usize];
                    cur > 0 && (cur + part(tx)) as f32 > tile_budget
                });
                if crowded {
                    return false;
                }
            }
            let row = (b.row * w) as usize;
            occupied[row + c0 as usize..row + c1 as usize].fill(true);
            for tx in tiles {
                tile_cover[(ty * tiles_x + tx) as usize] += part(tx);
            }
            covered += span;
            true
        })
        .collect()
}

/// Ordering key ranking which node labels win screen-space when crowded.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct LabelPriority {
    /// Highlight tier (`4` focused, `3` active, `2` neighbor, `1` hub, `0`).
    tier: u8,
    /// Node degree tie-breaker.
    degree: usize,
    /// Pinned state tie-breaker.
    pinned: bool,
    /// Stable tie-breaker preferring earlier node indices.
    rev_idx: Reverse<usize>,
}

/// Screen-space terminal bounding span occupied by one rendered label.
#[derive(Clone, Copy)]
struct LabelBox {
    /// Canvas row index (`0..canvas_area.height`).
    row: i32,
    /// Inclusive starting terminal column within `canvas_area`.
    col_start: i32,
    /// Exclusive ending terminal column including horizontal padding.
    col_end: i32,
}

/// Projected node label candidate awaiting de-collision and canvas output.
struct LabelCandidate<'a> {
    /// Priority key determining draw order and occlusion survival.
    prio: LabelPriority,
    /// Screen-space box used for viewport culling and overlap checks.
    screen: LabelBox,
    /// World-space left anchor coordinate.
    label_x: f64,
    /// World-space baseline coordinate.
    label_y: f64,
    /// Label text slice.
    text: &'a str,
    /// Resolved terminal foreground style.
    style: Style,
}

/// Draws visible node labels onto `ctx` with priority-based de-collision.
fn draw_labels_layer(
    ctx: &mut ratatui::widgets::canvas::Context<'_>,
    frame: &Frame<'_>,
    canvas_area: Rect,
    (x_bounds, y_bounds): ([f64; 2], [f64; 2]),
) {
    let Frame {
        app,
        focus,
        edge_hover,
        marks,
        radii,
        ..
    } = frame;
    let (app, focus, edge_hover) = (*app, *focus, *edge_hover);
    let label_dim = mix(app.theme.fg, app.theme.bg, app.theme.label_dim_factor);
    let aspect = app.camera.aspect_ratio();
    let x_span = (x_bounds[1] - x_bounds[0]).max(1e-6);
    let y_span = (y_bounds[1] - y_bounds[0]).max(1e-6);
    // Same projection ratatui uses when printing canvas labels, so the
    // collision boxes land exactly where the text does.
    let view_w = f64::from(canvas_area.width.saturating_sub(1));
    let view_h = f64::from(canvas_area.height.saturating_sub(1));
    let mut candidates = Vec::new();

    for (i, node) in app.graph.nodes.iter().enumerate() {
        if !app.is_visible(i) {
            continue;
        }
        let (x, y) = app.sim.pos(i);
        let r = radii[i];
        // Cull by row first: most nodes sit off-screen when zoomed in.
        let label_y = match app.ui.label_position {
            LabelPosition::Below => f64::from(
                y - r
                    - app.camera.scale
                        * aspect
                        * 0.65
                        * app.ui.label_offset_scale,
            ),
            LabelPosition::Right => f64::from(y),
        };
        let row = (((y_bounds[1] - label_y) / y_span) * view_h).floor() as i32;
        if row < 0 || row >= i32::from(canvas_area.height) {
            continue;
        }

        let is_focus = Some(i) == focus;
        let is_edge_end = edge_hover.is_some_and(|(a, b)| i == a || i == b);
        let is_neighbor = focus.is_some_and(|f| app.graph.are_neighbors(f, i));
        let is_hub = node.degree >= app.graph.hub_threshold;
        let on_path = marks.nodes.contains(&i);
        let path_end = on_path && marks.is_end(i);
        let visible = match app.label_mode {
            LabelMode::All => true,
            LabelMode::FocusOnly => {
                is_focus || is_edge_end || node.active || on_path
            }
            LabelMode::Auto => {
                is_focus
                    || on_path
                    || is_edge_end
                    || is_neighbor
                    || node.active
                    || is_hub
                    || app.camera.scale < app.ui.label_zoom_threshold
            }
        };
        if !visible {
            continue;
        }

        let text_width = node.label.width();
        let label_x = match app.ui.label_position {
            LabelPosition::Below => {
                let cols = text_width as f32;
                let centered = x - (cols * 0.5) * app.camera.scale;
                let min_x = x_bounds[0] as f32 + app.camera.scale * 0.5;
                let lx = if f64::from(x) >= x_bounds[0] {
                    centered.max(min_x)
                } else {
                    centered
                };
                f64::from(lx)
            }
            LabelPosition::Right => {
                f64::from(x + r + app.camera.scale * app.ui.label_offset_scale)
            }
        };
        let col_start =
            (((label_x - x_bounds[0]) / x_span) * view_w).floor() as i32;
        let text_cols = (text_width as i32).max(1);
        let col_end = col_start + text_cols + 1;
        if col_end <= 0 || col_start >= i32::from(canvas_area.width) {
            continue;
        }

        let style = if path_end {
            Style::new().fg(app.theme.path).add_modifier(Modifier::BOLD)
        } else if is_focus {
            Style::new()
                .fg(app.theme.accent2)
                .add_modifier(Modifier::BOLD)
        } else if on_path {
            Style::new().fg(app.theme.path)
        } else if is_edge_end {
            Style::new().fg(app.theme.fg).add_modifier(Modifier::BOLD)
        } else if node.active {
            Style::new()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(label_dim)
        };

        let tier = if is_focus || is_edge_end || path_end {
            4
        } else if node.active || on_path {
            3
        } else if is_neighbor {
            2
        } else if is_hub {
            1
        } else {
            0
        };

        candidates.push(LabelCandidate {
            prio: LabelPriority {
                tier,
                degree: node.degree,
                pinned: app.sim.is_pinned(i),
                rev_idx: Reverse(i),
            },
            screen: LabelBox {
                row,
                col_start,
                col_end,
            },
            label_x,
            label_y,
            text: &node.label,
            style,
        });
    }

    if app.ui.label_decollide {
        candidates.sort_by_key(|a| Reverse(a.prio));
        let limits = LabelLimits {
            width: canvas_area.width,
            height: canvas_area.height,
            spacing: app.ui.label_spacing.min(4),
            // Zoomed out (LOD), allow proportionally fewer labels.
            density: app.ui.label_density
                * (LOD_MIN_LABEL_DENSITY
                    + (1.0 - LOD_MIN_LABEL_DENSITY) * app.zoom_detail()),
        };
        let slots: Vec<(LabelBox, u8)> =
            candidates.iter().map(|c| (c.screen, c.prio.tier)).collect();
        let keep = place_labels(&slots, limits);
        let accepted: Vec<_> = candidates
            .into_iter()
            .zip(keep)
            .filter_map(|(cand, keep)| keep.then_some(cand))
            .collect();
        // Draw lowest-to-highest so top-priority labels sit cleanly on top.
        for cand in accepted.into_iter().rev() {
            ctx.print(
                cand.label_x,
                cand.label_y,
                Line::from(Span::styled(cand.text.to_string(), cand.style)),
            );
        }
    } else {
        candidates.sort_by_key(|a| a.prio);
        for cand in candidates {
            ctx.print(
                cand.label_x,
                cand.label_y,
                Line::from(Span::styled(cand.text.to_string(), cand.style)),
            );
        }
    }
}

/// Computes world-space dot-grid coordinates visible within `x_bounds` and
/// `y_bounds`, returning empty when disabled or too dense at current zoom.
fn compute_grid_points(
    app: &App,
    x_bounds: [f64; 2],
    y_bounds: [f64; 2],
) -> Vec<(f64, f64)> {
    if !app.ui.show_grid {
        return Vec::new();
    }
    let step = f64::from(app.ui.grid_spacing.max(2.0));
    if step / f64::from(app.camera.scale.max(1e-4)) < 4.0 {
        return Vec::new();
    }

    let min_ix = (x_bounds[0] / step).ceil() as i64;
    let max_ix = (x_bounds[1] / step).floor() as i64;
    let min_iy = (y_bounds[0] / step).ceil() as i64;
    let max_iy = (y_bounds[1] / step).floor() as i64;
    if max_ix < min_ix || max_iy < min_iy {
        return Vec::new();
    }

    let nx = max_ix - min_ix + 1;
    let ny = max_iy - min_iy + 1;
    if nx.saturating_mul(ny) > MAX_GRID_POINTS {
        return Vec::new();
    }

    let mut pts = Vec::with_capacity((nx * ny) as usize);
    for iy in min_iy..=max_iy {
        let y = (iy as f64) * step;
        for ix in min_ix..=max_ix {
            pts.push(((ix as f64) * step, y));
        }
    }
    pts
}

/// Renders the borderless 1-row top header bar when `show_border` is false.
fn render_flat_header(app: &App, header_area: Rect, buf: &mut Buffer) {
    let status_style =
        Style::new().fg(app.theme.status_fg).bg(app.theme.status_bg);
    buf.set_style(header_area, status_style);

    let title_line = build_top_left_line(app, app.theme.status_bg);
    let left_w = u16::try_from(title_line.width()).unwrap_or(u16::MAX);
    title_line.render(
        Rect::new(
            header_area.x,
            header_area.y,
            left_w.min(header_area.width),
            1,
        ),
        buf,
    );

    let rem_x = header_area.x.saturating_add(left_w);
    let rem_w = header_area.right().saturating_sub(rem_x);
    if rem_w == 0 {
        return;
    }

    let right_line = build_top_right_line(app, app.theme.status_bg);
    if !right_line.spans.is_empty() {
        right_line
            .right_aligned()
            .render(Rect::new(rem_x, header_area.y, rem_w, 1), buf);
    } else if app.ui.show_hints {
        let hints = app
            .ui
            .header_hints
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_HEADER_HINTS);
        let style = Style::new().fg(app.theme.dim).bg(app.theme.status_bg);
        buf.set_stringn(rem_x, header_area.y, hints, usize::from(rem_w), style);
    }
}

/// Renders the borderless 1-row bottom footer bar when `show_border` is false.
fn render_flat_footer(app: &App, footer_area: Rect, buf: &mut Buffer) {
    let status_style =
        Style::new().fg(app.theme.status_fg).bg(app.theme.status_bg);
    buf.set_style(footer_area, status_style);

    let right_line = build_bottom_right_line(app, app.theme.status_bg);
    let right_w = u16::try_from(right_line.width())
        .unwrap_or(u16::MAX)
        .min(footer_area.width);
    let left_w = footer_area.width.saturating_sub(right_w);

    if left_w > 0 {
        let left_line = build_bottom_left_line(app, app.theme.status_bg);
        left_line
            .render(Rect::new(footer_area.x, footer_area.y, left_w, 1), buf);
    }
    if right_w > 0 {
        right_line.right_aligned().render(
            Rect::new(footer_area.x + left_w, footer_area.y, right_w, 1),
            buf,
        );
    }
}

/// Private helper trait providing focus checks for node coloring in footer.
trait AppFocusExt {
    /// Returns `true` if `idx` is currently hovered or selected.
    fn hover_or_selected_is_active(&self, idx: usize) -> bool;
}

impl AppFocusExt for App {
    fn hover_or_selected_is_active(&self, idx: usize) -> bool {
        self.focus_node() == Some(idx)
    }
}

/// Renders the centered keyboard and mouse controls help popup.
fn render_help_overlay(app: &App, area: Rect, buf: &mut Buffer) {
    let max_w = area.width.saturating_sub(2);
    let max_h = area.height.saturating_sub(2);
    let popup_w = max_w.min(60);
    let popup_h = max_h.min(21);
    if popup_w < 8 || popup_h < 5 {
        return;
    }

    let popup_x = area.x + (area.width - popup_w) / 2;
    let popup_y = area.y + (area.height - popup_h) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_w, popup_h);

    Clear.render(popup_area, buf);

    let body_style = Style::new().fg(app.theme.help_fg).bg(app.theme.help_bg);
    let key_style = Style::new()
        .fg(app.theme.accent2)
        .bg(app.theme.help_bg)
        .add_modifier(Modifier::BOLD);
    let section_style = Style::new()
        .fg(app.theme.accent)
        .bg(app.theme.help_bg)
        .add_modifier(Modifier::BOLD);

    let entry = |keys: &'static str, desc: &'static str| -> Line<'static> {
        Line::from(vec![
            Span::styled(format!("  {keys:<16}"), key_style),
            Span::styled(desc, body_style),
        ])
    };

    let lines = vec![
        Line::from(Span::styled(" Mouse", section_style)),
        entry("Left drag", "Move node or pan viewport"),
        entry("Left click", "Open clicked node"),
        entry("Click edge", "Jump to where it links"),
        entry("Right click", "Toggle pin on node"),
        entry("Scroll wheel", "Zoom centered on cursor"),
        Line::from(""),
        Line::from(Span::styled(" Keyboard", section_style)),
        entry("h j k l / Arrows", "Pan viewport"),
        entry("+ / -", "Zoom in / out"),
        entry("f / 0", "Fit graph to viewport"),
        entry("Tab / S-Tab", "Cycle focus across nodes"),
        entry("Enter / v / s / t", "Open / vsplit / split / tab"),
        entry("/  (Tab / S-Tab)", "Search nodes (cycle matches)"),
        entry("c", "Toggle control drawer"),
        entry("p / L / g", "Pin / label mode / toggle grid"),
        entry("P / Q", "Path to hover / selection; to quickfix"),
        entry("I", "Impact: how changed files reach a node"),
        entry("r / R", "Reheat physics / re-scatter"),
        entry("? / q / Esc", "Toggle help / quit"),
    ];

    let block = Block::default()
        .title(" Controls ")
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(app.theme.help_border))
        .style(body_style);

    Paragraph::new(lines)
        .style(body_style)
        .block(block)
        .render(popup_area, buf);
}

#[cfg(test)]
/// Unit tests for canvas, framed/flat chrome, search bar, and help overlay.
mod tests {
    use super::*;
    use crate::data::{CanvasMarker, GraphInput, demo_graph};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// Renders `app` into an in-memory [`TestBackend`] buffer of `(w, h)`.
    fn render_to_buffer(app: &mut App, w: u16, h: u16) -> Buffer {
        let backend = TestBackend::new(w, h);
        let mut terminal =
            Terminal::new(backend).expect("test backend initializes");
        terminal
            .draw(|frame| {
                let area = frame.area();
                render(app, area, frame.buffer_mut());
            })
            .expect("draw succeeds");
        terminal.backend().buffer().clone()
    }

    /// Collects all visible text on row `y` of `buf`.
    fn row_text(buf: &Buffer, y: u16) -> String {
        let area = buf.area;
        let mut out = String::new();
        for x in area.x..area.right() {
            out.push_str(buf[(x, y)].symbol());
        }
        out
    }

    /// Collects all visible text across every row of `buf`.
    fn all_text(buf: &Buffer) -> String {
        let mut out = String::new();
        for y in buf.area.y..buf.area.bottom() {
            out.push_str(&row_text(buf, y));
            out.push('\n');
        }
        out
    }

    /// Builds a 240-node clustered graph with directed, colored, and
    /// undirected edges, a pinned node, and diagnostics.
    fn dense_app() -> App {
        let mut seed = 7_u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize % n
        };
        let n = 240;
        let nodes: Vec<_> = (0..n)
            .map(|i| {
                let group = ["rs", "lua", "md"][i % 3];
                serde_json::json!({
                    "id": format!("n{i}"),
                    "group": group,
                    "active": i == 5,
                })
            })
            .collect();
        let mut edges = Vec::new();
        for i in 1..n {
            let j = i / 20 * 20 + next(20.min(n - i / 20 * 20));
            edges.push(serde_json::json!({
                "source": format!("n{i}"),
                "target": format!("n{j}"),
                "directed": i % 2 == 0,
                "color": if i % 7 == 0 { Some("#ff0000") } else { None },
            }));
        }
        for _ in 0..60 {
            edges.push(serde_json::json!({
                "source": format!("n{}", next(n)),
                "target": format!("n{}", next(n)),
                "directed": true,
            }));
        }
        let input: GraphInput = serde_json::from_value(serde_json::json!({
            "nodes": nodes,
            "edges": edges,
        }))
        .expect("valid graph");
        let mut app = App::new(input, false);
        for _ in 0..40 {
            app.sim.step(&app.graph, None);
        }
        app.sim.set_pinned(3, true);
        let mut counts = HashMap::new();
        counts.insert(
            "n9".to_string(),
            crate::data::DiagnosticCounts {
                errors: 1,
                warnings: 0,
            },
        );
        counts.insert(
            "n12".to_string(),
            crate::data::DiagnosticCounts {
                errors: 0,
                warnings: 2,
            },
        );
        app.apply_command(crate::data::EngineCommand::SetDiagnostics {
            counts,
        });
        app
    }

    /// Verifies the fast Braille raster path renders exactly what the
    /// ratatui canvas path does across styles, zoom levels, and edge
    /// options (arrows, taper, flow, focus, hovered edges, grid).
    #[test]
    fn fast_raster_matches_canvas_path() {
        let area = Rect::new(0, 0, 120, 40);
        let mut app = dense_app();
        app.set_canvas_area(area);
        app.fit();
        let check = |app: &App, what: &str| {
            let mut fast = Buffer::empty(area);
            let mut slow = Buffer::empty(area);
            let opts = |fast, cull, threads| CanvasOpts {
                fast,
                cull,
                flow_t: 1.25,
                threads,
                par_min: 1,
                mask_min: 0.0,
            };
            render_canvas_with(app, area, &mut fast, opts(true, true, 3));
            render_canvas_with(app, area, &mut slow, opts(false, false, 1));
            assert_eq!(fast, slow, "fast path differs: {what}");
            let painted = fast
                .content()
                .iter()
                .filter(|c| {
                    c.symbol().chars().any(|ch| ('⠁'..='⣿').contains(&ch))
                })
                .count();
            assert!(painted > 100, "too little drawn ({painted}): {what}");
        };
        let fit_scale = app.camera.scale;
        let (fit_x, fit_y) = (app.camera.x, app.camera.y);
        let (px, py) = app.sim.pos(30);
        for style in [NodeStyle::Disc, NodeStyle::Solid, NodeStyle::Ring] {
            app.ui.node_style = style;
            for zoom in [1.0, 0.35, 3.0, 0.15] {
                app.camera.scale = fit_scale * zoom;
                // Zoomed in, also pan off-center so culling matters.
                (app.camera.x, app.camera.y) =
                    if zoom < 0.3 { (px, py) } else { (fit_x, fit_y) };
                app.refresh_edge_len();
                for opts in 0..4 {
                    app.ui.show_arrows = opts & 1 == 1;
                    app.ui.edge_taper = opts & 2 == 2;
                    app.ui.arrow_position = if opts == 3 {
                        ArrowPosition::Both
                    } else {
                        ArrowPosition::End
                    };
                    app.ui.edge_flow = if opts >= 2 {
                        EdgeFlow::All
                    } else {
                        EdgeFlow::Off
                    };
                    app.ui.show_grid = opts != 1;
                    app.selected = (opts == 2).then_some(7);
                    app.selection_spotlit = opts == 2;
                    app.hovered_edge = (opts == 1).then(|| {
                        let e = &app.graph.edges[4];
                        (e.a, e.b)
                    });
                    // A path across clusters, with a hovered path edge.
                    app.path = None;
                    if opts == 3 {
                        app.hovered = Some(2);
                        app.toggle_path();
                        app.hovered = Some(200);
                        app.refresh_path();
                        app.hovered = None;
                        let p = app.path.as_ref().and_then(|v| v.path.clone());
                        let p = p.expect("clusters are connected");
                        let (a, b) = (p.nodes[0], p.nodes[1]);
                        app.hovered_edge = Some((a.min(b), a.max(b)));
                    }
                    check(&app, &format!("{style:?} zoom {zoom} opts {opts}"));
                    // Again with one edge color, which takes the mask path.
                    let colored = app.graph.edges.clone();
                    for edge in &mut app.graph.edges {
                        edge.color = None;
                    }
                    let what = format!("{style:?} zoom {zoom} opts {opts}");
                    check(&app, &format!("{what} single color"));
                    app.graph.edges = colored;
                }
            }
        }
    }

    /// Verifies stamped discs and rings paint exactly the dots of ones
    /// filled directly, at every position within a cell and across edges.
    #[test]
    fn stamped_discs_match_filled_ones() {
        let area = Rect::new(0, 0, 20, 12);
        let (xb, yb) = ([0.0, 39.0], [0.0, 51.7]);
        let step = (1.0, 1.1);
        let mut stamps = Stamps::default();
        for (outer, inner) in
            [(0.6, 0.0), (1.0, 0.0), (2.3, 0.0), (6.5, 3.1), (15.9, 14.8)]
        {
            for cx in -3..44 {
                for cy in -3..52 {
                    let disc = Disc {
                        x: 0.0,
                        y: 0.0,
                        outer,
                        inner,
                        color: Color::Red,
                        res: (40.0, 48.0),
                    };
                    let mut stamped = BrailleRaster::new(area, xb, yb);
                    let mut filled = BrailleRaster::new(area, xb, yb);
                    let shape = stamps.ring((cx, cy), (outer, inner), step);
                    let a =
                        stamped.stamp((cx, cy), shape, disc.color, disc.res);
                    let b = disc.fill(&mut filled, (cx, cy), step);
                    let mut got = Buffer::empty(area);
                    let mut want = Buffer::empty(area);
                    stamped.flush(area, &mut got);
                    filled.flush(area, &mut want);
                    assert_eq!(got, want, "r {outer}/{inner} at {cx},{cy}");
                    assert_eq!(a, b, "r {outer}/{inner} at {cx},{cy}");
                }
            }
        }
    }

    /// Verifies a path view colors its edges and nodes with `theme.path`,
    /// dims the rest, and lists the hop chain in the footer.
    #[test]
    fn renders_path_view() {
        let input: GraphInput = serde_json::from_value(serde_json::json!({
            "nodes": [
                { "id": "a", "label": "alpha" },
                { "id": "b", "label": "beta" },
                { "id": "c", "label": "gamma" },
                { "id": "d", "label": "delta" },
            ],
            "edges": [
                { "source": "a", "target": "b", "directed": true },
                { "source": "b", "target": "c" },
                { "source": "c", "target": "d" },
            ],
            "config": { "theme": { "path": "#ff00ff" } },
        }))
        .expect("valid graph");
        let mut app = App::new(input, false);
        app.ui.show_border = false;
        app.hovered = Some(0);
        app.toggle_path();
        app.hovered = Some(2);
        app.refresh_path();
        app.hovered = None;
        let buf = render_to_buffer(&mut app, 110, 24);
        let path = Color::Rgb(0xff, 0x00, 0xff);
        let painted = buf
            .content()
            .iter()
            .filter(|c| c.fg == path && c.symbol() != " ")
            .count();
        assert!(painted > 10, "path drawn in theme.path ({painted} cells)");
        let footer = row_text(&buf, 23);
        assert!(footer.contains("alpha → beta — gamma"), "{footer}");
        assert!(footer.contains("2 hops · Q quickfix"), "{footer}");
        let text = all_text(&buf);
        assert!(text.contains("alpha") && text.contains("gamma"));
    }

    #[test]
    fn renders_framed_demo_graph_with_embedded_chrome() {
        let mut app = App::new(demo_graph(), false);
        app.live_connected = true;
        let buf = render_to_buffer(&mut app, 90, 26);
        let top = row_text(&buf, 0);
        let bottom = row_text(&buf, 25);

        assert!(top.contains("╭"));
        assert!(top.contains(&app.ui.title));
        assert!(top.contains("live"));
        assert!(bottom.contains("╰"));
        assert!(bottom.contains("labels:"));
        assert!(bottom.contains("%"));
    }

    #[test]
    fn renders_borderless_flat_mode_when_show_border_false() {
        let mut input = demo_graph();
        input.config.ui.show_border = false;
        let mut app = App::new(input, false);
        let buf = render_to_buffer(&mut app, 80, 24);
        let top = row_text(&buf, 0);
        let bottom = row_text(&buf, 23);

        assert!(!top.contains("╭"));
        assert!(top.contains(&app.ui.title));
        assert!(bottom.contains("labels:"));
    }

    #[test]
    fn renders_empty_graph_message_in_footer() {
        let mut app = App::new(GraphInput::default(), false);
        let buf = render_to_buffer(&mut app, 60, 12);
        let bottom = row_text(&buf, 11);

        assert!(bottom.contains(&app.ui.empty_message));
    }

    #[test]
    fn disables_header_and_footer_when_configured_false() {
        let mut input = demo_graph();
        input.config.ui.show_header = false;
        input.config.ui.show_footer = false;
        let mut app = App::new(input, false);
        let buf = render_to_buffer(&mut app, 80, 20);
        let text = all_text(&buf);

        assert!(!text.contains(&app.ui.title));
        assert!(!text.contains("labels:"));
    }

    #[test]
    fn renders_search_bar_and_help_overlay() {
        let mut app = App::new(demo_graph(), false);
        app.mode = InputMode::Search;
        app.query = "main".to_string();
        app.show_help = true;

        let buf = render_to_buffer(&mut app, 80, 24);
        let top = row_text(&buf, 0);
        let full = all_text(&buf);

        assert!(top.contains("/main"));
        assert!(top.contains("match"));
        assert!(full.contains("Controls"));
        assert!(full.contains("Scroll wheel"));
    }

    #[test]
    fn handles_tiny_two_by_two_terminal_cleanly() {
        let mut app = App::new(demo_graph(), false);
        let _buf = render_to_buffer(&mut app, 2, 2);
    }

    #[test]
    fn supports_ring_nodes_right_labels_and_dot_marker() {
        let mut input = demo_graph();
        input.config.ui.marker = CanvasMarker::Dot;
        input.config.ui.node_style = NodeStyle::Ring;
        input.config.ui.label_position = LabelPosition::Right;
        input.config.ui.show_grid = false;
        let mut app = App::new(input, false);
        let buf = render_to_buffer(&mut app, 70, 22);
        assert!(row_text(&buf, 0).contains(&app.ui.title));
    }

    /// Verifies zoomed-out LOD shrinks disc nodes and fades resting edges,
    /// and that `ui.lod = false` restores full detail.
    #[test]
    fn zoomed_out_lod_shrinks_nodes_and_fades_edges() {
        let input: GraphInput = serde_json::from_value(serde_json::json!({
            "nodes": [
                { "id": "a", "x": -200.0, "y": 3.0, "pinned": true },
                { "id": "b", "x": 200.0, "y": 3.0, "pinned": true }
            ],
            "edges": [{ "source": "a", "target": "b" }],
            "config": {
                "camera": {
                    "initial_x": 0.0,
                    "initial_y": 0.0,
                    "initial_scale": 9.0
                },
                "theme": { "edge": "#555555", "bg": "#000000" },
                "ui": { "show_grid": false, "label_mode": "focus" }
            }
        }))
        .unwrap();
        let mut app = App::new(input, true);
        let resting = Color::Rgb(0x55, 0x55, 0x55);

        // Detail follows the measured edge length: this lone edge spans 44
        // columns (full detail); a compressed layout with 9-unit edges at
        // scale 9 is one column per edge (minimum detail).
        assert_eq!(app.zoom_detail(), 1.0);
        app.edge_len = 9.0;
        assert_eq!(app.zoom_detail(), 0.0);
        let small = app.node_visual_radius(0);
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 20));
        assert!(!colors.contains(&resting), "resting edges fade when far");

        // Every node style shrinks when zoomed out, not just `disc`.
        for style in [NodeStyle::Solid, NodeStyle::Ring] {
            app.ui.node_style = style;
            let ratio = app.node_visual_radius(0) / app.node_radius(0);
            let expected = crate::app::DISC_RADIUS_SCALE * 0.3;
            assert!((ratio - expected).abs() < 1e-4, "{style:?} shrinks");
            assert!(
                (app.node_visual_radius(0) - small).abs() < 1e-4,
                "same size as disc at minimum detail"
            );
        }
        app.ui.node_style = NodeStyle::Disc;

        app.ui.lod = false;
        assert_eq!(app.zoom_detail(), 1.0);
        assert!((small / app.node_visual_radius(0) - 0.3).abs() < 1e-4);
        app.ui.node_style = NodeStyle::Solid;
        assert_eq!(app.node_visual_radius(0), app.node_radius(0));
        app.ui.node_style = NodeStyle::Disc;
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 20));
        assert!(colors.contains(&resting), "LOD off keeps full edge color");
    }

    /// Verifies following the host's active buffer highlights its links
    /// without dimming the rest, while a user focus spotlights and dims.
    #[test]
    fn active_buffer_highlights_without_dimming_graph() {
        let input: GraphInput = serde_json::from_value(serde_json::json!({
            "nodes": [
                { "id": "a", "x": -20.0, "y": 6.0, "pinned": true },
                { "id": "b", "x": 20.0, "y": 6.0, "pinned": true },
                { "id": "c", "x": -20.0, "y": -6.0, "pinned": true },
                { "id": "d", "x": 20.0, "y": -6.0, "pinned": true }
            ],
            "edges": [
                { "source": "a", "target": "b" },
                { "source": "c", "target": "d" }
            ],
            "config": {
                "camera": {
                    "initial_x": 0.0,
                    "initial_y": 0.0,
                    "initial_scale": 1.0
                },
                "theme": { "edge": "#555555", "edge_active": "#00aaff" },
                "ui": { "show_grid": false, "label_mode": "focus" }
            }
        }))
        .unwrap();
        let mut app = App::new(input, true);
        let resting = Color::Rgb(0x55, 0x55, 0x55);
        let highlight = Color::Rgb(0x00, 0xaa, 0xff);

        app.apply_command(crate::data::EngineCommand::SetActive {
            id: Some("a".to_string()),
            center: false,
        });
        assert_eq!(app.focus_node(), app.graph.id_to_index.get("a").copied());
        assert_eq!(app.spotlight_node(), None);
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 24));
        assert!(colors.contains(&highlight), "active links stay highlighted");
        assert!(colors.contains(&resting), "unrelated edges stay undimmed");

        app.apply_command(crate::data::EngineCommand::FocusNode {
            id: "a".to_string(),
            center: false,
        });
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 24));
        assert!(colors.contains(&highlight));
        assert!(
            !colors.contains(&resting),
            "user focus dims unrelated edges"
        );
    }

    /// Verifies focused edges own every Braille cell they cross: no gaps from
    /// later-drawn edges and no tinting of crossing edges' dots.
    #[test]
    fn focused_edges_render_above_crossing_edges() {
        for edges in [
            serde_json::json!([["a", "b"], ["c", "d"]]),
            serde_json::json!([["c", "d"], ["a", "b"]]),
        ] {
            let edges: Vec<_> = edges
                .as_array()
                .unwrap()
                .iter()
                .map(|e| serde_json::json!({ "source": e[0], "target": e[1] }))
                .collect();
            let input: GraphInput = serde_json::from_value(serde_json::json!({
                "nodes": [
                    { "id": "a", "x": -20.0, "y": 0.3, "pinned": true },
                    { "id": "b", "x": 20.0, "y": 0.3, "pinned": true },
                    { "id": "c", "x": 0.3, "y": -12.0, "pinned": true },
                    { "id": "d", "x": 0.3, "y": 12.0, "pinned": true }
                ],
                "edges": edges,
                "config": {
                    "camera": {
                        "initial_x": 0.0,
                        "initial_y": 0.0,
                        "initial_scale": 1.0
                    },
                    "ui": { "show_grid": false, "label_mode": "focus" }
                }
            }))
            .unwrap();
            let mut app = App::new(input, false);
            app.apply_command(crate::data::EngineCommand::FocusNode {
                id: "a".to_string(),
                center: false,
            });
            let active = app.theme.edge_active;
            let buf = render_to_buffer(&mut app, 80, 30);

            let active_cells: Vec<(u16, u16)> = buf
                .area
                .positions()
                .filter(|&p| {
                    let cell = &buf[p];
                    cell.fg == active
                        && cell
                            .symbol()
                            .chars()
                            .all(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
                })
                .map(|p| (p.x, p.y))
                .collect();
            let row = active_cells[0].1;
            assert!(
                active_cells.iter().all(|&(_, y)| y == row),
                "highlight leaked off the focused edge's row"
            );

            // Contiguous run across the middle of the edge (away from node
            // orbs and labels), including the crossing column.
            let cols: Vec<u16> = active_cells.iter().map(|&(x, _)| x).collect();
            let (lo, hi) = (cols[0], *cols.last().unwrap());
            let mid = (lo + hi) / 2;
            let pattern = buf[(mid - 8, row)].symbol().to_string();
            for x in (mid - 8)..=(mid + 8) {
                let cell = &buf[(x, row)];
                assert_eq!(cell.fg, active, "gap in focused edge at col {x}");
                assert_eq!(
                    cell.symbol(),
                    pattern,
                    "crossing edge dots merged into focused cell at col {x}"
                );
            }
        }
    }

    /// Decodes every painted Braille dot in `buf` into absolute dot coords.
    fn braille_dots(buf: &Buffer) -> std::collections::BTreeSet<(i32, i32)> {
        const BITS: [(u32, i32, i32); 8] = [
            (0x01, 0, 0),
            (0x02, 0, 1),
            (0x04, 0, 2),
            (0x08, 1, 0),
            (0x10, 1, 1),
            (0x20, 1, 2),
            (0x40, 0, 3),
            (0x80, 1, 3),
        ];
        let mut dots = std::collections::BTreeSet::new();
        for pos in buf.area.positions() {
            let Some(ch) = buf[pos].symbol().chars().next() else {
                continue;
            };
            let code = ch as u32;
            if !(0x2800..=0x28ff).contains(&code) {
                continue;
            }
            for (bit, dx, dy) in BITS {
                if (code - 0x2800) & bit != 0 {
                    dots.insert((
                        i32::from(pos.x) * 2 + dx,
                        i32::from(pos.y) * 4 + dy,
                    ));
                }
            }
        }
        dots
    }

    /// Verifies [`Disc`] rasterizes round, symmetric, hole-free discs and
    /// hollow annuli at Braille resolution.
    #[test]
    fn disc_shape_is_round_symmetric_and_hole_free() {
        let area = Rect::new(0, 0, 20, 10);
        // 40x40 dots over a 39x39 world: one world unit per dot.
        let res = (40.0, 40.0);
        let draw = |outer: f64, inner: f64| {
            let mut buf = Buffer::empty(area);
            Canvas::default()
                .x_bounds([0.0, 39.0])
                .y_bounds([0.0, 39.0])
                .paint(|ctx| {
                    let disc = Disc {
                        x: 20.2,
                        y: 18.9,
                        outer,
                        inner,
                        color: Color::White,
                        res,
                    };
                    let stamps = RefCell::new(Stamps::default());
                    ctx.draw(&CanvasDisc(disc, &stamps));
                })
                .render(area, &mut buf);
            braille_dots(&buf)
        };

        let solid = draw(3.0, 0.0);
        // Center snaps to grid point (20, 39 - 19 = 20).
        let (cx, cy) = (20, 20);
        for dy in -4..=4_i32 {
            for dx in -4..=4_i32 {
                let inside = f64::from(dx * dx + dy * dy).sqrt() <= 3.0;
                assert_eq!(
                    solid.contains(&(cx + dx, cy + dy)),
                    inside,
                    "dot ({dx}, {dy}) wrong for solid disc"
                );
            }
        }

        let hollow = draw(3.0, 1.5);
        assert!(!hollow.contains(&(cx, cy)), "pinned disc center not hollow");
        assert!(
            hollow.contains(&(cx + 2, cy)) && hollow.contains(&(cx, cy - 3))
        );

        // Sub-point radii still leave a single visible dot.
        assert_eq!(draw(0.2, 0.0).len(), 1);
    }

    /// Builds a pinned directed graph `a -> b`, `c -> a` laid out on a line.
    fn directed_line_app(ui: serde_json::Value) -> App {
        let input: GraphInput = serde_json::from_value(serde_json::json!({
            "nodes": [
                { "id": "a", "x": 0.0, "y": 0.3, "pinned": true },
                { "id": "b", "x": 30.0, "y": 0.3, "pinned": true },
                { "id": "c", "x": -30.0, "y": 0.3, "pinned": true }
            ],
            "edges": [
                { "source": "a", "target": "b", "directed": true },
                { "source": "c", "target": "a", "directed": true }
            ],
            "config": {
                "camera": {
                    "initial_x": 0.0,
                    "initial_y": 0.0,
                    "initial_scale": 1.0
                },
                "theme": {
                    "edge": "#555555",
                    "edge_out": "#00aaff",
                    "edge_in": "#ff8800"
                },
                "ui": ui
            }
        }))
        .unwrap();
        App::new(input, false)
    }

    /// Distinct foreground colors among Braille cells in `buf`.
    fn braille_colors(buf: &Buffer) -> std::collections::HashSet<Color> {
        buf.area
            .positions()
            .filter(|&p| {
                buf[p]
                    .symbol()
                    .chars()
                    .all(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
            })
            .map(|p| buf[p].fg)
            .collect()
    }

    /// Verifies focused directed edges split into outgoing/incoming colors,
    /// and fall back to `edge_active` when direction colors are disabled.
    #[test]
    fn focused_directed_edges_use_in_out_colors() {
        let ui = serde_json::json!({
            "show_grid": false,
            "edge_direction_colors": true
        });
        let mut app = directed_line_app(ui);
        app.apply_command(crate::data::EngineCommand::FocusNode {
            id: "a".to_string(),
            center: false,
        });
        let out = Color::Rgb(0x00, 0xaa, 0xff);
        let inc = Color::Rgb(0xff, 0x88, 0x00);
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 20));
        assert!(colors.contains(&out) && colors.contains(&inc));

        app.ui.edge_direction_colors = false;
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 20));
        assert!(!colors.contains(&out) && !colors.contains(&inc));
        assert!(colors.contains(&app.theme.edge_active));
    }

    /// Verifies `set_diagnostics` badges nodes in the error/warning color,
    /// lists counts in the footer, clears unlisted nodes, and can be hidden.
    #[test]
    fn diagnostics_badge_nodes_and_footer() {
        let ui = serde_json::json!({ "show_grid": false });
        let mut app = directed_line_app(ui);
        let counts = |e: u32, w: u32| crate::data::DiagnosticCounts {
            errors: e,
            warnings: w,
        };
        app.apply_command(crate::data::EngineCommand::SetDiagnostics {
            counts: [("a".to_string(), counts(2, 1))].into_iter().collect(),
        });
        app.apply_command(crate::data::EngineCommand::FocusNode {
            id: "a".to_string(),
            center: false,
        });
        let (error, warn) = (app.theme.error, app.theme.warn);
        let buf = render_to_buffer(&mut app, 100, 20);
        assert!(braille_colors(&buf).contains(&error));
        let text = all_text(&buf);
        assert!(text.contains("2 errors") && text.contains("1 warning"));

        app.apply_command(crate::data::EngineCommand::SetDiagnostics {
            counts: [("b".to_string(), counts(0, 3))].into_iter().collect(),
        });
        let a = app.graph.id_to_index["a"];
        assert_eq!(app.graph.nodes[a].diagnostics, counts(0, 0));
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 20));
        assert!(colors.contains(&warn) && !colors.contains(&error));

        app.ui.show_diagnostics = false;
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 20));
        assert!(!colors.contains(&warn));
    }

    /// Verifies `set_git_status` badges nodes, shows status in the footer,
    /// clears unlisted nodes, and honors `ui.show_git_status`.
    #[test]
    fn git_status_badges_nodes_and_footer() {
        let ui = serde_json::json!({ "show_grid": false });
        let mut app = directed_line_app(ui);
        let modified = crate::data::GitStatus {
            modified: true,
            ..Default::default()
        };
        let staged = crate::data::GitStatus {
            staged: true,
            ..Default::default()
        };
        app.apply_command(crate::data::EngineCommand::SetGitStatus {
            statuses: [("a".to_string(), modified)].into_iter().collect(),
        });
        app.apply_command(crate::data::EngineCommand::FocusNode {
            id: "a".to_string(),
            center: false,
        });
        let (c_mod, c_staged) = (app.theme.git_modified, app.theme.git_staged);
        let buf = render_to_buffer(&mut app, 100, 20);
        assert!(braille_colors(&buf).contains(&c_mod));
        assert!(all_text(&buf).contains("modified"));

        app.apply_command(crate::data::EngineCommand::SetGitStatus {
            statuses: [("b".to_string(), staged)].into_iter().collect(),
        });
        let a = app.graph.id_to_index["a"];
        assert!(!app.graph.nodes[a].git_status.is_changed());
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 20));
        assert!(colors.contains(&c_staged) && !colors.contains(&c_mod));

        app.ui.show_git_status = false;
        let colors = braille_colors(&render_to_buffer(&mut app, 100, 20));
        assert!(!colors.contains(&c_staged));
    }

    /// Verifies a hovered edge is highlighted, everything else dims, and the
    /// footer describes it.
    #[test]
    fn hovered_edge_highlights_and_describes_link() {
        let ui = serde_json::json!({ "show_grid": false });
        let mut app = directed_line_app(ui);
        let (a, b) = (app.graph.id_to_index["a"], app.graph.id_to_index["b"]);
        app.hovered_edge = Some((a.min(b), a.max(b)));
        let buf = render_to_buffer(&mut app, 100, 20);
        let colors = braille_colors(&buf);
        assert!(colors.contains(&app.theme.edge_active));
        assert!(
            !colors.contains(&Color::Rgb(0x55, 0x55, 0x55)),
            "the other edge is dimmed"
        );
        assert!(all_text(&buf).contains("a → b"));
    }

    /// Verifies mid-edge arrowheads widen a straight edge, and taper grades
    /// its color from source to target.
    #[test]
    fn directed_edges_draw_mid_arrows_and_taper() {
        let dot_rows = |app: &mut App| {
            let dots = braille_dots(&render_to_buffer(app, 100, 20));
            // Columns 56..72 hold only the middle of the a->b edge.
            dots.iter()
                .filter(|&&(x, _)| (112..144).contains(&x))
                .map(|&(_, y)| y)
                .collect::<std::collections::BTreeSet<_>>()
        };
        let ui = serde_json::json!({
            "show_grid": false,
            "label_mode": "focus",
            "show_arrows": false
        });
        let mut app = directed_line_app(ui);
        assert_eq!(dot_rows(&mut app).len(), 1, "plain edge is one dot row");
        app.ui.show_arrows = true;
        app.ui.arrow_position = ArrowPosition::Middle;
        assert!(dot_rows(&mut app).len() >= 3, "mid arrowhead missing");

        app.ui.show_arrows = false;
        let flat = braille_colors(&render_to_buffer(&mut app, 100, 20)).len();
        app.ui.edge_taper = true;
        let tapered =
            braille_colors(&render_to_buffer(&mut app, 100, 20)).len();
        assert!(tapered >= flat + 3, "taper should grade edge colors");
    }

    /// Builds a label slot at `row` spanning `cols` with `tier`.
    fn slot(row: i32, col_start: i32, cols: i32, tier: u8) -> (LabelBox, u8) {
        let b = LabelBox {
            row,
            col_start,
            col_end: col_start + cols,
        };
        (b, tier)
    }

    /// Canvas limits for label placement tests.
    fn limits(spacing: u16, density: f32) -> LabelLimits {
        LabelLimits {
            width: 96,
            height: 32,
            spacing,
            density,
        }
    }

    /// Verifies the spacing halo stops labels stacking on adjacent rows or
    /// abutting columns, while focus/active labels ignore it.
    #[test]
    fn place_labels_keeps_spacing_halo() {
        let stacked = [slot(5, 10, 8, 1), slot(6, 10, 8, 1), slot(5, 19, 8, 1)];
        assert_eq!(
            place_labels(&stacked, limits(1, 1.0)),
            vec![true, false, false]
        );
        assert_eq!(
            place_labels(&stacked, limits(0, 1.0)),
            vec![true, true, true]
        );
        // Two rows apart clears a 1-row halo; focus may sit right next to it.
        let spaced = [slot(5, 10, 8, 1), slot(7, 10, 8, 1), slot(6, 2, 8, 4)];
        assert_eq!(
            place_labels(&spaced, limits(1, 1.0)),
            vec![true, true, true]
        );
        // Overlap is never allowed, even for focus.
        assert_eq!(
            place_labels(
                &[slot(5, 10, 8, 4), slot(5, 12, 8, 4)],
                limits(0, 1.0)
            ),
            vec![true, false]
        );
    }

    /// Verifies the per-tile budget spreads labels across regions and the
    /// global budget caps hub labels but not focus/neighbor labels.
    #[test]
    fn place_labels_enforces_regional_and_global_density() {
        // One 24x8 tile at 0.05 density allows ~19 cells: the first label
        // always fits, a second crowds the tile, other tiles stay open.
        let crowded = [
            slot(0, 0, 10, 1),
            slot(4, 0, 10, 1),
            slot(0, 30, 10, 1),
            slot(10, 0, 10, 1),
        ];
        assert_eq!(
            place_labels(&crowded, limits(1, 0.05)),
            vec![true, false, true, true]
        );

        // Global budget 0.01 * 96 * 32 = ~30 cells: three 10-cell hubs fit,
        // the fourth doesn't, but focus and neighbor labels still do.
        let many: Vec<_> = (0..4)
            .map(|i| slot(i * 8, 0, 10, 1))
            .chain([slot(0, 40, 10, 4), slot(8, 40, 10, 2)])
            .collect();
        assert_eq!(
            place_labels(&many, limits(1, 0.01)),
            vec![true, true, true, false, true, true]
        );
    }

    #[test]
    fn decollides_overlapping_labels_preferring_focus_and_degree() {
        let input: GraphInput = serde_json::from_value(serde_json::json!({
            "nodes": [
                {
                    "id": "low",
                    "label": "LowestPrioLabel",
                    "x": 0.0,
                    "y": 0.0,
                    "pinned": true
                },
                {
                    "id": "hi",
                    "label": "FocusWinner",
                    "x": 1.0,
                    "y": 0.0,
                    "pinned": true,
                    "active": true
                }
            ],
            "edges": [],
            "config": {
                "camera": {
                    "initial_x": 0.0,
                    "initial_y": 0.0,
                    "initial_scale": 1.0
                },
                "ui": {
                    "label_mode": "all",
                    "label_position": "right",
                    "label_decollide": true
                }
            }
        }))
        .unwrap();
        let mut app = App::new(input, false);
        app.apply_command(crate::data::EngineCommand::FocusNode {
            id: "hi".to_string(),
            center: false,
        });

        let buf = render_to_buffer(&mut app, 80, 24);
        let text = all_text(&buf);
        assert!(text.contains("FocusWinner"));
        assert!(!text.contains("LowestPrioLabel"));

        app.ui.label_decollide = false;
        let buf_off = render_to_buffer(&mut app, 80, 24);
        let text_off = all_text(&buf_off);
        assert!(text_off.contains("FocusWinner"));
    }

    #[test]
    fn keeps_non_overlapping_labels_visible() {
        let input: GraphInput = serde_json::from_value(serde_json::json!({
            "nodes": [
                {
                    "id": "top",
                    "label": "AlphaTop",
                    "x": -10.0,
                    "y": 8.0
                },
                {
                    "id": "bot",
                    "label": "BetaBottom",
                    "x": 10.0,
                    "y": -8.0
                }
            ],
            "edges": [],
            "config": {
                "camera": {
                    "initial_x": 0.0,
                    "initial_y": 0.0,
                    "initial_scale": 1.0
                },
                "ui": {
                    "label_mode": "all",
                    "label_decollide": true
                }
            }
        }))
        .unwrap();
        let mut app = App::new(input, false);
        let buf = render_to_buffer(&mut app, 80, 24);
        let text = all_text(&buf);
        assert!(text.contains("AlphaTop"));
        assert!(text.contains("BetaBottom"));
    }
}
