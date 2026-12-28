# `graph-engine` Protocol & CLI Reference

`graph-engine` is a standalone, editor-agnostic force-directed graph physics
and Braille terminal renderer. Hosts supply graph topology and configuration
overrides as JSON, stream optional live updates via NDJSON commands, and consume
NDJSON interaction events.

---

## 1. Command-Line Interface

```text
graph-engine [OPTIONS]
```

| Flag | Argument | Description |
| --- | --- | --- |
| `-i`, `--input` | `<PATH>` | Read `GraphInput` JSON from `<PATH>`, or `-` for `stdin`. |
| `-c`, `--config` | `<PATH>` | Deep-merge a partial `GraphConfig` JSON file over `input.config`. |
| `-o`, `--output` | `<PATH>` | Append NDJSON `EngineEvent` lines to `<PATH>`, flushed immediately. |
| `--commands` | `<PATH>` | Tail live NDJSON `EngineCommand` lines from `<PATH>` (regular file or Unix FIFO). |
| `--demo` | — | Launch with the built-in multi-cluster demo graph (4 components + 5 orphans). |
| `--keep-open` | — | Keep running after node activation instead of exiting immediately. |
| `--stdout` | — | Print collected NDJSON `EngineEvent` lines to `stdout` after restoring the terminal. |
| `-h`, `--help` | — | Print CLI usage summary and exit. |
| `-V`, `--version` | — | Print `graph-engine <version>` and exit. |

If neither `--input` nor `--demo` is passed, `graph-engine` reads from `stdin`
when `stdin` is piped (non-TTY), or falls back to the built-in demo graph when
`stdin` is a TTY.

---

## 2. Config Precedence & Deep Merge

Configuration values resolve with the following precedence (lowest to highest):

```text
built-in defaults  <  input.config  <  --config <PATH>  <  update_config (live)
```

When `--config` or `update_config` is applied:

1. The active `GraphConfig` is serialized to a JSON object tree.
2. `merge_json` recursively merges the overlay JSON object into it:
   - Nested objects (`physics`, `camera`, `ui`, `theme`, `filters`, `provider`,
     `theme.group_colors`) are merged key-by-key rather than overwritten whole.
   - Scalar fields, arrays (`groups`, `filters.hidden_kinds`, etc.), and `null`
     values replace the matching key.
3. The merged object is deserialized back into `GraphConfig`, preserving
   defaults for any omitted fields.

---

## 3. JSON Input Schema (`GraphInput`)

```json
{
    "nodes": [],
    "edges": [],
    "initial_focus": "optional-node-id",
    "config": {
        "physics": {},
        "camera": {},
        "ui": {},
        "theme": {},
        "filters": {},
        "groups": [],
        "provider": {}
    }
}
```

### 3.1 `nodes` (`NodeInput[]`)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `id` | `string` | required | Unique node identifier (empty or duplicate IDs are skipped). |
| `label` | `string \| null` | `id` | Display label shown on canvas and in search. |
| `subtitle` | `string \| null` | `id` | Secondary line shown in the footer and matched by search. |
| `group` | `string \| null` | `null` | Semantic group or file extension (used for group color lookup). |
| `kind` | `string \| null` | `null` | Semantic node kind (e.g. `"source"`, `"note"`, `"attachment"`, `"function"`). |
| `parent` | `string \| null` | `null` | Optional parent node ID for hierarchical / sub-file grouping. |
| `color` | `string \| null` | `null` | Explicit hex color (`#RRGGBB`, `RRGGBB`, `#RGB`, or `RGB`). |
| `size` | `number \| null` | `1.0` | Visual radius multiplier clamped to `0.4..=3.0` (alias: `weight`). |
| `active` | `boolean` | `false` | Highlights the node with `theme.accent` + `theme.halo` and keeps its label visible. |
| `pinned` | `boolean` | `false` | Whether the node starts pinned in place. |
| `x`, `y` | `number \| null` | `null` | Optional initial world coordinates (random scatter if omitted). |
| `tags` | `string[]` | `[]` | Extra keywords indexed by fuzzy search and `tag:` queries. |
| `metadata` | `any` | `null` | Arbitrary JSON value echoed back verbatim in `node_action` events. |

