//! Standalone force-directed graph physics and Braille terminal engine.
//!
//! Designed for `graph.nvim` yet decoupled from any specific editor or data
//! source: callers supply nodes, edges, and optional overrides via JSON and
//! receive structured interaction events back.

pub mod app;
pub mod camera;
pub mod commands;
pub mod complete;
pub mod data;
pub mod drawer;
pub mod path;
pub mod physics;
pub mod query;
pub mod raster;
pub mod render;
pub mod repulsion;
pub mod rng;
pub mod search;
pub mod terminal;
pub mod theme;

pub use app::{App, InputMode};
pub use camera::Camera;
pub use data::{
    ArrowPosition, BorderStyle, CameraConfig, CanvasMarker, DiagnosticCounts,
    Edge, EdgeFlow, EdgeInput, EdgeRemoval, EngineCommand, EngineEvent,
    FilterConfig, GitStatus, Graph, GraphConfig, GraphInput, GroupRule,
    LabelMode, LabelPosition, Node, NodeAction, NodeInput, NodeStyle,
    PhysicsConfig, ProviderMeta, ProviderOption, ProviderOptionKind, UiConfig,
    demo_graph, merge_json,
};
pub use physics::Simulation;
pub use rng::Rng;
pub use theme::{Theme, ThemeConfig};
