//! Color palette, hex color parsing, and group color resolution.
//!
//! Provides [`ThemeConfig`] for JSON overrides and [`Theme`] for resolved
//! terminal RGB colors used during graph rendering.

use std::collections::HashMap;

use ratatui::style::Color;
use serde::{Deserialize, Serialize};

/// Default blend factor for resting edges between `bg` and `fg`.
const DEFAULT_EDGE_MIX: f32 = 0.30;

/// Default blend factor for subtle background dot grid between `bg` and `fg`.
const DEFAULT_GRID_MIX: f32 = 0.15;

/// Default blend factor for active node halo between `accent` and `bg`.
const DEFAULT_HALO_MIX: f32 = 0.45;

/// Default dim factor applied to non-focused edges when a node is active.
const DEFAULT_EDGE_DIM_FACTOR: f32 = 0.55;

/// Default dim factor applied to non-neighbor nodes when a node is active.
const DEFAULT_NODE_DIM_FACTOR: f32 = 0.65;

/// Default dim factor applied to dimmed labels.
const DEFAULT_LABEL_DIM_FACTOR: f32 = 0.22;

/// User-supplied theme overrides deserialized from JSON configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    /// Canvas background hex color (also the blend target for dimming).
    pub bg: Option<String>,
    /// Paints the canvas with the terminal's default background instead of
    /// `bg`, so the host (e.g. a Neovim window highlight) shows through. `bg`
    /// is still used as the blend target for derived colors.
    pub terminal_bg: Option<bool>,
    /// Primary foreground hex color.
    pub fg: Option<String>,
    /// Muted text/element hex color.
    pub dim: Option<String>,
    /// Primary accent hex color.
    pub accent: Option<String>,
    /// Secondary accent hex color.
    pub accent2: Option<String>,
    /// Resting edge hex color.
    pub edge: Option<String>,
    /// Highlighted edge hex color.
    pub edge_active: Option<String>,
    /// Error diagnostic ring hex color.
    pub error: Option<String>,
    /// Warning diagnostic ring hex color.
    pub warn: Option<String>,
    /// Git modified badge hex color.
    pub git_modified: Option<String>,
    /// Git staged badge hex color.
    pub git_staged: Option<String>,
    /// Git untracked badge hex color.
    pub git_untracked: Option<String>,
    /// Git merge-conflict badge hex color.
    pub git_conflict: Option<String>,
    /// Focused node's outgoing directed edge hex color.
    pub edge_out: Option<String>,
    /// Focused node's incoming directed edge hex color.
    pub edge_in: Option<String>,
    /// `P` path node and edge hex color.
    pub path: Option<String>,
    /// Pinned-node indicator hex color.
    pub pinned: Option<String>,
    /// Header/footer status bar background hex color.
    pub status_bg: Option<String>,
    /// Header/footer status bar foreground hex color.
    pub status_fg: Option<String>,
    /// Mode badge background hex color.
    pub badge_bg: Option<String>,
    /// Mode badge foreground hex color.
    pub badge_fg: Option<String>,
    /// Help overlay background hex color.
    pub help_bg: Option<String>,
    /// Help overlay foreground hex color.
    pub help_fg: Option<String>,
    /// Help overlay border hex color.
    pub help_border: Option<String>,
    /// Outer viewport frame border hex color.
    pub border: Option<String>,
    /// Background dot-grid hex color.
    pub grid: Option<String>,
    /// Blend ratio between `bg` and `fg` when computing default `grid`.
    pub grid_mix: Option<f32>,
    /// Active node outer halo hex color.
    pub halo: Option<String>,
    /// Blend ratio between `bg` and `fg` when computing default `edge`.
    pub edge_mix: Option<f32>,
    /// Dimming blend factor (`0.0..=1.0`) for unfocused edges.
    pub edge_dim_factor: Option<f32>,
    /// Dimming blend factor (`0.0..=1.0`) for unfocused nodes.
    pub node_dim_factor: Option<f32>,
    /// Dimming blend factor (`0.0..=1.0`) for unfocused labels.
    pub label_dim_factor: Option<f32>,
    /// Custom per-group hex color overrides (e.g. `"rs": "#ff9e64"`).
    pub group_colors: HashMap<String, String>,
    /// Custom fallback palette hex colors for unknown groups.
    pub fallback_palette: Option<Vec<String>>,
}