### 3.2 `edges` (`EdgeInput[]`)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `source` | `string` | required | Source node ID (alias: `from`). |
| `target` | `string` | required | Target node ID (alias: `to`). |
| `weight` | `number \| null` | `1.0` | Spring stiffness multiplier clamped to `0.1..=10.0`. |
| `color` | `string \| null` | `null` | Optional explicit edge hex color overriding `theme.edge`. |
| `label` | `string \| null` | `null` | Optional edge label reserved for caller metadata. |
| `kind` | `string \| null` | `null` | Semantic edge kind (e.g. `"import"`, `"wikilink"`, `"embed"`, `"calls"`). |
| `directed` | `boolean` | `false` | Draws a directional arrowhead from `source` to `target` when `ui.show_arrows` is enabled. |

Dangling edges, self-loops, and duplicate undirected pairs `(a, b)` / `(b, a)`
are ignored/merged (keeping the strongest weight) when building the graph.

### 3.3 `config.physics` (`PhysicsConfig`)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `link_length` | `number` | `9.0` | Target resting edge length in world units. |
| `repulsion` | `number` | `120.0` | All-pairs repulsive force constant. |
| `spring` | `number` | `0.08` | Hooke spring stiffness along edges. |
| `gravity` | `number` | `0.015` | Central gravity pulling components toward the origin. |
| `damping` | `number` | `0.82` | Velocity damping multiplier per step (`0.0..1.0`). |
| `max_speed` | `number` | `4.0` | Maximum node speed per step in world units. |
| `cooling` | `number` | `0.992` | Multiplicative temperature decay per step. |
| `settled_threshold` | `number` | `0.02` | Temperature below which the simulation is settled. |
| `steps_per_frame` | `integer` | `3` | Maximum physics steps per rendered frame; stops early (after one) once half the frame time is spent. |
| `pre_settle_steps` | `integer` | `80` | Warm-up steps executed before the first frame. |
| `threads` | `integer` | `0` | Worker threads for Barnes-Hut repulsion on graphs of 4096+ nodes (`0` = all cores, `1` = single-threaded). Results are identical for any thread count. |
| `pre_settle_budget_ms` | `integer` | `150` | Wall-clock cap on warm-up steps (`0` = unlimited); large graphs appear immediately and finish settling live. |
| `reheat_on_drag` | `number` | `0.4` | Temperature boost when dragging a node. |
| `drag_min_temperature` | `number` | `0.25` | Minimum temperature maintained while dragging. |
| `reheat_on_pin` | `number` | `0.3` | Temperature boost when toggling a node's pin state. |
| `reheat_on_key` | `number` | `0.8` | Temperature boost on `r` (reheat) or `R` (scatter). |
| `reheat_on_update` | `number` | `0.35` | Temperature boost applied after live graph mutations. |
| `scatter_settle_steps` | `integer` | `30` | Immediate settling steps run after re-scattering. |
| `min_repulsion_dist_sq` | `number` | `0.25` | Minimum squared distance clamp for repulsion. |
| `initial_spread_factor` | `number` | `0.6` | Multiplier controlling initial scatter radius. |
| `seed` | `integer \| null` | `null` | Optional deterministic PRNG seed (`null` uses wall-clock time). |
| `barnes_hut_theta` | `number` | `0.7` | Barnes-Hut quadtree opening ratio (`0.0` forces exact pairwise). |
| `barnes_hut_threshold` | `integer` | `128` | Minimum node count where Barnes-Hut repulsion activates. |

