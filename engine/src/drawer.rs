//! Collapsible right-side control drawer for live view, group, physics,
//! and provider tuning inside the TUI.

use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Widget};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::App;
use crate::complete::{Completion, complete};
use crate::data::{
    ArrowPosition, EdgeFlow, EngineEvent, GroupRule, LabelPosition, NodeStyle,
    PathDirection, ProviderOptionKind,
};
use crate::query::Query;
use crate::theme::{mix, parse_hex_color};

/// Blend from the drawer background toward `fg` for the selected row.
const SELECTION_MIX: f32 = 0.12;

/// Built-in color swatches cycled when creating or adjusting group rules.
pub const GROUP_SWATCHES: &[&str] = &[
    "#7aa2f7", "#ff9e64", "#9ece6a", "#bb9af7", "#f7768e", "#7dcfff",
    "#e0af68", "#73daca",
];

/// Active tab within the control drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DrawerTab {
    /// Non-destructive view filters (query, orphans, local depth, kinds).
    #[default]
    Filters,
    /// Ordered query-to-color group rules.
    Groups,
    /// Node style, labels, grid, and arrow toggles.
    Display,
    /// Live force-directed physics sliders.
    Forces,
    /// Active provider switcher and construction-time provider options.
    Provider,
}

impl DrawerTab {
    /// Ordered list of tabs rendered across the drawer header.
    pub const ALL: [DrawerTab; 5] = [
        DrawerTab::Filters,
        DrawerTab::Groups,
        DrawerTab::Display,
        DrawerTab::Forces,
        DrawerTab::Provider,
    ];

    /// Short tab label fitting cleanly in narrow drawers.
    pub fn label(self) -> &'static str {
        match self {
            Self::Filters => "Filt",
            Self::Groups => "Grp",
            Self::Display => "Disp",
            Self::Forces => "Phys",
            Self::Provider => "Src",
        }
    }

    /// Moves to the next or previous drawer tab with wraparound.
    pub fn cycle(self, forward: bool) -> Self {
        let pos = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        let len = Self::ALL.len();
        let next = if forward {
            (pos + 1) % len
        } else {
            (pos + len - 1) % len
        };
        Self::ALL[next]
    }
}

/// Target field currently undergoing inline text editing inside the drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawerEditTarget {
    /// Editing `app.filters.query`.
    FilterQuery,
    /// Editing `app.groups[idx].query`.
    GroupQuery(usize),
    /// Editing `app.groups[idx].color`.
    GroupColor(usize),
}

/// Active inline text edit session inside the drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawerEdit {
    /// Target field to update upon commit.
    pub target: DrawerEditTarget,
    /// Current editable string buffer.
    pub buffer: String,
    /// Cursor position as a byte offset into `buffer` (on a char
    /// boundary).
    pub cursor: usize,
    /// Autocomplete suggestions for the token being typed (query targets
    /// with `ui.query_hints` only).
    pub completion: Option<Completion>,
    /// Nodes matching the buffer as a query, or `None` when the buffer is
    /// not a query, hints are off, or the query is invalid.
    pub matches: Option<usize>,
}

impl DrawerEdit {
    /// Starts editing `buffer` with the cursor at its end.
    fn new(target: DrawerEditTarget, buffer: String) -> Self {
        Self {
            target,
            cursor: buffer.len(),
            buffer,
            completion: None,
            matches: None,
        }
    }

