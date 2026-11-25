//! 2D camera projection, panning, cursor-anchored zooming, and framing.

use ratatui::layout::Rect;

use crate::data::CameraConfig;

/// 2D orthographic camera mapping between terminal cell coordinates and
/// continuous world coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// World-space horizontal center coordinate.
    pub x: f32,
    /// World-space vertical center coordinate.
    pub y: f32,
    /// World units per terminal column.
    pub scale: f32,
    /// Camera configuration governing limits, stepping, and framing.
    pub config: CameraConfig,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            config: CameraConfig::default(),
        }
    }
}

impl Camera {
    /// Constructs a camera from `config`, applying any configured initial
    /// position and scale clamped to `[min_scale, max_scale]`.
    pub fn from_config(config: CameraConfig) -> Self {
        let mut camera = Self {
            x: config.initial_x.unwrap_or(0.0),
            y: config.initial_y.unwrap_or(0.0),
            scale: config.initial_scale.unwrap_or(1.0),
            config,
        };
        camera.scale = camera.clamp_scale(camera.scale);
        camera
    }

    /// Returns `true` when `initial_x`, `initial_y`, and `initial_scale` are
    /// all explicitly configured.
    pub fn has_explicit_view(&self) -> bool {
        self.config.initial_x.is_some()
            && self.config.initial_y.is_some()
            && self.config.initial_scale.is_some()
    }

    /// Returns the effective cell height-to-width aspect ratio clamped to
    /// `[0.5, 4.0]`.
    pub fn aspect_ratio(self) -> f32 {
        self.config.aspect_ratio.clamp(0.5, 4.0)
    }

    /// Clamps `scale` between `min_scale.max(1e-4)` and
    /// `max_scale.max(min_scale)`.
    pub fn clamp_scale(self, scale: f32) -> f32 {
        let min = self.config.min_scale.max(1e-4);
        let max = self.config.max_scale.max(min);
        scale.clamp(min, max)
    }

    /// Converts terminal cell coordinates `(column, row)` within `area` to
    /// world coordinates `(x, y)` at the center of that cell.
    pub fn to_world(self, area: Rect, column: u16, row: u16) -> (f32, f32) {
        let dx = f32::from(column) - f32::from(area.x) + 0.5
            - f32::from(area.width) / 2.0;
        let dy = f32::from(row) - f32::from(area.y) + 0.5
            - f32::from(area.height) / 2.0;
        (
            self.x + dx * self.scale,
            self.y - dy * self.scale * self.aspect_ratio(),
        )
    }

    /// Returns the visible world-space axis bounds `([x_min, x_max],
    /// [y_min, y_max])` for `area` as `f64` ranges suitable for canvas
    /// rendering.
    pub fn viewport_bounds(self, area: Rect) -> ([f64; 2], [f64; 2]) {
        let half_w = f32::from(area.width) * self.scale / 2.0;
        let half_h =
            f32::from(area.height) * self.scale * self.aspect_ratio() / 2.0;
        let x = f64::from(self.x);
        let y = f64::from(self.y);
        let hw = f64::from(half_w);
        let hh = f64::from(half_h);
        ([x - hw, x + hw], [y - hh, y + hh])
    }

    /// Pans the camera by `(dx_cols, dy_rows)` terminal cells, moving the
    /// rendered scene in the drag direction.
    pub fn pan_cells(&mut self, dx_cols: f32, dy_rows: f32) {
        self.x -= dx_cols * self.scale;
        self.y += dy_rows * self.scale * self.aspect_ratio();
    }

    /// Zooms the camera by `factor` while keeping the world coordinate under
    /// `(column, row)` stationary, clamping the resulting scale.
    pub fn zoom_at(&mut self, area: Rect, column: u16, row: u16, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let new_scale = self.clamp_scale(self.scale * factor);
        if new_scale == self.scale {
            return;
        }
        let (wx, wy) = self.to_world(area, column, row);
        let dx = f32::from(column) - f32::from(area.x) + 0.5
            - f32::from(area.width) / 2.0;
        let dy = f32::from(row) - f32::from(area.y) + 0.5
            - f32::from(area.height) / 2.0;
        self.scale = new_scale;
        self.x = wx - dx * self.scale;
        self.y = wy + dy * self.scale * self.aspect_ratio();
    }