### 3.4 `config.camera` (`CameraConfig`)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `min_scale` | `number` | `0.04` | Minimum zoom scale (world units per column). |
| `max_scale` | `number` | `50.0` | Maximum zoom scale. |
| `fit_min_scale` | `number` | `0.2` | Minimum scale chosen by fit-to-graph. |
| `zoom_step` | `number` | `1.2` | Multiplicative zoom factor per wheel/key step. |
| `pan_step_cols` | `number` | `4.0` | Pan step in terminal columns per keyboard pan. |
| `aspect_ratio` | `number` | `2.0` | Terminal cell height-to-width compensation (`0.5..4.0`). |
| `fit_padding_cols` | `integer` | `4` | Horizontal margin in columns for fit-to-graph. |
| `fit_padding_rows` | `integer` | `4` | Vertical margin in rows for fit-to-graph. |
| `hit_radius_cells` | `number` | `2.5` | Pointer hit-testing radius in terminal cells. |
| `initial_x` | `number \| null` | `null` | Optional initial camera center X coordinate. |
| `initial_y` | `number \| null` | `null` | Optional initial camera center Y coordinate. |
| `initial_scale` | `number \| null` | `null` | Optional initial zoom scale. |

### 3.5 `config.ui` (`UiConfig`)

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `title` | `string` | `"graph.nvim"` | Header title text. |
| `badge_icon` | `string` | `"◈"` | Leading icon rendered before `title`. |
| `show_header` | `boolean` | `true` | Show title/counts/search on top border or bar. |
| `show_footer` | `boolean` | `true` | Show focus/status/badges on bottom border or bar. |
| `show_hints` | `boolean` | `true` | Show `? help` / keybind hints. |
| `show_settling` | `boolean` | `true` | Show `settling_text` while physics is active. |
| `show_label_mode_badge` | `boolean` | `true` | Show `labels:<mode>` indicator in the footer. |
| `show_zoom_badge` | `boolean` | `true` | Show `<pct>%` zoom badge in the footer. |
| `show_border` | `boolean` | `true` | Frame the canvas with an outer hairline border. |
| `border_style` | `string` | `"rounded"` | `"rounded"`, `"plain"`, or `"none"`. |
| `show_grid` | `boolean` | `true` | Draw subtle world-space background dot grid. |
| `grid_spacing` | `number` | `16.0` | World-unit spacing between background grid dots. |
| `node_style` | `string` | `"disc"` | `"disc"` (compact dot-exact disc; edges stop short; thin selection ring; hollow orphans and pinned centers), `"solid"` (classic filled orb), or `"ring"` (outline + center dot). |
| `label_position` | `string` | `"below"` | `"below"` (centered under node) or `"right"`. |
| `settling_text` | `string` | `"settling..."` | Indicator text while cooling. |
| `empty_message` | `string` | `"no nodes to graph"` | Footer text shown when the graph has no nodes. |
| `header_hints` | `string \| null` | `null` | Custom hint string for borderless mode. |
| `label_mode` | `string` | `"auto"` | `"auto"`, `"all"`, or `"focus_only"` (alias `"focus"`). |
| `label_zoom_threshold` | `number` | `0.45` | Scale threshold below which `auto` shows all labels. |
| `hub_min_degree` | `integer` | `4` | Minimum degree for always-visible hub labels in `auto` mode. |
| `node_base_radius` | `number` | `0.6` | Base node circle radius in world units. |
| `node_degree_scale` | `number` | `0.45` | Extra radius scaling per `sqrt(degree)`. |
| `node_min_visual_scale` | `number` | `0.35` | Minimum visual radius scale when zoomed out. |
| `pinned_ring_ratio` | `number` | `0.55` | Inner ring radius ratio for pinned nodes. |
| `active_halo_ratio` | `number` | `1.45` | Outer halo radius ratio for active nodes. |
| `focus_halo_ratio` | `number` | `1.38` | Outer halo radius ratio for the focused node. |
| `orphan_size_scale` | `number` | `0.78` | Radius multiplier applied to `degree == 0` orphan nodes. |
| `label_offset_scale` | `number` | `1.0` | Label offset multiplier scaled by `camera.scale`. |
| `marker` | `string` | `"braille"` | `"braille"`, `"dot"`, `"half_block"`, `"block"`, or `"bar"`. |
| `active_fps` | `integer` | `60` | Frame rate target while physics is active. |
| `idle_poll_ms` | `integer` | `100` | Event poll timeout in milliseconds when settled. |
| `command_poll_ms` | `integer` | `25` | Poll interval in milliseconds for live `--commands` updates. |
| `show_arrows` | `boolean` | `false` | Draw directional arrowheads on `directed` edges (toggle in the drawer's Display tab). |
| `drawer_width` | `integer` | `34` | Column width of the collapsible right-side control drawer (`c`). |
| `label_decollide` | `boolean` | `true` | Hide lower-priority screen-space overlapping labels when crowded. |
| `drag_smoothing` | `number` | `0.55` | Mouse drag/pan easing (`0.0..=0.95`): fraction of the remaining distance left after each 60 Hz frame. Terminals report the mouse in whole cells, so easing lets nodes and the view glide through sub-cell positions; grabbed nodes also keep their offset from the cursor. `0` = instant, cell-by-cell. |
| `label_spacing` | `integer` | `1` | Blank rows kept above/below each label, and twice as many columns beside it (`0..=4`), so labels never stack into blocks. Focus/active labels are exempt. |
| `label_density` | `number` | `0.08` | Maximum fraction of the canvas labels may cover, enforced globally and per 24×8-cell region (up to 2× locally) so no area is buried in text; each region always admits one label. Scales down to 40% when zoomed out with `lod`. `>= 1.0` = unlimited. Focus/active labels are exempt; neighbor labels skip only the global cap. |
| `arrow_position` | `string` | `"end"` | Arrowhead placement on directed edges: `"end"` (tip clear of the target node), `"middle"` (never occluded), or `"both"`. |
| `arrow_size` | `number` | `1.0` | Arrowhead size multiplier (`0.5..=3.0`). Arrowheads cover at most ~25% of the visible edge, shrinking (and hiding) as edges get short when zoomed out. |
| `edge_direction_colors` | `boolean` | `false` | Color the focused node's outgoing/incoming directed edges with `theme.edge_out` / `theme.edge_in`. |
| `edge_taper` | `boolean` | `false` | Fade directed edges from dim at the source to bright at the target. |
| `edge_flow` | `string` | `"off"` | Animated particles flowing source -> target: `"off"`, `"focus"` (focused node's directed edges), or `"all"`. Redraws at up to 30 FPS while active. |
| `flow_speed` | `number` | `8.0` | Flow particle speed in terminal columns per second. |
| `show_diagnostics` | `boolean` | `true` | Draw error (red) / warning (yellow) badges beside nodes with `set_diagnostics` counts, and list counts in the footer. |
| `show_git_status` | `boolean` | `true` | Draw git working-tree status badges (modified, staged, untracked, conflict) beside nodes updated via `set_git_status`, and show status in the footer. |
| `query_hints` | `boolean` | `true` | While editing a drawer query, suggest field prefixes and graph values (kinds, tags, groups, file names, parents, `has:` states) for the token being typed, plus a live match count. `Tab` (or a click) fills the highlighted suggestion, `↑`/`↓` (or `Ctrl-n`/`Ctrl-p`) pick. |
| `render_threads` | `integer` | `0` | Threads painting large edge layers (`0` = all available cores, `1` = single-threaded). Only frames with thousands of visible edges split the work; the output is identical either way. |
| `remember_layout` | `boolean` | `true` | Report layouts to the host with `layout` events once they settle, so it can restore them. |
| `path_direction` | `string` | `"auto"` | How the `P` path view treats directed edges: `"auto"` (follow direction, falling back to ignoring it when no directed path exists), `"directed"`, or `"any"`. |
| `lod` | `boolean` | `true` | Zoom level of detail, driven by the measured on-screen edge length (full at ~5+ columns, minimal at ~1): nodes shrink toward dots (hubs stay larger), edges stop short of nodes and fade, sub-dot edges are skipped, and hub labels are capped. Applies to every `node_style`; `solid`/`ring` keep their classic look at full detail and adopt the `disc` geometry once zoomed out. |

### 3.6 `config.theme` (`ThemeConfig`)

All color fields accept `#RRGGBB`, `RRGGBB`, `#RGB`, or `RGB` hex strings.

| Field | Type | Description |
| --- | --- | --- |
| `bg`, `fg`, `dim` | `string?` | Canvas background (also the blend target for derived/dimmed colors), primary foreground, and muted foreground. |
| `terminal_bg` | `bool?` | Paint the canvas, frame, and titles with the terminal's default background instead of `bg` (default `false`). `bg` remains the blend target. |
| `accent`, `accent2` | `string?` | Active node accent and focused/selected highlight accent. |
| `edge`, `edge_active` | `string?` | Resting edge color and focused-edge highlight color. |
| `error`, `warn` | `string?` | Diagnostic badge colors (Neovim fills them from `DiagnosticError` / `DiagnosticWarn`). |
| `git_modified`, `git_staged`, `git_untracked`, `git_conflict` | `string?` | Git working-tree badge colors (Neovim derives them from `GitSigns*` / `Diff*` / diagnostic highlight groups). |
| `edge_out`, `edge_in` | `string?` | Focused node's outgoing / incoming directed edge colors (default `edge_active` / `accent2`). |
| `path` | `string?` | `P` path view node and edge color (default `accent2`). |
| `border`, `grid`, `halo` | `string?` | Outer border, background dot grid, and active-node halo colors. |
| `pinned` | `string?` | Inner ring color drawn on pinned nodes. |
| `status_bg`, `status_fg` | `string?` | Borderless header/footer status bar background and foreground. |
| `badge_bg`, `badge_fg` | `string?` | Badge background and foreground overrides. |
| `help_bg`, `help_fg`, `help_border` | `string?` | Centered help popup background, text, and border colors. |
| `edge_mix` | `number?` | Blend factor (`0.0..1.0`) between `bg` and `fg` for default `edge` (default `0.3`). |
| `grid_mix` | `number?` | Blend factor (`0.0..1.0`) between `bg` and `fg` for the default background `grid` dots (default `0.15`). |
| `edge_dim_factor` | `number?` | Dim factor toward `bg` for non-incident edges while a node is hovered or user-selected (following the host's active node highlights without dimming). |
| `node_dim_factor` | `number?` | Dim factor toward `bg` for non-neighbor nodes while a node is hovered or user-selected. |
| `label_dim_factor` | `number?` | Dim factor toward `bg` for unfocused labels. |
| `group_colors` | `map<string, string>` | Per-group hex overrides (e.g. `{"rs": "#ff9e64"}`). |
| `fallback_palette` | `string[]?` | Hex palette used via deterministic hash for unknown groups. |

### 3.7 `config.filters` (`FilterConfig`) & Query DSL

Filters mask visibility non-destructively while keeping the underlying physics
positions intact:

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `show_orphans` | `boolean` | `true` | Include isolated (`degree == 0`) orphan nodes. |
| `hidden_kinds` | `string[]` | `[]` | Node `kind` names hidden from the canvas (case-insensitive). |
| `query` | `string` | `""` | Obsidian-style filter expression (empty shows all). |
| `local_graph` | `boolean` | `false` | Restrict view to the N-hop neighborhood around the anchor node. |
| `local_depth` | `integer` | `1` | BFS neighborhood depth (`1..=6`) when `local_graph` is enabled. |

Query DSL terms are space-separated (AND) and support quoting
(`path:"my notes/"`) and `-` negation (`-tag:archive`). A standalone uppercase
`OR` separates alternatives and binds looser than AND, so
`kind:test OR tag:core -tag:draft` means
`kind:test OR (tag:core AND NOT tag:draft)`. Quoted (`"OR"`) or lowercase `or`
is matched as plain text. All matching is case-insensitive substring matching:

- `path:<substr>` — `id`, `subtitle`, or `parent`
- `file:<substr>` — `label` or `id`
- `tag:<substr>` — any tag (leading `#` ignored; `tag:project` matches `project/ui`)
- `group:<substr>` — node `group`
- `kind:<substr>` — node `kind`
- `has:error` / `has:warning` / `has:diagnostics` — nodes whose diagnostics
  (from `set_diagnostics`) include errors, warnings, or either; e.g.
  `kind:test has:error`, `-has:diagnostics`
- `has:changed` (`dirty`, `git`) / `has:modified` / `has:staged` /
  `has:untracked` / `has:conflict` — nodes with matching git working-tree
  status (from `set_git_status`); e.g. `has:changed`, `-has:untracked`
- `degree:<op><N>` (`deg:`), `in:<op><N>`, `out:<op><N>` — total, incoming,
  or outgoing edge counts with `N`, `=N`, `>N`, `>=N`, `<N`, `<=N`, or
  `A..B` (undirected edges count toward both `in` and `out`); e.g.
  `degree:>5`, `in:0` (entrypoints), `out:0` (leaves)
- `edge:<substr>` — any incident edge `kind` (supports `/regex/`); e.g.
  `edge:calls`, `-edge:import`
- `component:<op><N>` (`comp:`) — 1-based connected component rank sorted
  largest-first; e.g. `component:1`, `component:>1`
- bare text — `id`, `label`, `subtitle`, `kind`, `group`, or tags

Any value written as `/pattern/` is a regular expression instead of a
substring (case-insensitive; `/pattern/c` is case-sensitive), using
[`regex-lite`](https://docs.rs/regex-lite) syntax: `path:/^engine\/src\/.*\.rs$/`,
`file:/^(init|main)\./`, `/_test\.lua$/` (any field), `-/\.md$/`. Wrap a value in
double quotes to keep it literal (`path:"/usr/lib/"`). An invalid pattern makes
the whole query match nothing, and the drawer marks it `⚠ invalid regex`.

### 3.8 `config.groups` (`GroupRule[]`) & `config.provider` (`ProviderMeta`)

Ordered color rules evaluated first-match-wins ahead of `theme.group_colors`:

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `query` | `string` | `""` | Query DSL rule matched against nodes. |
| `color` | `string` | `"#7aa2f7"` | Hex color applied to matching nodes. |
| `label` | `string \| null` | `null` | Optional display label in the drawer. |
| `enabled` | `boolean` | `true` | Whether this rule participates in coloring. |

`config.provider` describes host-side data construction for the drawer's
**Provider** tab (`{ active, available, options }`), where each entry in
`options` has `{ key, label, type = "bool" | "choice", value, choices? }`.

---

## 4. Live Inbound Commands (`EngineCommand`)

When `--commands <PATH>` is passed, `graph-engine` continuously reads
newline-delimited JSON objects tagged by `"cmd"`. Surviving nodes preserve
their current `(x, y)` coordinates, velocities, and pin states, while newly
added nodes spawn near their connected neighbors (or around the outer perimeter
if disconnected) and gently reheat physics for smooth morphing.

| `"cmd"` | Fields | Behavior |
| --- | --- | --- |
| `"set_active"` | `id?: string`, `center?: bool` | Marks `id` as active (or clears active if `null`), optionally centering camera. |
| `"focus_node"` | `id: string`, `center?: bool` | Selects `id` (defaults `center: true`) and optionally centers camera. |
| `"show_path"` | `from?: string`, `changes?: bool`, `to?: string`, `fit?: bool` | Shows the `P` path view from node `from` to node `to`, fitting the camera to the path (`fit` defaults `true`). Without `to` it waits for a hover/selection; a missing or unknown `from` clears the view. With `changes: true` it shows the `I` impact view instead: how the nearest changed node (`set_git_status`, or tagged `git:changed`) reaches `to`, against edge direction. The path is fitted once it is found, even if the graph loads later. |
| `"upsert_nodes"` | `nodes: NodeInput[]`, `reheat?: number` | Adds new nodes or updates metadata/group/label of existing nodes in place. |
| `"remove_nodes"` | `ids: string[]`, `reheat?: number` | Removes nodes and incident edges while preserving remaining layout. |
| `"upsert_edges"` | `edges: EdgeInput[]`, `reheat?: number` | Inserts or updates edges by node ID and reheats gently. |
| `"remove_edges"` | `edges: {source, target}[]`, `reheat?: number` | Removes edges and reheats gently. |
| `"replace_graph"` | `nodes`, `edges`, `initial_focus?`, `reheat?`, `fit?`, `temperature?` | Replaces topology while preserving positions of surviving IDs. `temperature` sets the simulation's temperature exactly, for restored layouts (see `layout`). |
| `"update_config"` | `config: object` | Deep-merges partial `GraphConfig` overrides live. |
| `"fit"` | — | Fits the camera to the graph, and keeps it fitted until the layout settles or the user moves the view. |
| `"set_diagnostics"` | `counts: { [id]: { errors, warnings } }` | Replaces per-node diagnostic counts (unlisted nodes are cleared); shown as badges and footer counts when `ui.show_diagnostics`. |
| `"set_git_status"` | `statuses: { [id]: { staged?, modified?, untracked?, conflict? } }` | Replaces per-node git working-tree flags (unlisted nodes are cleared); shown as badges and footer pills when `ui.show_git_status`. |
| `"quit"` | — | Emits `quit` and exits cleanly. |

Example live updates appended by a Neovim wrapper:

```json
{"cmd":"set_active","id":"lua/graph/engine.lua","center":false}
{"cmd":"upsert_nodes","nodes":[{"id":"lua/graph/new.lua","label":"new.lua","group":"lua"}]}
{"cmd":"upsert_edges","edges":[{"source":"lua/graph/init.lua","target":"lua/graph/new.lua"}]}
{"cmd":"update_config","config":{"ui":{"show_grid":false},"theme":{"accent":"#9ece6a"}}}
```

---

## 5. NDJSON Output Events (`EngineEvent`)

Each emitted event is serialized as a single JSON line (`\n`-terminated) and
tagged by `"event"`.

### 5.1 `node_action`

Emitted when the user activates a node (`Enter`, `v`, `s`, `t`, or left-click).

```json
{
    "event": "node_action",
    "action": "open",
    "id": "lua/graph/init.lua",
    "label": "init.lua",
    "metadata": {
        "path": "lua/graph/init.lua"
    }
}
```

Valid `action` values: `"open"`, `"vsplit"`, `"split"`, `"tab"`, `"select"`.
Unless `--keep-open` is set, activating a node also exits the engine cleanly.

### 5.1b `edge_action`

Emitted when the user activates a hovered edge (left click, or `Enter`/`v`/
`s`/`t` while hovering). `source`/`target` follow the edge direction when
known; hosts typically search `source` for references to `target` (and the
reverse, since mutual links merge into one edge).

```json
{
    "event": "edge_action",
    "action": "open",
    "source": "lua/graph/init.lua",
    "target": "lua/graph/session.lua",
    "kind": "import",
    "directed": true,
    "source_metadata": { "path": "/repo/lua/graph/init.lua" },
    "target_metadata": { "path": "/repo/lua/graph/session.lua" }
}
```

### 5.1c `path_action`

Emitted by `Q` while a `P` path is shown. `nodes` run from anchor to target;
`hops[i]` describes `nodes[i] -> nodes[i + 1]`: its edge `kind` and
`direction` (`"forward"` along a directed edge, `"backward"` against it, or
`"undirected"`). Hosts typically search each hop's referencing side (the next
node for backward hops) and list the results in order. Unless `--keep-open`
is set, the engine exits afterwards.

```json
{
    "event": "path_action",
    "nodes": [
        { "id": "lua/a.lua", "label": "a.lua", "metadata": { "path": "/repo/lua/a.lua" } },
        { "id": "lua/b.lua", "label": "b.lua", "metadata": { "path": "/repo/lua/b.lua" } }
    ],
    "hops": [{ "kind": "import", "direction": "forward" }]
}
```

### 5.1d `layout`

Emitted once the layout settles after moving, when a node is pinned, and just
before the engine exits, unless `ui.remember_layout` is off. Restore it by
giving the nodes `x`, `y`, and `pinned`, and passing `temperature` at the top
level of the input JSON or in `replace_graph`; the simulation then continues
from there instead of computing a new layout. Nodes without a position are
placed next to their neighbors.

```json
{
    "event": "layout",
    "positions": { "lua/a.lua": [12.5, -3.25], "lua/b.lua": [20.0, 4.1] },
    "pinned": ["lua/a.lua"],
    "temperature": 0.004
}
```

### 5.2 `save_config`

Emitted from the control drawer (`S` project scope, `W` global scope) so the
host plugin writes `.graph.nvim.json` or global config on disk.

```json
{
    "event": "save_config",
    "scope": "project",
    "config": {
        "filters": { "show_orphans": false },
        "groups": [],
        "physics": {},
        "ui": {}
    }
}
```

### 5.3 `switch_provider`

Emitted when the user picks another data provider inside the drawer's
**Provider** tab:

```json
{
    "event": "switch_provider",
    "provider": "symbols"
}
```

### 5.4 `provider_option`

Emitted when toggling a construction-time provider option (for example Obsidian
attachments or `symbols` workspace/current-file scope):

```json
{
    "event": "provider_option",
    "key": "include_attachments",
    "value": false
}
```

### 5.5 `quit`

Emitted when the user quits via `q` or `Esc` (outside search/help popups) or
via `{"cmd":"quit"}`.

```json
{
    "event": "quit"
}
```

---

## 6. Interactive Controls

### Mouse

| Input | Action |
| --- | --- |
| Left click (no drag) | Emit `"open"` `node_action` for node under cursor, or `edge_action` for a hovered edge |
| Hover (on edge) | Highlight the edge and its endpoints; footer shows `source → target · kind` (nodes take priority; off when zoomed far out with `lod`) |
| Left drag (on node) | Move node interactively and reheat local layout |
| Left drag (on canvas) | Pan viewport |
| Right click (on node) | Toggle pin on node |
| Scroll up / down | Zoom in / out anchored at cursor cell |

### Keyboard

| Key | Action |
| --- | --- |
| `h` / `j` / `k` / `l` or Arrow keys | Pan viewport (or navigate drawer items when drawer is focused) |
| `+` / `=` / `-` | Zoom in / out around viewport center |
| `f` / `0` | Fit entire graph into viewport |
| `Tab` / `Shift-Tab` | Cycle focus across nodes (or search matches in search mode) |
| `Enter` / `v` / `s` / `t` | Emit `open` / `vsplit` / `split` / `tab` for focused node |
| `/` | Enter fuzzy search mode (`Enter` open, `Esc` cancel) |
| `c` | Open / toggle the right-side control drawer |
| `1`..`5` or `[` / `]` | Switch drawer tabs (`Filters`, `Groups`, `Display`, `Forces`, `Provider`) |
| `e` / `#` / `d` / `J` / `K` | Edit rule/filter query, edit group swatch, delete, or reorder group rule in drawer |
| `S` / `W` | Emit `save_config` for project (`.graph.nvim.json`) or global config |
| `p` | Toggle pin on focused node |
| `L` | Cycle label visibility (`auto` -> `all` -> `focus`) |
| `g` | Toggle background dot grid |
| `r` / `R` | Reheat physics / re-scatter unpinned nodes |
| `?` | Toggle centered help overlay |
| `q` / `Esc` | Clear active search query, dismiss drawer/help, or quit engine |

---

## 7. Neovim `:terminal` Live Integration Pattern

Running `graph-engine` with `--keep-open`, `--output`, and `--commands` allows
a persistent Neovim split/floating drawer to reflect buffer switches and file
edits in real time without restarting the binary:

```lua
local input_path = vim.fn.tempname() .. ".json"
local output_path = vim.fn.tempname() .. ".ndjson"
local cmd_path = vim.fn.tempname() .. ".cmd.ndjson"
local config_path = vim.fn.tempname() .. ".cfg.json"

vim.fn.writefile({ vim.json.encode(graph_input) }, input_path)
vim.fn.writefile({ vim.json.encode(user_config) }, config_path)
vim.fn.writefile({}, cmd_path)

local cmd = {
    "graph-engine",
    "--input", input_path,
    "--config", config_path,
    "--output", output_path,
    "--commands", cmd_path,
    "--keep-open",
}

-- Push live updates whenever Neovim switches buffers or saves files:
local function send_command(tbl)
    vim.fn.writefile({ vim.json.encode(tbl) }, cmd_path, "a")
end
```