    /// Byte offset of the char boundary before the cursor.
    fn prev_char(&self) -> usize {
        self.buffer[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    /// Byte offset of the char boundary after the cursor.
    fn next_char(&self) -> usize {
        self.buffer[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    /// Start of the whitespace-delimited word before the cursor.
    fn word_left(&self) -> usize {
        let head = self.buffer[..self.cursor].trim_end();
        head.rfind(char::is_whitespace).map_or(0, |i| {
            i + head[i..].chars().next().map_or(1, char::len_utf8)
        })
    }

    /// End of the whitespace-delimited word after the cursor.
    fn word_right(&self) -> usize {
        let tail = &self.buffer[self.cursor..];
        let skip = tail.len() - tail.trim_start().len();
        tail[skip..]
            .find(char::is_whitespace)
            .map_or(self.buffer.len(), |i| self.cursor + skip + i)
    }

    /// Removes `from..to` (byte offsets, either order) and leaves the
    /// cursor at the removal point.
    fn remove(&mut self, from: usize, to: usize) {
        let (a, b) = (from.min(to), from.max(to));
        self.buffer.replace_range(a..b, "");
        self.cursor = a;
    }

    /// Inserts `ch` at the cursor.
    fn insert(&mut self, ch: char) {
        self.buffer.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
    }
}

/// State for the collapsible right-side control drawer.
#[derive(Debug, Clone, Default)]
pub struct DrawerState {
    /// Whether the drawer panel is visible.
    pub open: bool,
    /// Currently active drawer tab.
    pub tab: DrawerTab,
    /// Highlighted row index inside the active tab.
    pub selected: usize,
    /// Active inline text edit session, if any.
    pub editing: Option<DrawerEdit>,
    /// Last rendered screen rectangle for mouse hit-testing.
    pub area: Rect,
    /// Transient feedback line shown at the bottom of the drawer.
    pub status_toast: Option<String>,
}

/// Returns the number of interactive rows in the currently active tab.
pub fn row_count(app: &App) -> usize {
    match app.drawer.tab {
        DrawerTab::Filters => 4 + app.graph.kinds.len(),
        DrawerTab::Groups => 1 + app.groups.len(),
        DrawerTab::Display => 24,
        DrawerTab::Forces => 5,
        DrawerTab::Provider => {
            app.provider_meta.available.len() + app.provider_meta.options.len()
        }
    }
}

/// Keeps `app.drawer.selected` within valid bounds for the active tab.
pub fn clamp_selection(app: &mut App) {
    let count = row_count(app);
    if count == 0 {
        app.drawer.selected = 0;
    } else if app.drawer.selected >= count {
        app.drawer.selected = count - 1;
    }
}

/// Processes a keyboard event while the drawer is open, returning `true` if
/// consumed.
pub fn handle_key(app: &mut App, key: KeyEvent) -> bool {
    if !app.drawer.open {
        return false;
    }

    if app.drawer.editing.is_some() {
        return handle_edit_key(app, key);
    }

    let coarse = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        KeyCode::Esc | KeyCode::Char('c') => {
            app.drawer.open = false;
            app.drawer.editing = None;
            true
        }
        KeyCode::Char('?') => {
            app.show_help = !app.show_help;
            true
        }
        KeyCode::Char('q') => false,
        KeyCode::Char(']') | KeyCode::Tab => {
            app.drawer.tab = app.drawer.tab.cycle(true);
            clamp_selection(app);
            true
        }
        KeyCode::Char('[') | KeyCode::BackTab => {
            app.drawer.tab = app.drawer.tab.cycle(false);
            clamp_selection(app);
            true
        }
        KeyCode::Char(d @ '1'..='5') => {
            let idx = (d as usize) - ('1' as usize);
            app.drawer.tab = DrawerTab::ALL[idx];
            clamp_selection(app);
            true
        }
        KeyCode::Down | KeyCode::Char('j') => {
            let count = row_count(app);
            if count > 0 {
                app.drawer.selected = (app.drawer.selected + 1) % count;
            }
            true
        }
        KeyCode::Up | KeyCode::Char('k') => {
            let count = row_count(app);
            if count > 0 {
                app.drawer.selected = if app.drawer.selected == 0 {
                    count - 1
                } else {
                    app.drawer.selected - 1
                };
            }
            true
        }
        KeyCode::Left | KeyCode::Char('h') => {
            adjust_row(app, -1, coarse);
            true
        }
        KeyCode::Right | KeyCode::Char('l') => {
            adjust_row(app, 1, coarse);
            true
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            activate_row(app);
            true
        }
        KeyCode::Char('e') => {
            begin_edit_row(app, false);
            true
        }
        KeyCode::Char('#') => {
            begin_edit_row(app, true);
            true
        }
        KeyCode::Char('x') | KeyCode::Char('d') | KeyCode::Backspace => {
            delete_or_clear_row(app);
            true
        }
        KeyCode::Char('J') => {
            reorder_group(app, 1);
            true
        }
        KeyCode::Char('K') => {
            reorder_group(app, -1);
            true
        }
        KeyCode::Char('S') => {
            app.emit_save_config("project");
            app.drawer.status_toast = Some("saved project config".into());
            true
        }
        KeyCode::Char('W') => {
            app.emit_save_config("global");
            app.drawer.status_toast = Some("saved global config".into());
            true
        }
        _ => false,
    }
}

/// Handles inline text editing keys inside the drawer.
fn handle_edit_key(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Esc => {
            app.drawer.editing = None;
            return true;
        }
        KeyCode::Enter => {
            commit_edit(app);
            return true;
        }
        KeyCode::Down | KeyCode::Up | KeyCode::BackTab => {
            step_completion(
                app,
                if key.code == KeyCode::Down { 1 } else { -1 },
            );
            return true;
        }
        KeyCode::Char('n') if ctrl => {
            step_completion(app, 1);
            return true;
        }
        KeyCode::Char('p') if ctrl => {
            step_completion(app, -1);
            return true;
        }
        _ => {}
    }

    let Some(edit) = app.drawer.editing.as_mut() else {
        return true;
    };
    match key.code {
        KeyCode::Tab => {
            if let Some(pos) = edit
                .completion
                .as_ref()
                .and_then(|c| c.accept(&mut edit.buffer))
            {
                edit.cursor = pos;
            }
        }
        KeyCode::Left if ctrl || alt => edit.cursor = edit.word_left(),
        KeyCode::Right if ctrl || alt => edit.cursor = edit.word_right(),
        KeyCode::Left => edit.cursor = edit.prev_char(),
        KeyCode::Right => edit.cursor = edit.next_char(),
        KeyCode::Char('b') if ctrl => edit.cursor = edit.prev_char(),
        KeyCode::Char('f') if ctrl => edit.cursor = edit.next_char(),
        KeyCode::Char('b') if alt => edit.cursor = edit.word_left(),
        KeyCode::Char('f') if alt => edit.cursor = edit.word_right(),
        KeyCode::Home => edit.cursor = 0,
        KeyCode::Char('a') if ctrl => edit.cursor = 0,
        KeyCode::End => edit.cursor = edit.buffer.len(),
        KeyCode::Char('e') if ctrl => edit.cursor = edit.buffer.len(),
        KeyCode::Backspace if ctrl || alt => {
            edit.remove(edit.word_left(), edit.cursor);
        }
        KeyCode::Char('w') if ctrl => {
            edit.remove(edit.word_left(), edit.cursor)
        }
        KeyCode::Char('h') if ctrl => {
            edit.remove(edit.prev_char(), edit.cursor)
        }
        KeyCode::Backspace => edit.remove(edit.prev_char(), edit.cursor),
        KeyCode::Delete => edit.remove(edit.cursor, edit.next_char()),
        KeyCode::Char('d') if alt => {
            edit.remove(edit.cursor, edit.word_right());
        }
        KeyCode::Char('u') if ctrl => edit.remove(0, edit.cursor),
        KeyCode::Char('k') if ctrl => {
            edit.remove(edit.cursor, edit.buffer.len());
        }
        KeyCode::Char(ch) if !ctrl && !alt => edit.insert(ch),
        _ => return true,
    }
    refresh_hints(app);
    true
}

/// Moves the highlighted autocomplete candidate by `delta`.
fn step_completion(app: &mut App, delta: isize) {
    if let Some(completion) = app
        .drawer
        .editing
        .as_mut()
        .and_then(|edit| edit.completion.as_mut())
    {
        completion.step(delta);
    }
}

/// Starts an inline edit of `target` seeded with `buffer`.
fn start_edit(app: &mut App, target: DrawerEditTarget, buffer: String) {
    app.drawer.editing = Some(DrawerEdit::new(target, buffer));
    refresh_hints(app);
}

/// Recomputes autocomplete candidates and the live match count for the
/// active query edit.
fn refresh_hints(app: &mut App) {
    let enabled = app.ui.query_hints;
    let graph = &app.graph;
    let Some(edit) = app.drawer.editing.as_mut() else {
        return;
    };
    if !enabled || matches!(edit.target, DrawerEditTarget::GroupColor(_)) {
        edit.completion = None;
        edit.matches = None;
        return;
    }
    edit.completion = Some(complete(graph, &edit.buffer, edit.cursor));
    let query = Query::parse(&edit.buffer);
    edit.matches = query
        .error()
        .is_none()
        .then(|| graph.nodes.iter().filter(|n| query.matches(n)).count());
}

/// Applies the active [`DrawerEdit`] buffer back onto `app` state.
fn commit_edit(app: &mut App) {
    let Some(edit) = app.drawer.editing.take() else {
        return;
    };
    match edit.target {
        DrawerEditTarget::FilterQuery => {
            app.filters.query = edit.buffer.trim().to_string();
            app.recompute_visibility();
        }
        DrawerEditTarget::GroupQuery(idx) => {
            if let Some(rule) = app.groups.get_mut(idx) {
                let trimmed = edit.buffer.trim().to_string();
                if trimmed.is_empty() {
                    app.groups.remove(idx);
                    clamp_selection(app);
                } else {
                    rule.query = trimmed;
                }
            }
        }
        DrawerEditTarget::GroupColor(idx) => {
            if let Some(rule) = app.groups.get_mut(idx) {
                let candidate = edit.buffer.trim();
                if parse_hex_color(candidate).is_some() {
                    rule.color = if candidate.starts_with('#') {
                        candidate.to_string()
                    } else {
                        format!("#{candidate}")
                    };
                } else {
                    app.drawer.status_toast = Some("invalid hex color".into());
                }
            }
        }
    }
}

/// Processes a mouse event inside `app.drawer.area`, returning `true` when
/// consumed by the drawer.
pub fn handle_mouse(app: &mut App, event: MouseEvent) -> bool {
    let area = app.drawer.area;
    if !app.drawer.open
        || area.is_empty()
        || event.column < area.x
        || event.column >= area.right()
        || event.row < area.y
        || event.row >= area.bottom()
    {
        return false;
    }

    let inner = inner_rect(area);
    if inner.is_empty() {
        return true;
    }

    match event.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if app.drawer.editing.is_some()
                && click_edit(app, inner, event.column, event.row)
            {
                return true;
            }
            let hints = hint_rows(app, inner);
            app.drawer.editing = None;
            // Tab bar sits on `inner.y`.
            if event.row == inner.y {
                let rel_x = event.column.saturating_sub(inner.x);
                if let Some(tab) = tab_at_x(rel_x) {
                    app.drawer.tab = tab;
                    clamp_selection(app);
                }
                return true;
            }

            // Footer save bar sits on the bottom inner row.
            let footer_y = inner.bottom().saturating_sub(1);
            if event.row == footer_y {
                let mid = inner.x + inner.width / 2;
                if event.column < mid {
                    app.emit_save_config("project");
                    app.drawer.status_toast =
                        Some("saved project config".into());
                } else {
                    app.emit_save_config("global");
                    app.drawer.status_toast =
                        Some("saved global config".into());
                }
                return true;
            }

            let list_start = inner.y.saturating_add(2);
            let list_rows = inner.height.saturating_sub(4 + hints);
            if event.row >= list_start
                && event.row < list_start.saturating_add(list_rows)
            {
                let offset = scroll_offset(app, usize::from(list_rows));
                let idx = offset + usize::from(event.row - list_start);
                if idx < row_count(app) {
                    app.drawer.selected = idx;
                    activate_row(app);
                }
            }
            true
        }
        MouseEventKind::ScrollUp => {
            adjust_row(app, 1, false);
            true
        }
        MouseEventKind::ScrollDown => {
            adjust_row(app, -1, false);
            true
        }
        _ => true,
    }
}