/// Resolved color theme used by the terminal renderer.
#[derive(Debug, Clone)]
pub struct Theme {
    /// Background reference color used for blending derived colors.
    pub bg: Color,
    /// Color painted behind the canvas, frame, and titles (`bg`, or
    /// `Color::Reset` when `terminal_bg` is enabled).
    pub canvas_bg: Color,
    /// Primary foreground color.
    pub fg: Color,
    /// Muted foreground color.
    pub dim: Color,
    /// Primary accent color.
    pub accent: Color,
    /// Secondary accent color.
    pub accent2: Color,
    /// Resting edge color.
    pub edge: Color,
    /// Highlighted edge color.
    pub edge_active: Color,
    /// Error diagnostic ring color.
    pub error: Color,
    /// Warning diagnostic ring color.
    pub warn: Color,
    /// Git modified badge color.
    pub git_modified: Color,
    /// Git staged badge color.
    pub git_staged: Color,
    /// Git untracked badge color.
    pub git_untracked: Color,
    /// Git merge-conflict badge color.
    pub git_conflict: Color,
    /// Focused node's outgoing directed edge color.
    pub edge_out: Color,
    /// Focused node's incoming directed edge color.
    pub edge_in: Color,
    /// `P` path node and edge color.
    pub path: Color,
    /// Pinned-node ring color.
    pub pinned: Color,
    /// Status bar background color.
    pub status_bg: Color,
    /// Status bar foreground color.
    pub status_fg: Color,
    /// Mode badge background color.
    pub badge_bg: Color,
    /// Mode badge foreground color.
    pub badge_fg: Color,
    /// Help popup background color.
    pub help_bg: Color,
    /// Help popup foreground color.
    pub help_fg: Color,
    /// Help popup border color.
    pub help_border: Color,
    /// Outer viewport frame border color.
    pub border: Color,
    /// Subtle background dot-grid color.
    pub grid: Color,
    /// Active node outer halo color.
    pub halo: Color,
    /// Dimming factor (`0.0..=1.0`) for unfocused edges.
    pub edge_dim_factor: f32,
    /// Dimming factor (`0.0..=1.0`) for unfocused nodes.
    pub node_dim_factor: f32,
    /// Dimming factor (`0.0..=1.0`) for unfocused labels.
    pub label_dim_factor: f32,
    /// User-configured group color overrides keyed by normalized group name.
    pub group_colors: HashMap<String, Color>,
    /// Palette used via djb2 hashing when a group has no explicit or
    /// built-in color.
    pub fallback_palette: Vec<Color>,
}

impl Default for Theme {
    fn default() -> Self {
        let bg = Color::Rgb(15, 17, 26);
        let fg = Color::Rgb(200, 211, 245);
        let dim = Color::Rgb(86, 95, 137);
        let accent = Color::Rgb(122, 162, 247);
        let accent2 = Color::Rgb(255, 158, 100);
        let status_bg = Color::Rgb(22, 25, 38);
        let edge = mix(bg, fg, DEFAULT_EDGE_MIX);
        let border = Color::Rgb(41, 46, 66);
        let grid = mix(bg, fg, DEFAULT_GRID_MIX);
        let halo = mix(accent, bg, DEFAULT_HALO_MIX);
        let error = Color::Rgb(247, 118, 142);
        let warn = Color::Rgb(224, 175, 104);

        Self {
            bg,
            canvas_bg: bg,
            fg,
            dim,
            accent,
            accent2,
            edge,
            edge_active: accent,
            error,
            warn,
            git_modified: warn,
            git_staged: Color::Rgb(158, 206, 106),
            git_untracked: Color::Rgb(125, 207, 255),
            git_conflict: error,
            edge_out: accent,
            edge_in: accent2,
            path: accent2,
            pinned: fg,
            status_bg,
            status_fg: fg,
            badge_bg: accent,
            badge_fg: bg,
            help_bg: status_bg,
            help_fg: fg,
            help_border: accent,
            border,
            grid,
            halo,
            edge_dim_factor: DEFAULT_EDGE_DIM_FACTOR,
            node_dim_factor: DEFAULT_NODE_DIM_FACTOR,
            label_dim_factor: DEFAULT_LABEL_DIM_FACTOR,
            group_colors: HashMap::new(),
            fallback_palette: default_fallback_palette(),
        }
    }
}