    /// Zooms the camera around its current center by `factor`, clamping the
    /// resulting scale.
    pub fn zoom_center(&mut self, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        self.scale = self.clamp_scale(self.scale * factor);
    }

    /// Centers and scales the camera so `bounds` `(min_x, min_y, max_x, max_y)`
    /// fits within `area` with configured padding and minimum fit scale.
    ///
    /// Leaves the camera unchanged when `bounds` is `None`, and still centers
    /// without dividing by zero when `area` has zero width or height.
    pub fn fit_bounds(
        &mut self,
        area: Rect,
        bounds: Option<(f32, f32, f32, f32)>,
    ) {
        let Some((min_x, min_y, max_x, max_y)) = bounds else {
            return;
        };
        self.x = (min_x + max_x) * 0.5;
        self.y = (min_y + max_y) * 0.5;
        if area.width == 0 || area.height == 0 {
            return;
        }
        let usable_cols = (f32::from(area.width)
            - f32::from(self.config.fit_padding_cols))
        .max(1.0);
        let usable_rows = (f32::from(area.height)
            - f32::from(self.config.fit_padding_rows))
        .max(1.0);
        let span_x = (max_x - min_x).max(0.0);
        let span_y = (max_y - min_y).max(0.0);
        let scale_x = span_x / usable_cols;
        let scale_y = span_y / (usable_rows * self.aspect_ratio());
        let desired = scale_x.max(scale_y).max(self.config.fit_min_scale);
        self.scale = self.clamp_scale(desired);
    }
}

#[cfg(test)]
/// Unit tests for [`Camera`].
mod tests {
    use super::*;

    /// Verifies `to_world` with default (2.0) and custom `aspect_ratio` values.
    #[test]
    fn to_world_respects_aspect_ratio() {
        let area = Rect::new(10, 5, 80, 24);
        let cam_default = Camera {
            x: 2.0,
            y: -3.0,
            scale: 0.5,
            config: CameraConfig::default(),
        };
        assert!((cam_default.aspect_ratio() - 2.0).abs() < 1e-6);
        let (wx, wy) = cam_default.to_world(area, 10, 5);
        // dx = 0 + 0.5 - 40 = -39.5; dy = 0 + 0.5 - 12 = -11.5
        assert!((wx - (2.0 - 39.5 * 0.5)).abs() < 1e-5);
        assert!((wy - (-3.0 - (-11.5) * 0.5 * 2.0)).abs() < 1e-5);

        let cam_custom = Camera {
            x: 0.0,
            y: 0.0,
            scale: 2.0,
            config: CameraConfig {
                aspect_ratio: 1.5,
                ..CameraConfig::default()
            },
        };
        let (cx, cy) = cam_custom.to_world(area, 50, 17);
        // dx = 40 + 0.5 - 40 = 0.5; dy = 12 + 0.5 - 12 = 0.5
        assert!((cx - 1.0).abs() < 1e-5);
        assert!((cy - (-1.5)).abs() < 1e-5);
    }

    /// Verifies that `zoom_at` preserves the world coordinate under the cursor
    /// when zooming in and out.
    #[test]
    fn zoom_at_preserves_cursor_world_coordinate() {
        let area = Rect::new(4, 2, 100, 40);
        let mut cam = Camera {
            x: 12.5,
            y: -7.25,
            scale: 1.5,
            config: CameraConfig::default(),
        };
        let col = 77;
        let row = 11;
        let before = cam.to_world(area, col, row);

        cam.zoom_at(area, col, row, 0.5);
        let after_in = cam.to_world(area, col, row);
        assert!((after_in.0 - before.0).abs() < 1e-4);
        assert!((after_in.1 - before.1).abs() < 1e-4);

        cam.zoom_at(area, col, row, 3.0);
        let after_out = cam.to_world(area, col, row);
        assert!((after_out.0 - before.0).abs() < 1e-4);
        assert!((after_out.1 - before.1).abs() < 1e-4);
    }

