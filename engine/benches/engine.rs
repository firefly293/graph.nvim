//! Scalability benchmarks for `graph-engine` on large synthetic graphs.
//!
//! Run in CI via `.github/workflows/bench.yml`. Locally (optional):
//! `cargo bench --manifest-path engine/Cargo.toml -- <filter>`.

use std::hint::black_box;
use std::time::Duration;

use criterion::measurement::WallTime;
use criterion::{
    BatchSize, BenchmarkGroup, Criterion, Throughput, criterion_group,
    criterion_main,
};
use graph_engine::data::{EdgeInput, EngineCommand, NodeInput};
use graph_engine::query::compute_visibility;
use graph_engine::render::render;
use graph_engine::search::search_nodes;
use graph_engine::{
    App, FilterConfig, GraphConfig, GraphInput, GroupRule, Rng,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

/// Node counts exercised by the scaling benchmarks.
const SIZES: [usize; 3] = [1_000, 10_000, 50_000];

/// Terminal size used for render benchmarks (a large sidebar/float).
const TERM: Rect = Rect {
    x: 0,
    y: 0,
    width: 200,
    height: 60,
};

/// Physics steps run before measuring so positions resemble a real layout
/// rather than the initial random scatter.
const WARM_STEPS: usize = 15;

/// Physics steps after which clusters have formed and links are short.
const SETTLED_STEPS: usize = 300;

/// File extensions cycled across generated nodes.
const EXTS: [&str; 4] = ["rs", "lua", "ts", "md"];

/// Topology families stressing different engine paths.
#[derive(Clone, Copy)]
enum Shape {
    /// Random spanning tree plus extra random links (average degree ~3).
    Sparse,
    /// ~100-node communities with dense internal and sparse external links.
    Clustered,
    /// One node linked to a fifth of the graph, rest a sparse tree.
    Hub,
    /// A single long path.
    Chain,
}

impl Shape {
    /// Every shape, in report order.
    const ALL: [Shape; 4] =
        [Shape::Sparse, Shape::Clustered, Shape::Hub, Shape::Chain];

    /// Short name used in benchmark IDs.
    fn name(self) -> &'static str {
        match self {
            Shape::Sparse => "sparse",
            Shape::Clustered => "clustered",
            Shape::Hub => "hub",
            Shape::Chain => "chain",
        }
    }
}

/// Picks a uniformly random index below `n` (`n > 0`).
fn pick(rng: &mut Rng, n: usize) -> usize {
    (rng.next_u64() % n as u64) as usize
}

/// Returns the path-like ID of generated node `i`.
fn node_id(i: usize) -> String {
    format!("src/mod_{}/file_{i}.{}", i / 100, EXTS[i % 4])
}

/// Builds a file-like node `i` with a path ID, extension group, and tags.
fn node(i: usize) -> NodeInput {
    let ext = EXTS[i % 4];
    let mut tags = Vec::new();
    if i.is_multiple_of(7) {
        tags.push("draft".to_string());
    }
    if i.is_multiple_of(11) {
        tags.push("core".to_string());
    }
    NodeInput {
        id: node_id(i),
        label: Some(format!("file_{i}.{ext}")),
        group: Some(ext.to_string()),
        kind: Some(
            if i.is_multiple_of(5) {
                "test"
            } else {
                "source"
            }
            .to_string(),
        ),
        tags,
        ..NodeInput::default()
    }
}

/// Builds a directed edge from node index `a` to `b`.
fn edge(a: usize, b: usize) -> EdgeInput {
    EdgeInput {
        source: node_id(a),
        target: node_id(b),
        directed: true,
        ..EdgeInput::default()
    }
}

/// Generates a deterministic graph of `n` nodes with the given `shape`.
fn generate(shape: Shape, n: usize) -> (Vec<NodeInput>, Vec<EdgeInput>) {
    let mut rng = Rng::seeded(0x9e37_79b9 ^ n as u64);
    let nodes = (0..n).map(node).collect();
    let mut edges = Vec::new();
    match shape {
        Shape::Sparse => {
            for i in 1..n {
                edges.push(edge(pick(&mut rng, i), i));
            }
            for _ in 0..n / 2 {
                edges.push(edge(pick(&mut rng, n), pick(&mut rng, n)));
            }
        }
        Shape::Clustered => {
            let size = 100.min(n);
            for i in 0..n {
                let base = i / size * size;
                let span = size.min(n - base);
                for _ in 0..2 {
                    edges.push(edge(i, base + pick(&mut rng, span)));
                }
            }
            for _ in 0..n / 50 {
                edges.push(edge(pick(&mut rng, n), pick(&mut rng, n)));
            }
        }
        Shape::Hub => {
            for i in 1..n {
                let from = if i.is_multiple_of(5) {
                    0
                } else {
                    pick(&mut rng, i)
                };
                edges.push(edge(from, i));
            }
        }
        Shape::Chain => {
            for i in 1..n {
                edges.push(edge(i - 1, i));
            }
        }
    }
    (nodes, edges)
}