/// Resolves which tab occupies column `rel_x` in the drawer header row.
fn tab_at_x(rel_x: u16) -> Option<DrawerTab> {
    let mut cursor = 0_u16;
    for tab in DrawerTab::ALL {
        let w = u16::try_from(tab.label().len() + 2).unwrap_or(6);
        if rel_x >= cursor && rel_x < cursor + w {
            return Some(tab);
        }
        cursor += w;
    }
    None
}

/// Activates (`Enter` / `Space` / click) the currently selected row.
fn activate_row(app: &mut App) {
    let row = app.drawer.selected;
    match app.drawer.tab {
        DrawerTab::Filters => match row {
            0 => begin_edit_row(app, false),
            1 => {
                app.filters.show_orphans = !app.filters.show_orphans;
                app.recompute_visibility();
            }
            2 => {
                app.filters.local_graph = !app.filters.local_graph;
                app.recompute_visibility();
            }
            3 => {
                app.filters.local_depth = (app.filters.local_depth % 6) + 1;
                app.recompute_visibility();
            }
            idx => {
                if let Some(kind) = app.graph.kinds.get(idx - 4).cloned() {
                    toggle_hidden_kind(app, &kind);
                }
            }
        },
        DrawerTab::Groups => {
            if row == 0 {
                let swatch_idx = app.groups.len() % GROUP_SWATCHES.len();
                let new_idx = app.groups.len();
                app.groups.push(GroupRule {
                    query: String::new(),
                    color: GROUP_SWATCHES[swatch_idx].to_string(),
                    label: None,
                    enabled: true,
                });
                app.drawer.selected = new_idx + 1;
                start_edit(
                    app,
                    DrawerEditTarget::GroupQuery(new_idx),
                    String::new(),
                );
            } else if let Some(rule) = app.groups.get_mut(row - 1) {
                rule.enabled = !rule.enabled;
            }
        }
        DrawerTab::Display => adjust_display_row(app, row, 1),
        DrawerTab::Forces => adjust_forces_row(app, row, 1, false),
        DrawerTab::Provider => activate_provider_row(app, row, 1),
    }
}

/// Adjusts sliders/toggles (`h`/`l` or scroll) on the selected row.
fn adjust_row(app: &mut App, dir: i32, coarse: bool) {
    let row = app.drawer.selected;
    match app.drawer.tab {
        DrawerTab::Filters => match row {
            1 => {
                app.filters.show_orphans = !app.filters.show_orphans;
                app.recompute_visibility();
            }
            2 => {
                app.filters.local_graph = !app.filters.local_graph;
                app.recompute_visibility();
            }
            3 => {
                let next = (app.filters.local_depth as i32 + dir).clamp(1, 6);
                app.filters.local_depth = next as usize;
                app.recompute_visibility();
            }
            idx if idx >= 4 => {
                if let Some(kind) = app.graph.kinds.get(idx - 4).cloned() {
                    toggle_hidden_kind(app, &kind);
                }
            }
            _ => {}
        },
        DrawerTab::Groups => {
            if row > 0
                && let Some(rule) = app.groups.get_mut(row - 1)
            {
                let cur = GROUP_SWATCHES
                    .iter()
                    .position(|&s| s.eq_ignore_ascii_case(&rule.color))
                    .unwrap_or(0);
                let len = GROUP_SWATCHES.len() as i32;
                let next = ((cur as i32 + dir).rem_euclid(len)) as usize;
                rule.color = GROUP_SWATCHES[next].to_string();
            }
        }
        DrawerTab::Display => adjust_display_row(app, row, dir),
        DrawerTab::Forces => adjust_forces_row(app, row, dir, coarse),
        DrawerTab::Provider => activate_provider_row(app, row, dir),
    }
}

/// Starts inline editing for Filter query or Group query/color rows.
fn begin_edit_row(app: &mut App, edit_color: bool) {
    let row = app.drawer.selected;
    match app.drawer.tab {
        DrawerTab::Filters if row == 0 => {
            let buffer = app.filters.query.clone();
            start_edit(app, DrawerEditTarget::FilterQuery, buffer);
        }
        DrawerTab::Groups if row > 0 => {
            let idx = row - 1;
            if let Some(rule) = app.groups.get(idx) {
                let (target, buffer) = if edit_color {
                    (DrawerEditTarget::GroupColor(idx), rule.color.clone())
                } else {
                    (DrawerEditTarget::GroupQuery(idx), rule.query.clone())
                };
                start_edit(app, target, buffer);
            }
        }
        _ => {}
    }
}

/// Clears filter query or deletes the selected group rule.
fn delete_or_clear_row(app: &mut App) {
    let row = app.drawer.selected;
    match app.drawer.tab {
        DrawerTab::Filters if row == 0 => {
            app.filters.query.clear();
            app.recompute_visibility();
        }
        DrawerTab::Groups if row > 0 => {
            let idx = row - 1;
            if idx < app.groups.len() {
                app.groups.remove(idx);
                clamp_selection(app);
            }
        }
        _ => {}
    }
}

/// Moves the selected group rule up (`delta < 0`) or down (`delta > 0`).
fn reorder_group(app: &mut App, delta: i32) {
    if app.drawer.tab != DrawerTab::Groups || app.drawer.selected == 0 {
        return;
    }
    let idx = app.drawer.selected - 1;
    let target = idx as i32 + delta;
    if target >= 0 && (target as usize) < app.groups.len() {
        app.groups.swap(idx, target as usize);
        app.drawer.selected = (target as usize) + 1;
    }
}

/// Toggles visibility of `kind` inside `app.filters.hidden_kinds`.
fn toggle_hidden_kind(app: &mut App, kind: &str) {
    if let Some(pos) = app
        .filters
        .hidden_kinds
        .iter()
        .position(|k| k.eq_ignore_ascii_case(kind))
    {
        app.filters.hidden_kinds.remove(pos);
    } else {
        app.filters.hidden_kinds.push(kind.to_string());
    }
    app.recompute_visibility();
}

/// Returns the value after (or before, when `dir < 0`) `cur` in `values`,
/// wrapping around.
fn cycle_value<T: Copy + PartialEq>(values: &[T], cur: T, dir: i32) -> T {
    let len = values.len() as i32;
    let pos = values.iter().position(|&v| v == cur).unwrap_or(0) as i32;
    let step = if dir < 0 { -1 } else { 1 };
    values[(pos + step).rem_euclid(len) as usize]
}