impl Theme {
    /// Builds a resolved [`Theme`] from optional [`ThemeConfig`] overrides.
    pub fn from_config(config: &ThemeConfig) -> Self {
        let defaults = Self::default();

        let bg = parse_opt(config.bg.as_deref()).unwrap_or(defaults.bg);
        let canvas_bg = if config.terminal_bg.unwrap_or(false) {
            Color::Reset
        } else {
            bg
        };
        let fg = parse_opt(config.fg.as_deref()).unwrap_or(defaults.fg);
        let dim = parse_opt(config.dim.as_deref()).unwrap_or(defaults.dim);
        let accent =
            parse_opt(config.accent.as_deref()).unwrap_or(defaults.accent);
        let accent2 =
            parse_opt(config.accent2.as_deref()).unwrap_or(defaults.accent2);
        let status_bg = parse_opt(config.status_bg.as_deref())
            .unwrap_or(defaults.status_bg);

        let edge_mix = clamp_unit(config.edge_mix, DEFAULT_EDGE_MIX);
        let edge = parse_opt(config.edge.as_deref())
            .unwrap_or_else(|| mix(bg, fg, edge_mix));
        let edge_active =
            parse_opt(config.edge_active.as_deref()).unwrap_or(accent);
        let error =
            parse_opt(config.error.as_deref()).unwrap_or(defaults.error);
        let warn = parse_opt(config.warn.as_deref()).unwrap_or(defaults.warn);
        let git_modified = parse_opt(config.git_modified.as_deref())
            .unwrap_or(defaults.git_modified);
        let git_staged = parse_opt(config.git_staged.as_deref())
            .unwrap_or(defaults.git_staged);
        let git_untracked = parse_opt(config.git_untracked.as_deref())
            .unwrap_or(defaults.git_untracked);
        let git_conflict =
            parse_opt(config.git_conflict.as_deref()).unwrap_or(error);
        let edge_out =
            parse_opt(config.edge_out.as_deref()).unwrap_or(edge_active);
        let edge_in = parse_opt(config.edge_in.as_deref()).unwrap_or(accent2);
        let path = parse_opt(config.path.as_deref()).unwrap_or(accent2);
        let pinned = parse_opt(config.pinned.as_deref()).unwrap_or(fg);
        let status_fg = parse_opt(config.status_fg.as_deref()).unwrap_or(fg);
        let badge_bg = parse_opt(config.badge_bg.as_deref()).unwrap_or(accent);
        let badge_fg = parse_opt(config.badge_fg.as_deref()).unwrap_or(bg);
        let help_bg = parse_opt(config.help_bg.as_deref()).unwrap_or(status_bg);
        let help_fg = parse_opt(config.help_fg.as_deref()).unwrap_or(fg);
        let help_border =
            parse_opt(config.help_border.as_deref()).unwrap_or(accent);
        let border =
            parse_opt(config.border.as_deref()).unwrap_or(defaults.border);
        let grid_mix = clamp_unit(config.grid_mix, DEFAULT_GRID_MIX);
        let grid = parse_opt(config.grid.as_deref())
            .unwrap_or_else(|| mix(bg, fg, grid_mix));
        let halo = parse_opt(config.halo.as_deref())
            .unwrap_or_else(|| mix(accent, bg, DEFAULT_HALO_MIX));

        let edge_dim_factor =
            clamp_unit(config.edge_dim_factor, DEFAULT_EDGE_DIM_FACTOR);
        let node_dim_factor =
            clamp_unit(config.node_dim_factor, DEFAULT_NODE_DIM_FACTOR);
        let label_dim_factor =
            clamp_unit(config.label_dim_factor, DEFAULT_LABEL_DIM_FACTOR);

        let mut group_colors = HashMap::new();
        for (raw_key, raw_hex) in &config.group_colors {
            let key = normalize_group(raw_key);
            if !key.is_empty()
                && let Some(color) = parse_hex_color(raw_hex)
            {
                group_colors.insert(key, color);
            }
        }

        let fallback_palette = config
            .fallback_palette
            .as_ref()
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|s| parse_hex_color(s))
                    .collect::<Vec<_>>()
            })
            .filter(|parsed| !parsed.is_empty())
            .unwrap_or(defaults.fallback_palette);

        Self {
            bg,
            canvas_bg,
            fg,
            dim,
            accent,
            accent2,
            edge,
            edge_active,
            error,
            warn,
            git_modified,
            git_staged,
            git_untracked,
            git_conflict,
            edge_out,
            edge_in,
            path,
            pinned,
            status_bg,
            status_fg,
            badge_bg,
            badge_fg,
            help_bg,
            help_fg,
            help_border,
            border,
            grid,
            halo,
            edge_dim_factor,
            node_dim_factor,
            label_dim_factor,
            group_colors,
            fallback_palette,
        }
    }

    /// Resolves the display color for a node.
    ///
    /// Resolution order:
    /// 1. `explicit` node color if present.
    /// 2. `self.group_colors` (using lowercased `group` with leading `.`
    ///    stripped).
    /// 3. Built-in group color table.
    /// 4. Deterministic djb2 hash into `self.fallback_palette`, or `self.fg` if
    ///    `fallback_palette` is empty or `group` is absent/empty.
    pub fn node_color(
        &self,
        explicit: Option<Color>,
        group: Option<&str>,
    ) -> Color {
        if let Some(color) = explicit {
            return color;
        }
        let Some(raw) = group else {
            return self.fg;
        };
        let key = normalize_group(raw);
        if key.is_empty() {
            return self.fg;
        }
        if let Some(&color) = self.group_colors.get(&key) {
            return color;
        }
        if let Some(color) = builtin_group_color(&key) {
            return color;
        }
        if self.fallback_palette.is_empty() {
            return self.fg;
        }
        let idx = djb2(&key) % self.fallback_palette.len();
        self.fallback_palette[idx]
    }
}