/// Returns a deterministic config with the given pre-settle step count.
fn bench_config(pre_settle_steps: usize) -> GraphConfig {
    let mut config = GraphConfig::default();
    config.physics.seed = Some(42);
    config.physics.pre_settle_steps = pre_settle_steps;
    config
}

/// Builds an [`App`] for `shape`/`n` with deterministic physics, optional
/// warm-up steps, and the camera fitted to a [`TERM`]-sized canvas.
fn build_app(shape: Shape, n: usize, warm: bool) -> App {
    let (nodes, edges) = generate(shape, n);
    let input = GraphInput {
        nodes,
        edges,
        config: bench_config(0),
        initial_focus: None,
        temperature: None,
    };
    let mut app = App::new(input, true);
    if warm {
        for _ in 0..WARM_STEPS {
            app.sim.step(&app.graph, None);
        }
    }
    app.set_canvas_area(TERM);
    app.fit();
    app
}

/// Applies shared sampling settings to a benchmark group.
fn tune(group: &mut BenchmarkGroup<'_, WallTime>) {
    group
        .sample_size(10)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(3));
}

/// One Barnes-Hut physics step across every shape and size.
fn physics_step(c: &mut Criterion) {
    let mut group = c.benchmark_group("physics_step");
    tune(&mut group);
    for shape in Shape::ALL {
        for n in SIZES {
            let mut app = build_app(shape, n, true);
            group.throughput(Throughput::Elements(n as u64));
            group.bench_function(format!("{}/{n}", shape.name()), |b| {
                b.iter(|| app.sim.step(&app.graph, None));
            });
        }
    }
    group.finish();
}

/// Exact pairwise repulsion (Barnes-Hut disabled) for comparison.
fn physics_step_exact(c: &mut Criterion) {
    let mut group = c.benchmark_group("physics_step_exact");
    tune(&mut group);
    for n in [1_000, 5_000] {
        let mut app = build_app(Shape::Sparse, n, true);
        let mut cfg = app.sim.config();
        cfg.barnes_hut_theta = 0.0;
        app.sim.set_config(cfg);
        group.throughput(Throughput::Elements(n as u64));
        group.bench_function(format!("sparse/{n}"), |b| {
            b.iter(|| app.sim.step(&app.graph, None));
        });
    }
    group.finish();
}

/// Startup cost: `App::new` including the default pre-settle steps.
fn layout_settle(c: &mut Criterion) {
    let mut group = c.benchmark_group("layout_settle");
    tune(&mut group);
    let pre_settle = GraphConfig::default().physics.pre_settle_steps;
    for n in [1_000, 10_000] {
        let (nodes, edges) = generate(Shape::Sparse, n);
        group.throughput(Throughput::Elements(n as u64));
        group.bench_function(format!("sparse/{n}"), |b| {
            b.iter_batched(
                || GraphInput {
                    nodes: nodes.clone(),
                    edges: edges.clone(),
                    config: bench_config(pre_settle),
                    initial_focus: None,
                    temperature: None,
                },
                |input| App::new(input, true),
                BatchSize::LargeInput,
            );
        });
    }
    group.finish();
}

/// Color-group rules like the example project configs (evaluated per node).
fn color_groups() -> Vec<GroupRule> {
    [
        ("kind:test", "#9ece6a"),
        ("tag:core", "#7aa2f7"),
        ("group:md -tag:draft", "#bb9af7"),
    ]
    .into_iter()
    .map(|(query, color)| GroupRule {
        query: query.to_string(),
        color: color.to_string(),
        label: None,
        enabled: true,
    })
    .collect()
}

/// Renders one frame of `app` into a reset `buf`.
fn frame(app: &mut App, buf: &mut Buffer) {
    buf.reset();
    render(app, TERM, buf);
}

