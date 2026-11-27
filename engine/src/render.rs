//! Terminal canvas and chrome renderer using Ratatui.
//!
//! Renders an optional hairline Neovim-style frame with embedded metadata,
//! layered canvas (dot grid, resting and focused edges, styled nodes/halos,
//! and labels), and a
//! centered help overlay.

use std::cmp::Reverse;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::canvas::{
    Canvas, Circle, Line as Segment, Painter, Points, Shape,
};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Widget};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, InputMode};
use crate::data::{BorderStyle, Edge, LabelMode, LabelPosition, NodeStyle};
use crate::drawer;
use crate::query::resolve_group_color;
use crate::search::search_nodes;
use crate::theme::mix;

/// Default header keybinding hint string used in borderless mode.
const DEFAULT_HEADER_HINTS: &str =
    "  / search · g grid · L labels · ? help · q quit";

/// Maximum grid points drawn per frame to keep zoomed-out rendering fast.
const MAX_GRID_POINTS: i64 = 1200;

/// Maximum concentric rings drawn when filling a solid Braille node orb.
const MAX_FILL_RINGS: usize = 8;

/// Gap in sub-cell points between a [`NodeStyle::Disc`] node and its edges.
const DISC_EDGE_GAP_DOTS: f32 = 1.5;

/// Distance in sub-cell points from a disc's rim to its selection ring.
const DISC_RING_GAP_DOTS: f64 = 2.0;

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
    if let Some(idx) = app.focus_node() {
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

/// Renders the layered graph [`Canvas`] (dot grid, resting edges, focused
/// edges, nodes, labels).
fn render_canvas(app: &App, canvas_area: Rect, buf: &mut Buffer) {
    let (x_bounds, y_bounds) = app.camera.viewport_bounds(canvas_area);
    let focus = app.focus_node();
    let node_count = app.graph.nodes.len();
    let grid_points = compute_grid_points(app, x_bounds, y_bounds);
    let (sub_x, sub_y) = app.ui.marker.sub_cells();
    let dot_res = (
        f64::from(canvas_area.width) * f64::from(sub_x),
        f64::from(canvas_area.height) * f64::from(sub_y),
    );

    let canvas = Canvas::default()
        .marker(app.ui.marker.to_ratatui())
        .background_color(app.theme.canvas_bg)
        .x_bounds(x_bounds)
        .y_bounds(y_bounds)
        .paint(|ctx| {
            // Layer 0: Subtle world-space background dot grid.
            if !grid_points.is_empty() {
                ctx.draw(&Points {
                    coords: &grid_points,
                    color: app.theme.grid,
                });
                ctx.layer();
            }

            // Layer 1: Resting/dimmed edges and arrowheads.
            //
            // Braille cells carry a single foreground color, so edges incident
            // to the focused node are deferred to their own layer above. Each
            // shared cell then shows only the highlighted edge's dots instead
            // of tinting crossing edges or being recolored by later edges.
            let mut highlighted = Vec::new();
            for edge in &app.graph.edges {
                if edge.a >= node_count
                    || edge.b >= node_count
                    || !app.is_visible(edge.a)
                    || !app.is_visible(edge.b)
                {
                    continue;
                }
                if focus == Some(edge.a) || focus == Some(edge.b) {
                    highlighted.push(edge);
                    continue;
                }
                let base = edge.color.unwrap_or(app.theme.edge);
                let color = if focus.is_some() {
                    mix(base, app.theme.bg, app.theme.edge_dim_factor)
                } else {
                    base
                };
                draw_edge(ctx, app, edge, color);
            }

            ctx.layer();

            // Layer 2: Edges incident to the focused node.
            if !highlighted.is_empty() {
                for edge in highlighted {
                    draw_edge(ctx, app, edge, app.theme.edge_active);
                }
                ctx.layer();
            }

            // Layer 3: Halos, filled/ring nodes, and pinned markers.
            for (i, node) in app.graph.nodes.iter().enumerate() {
                if !app.is_visible(i) {
                    continue;
                }
                let (x, y) = app.sim.pos(i);
                let base = resolve_group_color(node, &app.groups)
                    .unwrap_or_else(|| {
                        app.theme.node_color(node.color, node.group.as_deref())
                    });
                let color = if Some(i) == focus {
                    app.theme.accent2
                } else if node.active {
                    app.theme.accent
                } else if focus.is_some_and(|f| !app.graph.are_neighbors(f, i))
                {
                    mix(base, app.theme.bg, app.theme.node_dim_factor)
                } else {
                    base
                };

                if app.ui.node_style == NodeStyle::Disc {
                    draw_disc_node(ctx, app, i, color, focus, dot_res);
                    continue;
                }

                let radius = app.node_radius(i);
                let xf = f64::from(x);
                let yf = f64::from(y);
                let rf = f64::from(radius);

                if node.active {
                    let halo_r =
                        rf * f64::from(app.ui.active_halo_ratio.max(1.05));
                    ctx.draw(&Circle {
                        x: xf,
                        y: yf,
                        radius: halo_r,
                        color: app.theme.halo,
                    });
                }
                if Some(i) == focus {
                    let halo_r =
                        rf * f64::from(app.ui.focus_halo_ratio.max(1.05));
                    ctx.draw(&Circle {
                        x: xf,
                        y: yf,
                        radius: halo_r,
                        color: mix(app.theme.accent2, app.theme.bg, 0.35),
                    });
                }

                // Connected nodes draw as filled orbs in Solid mode; orphans
                // stay hollow rings so hubs stand out immediately.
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

            ctx.layer();

            // Layer 4: Labels (priority-ordered + optional de-collision).
            draw_labels_layer(ctx, app, canvas_area, x_bounds, y_bounds, focus);
        });

    canvas.render(canvas_area, buf);
}

/// Draws `edge` as a Braille segment plus an optional directed arrowhead.
fn draw_edge(
    ctx: &mut ratatui::widgets::canvas::Context<'_>,
    app: &App,
    edge: &Edge,
    color: Color,
) {
    let (mut x1, mut y1) = app.sim.pos(edge.a);
    let (mut x2, mut y2) = app.sim.pos(edge.b);
    let disc = app.ui.node_style == NodeStyle::Disc;
    if disc {
        // Stop short of both discs so nodes float on their links.
        let gap = disc_edge_gap(app);
        let trim_a = app.node_visual_radius(edge.a) + gap;
        let trim_b = app.node_visual_radius(edge.b) + gap;
        let (dx, dy) = (x2 - x1, y2 - y1);
        let len = dx.hypot(dy);
        if len <= trim_a + trim_b {
            return;
        }
        let (ux, uy) = (dx / len, dy / len);
        x1 += ux * trim_a;
        y1 += uy * trim_a;
        x2 -= ux * trim_b;
        y2 -= uy * trim_b;
    }
    ctx.draw(&Segment {
        x1: f64::from(x1),
        y1: f64::from(y1),
        x2: f64::from(x2),
        y2: f64::from(y2),
        color,
    });

    if !edge.directed || !app.ui.show_arrows {
        return;
    }
    let Some(from_idx) = edge.dir_from else {
        return;
    };
    let to_idx = if from_idx == edge.a { edge.b } else { edge.a };
    let (fx, fy) = app.sim.pos(from_idx);
    let (tx, ty) = app.sim.pos(to_idx);
    let dx = tx - fx;
    let dy = ty - fy;
    let dist = dx.hypot(dy);
    let (target_r, tip_pad) = if disc {
        (app.node_visual_radius(to_idx), disc_edge_gap(app))
    } else {
        (app.node_radius(to_idx), app.camera.scale * 0.35)
    };
    let min_dist = target_r + app.camera.scale * 1.5;
    if dist <= min_dist || dist <= 1e-4 {
        return;
    }
    let ux = dx / dist;
    let uy = dy / dist;
    let tip_off = target_r + tip_pad;
    let tip_x = tx - ux * tip_off;
    let tip_y = ty - uy * tip_off;
    let wing = app.camera.scale * 1.35;
    let cos_a = 0.883_f32;
    let sin_a = 0.469_f32;
    let lx = tip_x - (ux * cos_a - uy * sin_a) * wing;
    let ly = tip_y - (ux * sin_a + uy * cos_a) * wing;
    let rx = tip_x - (ux * cos_a + uy * sin_a) * wing;
    let ry = tip_y - (-ux * sin_a + uy * cos_a) * wing;
    for (wx, wy) in [(lx, ly), (rx, ry)] {
        ctx.draw(&Segment {
            x1: f64::from(tip_x),
            y1: f64::from(tip_y),
            x2: f64::from(wx),
            y2: f64::from(wy),
            color,
        });
    }
}

/// World-space gap left between a [`NodeStyle::Disc`] node and its edges.
fn disc_edge_gap(app: &App) -> f32 {
    let (sub_x, _) = app.ui.marker.sub_cells();
    app.camera.scale / f32::from(sub_x) * DISC_EDGE_GAP_DOTS
}

/// Draws node `idx` in [`NodeStyle::Disc`]: a filled disc (hollow ring for
/// orphans, hollow center when pinned) plus a thin same-color selection ring
/// when focused or active, so no cell mixes two node colors.
fn draw_disc_node(
    ctx: &mut ratatui::widgets::canvas::Context<'_>,
    app: &App,
    idx: usize,
    color: Color,
    focus: Option<usize>,
    dot_res: (f64, f64),
) {
    let node = &app.graph.nodes[idx];
    let (x, y) = app.sim.pos(idx);
    let (x, y) = (f64::from(x), f64::from(y));
    let r = f64::from(app.node_visual_radius(idx));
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
    ctx.draw(&Disc {
        x,
        y,
        outer,
        inner,
        color,
        res: dot_res,
    });

    if Some(idx) == focus || node.active {
        let ring = r + dot * DISC_RING_GAP_DOTS;
        ctx.draw(&Disc {
            x,
            y,
            outer: ring + half_line,
            inner: ring - half_line,
            color,
            res: dot_res,
        });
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

impl Shape for Disc {
    fn draw(&self, painter: &mut Painter<'_, '_>) {
        let (&[left, right], &[bottom, top]) = painter.bounds();
        let (res_x, res_y) = self.res;
        if res_x < 2.0 || res_y < 2.0 || right <= left || top <= bottom {
            return;
        }
        // World units per grid point, matching `Painter::get_point`.
        let step_x = (right - left) / (res_x - 1.0);
        let step_y = (top - bottom) / (res_y - 1.0);
        let gx0 = ((self.x - self.outer - left) / step_x).floor().max(0.0);
        let gx1 = ((self.x + self.outer - left) / step_x)
            .ceil()
            .min(res_x - 1.0);
        let gy0 = ((top - self.y - self.outer) / step_y).floor().max(0.0);
        let gy1 = ((top - self.y + self.outer) / step_y)
            .ceil()
            .min(res_y - 1.0);

        // Snap the center to the nearest grid point so a moving node keeps a
        // stable, symmetric dot pattern instead of shimmering between shapes.
        let cx = ((self.x - left) / step_x).round();
        let cy = ((top - self.y) / step_y).round();

        let mut painted = false;
        if gx0 <= gx1 && gy0 <= gy1 {
            for gy in gy0 as usize..=gy1 as usize {
                let wy = (gy as f64 - cy) * step_y;
                for gx in gx0 as usize..=gx1 as usize {
                    let wx = (gx as f64 - cx) * step_x;
                    let d = wx.hypot(wy);
                    if d <= self.outer && d >= self.inner {
                        painter.paint(gx, gy, self.color);
                        painted = true;
                    }
                }
            }
        }
        // Sub-point radii still mark the node with its nearest point.
        if !painted && let Some((gx, gy)) = painter.get_point(self.x, self.y) {
            painter.paint(gx, gy, self.color);
        }
    }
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

impl LabelBox {
    /// Returns `true` when `self` and `other` overlap on the same terminal row.
    fn overlaps(self, other: Self) -> bool {
        self.row == other.row
            && self.col_start < other.col_end
            && self.col_end > other.col_start
    }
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
    app: &App,
    canvas_area: Rect,
    x_bounds: [f64; 2],
    y_bounds: [f64; 2],
    focus: Option<usize>,
) {
    let label_dim = mix(app.theme.fg, app.theme.bg, app.theme.label_dim_factor);
    let aspect = app.camera.aspect_ratio();
    let x_span = (x_bounds[1] - x_bounds[0]).max(1e-6);
    let y_span = (y_bounds[1] - y_bounds[0]).max(1e-6);
    let view_w = f64::from(canvas_area.width.max(1));
    let view_h = f64::from(canvas_area.height.max(1));
    let mut candidates = Vec::new();

    for (i, node) in app.graph.nodes.iter().enumerate() {
        if !app.is_visible(i) {
            continue;
        }
        let is_focus = Some(i) == focus;
        let is_neighbor = focus.is_some_and(|f| app.graph.are_neighbors(f, i));
        let is_hub = node.degree >= app.graph.hub_threshold;
        let visible = match app.label_mode {
            LabelMode::All => true,
            LabelMode::FocusOnly => is_focus || node.active,
            LabelMode::Auto => {
                is_focus
                    || is_neighbor
                    || node.active
                    || is_hub
                    || app.camera.scale < app.ui.label_zoom_threshold
            }
        };
        if !visible {
            continue;
        }

        let (x, y) = app.sim.pos(i);
        let r = app.node_visual_radius(i);
        let style = if is_focus {
            Style::new()
                .fg(app.theme.accent2)
                .add_modifier(Modifier::BOLD)
        } else if node.active {
            Style::new()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(label_dim)
        };

        let (label_x, label_y) = match app.ui.label_position {
            LabelPosition::Below => {
                let cols = node.label.width() as f32;
                let centered = x - (cols * 0.5) * app.camera.scale;
                let min_x = x_bounds[0] as f32 + app.camera.scale * 0.5;
                let lx = if f64::from(x) >= x_bounds[0] {
                    centered.max(min_x)
                } else {
                    centered
                };
                let ly = y
                    - r
                    - app.camera.scale
                        * aspect
                        * 0.65
                        * app.ui.label_offset_scale;
                (f64::from(lx), f64::from(ly))
            }
            LabelPosition::Right => (
                f64::from(x + r + app.camera.scale * app.ui.label_offset_scale),
                f64::from(y),
            ),
        };

        let row = (((y_bounds[1] - label_y) / y_span) * view_h).floor() as i32;
        if row < 0 || row >= i32::from(canvas_area.height) {
            continue;
        }
        let col_start =
            (((label_x - x_bounds[0]) / x_span) * view_w).floor() as i32;
        let text_cols = (node.label.width() as i32).max(1);
        let col_end = col_start + text_cols + 1;
        if col_end <= 0 || col_start >= i32::from(canvas_area.width) {
            continue;
        }

        let tier = if is_focus {
            4
        } else if node.active {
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
        let mut placed: Vec<LabelBox> = Vec::with_capacity(candidates.len());
        let mut accepted = Vec::with_capacity(candidates.len());
        for cand in candidates {
            if !placed.iter().any(|p| p.overlaps(cand.screen)) {
                placed.push(cand.screen);
                accepted.push(cand);
            }
        }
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
    let popup_h = max_h.min(19);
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
                    ctx.draw(&Disc {
                        x: 20.2,
                        y: 18.9,
                        outer,
                        inner,
                        color: Color::White,
                        res,
                    });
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