    /// Verifies `fit_bounds` on empty (`None`), single-point, and multi-point
    /// bounds, as well as zero-sized areas.
    #[test]
    fn fit_bounds_handles_empty_single_and_multi() {
        let area = Rect::new(0, 0, 80, 24);
        let mut cam = Camera {
            x: 5.0,
            y: -2.0,
            scale: 1.25,
            ..Default::default()
        };

        // Empty bounds leave camera unchanged and finite.
        cam.fit_bounds(area, None);
        assert_eq!(cam.x, 5.0);
        assert_eq!(cam.y, -2.0);
        assert_eq!(cam.scale, 1.25);

        // Single-point bounds center on the point and apply fit_min_scale.
        cam.fit_bounds(area, Some((10.0, -4.0, 10.0, -4.0)));
        assert!((cam.x - 10.0).abs() < 1e-6);
        assert!((cam.y - (-4.0)).abs() < 1e-6);
        let expected_single = cam.clamp_scale(cam.config.fit_min_scale);
        assert!((cam.scale - expected_single).abs() < 1e-6);

        // Multi-point bounds enclose all coordinates inside viewport_bounds.
        let bounds = (-30.0, -15.0, 50.0, 25.0);
        cam.fit_bounds(area, Some(bounds));
        assert!((cam.x - 10.0).abs() < 1e-6);
        assert!((cam.y - 5.0).abs() < 1e-6);
        let (xb, yb) = cam.viewport_bounds(area);
        assert!(xb[0] <= -30.0 && xb[1] >= 50.0);
        assert!(yb[0] <= -15.0 && yb[1] >= 25.0);

        // Zero-area rect centers without NaN or panic.
        cam.fit_bounds(Rect::new(0, 0, 0, 0), Some((2.0, 4.0, 6.0, 8.0)));
        assert!((cam.x - 4.0).abs() < 1e-6);
        assert!((cam.y - 6.0).abs() < 1e-6);
        assert!(cam.scale.is_finite());
    }

    /// Verifies scale clamping in `clamp_scale`, `from_config`, `zoom_center`,
    /// and `fit_bounds`.
    #[test]
    fn scale_clamping_enforced() {
        let config = CameraConfig {
            min_scale: 0.25,
            max_scale: 4.0,
            fit_min_scale: 0.1,
            initial_x: Some(3.0),
            initial_y: Some(-6.0),
            initial_scale: Some(100.0),
            ..CameraConfig::default()
        };
        let mut cam = Camera::from_config(config);
        assert!(cam.has_explicit_view());
        assert_eq!(cam.x, 3.0);
        assert_eq!(cam.y, -6.0);
        assert_eq!(cam.scale, 4.0);

        cam.zoom_center(0.001);
        assert_eq!(cam.scale, 0.25);

        cam.zoom_center(1000.0);
        assert_eq!(cam.scale, 4.0);

        // Huge bounds clamp to max_scale.
        let area = Rect::new(0, 0, 40, 20);
        cam.fit_bounds(area, Some((-10_000.0, -10_000.0, 10_000.0, 10_000.0)));
        assert_eq!(cam.scale, 4.0);

        // Tiny bounds with fit_min_scale < min_scale clamp to min_scale.
        cam.fit_bounds(area, Some((0.0, 0.0, 0.0, 0.0)));
        assert_eq!(cam.scale, 0.25);
    }

    /// Verifies `pan_cells` and `viewport_bounds` consistency.
    #[test]
    fn pan_and_viewport_bounds_consistent() {
        let area = Rect::new(0, 0, 20, 10);
        let mut cam = Camera::default();
        cam.pan_cells(4.0, -2.0);
        assert!((cam.x - (-4.0)).abs() < 1e-6);
        assert!((cam.y - (-2.0 * cam.aspect_ratio())).abs() < 1e-6);
        let (xb, yb) = cam.viewport_bounds(area);
        assert!((xb[1] - xb[0] - 20.0).abs() < 1e-6);
        assert!(
            (yb[1] - yb[0] - 10.0 * f64::from(cam.aspect_ratio())).abs() < 1e-6
        );
    }
}