/// Applies Display tab changes (node style, labels, grid, edges, sizing).
fn adjust_display_row(app: &mut App, row: usize, dir: i32) {
    let d = dir as f32;
    match row {
        0 => {
            const STYLES: [NodeStyle; 3] =
                [NodeStyle::Disc, NodeStyle::Solid, NodeStyle::Ring];
            app.ui.node_style = cycle_value(&STYLES, app.ui.node_style, dir);
        }
        1 => {
            app.label_mode = if dir >= 0 {
                app.label_mode.next()
            } else {
                app.label_mode.next().next()
            };
        }
        2 => {
            app.ui.label_position = match app.ui.label_position {
                LabelPosition::Below => LabelPosition::Right,
                LabelPosition::Right => LabelPosition::Below,
            };
        }
        3 => app.ui.show_grid = !app.ui.show_grid,
        4 => app.ui.show_border = !app.ui.show_border,
        5 => app.ui.show_arrows = !app.ui.show_arrows,
        6 => {
            const POSITIONS: [ArrowPosition; 3] = [
                ArrowPosition::End,
                ArrowPosition::Middle,
                ArrowPosition::Both,
            ];
            app.ui.arrow_position =
                cycle_value(&POSITIONS, app.ui.arrow_position, dir);
        }
        7 => {
            app.ui.arrow_size = (app.ui.arrow_size + 0.25 * d).clamp(0.5, 3.0);
        }
        8 => app.ui.edge_direction_colors = !app.ui.edge_direction_colors,
        9 => app.ui.edge_taper = !app.ui.edge_taper,
        10 => {
            const FLOWS: [EdgeFlow; 3] =
                [EdgeFlow::Off, EdgeFlow::Focus, EdgeFlow::All];
            app.ui.edge_flow = cycle_value(&FLOWS, app.ui.edge_flow, dir);
        }
        11 => {
            app.ui.flow_speed = (app.ui.flow_speed + 1.0 * d).clamp(1.0, 40.0);
        }
        12 => {
            app.ui.node_base_radius =
                (app.ui.node_base_radius + 0.1 * d).clamp(0.2, 2.5);
        }
        13 => {
            app.ui.label_zoom_threshold =
                (app.ui.label_zoom_threshold + 0.05 * d).clamp(0.05, 3.0);
        }
        14 => app.ui.lod = !app.ui.lod,
        15 => {
            let next = i32::from(app.ui.label_spacing) + dir.signum();
            app.ui.label_spacing = next.clamp(0, 4) as u16;
        }
        16 => {
            app.ui.label_density =
                (app.ui.label_density + 0.02 * d).clamp(0.02, 1.0);
        }
        17 => {
            app.ui.drag_smoothing =
                (app.ui.drag_smoothing + 0.05 * d).clamp(0.0, 0.95);
        }
        18 => app.ui.show_diagnostics = !app.ui.show_diagnostics,
        19 => app.ui.query_hints = !app.ui.query_hints,
        20 => {
            const THREADS: [usize; 5] = [0, 1, 2, 4, 8];
            app.ui.render_threads =
                cycle_value(&THREADS, app.ui.render_threads, dir);
        }
        21 => {
            const DIRS: [PathDirection; 3] = [
                PathDirection::Auto,
                PathDirection::Directed,
                PathDirection::Any,
            ];
            app.ui.path_direction =
                cycle_value(&DIRS, app.ui.path_direction, dir);
        }
        23 => app.ui.remember_layout = !app.ui.remember_layout,
        22 => app.ui.show_git_status = !app.ui.show_git_status,
        _ => {}
    }
}

/// Applies live force slider changes and gently reheats physics.
fn adjust_forces_row(app: &mut App, row: usize, dir: i32, coarse: bool) {
    let mut cfg = app.sim.config();
    let mult = if coarse { 3.0 } else { 1.0 } * (dir as f32);
    match row {
        0 => cfg.repulsion = (cfg.repulsion + 10.0 * mult).clamp(10.0, 600.0),
        1 => cfg.link_length = (cfg.link_length + 0.5 * mult).clamp(2.0, 40.0),
        2 => cfg.spring = (cfg.spring + 0.01 * mult).clamp(0.01, 0.50),
        3 => cfg.gravity = (cfg.gravity + 0.005 * mult).clamp(0.0, 0.20),
        4 => cfg.damping = (cfg.damping + 0.02 * mult).clamp(0.50, 0.98),
        _ => return,
    }
    let reheat_temp = cfg.reheat_on_update;
    app.sim.set_config(cfg);
    app.sim.reheat(reheat_temp);
}

/// Switches provider or toggles/cycles a construction-time provider option.
fn activate_provider_row(app: &mut App, row: usize, dir: i32) {
    let prov_len = app.provider_meta.available.len();
    if row < prov_len {
        let name = app.provider_meta.available[row].clone();
        if name != app.provider_meta.active {
            app.drawer.status_toast = Some(format!("switching to {name}..."));
            app.emit_event(EngineEvent::SwitchProvider { provider: name });
        }
        return;
    }

    let opt_idx = row - prov_len;
    let Some(opt) = app.provider_meta.options.get_mut(opt_idx) else {
        return;
    };
    let key = opt.key.clone();
    let new_json = match &mut opt.kind {
        ProviderOptionKind::Bool { value } => {
            *value = !*value;
            serde_json::Value::Bool(*value)
        }
        ProviderOptionKind::Choice { value, choices } => {
            if choices.is_empty() {
                return;
            }
            let cur = choices.iter().position(|c| c == value).unwrap_or(0);
            let len = choices.len() as i32;
            let next = ((cur as i32 + dir).rem_euclid(len)) as usize;
            *value = choices[next].clone();
            serde_json::Value::String(value.clone())
        }
    };
    app.drawer.status_toast = Some(format!("updated {key}"));
    app.emit_event(EngineEvent::ProviderOption {
        key,
        value: new_json,
    });
}

/// Computes the inner content area inside the drawer border.
fn inner_rect(area: Rect) -> Rect {
    Rect::new(
        area.x + 1,
        area.y + 1,
        area.width.saturating_sub(2),
        area.height.saturating_sub(2),
    )
}

/// Computes vertical scroll offset keeping `app.drawer.selected` visible.
fn scroll_offset(app: &App, visible_rows: usize) -> usize {
    if visible_rows == 0 || app.drawer.selected < visible_rows {
        return 0;
    }
    app.drawer.selected - visible_rows + 1
}