/// Full frame render: zoomed to fit, zoomed in, fit with color-group rules,
/// and with a focused hub dimming everything else.
fn render_frame(c: &mut Criterion) {
    let mut group = c.benchmark_group("render_frame");
    tune(&mut group);
    let mut buf = Buffer::empty(TERM);
    for n in SIZES {
        group.throughput(Throughput::Elements(n as u64));

        let mut app = build_app(Shape::Clustered, n, true);
        group.bench_function(format!("fit/{n}"), |b| {
            b.iter(|| frame(&mut app, &mut buf));
        });

        let (before_zoom, before_x, before_y) =
            (app.camera.scale, app.camera.x, app.camera.y);
        let (x, y) = app.sim.pos(0);
        app.camera.scale = app.camera.config.fit_min_scale;
        app.camera.x = x;
        app.camera.y = y;
        group.bench_function(format!("zoomed/{n}"), |b| {
            b.iter(|| frame(&mut app, &mut buf));
        });

        app.camera.scale = before_zoom;
        app.camera.x = before_x;
        app.camera.y = before_y;
        app.groups = color_groups();
        group.bench_function(format!("groups/{n}"), |b| {
            b.iter(|| frame(&mut app, &mut buf));
        });

        // The other cases draw a layout that has barely started moving,
        // with links stretched across the whole view. This is the shape
        // people actually look at.
        for _ in WARM_STEPS..SETTLED_STEPS {
            app.sim.step(&app.graph, None);
        }
        app.refresh_edge_len();
        app.groups.clear();
        app.fit();
        group.bench_function(format!("settled/{n}"), |b| {
            b.iter(|| frame(&mut app, &mut buf));
        });

        let mut hub = build_app(Shape::Hub, n, true);
        hub.apply_command(EngineCommand::FocusNode {
            id: node_id(0),
            center: false,
        });
        group.bench_function(format!("hub_focus/{n}"), |b| {
            b.iter(|| frame(&mut hub, &mut buf));
        });
    }
    group.finish();
}

/// Live host updates: a 100-node incremental change and a full
/// `replace_graph` rescan preserving layout.
fn live_update(c: &mut Criterion) {
    let mut group = c.benchmark_group("live_update");
    tune(&mut group);
    for n in SIZES {
        let mut app = build_app(Shape::Sparse, n, false);
        let added: Vec<NodeInput> = (n..n + 100).map(node).collect();
        let added_edges: Vec<EdgeInput> =
            (n..n + 100).map(|i| edge(i % n, i)).collect();
        let added_ids: Vec<String> = (n..n + 100).map(node_id).collect();
        group.bench_function(format!("upsert_remove_100/{n}"), |b| {
            b.iter(|| {
                app.apply_command(EngineCommand::UpsertNodes {
                    nodes: added.clone(),
                    reheat: None,
                });
                app.apply_command(EngineCommand::UpsertEdges {
                    edges: added_edges.clone(),
                    reheat: None,
                });
                app.apply_command(EngineCommand::RemoveNodes {
                    ids: added_ids.clone(),
                    reheat: None,
                });
            });
        });

        let (nodes, edges) = generate(Shape::Sparse, n);
        group.bench_function(format!("replace_graph/{n}"), |b| {
            b.iter(|| {
                app.apply_command(EngineCommand::ReplaceGraph {
                    nodes: nodes.clone(),
                    edges: edges.clone(),
                    initial_focus: None,
                    temperature: None,
                    reheat: None,
                    fit: false,
                });
            });
        });
    }
    group.finish();
}

/// Per-keystroke fuzzy search and query-filter visibility recomputation.
fn search_filter(c: &mut Criterion) {
    let mut group = c.benchmark_group("search_filter");
    tune(&mut group);
    let filters = FilterConfig {
        query: "path:src/mod_1 -tag:draft".to_string(),
        ..FilterConfig::default()
    };
    for n in SIZES {
        let app = build_app(Shape::Sparse, n, false);
        group.throughput(Throughput::Elements(n as u64));
        group.bench_function(format!("fuzzy_search/{n}"), |b| {
            b.iter(|| search_nodes(&app.graph, black_box("fil_12")));
        });
        group.bench_function(format!("visibility_query/{n}"), |b| {
            b.iter(|| compute_visibility(&app.graph, &filters, None));
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    physics_step,
    physics_step_exact,
    layout_settle,
    render_frame,
    live_update,
    search_filter
);
criterion_main!(benches);