/// Parses a `#RRGGBB`, `RRGGBB`, `#RGB`, or `RGB` hex color string.
pub fn parse_hex_color(input: &str) -> Option<Color> {
    let trimmed = input.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(Color::Rgb(r, g, b))
        }
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
            Some(Color::Rgb(r * 17, g * 17, b * 17))
        }
        _ => None,
    }
}

/// Linearly interpolates between two RGB colors with `t` clamped to
/// `0.0..=1.0`.
///
/// Non-finite `t` values default to `0.0`. If either color is not
/// `Color::Rgb`, selects `a` for `t < 0.5` and `b` otherwise.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    match (a, b) {
        (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) => Color::Rgb(
            lerp_channel(ar, br, t),
            lerp_channel(ag, bg, t),
            lerp_channel(ab, bb, t),
        ),
        _ => {
            if t < 0.5 {
                a
            } else {
                b
            }
        }
    }
}

/// Interpolates a single 8-bit color channel by `t` in `0.0..=1.0`.
fn lerp_channel(a: u8, b: u8, t: f32) -> u8 {
    let start = f32::from(a);
    let end = f32::from(b);
    (start + (end - start) * t).round().clamp(0.0, 255.0) as u8
}

/// Parses an optional hex color string.
fn parse_opt(opt: Option<&str>) -> Option<Color> {
    opt.and_then(parse_hex_color)
}

/// Clamps an optional finite float to `0.0..=1.0`, returning `default` if
/// `None` or non-finite.
fn clamp_unit(opt: Option<f32>, default: f32) -> f32 {
    match opt {
        Some(v) if v.is_finite() => v.clamp(0.0, 1.0),
        _ => default,
    }
}

/// Normalizes a group name by trimming whitespace, stripping leading `.`, and
/// converting to ASCII lowercase.
fn normalize_group(raw: &str) -> String {
    raw.trim().trim_start_matches('.').to_ascii_lowercase()
}

/// Computes the deterministic djb2 hash of `key`.
fn djb2(key: &str) -> usize {
    let mut hash: u64 = 5381;
    for byte in key.bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(u64::from(byte));
    }
    hash as usize
}

/// Returns the default 7-color fallback palette.
fn default_fallback_palette() -> Vec<Color> {
    vec![
        Color::Rgb(136, 192, 208),
        Color::Rgb(163, 190, 140),
        Color::Rgb(235, 203, 139),
        Color::Rgb(180, 142, 173),
        Color::Rgb(208, 135, 112),
        Color::Rgb(129, 161, 193),
        Color::Rgb(191, 97, 106),
    ]
}