/// Renders the collapsible right-side control drawer into `area`.
pub fn render(app: &App, area: Rect, buf: &mut Buffer) {
    if area.width < 18 || area.height < 6 {
        return;
    }

    Clear.render(area, buf);
    let bg = app.theme.status_bg;
    let base_style = Style::new().fg(app.theme.fg).bg(bg);
    buf.set_style(area, base_style);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(app.theme.border).bg(bg))
        .title_top(Line::from(Span::styled(
            " ⚙ Controls ",
            Style::new()
                .fg(app.theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        )))
        .title_top(
            Line::from(Span::styled(
                " [c] close ",
                Style::new().fg(app.theme.dim).bg(bg),
            ))
            .right_aligned(),
        )
        .style(base_style);
    block.render(area, buf);

    let inner = inner_rect(area);
    if inner.is_empty() {
        return;
    }

    // Row 0: Tab header bar.
    render_tabs(app, Rect::new(inner.x, inner.y, inner.width, 1), buf);

    // Row 1: Subtle horizontal divider.
    if inner.height >= 2 {
        let div = "─".repeat(usize::from(inner.width));
        buf.set_stringn(
            inner.x,
            inner.y + 1,
            &div,
            usize::from(inner.width),
            Style::new().fg(app.theme.border).bg(bg),
        );
    }

    // Query edits with hints reserve two rows above the prompt for
    // candidates and the match count.
    let hint_rows = hint_rows(app, inner);

    // Rows 2..height-2: Interactive tab items.
    let list_rows = inner.height.saturating_sub(4 + hint_rows);
    let rows = build_tab_rows(app);
    let offset = scroll_offset(app, usize::from(list_rows));
    for vis_idx in 0..usize::from(list_rows) {
        let row_idx = offset + vis_idx;
        let y = inner.y + 2 + u16::try_from(vis_idx).unwrap_or(0);
        if let Some(line) = rows.get(row_idx) {
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            line.clone().render(row_rect, buf);
            // Patch only the background, after the spans render, so the
            // selection spans the whole row and keeps each span's colors.
            if row_idx == app.drawer.selected {
                let sel_bg = mix(bg, app.theme.fg, SELECTION_MIX);
                buf.set_style(row_rect, Style::new().bg(sel_bg));
            }
        }
    }

    // Bottom rows: inline edit/toast bar + save actions.
    if inner.height >= 4 {
        let toast_y = inner.bottom() - 2;
        if let Some(edit) = &app.drawer.editing {
            let style = Style::new()
                .fg(app.theme.accent2)
                .bg(bg)
                .add_modifier(Modifier::BOLD);
            prompt_line(edit, usize::from(inner.width), style)
                .render(Rect::new(inner.x, toast_y, inner.width, 1), buf);
            if hint_rows > 0 {
                render_hints(app, edit, inner, buf);
            }
        } else if let Some(toast) = &app.drawer.status_toast {
            buf.set_stringn(
                inner.x,
                toast_y,
                toast,
                usize::from(inner.width),
                Style::new().fg(app.theme.accent).bg(bg),
            );
        }

        let footer_y = inner.bottom() - 1;
        let footer = Rect::new(inner.x, footer_y, inner.width, 1);
        if app.drawer.editing.is_some() {
            let key = Style::new()
                .fg(app.theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD);
            let dim = Style::new().fg(app.theme.dim).bg(bg);
            let spans: Vec<Span> = edit_footer(hint_rows > 0)
                .into_iter()
                .map(|(text, is_key, _)| {
                    Span::styled(text, if is_key { key } else { dim })
                })
                .collect();
            Line::from(spans).render(footer, buf);
            return;
        }
        let save_line = Line::from(vec![
            Span::styled(
                "[S]",
                Style::new()
                    .fg(app.theme.accent)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Save proj  ", Style::new().fg(app.theme.dim).bg(bg)),
            Span::styled(
                "[W]",
                Style::new()
                    .fg(app.theme.accent2)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Global", Style::new().fg(app.theme.dim).bg(bg)),
        ]);
        save_line.render(footer, buf);
    }
}

/// Edit prompt characters: `> ` followed by the buffer.
fn prompt_chars(edit: &DrawerEdit) -> Vec<char> {
    "> ".chars().chain(edit.buffer.chars()).collect()
}

/// Index into [`prompt_chars`] of the cursor cell (one past the end when
/// the cursor is at the end of the buffer).
fn prompt_cursor(edit: &DrawerEdit) -> usize {
    2 + edit.buffer[..edit.cursor].chars().count()
}

/// First prompt char shown in `width` columns so the cursor cell stays
/// visible; a scrolled prompt is drawn after a 1-column `…` marker.
fn prompt_scroll(chars: &[char], cursor: usize, width: usize) -> usize {
    let w = |c: &char| c.width().unwrap_or(0);
    let upto = |lo: usize| -> usize {
        chars[lo..cursor.min(chars.len())]
            .iter()
            .map(w)
            .sum::<usize>()
            + chars.get(cursor).map_or(1, w)
    };
    if upto(0) <= width {
        return 0;
    }
    let mut lo = 0;
    while lo < cursor && 1 + upto(lo) > width {
        lo += 1;
    }
    lo
}

/// Renders the edit prompt with a block cursor, scrolled to keep the
/// cursor in view.
fn prompt_line(edit: &DrawerEdit, width: usize, style: Style) -> Line<'static> {
    let chars = prompt_chars(edit);
    let cursor = prompt_cursor(edit);
    let lo = prompt_scroll(&chars, cursor, width);
    let text = |range: &[char]| range.iter().collect::<String>();
    let mut spans = Vec::new();
    if lo > 0 {
        spans.push(Span::styled("…", style));
    }
    spans.push(Span::styled(text(&chars[lo..cursor]), style));
    let at = chars.get(cursor).map_or(" ".to_string(), char::to_string);
    spans.push(Span::styled(at, style.add_modifier(Modifier::REVERSED)));
    if cursor < chars.len() {
        spans.push(Span::styled(text(&chars[cursor + 1..]), style));
    }
    Line::from(spans)
}

/// Moves the edit cursor to the prompt cell at column `rel_x`.
fn click_prompt(edit: &mut DrawerEdit, rel_x: usize, width: usize) {
    let chars = prompt_chars(edit);
    let lo = prompt_scroll(&chars, prompt_cursor(edit), width);
    let mut x = usize::from(lo > 0);
    let mut idx = chars.len();
    for (i, c) in chars.iter().enumerate().skip(lo) {
        let w = c.width().unwrap_or(0);
        if rel_x < x + w {
            idx = i;
            break;
        }
        x += w;
    }
    let target = idx.saturating_sub(2);
    edit.cursor = edit
        .buffer
        .char_indices()
        .nth(target)
        .map_or(edit.buffer.len(), |(i, _)| i);
}

/// Returns how many rows (0 or 2) the active edit reserves for hints.
fn hint_rows(app: &App, inner: Rect) -> u16 {
    match &app.drawer.editing {
        Some(edit) if edit.completion.is_some() && inner.height >= 8 => 2,
        _ => 0,
    }
}

/// Action bound to a clickable part of the editing footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FooterAction {
    /// Plain hint text.
    None,
    /// Apply the edit (`⏎ ok`).
    Commit,
    /// Discard the edit (`Esc back`).
    Cancel,
}

/// Footer segments shown while editing: `(text, is_key, action)`.
fn edit_footer(hints: bool) -> Vec<(&'static str, bool, FooterAction)> {
    let mut out = Vec::new();
    if hints {
        out.push(("Tab", true, FooterAction::None));
        out.push((" fill ", false, FooterAction::None));
        out.push(("↑↓", true, FooterAction::None));
        out.push((" pick ", false, FooterAction::None));
    }
    out.push(("⏎", true, FooterAction::Commit));
    out.push((" ok ", false, FooterAction::Commit));
    out.push(("Esc", true, FooterAction::Cancel));
    out.push((" back", false, FooterAction::Cancel));
    out
}

/// Lays out the candidate row within `width` columns, scrolled so the
/// highlighted entry stays visible. Returns `(start, end, index)` column
/// ranges; a scrolled row starts at column 1, after a `‹` marker.
fn candidate_slots(
    completion: &Completion,
    width: usize,
) -> Vec<(usize, usize, usize)> {
    let widths: Vec<usize> =
        completion.candidates.iter().map(|c| c.width()).collect();
    let sel = completion.selected.min(widths.len().saturating_sub(1));
    let mut first = 0;
    let span = |first: usize| -> usize {
        usize::from(first > 0)
            + widths[first..=sel].iter().sum::<usize>()
            + (sel - first)
    };
    while first < sel && span(first) > width {
        first += 1;
    }
    let mut x = usize::from(first > 0);
    let mut out = Vec::new();
    for (i, &w) in widths.iter().enumerate().skip(first) {
        if x >= width {
            break;
        }
        out.push((x, x + w, i));
        x += w + 1;
    }
    out
}

/// Handles a left click on the hint rows, prompt, or footer of an active
/// edit. Returns `false` for clicks elsewhere, which end the edit.
fn click_edit(app: &mut App, inner: Rect, column: u16, row: u16) -> bool {
    let rows = hint_rows(app, inner);
    let rel_x = usize::from(column.saturating_sub(inner.x));
    let bottom = inner.bottom();
    if row == bottom.saturating_sub(1) {
        let mut x = 0;
        let mut action = FooterAction::None;
        for (text, _, act) in edit_footer(rows > 0) {
            let w = text.width();
            if rel_x >= x && rel_x < x + w {
                action = act;
                break;
            }
            x += w;
        }
        match action {
            FooterAction::Commit => commit_edit(app),
            FooterAction::Cancel => app.drawer.editing = None,
            FooterAction::None => {}
        }
        return true;
    }
    if rows > 0 && row == bottom.saturating_sub(4) {
        let width = usize::from(inner.width);
        if let Some(edit) = app.drawer.editing.as_mut()
            && let Some(completion) = edit.completion.as_mut()
            && let Some(&(_, _, idx)) = candidate_slots(completion, width)
                .iter()
                .find(|&&(start, end, _)| rel_x >= start && rel_x <= end)
        {
            completion.selected = idx;
            if let Some(pos) = completion.accept(&mut edit.buffer) {
                edit.cursor = pos;
            }
            refresh_hints(app);
        }
        return true;
    }
    if row == bottom.saturating_sub(2) {
        if let Some(edit) = app.drawer.editing.as_mut() {
            click_prompt(edit, rel_x, usize::from(inner.width));
        }
        refresh_hints(app);
        return true;
    }
    // The info row keeps the edit open too.
    row >= bottom.saturating_sub(2 + rows) && row < bottom
}

/// Draws autocomplete candidates and the live match count on the two rows
/// above the edit prompt.
fn render_hints(app: &App, edit: &DrawerEdit, inner: Rect, buf: &mut Buffer) {
    let Some(completion) = &edit.completion else {
        return;
    };
    let bg = app.theme.status_bg;
    let dim = Style::new().fg(app.theme.dim).bg(bg);
    let width = usize::from(inner.width);
    let cand_y = inner.bottom() - 4;
    let info_y = inner.bottom() - 3;

    let slots = candidate_slots(completion, width);
    let mut spans = Vec::new();
    if slots.first().is_some_and(|&(x, _, _)| x > 0) {
        spans.push(Span::styled("‹", dim));
    }
    for &(_, _, i) in &slots {
        let cand = &completion.candidates[i];
        let style = if i == completion.selected {
            Style::new()
                .fg(app.theme.badge_fg)
                .bg(app.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(app.theme.fg).bg(bg)
        };
        spans.push(Span::styled(cand.clone(), style));
        spans.push(Span::styled(" ", dim));
    }
    if spans.is_empty() {
        spans.push(Span::styled(completion.syntax, dim));
    }
    Line::from(spans).render(Rect::new(inner.x, cand_y, inner.width, 1), buf);

    let total = app.graph.nodes.len();
    let count = match edit.matches {
        Some(n) => Span::styled(
            format!("{n}/{total} match"),
            Style::new().fg(app.theme.accent).bg(bg),
        ),
        None => Span::styled(
            "⚠ invalid regex",
            Style::new().fg(app.theme.error).bg(bg),
        ),
    };
    let syntax = format!(" · {}", completion.syntax);
    let fits = count.width() + syntax.width() <= width;
    let mut info = vec![count];
    if fits && !completion.candidates.is_empty() {
        info.push(Span::styled(syntax, dim));
    }
    Line::from(info).render(Rect::new(inner.x, info_y, inner.width, 1), buf);
}

/// Renders the tab bar across `area`.
fn render_tabs(app: &App, area: Rect, buf: &mut Buffer) {
    let bg = app.theme.status_bg;
    let mut x = area.x;
    for tab in DrawerTab::ALL {
        let active = tab == app.drawer.tab;
        let text = format!(" {} ", tab.label());
        let w = u16::try_from(text.width()).unwrap_or(0);
        let style = if active {
            Style::new()
                .fg(app.theme.badge_fg)
                .bg(app.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(app.theme.dim).bg(bg)
        };
        let avail = area.right().saturating_sub(x);
        if avail == 0 {
            break;
        }
        buf.set_stringn(x, area.y, &text, usize::from(avail), style);
        x = x.saturating_add(w);
    }
}

/// Builds styled display lines for every interactive row of the active tab.
fn build_tab_rows(app: &App) -> Vec<Line<'static>> {
    let bg = app.theme.status_bg;
    let fg = Style::new().fg(app.theme.fg).bg(bg);
    let dim = Style::new().fg(app.theme.dim).bg(bg);
    let accent = Style::new().fg(app.theme.accent).bg(bg);
    let accent2 = Style::new().fg(app.theme.accent2).bg(bg);
    let error = Style::new().fg(app.theme.error).bg(bg);

    let check = |on: bool| -> Span<'static> {
        if on {
            Span::styled("[x] ", accent)
        } else {
            Span::styled("[ ] ", dim)
        }
    };

    let mut out = Vec::new();
    match app.drawer.tab {
        DrawerTab::Filters => {
            let q = if app.filters.query.is_empty() {
                "(none - e to edit)".to_string()
            } else {
                app.filters.query.clone()
            };
            let mut spans =
                vec![Span::styled("Query: ", dim), Span::styled(q, accent2)];
            if Query::parse(&app.filters.query).error().is_some() {
                spans.push(Span::styled(" ⚠ invalid regex", error));
            }
            out.push(Line::from(spans));
            out.push(Line::from(vec![
                check(app.filters.show_orphans),
                Span::styled("Show orphans", fg),
            ]));
            out.push(Line::from(vec![
                check(app.filters.local_graph),
                Span::styled("Local graph", fg),
            ]));
            out.push(Line::from(vec![
                Span::styled("Local depth: ", dim),
                Span::styled(format!("< {} >", app.filters.local_depth), fg),
            ]));
            for kind in &app.graph.kinds {
                let shown = !app
                    .filters
                    .hidden_kinds
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(kind));
                out.push(Line::from(vec![
                    check(shown),
                    Span::styled(format!("Kind: {kind}"), fg),
                ]));
            }
        }
        DrawerTab::Groups => {
            out.push(Line::from(Span::styled("+ Add color rule", accent)));
            for rule in &app.groups {
                let swatch_color =
                    parse_hex_color(&rule.color).unwrap_or(app.theme.fg);
                let label = if rule.query.is_empty() {
                    "(empty query)".to_string()
                } else {
                    rule.query.clone()
                };
                let mut spans = vec![
                    check(rule.enabled),
                    Span::styled("● ", Style::new().fg(swatch_color).bg(bg)),
                    Span::styled(label, fg),
                ];
                if Query::parse(&rule.query).error().is_some() {
                    spans.push(Span::styled(" ⚠ invalid regex", error));
                }
                out.push(Line::from(spans));
            }
        }
        DrawerTab::Display => {
            let node_s = match app.ui.node_style {
                NodeStyle::Disc => "disc",
                NodeStyle::Solid => "solid",
                NodeStyle::Ring => "ring",
            };
            let label_p = match app.ui.label_position {
                LabelPosition::Below => "below",
                LabelPosition::Right => "right",
            };
            out.push(kv_line("Node style", node_s, dim, accent));
            out.push(kv_line(
                "Label mode",
                app.label_mode.as_str(),
                dim,
                accent,
            ));
            out.push(kv_line("Label pos", label_p, dim, accent));
            out.push(Line::from(vec![
                check(app.ui.show_grid),
                Span::styled("Background grid", fg),
            ]));
            out.push(Line::from(vec![
                check(app.ui.show_border),
                Span::styled("Frame border", fg),
            ]));
            out.push(Line::from(vec![
                check(app.ui.show_arrows),
                Span::styled("Directed arrows", fg),
            ]));
            out.push(kv_line(
                "Arrow pos",
                app.ui.arrow_position.as_str(),
                dim,
                accent,
            ));
            out.push(kv_line(
                "Arrow size",
                &format!("{:.2}", app.ui.arrow_size),
                dim,
                fg,
            ));
            out.push(Line::from(vec![
                check(app.ui.edge_direction_colors),
                Span::styled("In/out colors", fg),
            ]));
            out.push(Line::from(vec![
                check(app.ui.edge_taper),
                Span::styled("Tapered edges", fg),
            ]));
            out.push(kv_line(
                "Edge flow",
                app.ui.edge_flow.as_str(),
                dim,
                accent,
            ));
            out.push(kv_line(
                "Flow speed",
                &format!("{:.0}", app.ui.flow_speed),
                dim,
                fg,
            ));
            out.push(kv_line(
                "Node radius",
                &format!("{:.1}", app.ui.node_base_radius),
                dim,
                fg,
            ));
            out.push(kv_line(
                "Label zoom",
                &format!("{:.2}", app.ui.label_zoom_threshold),
                dim,
                fg,
            ));
            out.push(Line::from(vec![
                check(app.ui.lod),
                Span::styled("Zoom LOD", fg),
            ]));
            out.push(kv_line(
                "Label gap",
                &app.ui.label_spacing.to_string(),
                dim,
                fg,
            ));
            let density = if app.ui.label_density >= 1.0 {
                "max".to_string()
            } else {
                format!("{:.0}%", app.ui.label_density * 100.0)
            };
            out.push(kv_line("Label density", &density, dim, fg));
            out.push(kv_line(
                "Drag smooth",
                &format!("{:.2}", app.ui.drag_smoothing),
                dim,
                fg,
            ));
            out.push(Line::from(vec![
                check(app.ui.show_diagnostics),
                Span::styled("Diagnostics", fg),
            ]));
            out.push(Line::from(vec![
                check(app.ui.query_hints),
                Span::styled("Query hints", fg),
            ]));
            let threads = match app.ui.render_threads {
                0 => "auto".to_string(),
                n => n.to_string(),
            };
            out.push(kv_line("Paint threads", &threads, dim, accent));
            out.push(kv_line(
                "Path dir",
                app.ui.path_direction.as_str(),
                dim,
                accent,
            ));
            out.push(Line::from(vec![
                check(app.ui.show_git_status),
                Span::styled("Git status", fg),
            ]));
            out.push(Line::from(vec![
                check(app.ui.remember_layout),
                Span::styled("Remember layout", fg),
            ]));
        }
        DrawerTab::Forces => {
            let p = app.sim.config();
            out.push(kv_line(
                "Repulsion",
                &format!("{:.0}", p.repulsion),
                dim,
                fg,
            ));
            out.push(kv_line(
                "Link len",
                &format!("{:.1}", p.link_length),
                dim,
                fg,
            ));
            out.push(kv_line("Spring", &format!("{:.2}", p.spring), dim, fg));
            out.push(kv_line("Gravity", &format!("{:.3}", p.gravity), dim, fg));
            out.push(kv_line("Damping", &format!("{:.2}", p.damping), dim, fg));
        }
        DrawerTab::Provider => {
            for name in &app.provider_meta.available {
                let active = name == &app.provider_meta.active;
                let marker = if active { "● " } else { "  " };
                let style = if active { accent } else { fg };
                out.push(Line::from(Span::styled(
                    format!("{marker}Provider: {name}"),
                    style,
                )));
            }
            for opt in &app.provider_meta.options {
                match &opt.kind {
                    ProviderOptionKind::Bool { value } => {
                        out.push(Line::from(vec![
                            check(*value),
                            Span::styled(opt.label.clone(), fg),
                        ]));
                    }
                    ProviderOptionKind::Choice { value, .. } => {
                        out.push(kv_line(&opt.label, value, dim, accent2));
                    }
                }
            }
        }
    }
    out
}