/// Looks up a built-in color for common file extensions and node groups.
fn builtin_group_color(group: &str) -> Option<Color> {
    let color = match group {
        "rs" => Color::Rgb(222, 147, 95),
        "lua" => Color::Rgb(129, 161, 193),
        "md" => Color::Rgb(136, 192, 208),
        "py" => Color::Rgb(235, 203, 139),
        "js" => Color::Rgb(240, 219, 79),
        "jsx" => Color::Rgb(143, 188, 187),
        "ts" => Color::Rgb(94, 158, 214),
        "tsx" => Color::Rgb(115, 175, 215),
        "go" => Color::Rgb(126, 200, 217),
        "c" => Color::Rgb(140, 168, 205),
        "h" => Color::Rgb(168, 153, 196),
        "cpp" | "cc" => Color::Rgb(120, 152, 208),
        "hpp" => Color::Rgb(180, 142, 173),
        "json" => Color::Rgb(235, 203, 139),
        "toml" => Color::Rgb(208, 135, 112),
        "yaml" | "yml" => Color::Rgb(191, 97, 106),
        "sh" => Color::Rgb(163, 190, 140),
        "html" => Color::Rgb(227, 121, 91),
        "css" => Color::Rgb(138, 173, 244),
        "zig" => Color::Rgb(247, 164, 92),
        "java" => Color::Rgb(215, 128, 108),
        "kt" | "kts" => Color::Rgb(169, 123, 255),
        "ex" | "exs" => Color::Rgb(158, 114, 195),
        "cs" => Color::Rgb(115, 190, 130),
        "rb" => Color::Rgb(204, 102, 102),
        "vue" => Color::Rgb(145, 205, 155),
        "note" => Color::Rgb(229, 192, 123),
        "tag" => Color::Rgb(180, 142, 173),
        _ => return None,
    };
    Some(color)
}

#[cfg(test)]
/// Unit tests for [`Theme`], [`ThemeConfig`], [`parse_hex_color`], and [`mix`].
mod tests {
    use super::*;