/// Builds a two-part `label: value` row line.
fn kv_line(
    label: &str,
    value: &str,
    label_style: Style,
    value_style: Style,
) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label}: "), label_style),
        Span::styled(format!("< {value} >"), value_style),
    ])
}

#[cfg(test)]
/// Unit tests for drawer tabs, filtering, group rules, forces, and rendering.
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    use super::*;
    use crate::data::GraphInput;
    use crate::render::render as render_app;

    /// Builds a test [`App`] with multiple kinds, providers, and orphans.
    fn test_app() -> App {
        let input: GraphInput = serde_json::from_value(json!({
            "nodes": [
                { "id": "a.rs", "kind": "source", "active": true },
                { "id": "b.rs", "kind": "source" },
                { "id": "pic.png", "kind": "attachment" },
                { "id": "orphan.md", "kind": "doc" }
            ],
            "edges": [
                { "source": "a.rs", "target": "b.rs" },
                { "source": "a.rs", "target": "pic.png" }
            ],
            "config": {
                "provider": {
                    "active": "obsidian",
                    "available": ["project", "obsidian"],
                    "options": [
                        {
                            "key": "include_attachments",
                            "label": "Attachments",
                            "type": "bool",
                            "value": true
                        }
                    ]
                }
            }
        }))
        .expect("valid input");
        App::new(input, true)
    }

    /// Sends a plain key press to `app`.
    fn press(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// Verifies toggling orphans, kinds, and local graph via Filters tab.
    #[test]
    fn drawer_filters_orphans_kinds_and_local_graph() {
        let mut app = test_app();
        press(&mut app, KeyCode::Char('c'));
        assert!(app.drawer.open);
        assert_eq!(app.visible_count(), 4);

        // Row 1: Show orphans -> false hides `orphan.md`.
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Enter);
        assert!(!app.filters.show_orphans);
        assert_eq!(app.visible_count(), 3);

        // Row 4: First kind is "attachment" -> toggling hides `pic.png`.
        app.drawer.selected = 4;
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.visible_count(), 2);
    }

    /// Verifies the query editor completes fields and graph values, shows
    /// a live match count, and respects `ui.query_hints`.
    #[test]
    fn drawer_query_editor_autocompletes() {
        let mut app = test_app();
        app.drawer.open = true;
        press(&mut app, KeyCode::Char('e'));
        for ch in "ki".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        press(&mut app, KeyCode::Tab);
        let edit = app.drawer.editing.as_ref().expect("editing");
        assert_eq!(edit.buffer, "kind:");
        let cands = &edit.completion.as_ref().expect("hints").candidates;
        assert_eq!(cands.len(), 3);

        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Tab);
        let edit = app.drawer.editing.as_ref().expect("editing");
        assert_eq!(edit.buffer, "kind:doc ");
        assert_eq!(edit.matches, Some(1));

        let backend = TestBackend::new(90, 26);
        let mut term = Terminal::new(backend).expect("term");
        term.draw(|f| render_app(&mut app, f.area(), f.buffer_mut()))
            .expect("draw");
        let screen: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("1/4 match"));
        assert!(screen.contains("path:"));

        press(&mut app, KeyCode::Enter);
        assert_eq!(app.filters.query, "kind:doc");

        app.ui.query_hints = false;
        press(&mut app, KeyCode::Char('e'));
        let edit = app.drawer.editing.as_ref().expect("editing");
        assert!(edit.completion.is_none() && edit.matches.is_none());
    }

    /// Verifies clicking a candidate fills it in without ending the edit,
    /// and the editing footer commits instead of saving config.
    #[test]
    fn drawer_query_editor_mouse_clicks() {
        let mut app = test_app();
        app.drawer.open = true;
        let backend = TestBackend::new(90, 26);
        let mut term = Terminal::new(backend).expect("term");
        let mut draw = |app: &mut App| {
            term.draw(|f| render_app(app, f.area(), f.buffer_mut()))
                .expect("draw");
        };
        draw(&mut app);
        press(&mut app, KeyCode::Char('e'));
        draw(&mut app);
        let inner = inner_rect(app.drawer.area);
        let click = |app: &mut App, column: u16, row: u16| {
            handle_mouse(
                app,
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column,
                    row,
                    modifiers: KeyModifiers::NONE,
                },
            )
        };

        // Second candidate on an empty buffer is `file:` (after `path:`).
        assert!(click(&mut app, inner.x + 7, inner.bottom() - 4));
        let edit = app.drawer.editing.as_ref().expect("still editing");
        assert_eq!(edit.buffer, "file:");

        // Clicking the prompt keeps the edit open.
        assert!(click(&mut app, inner.x + 2, inner.bottom() - 2));
        assert!(app.drawer.editing.is_some());

        // `⏎ ok` sits after "Tab fill ↑↓ pick " (17 columns).
        app.drawer.editing.as_mut().expect("editing").buffer =
            "kind:doc".into();
        assert!(click(&mut app, inner.x + 18, inner.bottom() - 1));
        assert!(app.drawer.editing.is_none());
        assert_eq!(app.filters.query, "kind:doc");
        assert!(app.drawer.status_toast.is_none());
    }

    /// Verifies cursor movement, mid-buffer edits, word deletion, and
    /// completion of the word under the cursor.
    #[test]
    fn drawer_query_editor_cursor_editing() {
        let mut app = test_app();
        app.drawer.open = true;
        let key = |app: &mut App, code: KeyCode, mods: KeyModifiers| {
            app.handle_key(KeyEvent::new(code, mods));
        };
        let buffer = |app: &App| {
            let edit = app.drawer.editing.as_ref().expect("editing");
            (edit.buffer.clone(), edit.cursor)
        };
        press(&mut app, KeyCode::Char('e'));
        for ch in "kind:s tag:x".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        key(&mut app, KeyCode::Left, KeyModifiers::CONTROL);
        assert_eq!(buffer(&app), ("kind:s tag:x".into(), 7));
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Tab);
        assert_eq!(buffer(&app), ("kind:source tag:x".into(), 12));

        press(&mut app, KeyCode::Home);
        press(&mut app, KeyCode::Char('-'));
        press(&mut app, KeyCode::Delete);
        assert_eq!(buffer(&app), ("-ind:source tag:x".into(), 1));
        key(&mut app, KeyCode::Right, KeyModifiers::ALT);
        assert_eq!(buffer(&app).1, 11);
        key(&mut app, KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(buffer(&app), (" tag:x".into(), 0));
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Backspace);
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
        assert_eq!(buffer(&app), (String::new(), 0));
    }

    /// Verifies long prompts scroll to keep the cursor visible and a click
    /// on the prompt moves the cursor.
    #[test]
    fn drawer_prompt_scrolls_and_clicks_to_cursor() {
        let mut edit = DrawerEdit::new(
            DrawerEditTarget::FilterQuery,
            "abcdefghijklmnopqrstuvwxyz".into(),
        );
        let style = Style::new();
        let shown = |edit: &DrawerEdit| -> String {
            prompt_line(edit, 10, style)
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect()
        };
        assert_eq!(shown(&edit), "…stuvwxyz ");
        edit.cursor = 0;
        assert!(shown(&edit).starts_with("> abcdefgh"));
        click_prompt(&mut edit, 5, 10);
        assert_eq!(edit.cursor, 3);
        click_prompt(&mut edit, 0, 10);
        assert_eq!(edit.cursor, 0);
        edit.cursor = edit.buffer.len();
        click_prompt(&mut edit, 1, 10);
        assert_eq!(edit.cursor, 18);
    }

    /// Verifies every on/off row of the Display tab toggles the setting it
    /// is labeled with.
    #[test]
    fn display_toggles_match_their_labels() {
        let mut app = test_app();
        app.drawer.open = true;
        app.drawer.tab = DrawerTab::Display;
        let rows = |app: &App| -> Vec<String> {
            build_tab_rows(app)
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        let before = rows(&app);
        assert_eq!(before.len(), row_count(&app));
        for (row, text) in before.iter().enumerate() {
            app.drawer.selected = row;
            press(&mut app, KeyCode::Right);
            let after = rows(&app);
            for (i, (old, new)) in before.iter().zip(&after).enumerate() {
                assert_eq!(old != new, i == row, "row {row} ({text}): {i}");
            }
            press(&mut app, KeyCode::Left);
            assert_eq!(rows(&app), before, "row {row} ({text}) toggles back");
        }
    }

    /// Verifies an invalid regex in the filter query is flagged in the
    /// Filters tab instead of silently hiding everything.
    #[test]
    fn drawer_flags_invalid_regex_queries() {
        let mut app = test_app();
        app.drawer.open = true;
        app.filters.query = "/([/".to_string();
        let text = |app: &App| -> String {
            build_tab_rows(app)
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect::<Vec<String>>()
                .join("\n")
        };
        assert!(text(&app).contains("invalid regex"));
        app.filters.query = r"/\.md$/".to_string();
        assert!(!text(&app).contains("invalid regex"));
    }

    /// Verifies the Display tab toggles the outer frame border, and that the
    /// change is included in saved config.
    #[test]
    fn drawer_display_toggles_frame_border() {
        let mut app = test_app();
        app.drawer.open = true;
        press(&mut app, KeyCode::Char('3'));
        assert_eq!(app.drawer.tab, DrawerTab::Display);
        assert!(app.ui.show_border);

        app.drawer.selected = 4;
        press(&mut app, KeyCode::Enter);
        assert!(!app.ui.show_border);

        press(&mut app, KeyCode::Char('S'));
        let events = app.take_events();
        assert!(matches!(
            &events[0],
            EngineEvent::SaveConfig { config, .. }
                if config["ui"]["show_border"] == false
        ));
    }

    /// Verifies adding, editing, cycling color, and saving group rules.
    #[test]
    fn drawer_groups_and_save_config() {
        let mut app = test_app();
        app.drawer.open = true;
        press(&mut app, KeyCode::Char('2'));
        assert_eq!(app.drawer.tab, DrawerTab::Groups);

        // Add rule and type query.
        press(&mut app, KeyCode::Enter);
        for ch in "kind:source".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.groups.len(), 1);
        assert_eq!(app.groups[0].query, "kind:source");

        // Cycle swatch color right.
        let before_color = app.groups[0].color.clone();
        press(&mut app, KeyCode::Char('l'));
        assert_ne!(app.groups[0].color, before_color);

        // Save project config emits SaveConfig event.
        press(&mut app, KeyCode::Char('S'));
        let events = app.take_events();
        assert!(matches!(
            &events[0],
            EngineEvent::SaveConfig { scope, .. } if scope == "project"
        ));
    }

    /// Verifies live force slider updates reheat physics and Provider options
    /// emit SwitchProvider / ProviderOption events.
    #[test]
    fn drawer_forces_and_provider_events() {
        let mut app = test_app();
        app.drawer.open = true;
        press(&mut app, KeyCode::Char('4'));
        assert_eq!(app.drawer.tab, DrawerTab::Forces);

        let before = app.sim.config().repulsion;
        press(&mut app, KeyCode::Char('l'));
        assert!(app.sim.config().repulsion > before);
        assert!(app.is_animating());

        press(&mut app, KeyCode::Char('5'));
        assert_eq!(app.drawer.tab, DrawerTab::Provider);
        // Row 0 is "project" (inactive) -> Enter emits SwitchProvider.
        press(&mut app, KeyCode::Enter);
        // Row 2 is "include_attachments" bool -> Space emits ProviderOption.
        app.drawer.selected = 2;
        press(&mut app, KeyCode::Char(' '));

        let events = app.take_events();
        assert_eq!(events.len(), 2);
        assert!(matches!(
            &events[0],
            EngineEvent::SwitchProvider { provider } if provider == "project"
        ));
        assert!(matches!(
            &events[1],
            EngineEvent::ProviderOption { key, value }
                if key == "include_attachments" && *value == json!(false)
        ));
    }

    /// Verifies rendering the drawer beside the canvas in a `TestBackend`.
    #[test]
    fn renders_open_drawer_beside_canvas() {
        let mut app = test_app();
        app.drawer.open = true;
        let backend = TestBackend::new(90, 26);
        let mut term = Terminal::new(backend).expect("term");
        term.draw(|f| render_app(&mut app, f.area(), f.buffer_mut()))
            .expect("draw");
        assert!(!app.drawer.area.is_empty());
        assert!(app.canvas_area.width < 90 - 20);
    }
}