    /// Verifies 6-digit and 3-digit hex parsing with and without `#`.
    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex_color("#11131a"), Some(Color::Rgb(17, 19, 26)));
        assert_eq!(parse_hex_color("d8dee9"), Some(Color::Rgb(216, 222, 233)));
        assert_eq!(parse_hex_color("#f80"), Some(Color::Rgb(255, 136, 0)));
        assert_eq!(parse_hex_color("abc"), Some(Color::Rgb(170, 187, 204)));
        assert_eq!(parse_hex_color("  #0F0 "), Some(Color::Rgb(0, 255, 0)));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#gggggg"), None);
        assert_eq!(parse_hex_color("+1+2+3"), None);
        assert_eq!(parse_hex_color(""), None);
    }

    /// Verifies RGB linear mixing and clamping of `t`.
    #[test]
    fn color_mixing() {
        let a = Color::Rgb(0, 100, 200);
        let b = Color::Rgb(100, 200, 0);
        assert_eq!(mix(a, b, 0.0), a);
        assert_eq!(mix(a, b, 1.0), b);
        assert_eq!(mix(a, b, 0.5), Color::Rgb(50, 150, 100));
        assert_eq!(mix(a, b, -2.0), a);
        assert_eq!(mix(a, b, 3.0), b);
        assert_eq!(mix(a, b, f32::NAN), a);
    }

    /// Verifies config overrides and group color precedence.
    #[test]
    fn overrides_and_group_resolution() {
        let mut cfg = ThemeConfig {
            bg: Some("#000000".into()),
            fg: Some("#ffffff".into()),
            accent: Some("#00ff00".into()),
            edge_mix: Some(0.5),
            ..ThemeConfig::default()
        };
        cfg.group_colors.insert(".RS".into(), "#123456".into());

        let theme = Theme::from_config(&cfg);
        assert_eq!(theme.bg, Color::Rgb(0, 0, 0));
        assert_eq!(theme.canvas_bg, Color::Rgb(0, 0, 0));
        assert_eq!(theme.fg, Color::Rgb(255, 255, 255));
        assert_eq!(theme.edge, Color::Rgb(128, 128, 128));
        assert_eq!(theme.edge_active, Color::Rgb(0, 255, 0));

        // Explicit color wins over everything.
        let explicit = Color::Rgb(1, 2, 3);
        assert_eq!(theme.node_color(Some(explicit), Some("rs")), explicit);
        // Custom override beats built-in `rs`.
        assert_eq!(theme.node_color(None, Some(".rs")), Color::Rgb(18, 52, 86));
        // Built-in group matches case-insensitively with leading dot stripped.
        assert_eq!(
            theme.node_color(None, Some(".LUA")),
            builtin_group_color("lua").unwrap()
        );
        // Unknown group hashes deterministically into fallback palette.
        let c1 = theme.node_color(None, Some("custom_kind"));
        let c2 = theme.node_color(None, Some("custom_kind"));
        assert_eq!(c1, c2);
        assert!(theme.fallback_palette.contains(&c1));
    }

    /// Verifies custom fallback palette handling and empty palette fallback.
    #[test]
    fn custom_fallback_palette() {
        let cfg = ThemeConfig {
            fallback_palette: Some(vec!["#ff0000".into(), "#0000ff".into()]),
            ..ThemeConfig::default()
        };
        let mut theme = Theme::from_config(&cfg);
        assert_eq!(
            theme.fallback_palette,
            vec![Color::Rgb(255, 0, 0), Color::Rgb(0, 0, 255)]
        );
        let picked = theme.node_color(None, Some("unmapped_ext"));
        assert!(theme.fallback_palette.contains(&picked));

        // Empty fallback_palette falls back to `fg`.
        theme.fallback_palette.clear();
        assert_eq!(theme.node_color(None, Some("unmapped_ext")), theme.fg);
        assert_eq!(theme.node_color(None, None), theme.fg);
    }

    /// Verifies clamping of blend/dim factors and rejection of non-finite
    /// values.
    #[test]
    fn dim_factor_clamping() {
        let cfg = ThemeConfig {
            edge_mix: Some(1.8),
            edge_dim_factor: Some(-0.4),
            node_dim_factor: Some(f32::NAN),
            label_dim_factor: Some(f32::INFINITY),
            ..ThemeConfig::default()
        };
        let theme = Theme::from_config(&cfg);
        assert_eq!(theme.edge, theme.fg);
        assert_eq!(theme.edge_dim_factor, 0.0);
        assert_eq!(theme.node_dim_factor, DEFAULT_NODE_DIM_FACTOR);
        assert_eq!(theme.label_dim_factor, DEFAULT_LABEL_DIM_FACTOR);
    }

    /// Verifies `terminal_bg` paints the canvas with the terminal default while
    /// derived colors still blend toward `bg`.
    #[test]
    fn terminal_bg_keeps_blend_reference() {
        let cfg = ThemeConfig {
            bg: Some("#000000".into()),
            fg: Some("#ffffff".into()),
            terminal_bg: Some(true),
            edge_mix: Some(0.5),
            ..ThemeConfig::default()
        };
        let theme = Theme::from_config(&cfg);
        assert_eq!(theme.canvas_bg, Color::Reset);
        assert_eq!(theme.bg, Color::Rgb(0, 0, 0));
        assert_eq!(theme.edge, Color::Rgb(128, 128, 128));
        assert_eq!(theme.badge_fg, Color::Rgb(0, 0, 0));
    }

    /// Verifies `border`, `grid`, and `halo` overrides and defaults.
    #[test]
    fn border_grid_halo_overrides() {
        let cfg = ThemeConfig {
            border: Some("#102030".into()),
            grid: Some("#203040".into()),
            halo: Some("#304050".into()),
            ..ThemeConfig::default()
        };
        let theme = Theme::from_config(&cfg);
        assert_eq!(theme.border, Color::Rgb(0x10, 0x20, 0x30));
        assert_eq!(theme.grid, Color::Rgb(0x20, 0x30, 0x40));
        assert_eq!(theme.halo, Color::Rgb(0x30, 0x40, 0x50));

        // Without an explicit color, `grid_mix` controls grid visibility.
        let cfg = ThemeConfig {
            bg: Some("#000000".into()),
            fg: Some("#ffffff".into()),
            grid_mix: Some(0.5),
            ..ThemeConfig::default()
        };
        assert_eq!(Theme::from_config(&cfg).grid, Color::Rgb(128, 128, 128));
    }
}
