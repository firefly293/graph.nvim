# `graph.nvim`

[![CI](https://github.com/firefly293/graph.nvim/actions/workflows/ci.yml/badge.svg)](https://github.com/firefly293/graph.nvim/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

An interactive, force-directed terminal graph viewer for Neovim inspired by
Obsidian's graph view — powered by a standalone Rust physics and Braille canvas
engine ([`graph-engine`](engine/Cargo.toml)) and wrapped in an extensible Lua
plugin.

## Features

- **Force-directed Braille canvas at scale:** Smooth physics (Barnes-Hut
  quadtree repulsion above 128 nodes, weighted springs, gravity, annealing)
  rendered at 60 FPS using Unicode Braille dots with priority-based label
  de-collision.
- **Interactive mouse & keyboard controls:** Drag nodes to reheat local layout,
  pan/zoom centered on your cursor, hover to highlight neighbors, fuzzy search
  with `/`, pin nodes with `p` or right-click, and open files in place, splits,
  or tabs. Hover an edge and click it (or `Enter`/`v`/`s`/`t`) to jump to the
  import, `[[wikilink]]`, or call site behind it — several references open a
  picker and fill the quickfix list.
- **Clean two-layer architecture:** Lua **providers** construct nodes and edges
  from any source (`project`, `obsidian`, `symbols`, or custom), while the Rust
  TUI handles physics, rendering, non-destructive query filtering, color-code
  groups, local BFS depth, and live controls.
- **Obsidian vaults & `.obsidian/graph.json` import:** Auto-detects
  `.obsidian/`, parses YAML frontmatter tags/aliases, `#tags`, `[[wikilinks]]`,
  `![[embeds]]`, attachments, and unresolved notes — and lets you filter by tag
  or create missing notes directly from the graph.
- **Granular sub-file `symbols` provider:** Uses Treesitter (with multi-language
  regex fallback) to graph `file -> struct/class/function/method` hierarchies and
  call edges, jumping straight to exact line and column.
- **In-TUI control drawer (`c`) & per-project persistence:** Configure filters,
  color groups, display toggles, physics sliders, and provider options inside the
  UI, then save to `.graph.nvim.json` (`S`) or global config (`W`) with named
  presets (`:GraphPreset`). Query editing autocompletes fields and graph values
  (`Tab` or click fills, `↑`/`↓` pick), with readline-style cursor editing and shows a live match count.
- **Non-blocking async scans & incremental live updates:** Persistent mode
  (`:GraphSidebar`) launches immediately via async mtime-cached workspace scans,
  syncs active focus on `BufEnter`, streams minimal node/edge diffs on
  `BufWritePost`, and adapts theme colors live on `ColorScheme`.

---

## Installation (`lazy.nvim`)

Requires **Neovim >= 0.10** and **Rust/Cargo** to build `graph-engine`:

```lua
{
    "firefly293/graph.nvim",
    build = "cargo build --release --manifest-path engine/Cargo.toml",
    cmd = {
        "Graph",
        "GraphToggle",
        "GraphSidebar",
        "GraphCalls",
        "GraphDiff",
        "GraphPath",
        "GraphImpact",
        "GraphRefresh",
        "GraphPreset",
        "GraphDemo",
        "GraphBuild",
    },
    opts = {},
}
```

You can also build or rebuild the Rust binary anytime from inside Neovim with
`:GraphBuild`, check setup diagnostics with `:checkhealth graph`, and read the
full Neovim manual via `:help graph`.

---

## Commands

| Command                    | Description                                                                     |
| -------------------------- | ------------------------------------------------------------------------------- |
| `:Graph [provider]`        | Open the graph in a floating modal (closes when opening a file).                |
| `:GraphSidebar [provider]` | Open a persistent, live-updating vertical split sidebar.                        |
| `:GraphToggle [provider]`  | Toggle the graph window open or closed.                                         |
| `:GraphCalls [depth] [dir]` | LSP call graph from the function under the cursor (`dir`: `both`/`incoming`/`outgoing`). |
| `:GraphDiff [depth] [base]` | Blast-radius graph of git-changed files plus their N-hop import neighbors (`base`: optional git ref). |
| `:GraphPath [from] {to}`   | Show the shortest path from the current file (or `from`) to `to` in the open graph; no args clears. Also `require("graph").path(to, { from, fit })`. |
| `:GraphImpact [file]`      | Show how your git changes reach `file` (default: the current one), opening a sidebar if needed. Also `require("graph").impact(file, { fit })`. |
| `:GraphRefresh`            | Re-scan the workspace and update the active live graph.                         |
| `:GraphPreset <name>`      | Launch the graph using a named preset from `.graph.nvim.json` or global config. |
| `:GraphDemo`               | Launch the built-in multi-cluster demo graph (4 components + orphans).          |
| `:GraphBuild`              | Build `graph-engine` in release mode via Cargo.                                 |

---

## Built-In Providers

- **`project`**: Multi-language code graph (Rust, Lua, JS/TS, Python, C/C++,
  Markdown, Go, Java, Kotlin, Zig, Elixir, C#, Ruby) classifying nodes as
  `source`, `test`, `doc`, or `config` with directed `import` edges.
- **`diff`** (`:GraphDiff`): Git working-tree / ref blast-radius subgraph —
  changed files plus all nodes within `git.diff_depth` import hops (tagged
  `git:changed`, with configurable hop depth in the drawer's Source tab).
- **`obsidian`**: Auto-detected whenever `.obsidian/` exists. Imports
  `.obsidian/graph.json` (`colorGroups`, `showOrphans`, `showAttachments`,
  `showTags`, `hideUnresolved`, `search`), links notes/attachments/tags/unresolved
  notes, filters on `#tag` click, and creates/opens missing notes on unresolved
  activation.
- **`symbols`**: Treesitter + regex symbol extractor for `workspace` or
  `current_file` scope (`struct`, `class`, `function`, `method` nodes, `contains`
  and `calls` edges, and exact `{ line, col }` navigation).
- **`lsp`** (`:GraphCalls`): language-server call graph around the function
  under the cursor — incoming/outgoing calls to a configurable depth, with
  exact call sites (see [LSP Integration](#lsp-integration)).

---

## Controls

### Mouse

| Input                     | Action                            |
| ------------------------- | --------------------------------- |
| Left click (no drag)      | Open clicked node                 |
| Hover / click an edge     | Highlight link / jump to where it's referenced |
| Left drag (on node)       | Move node and reheat local layout |
| Left drag (on background) | Pan viewport                      |
| Right click (on node)     | Pin / unpin node                  |
| Scroll wheel              | Zoom anchored at cursor           |

### Keyboard

| Key                       | Action                                                          |
| ------------------------- | --------------------------------------------------------------- |
| `h j k l` / Arrows        | Pan viewport                                                    |
| `+` / `=` / `-`           | Zoom in / out                                                   |
| `f` / `0`                 | Fit graph to viewport                                           |
| `Tab` / `Shift-Tab`       | Cycle focus by degree (or search matches)                       |
| `Enter` / `v` / `s` / `t` | Open / vsplit / split / tab                                     |
| `/`                       | Fuzzy search (`Enter` open, `Esc` cancel)                       |
| `c`                       | Toggle right-side control drawer (`1`-`5`, `[`/`]` switch tabs) |
| `S` / `W`                 | Save drawer settings to `.graph.nvim.json` / global config      |
| `p`                       | Pin / unpin focused node                                        |
| `P`                       | Shortest path from the focused node to whatever you hover/select (`P`/`Esc` clear) |
| `I`                       | Impact: how the nearest git-changed file reaches the focused node, then whatever you hover/select (`I`/`Esc` clear) |
| `Q`                       | Send the shown path to quickfix, one entry per hop (see below)  |
| `L`                       | Cycle label mode (`auto` -> `all` -> `focus`)                   |
| `g`                       | Toggle background dot grid                                      |
| `r` / `R`                 | Reheat physics / re-scatter unpinned nodes                      |
| `?`                       | Toggle help overlay                                             |
| `q` / `Esc`               | Clear search, close help, or quit                               |

---

## Configuration

All options have defaults and can be partially overridden in `setup(opts)`. See
[docs/protocol.md](docs/protocol.md) for the complete list of `engine` fields.

```lua
require("graph").setup({
    provider = "auto", -- "auto" | "project" | "obsidian" | "symbols"
    window = {
        mode = "float", -- "float" | "vsplit" | "split" | "tab"
        float = {
            width = 0.85,
            height = 0.85,
            border = "none", -- engine draws its own rounded frame
        },
        vsplit = {
            width = 0.38,
            side = "right",
            show_border = false, -- engine frame in the sidebar
        },
    },
    live = {
        enabled = true,
        follow_buffer = true,
        center_on_buf_enter = false,
        rescan_on_save = true,
        debounce_ms = 250,
        sync_colorscheme = true,
        async_scan = true,
        incremental_updates = true,
        diagnostics = true,
        git_status = true,
    },
    git = {
        diff_depth = 1, -- blast-radius hops for :GraphDiff (0-6)
        size_by_churn = false, -- scale project nodes by recent commit churn
        churn_commits = 200,
    },
    engine = {
        filters = {
            show_orphans = true,
            hidden_kinds = {}, -- e.g. { "attachment", "unresolved" }
            query = "", -- e.g. "path:src/ -tag:draft"
            local_graph = false,
            local_depth = 1,
        },
        groups = {
            -- { query = "tag:core", color = "#7aa2f7", enabled = true },
        },
        physics = {
            link_length = 9.0,
            repulsion = 120.0,
            barnes_hut_theta = 0.7,
            barnes_hut_threshold = 128,
        },
        ui = {
            node_style = "disc", -- "disc" | "solid" (classic orbs) | "ring"
            label_position = "below", -- "below" | "right"
            label_decollide = true,
            label_spacing = 1, -- blank rows around labels (0-4)
            label_density = 0.08, -- max canvas fraction covered by labels
            drag_smoothing = 0.55, -- 0 = instant cell-by-cell drag/pan
            arrow_position = "end", -- "end" | "middle" | "both"
            arrow_size = 1.0,
            edge_direction_colors = false, -- focused out/in edge colors
            edge_taper = false, -- dim source -> bright target
            edge_flow = "off", -- "off" | "focus" | "all" (animated)
            lod = true, -- zoomed out: dot nodes, faded edges, fewer labels
            show_grid = true,
            show_border = true, -- outer frame (toggle: drawer Display tab)
        },
        theme = {
            -- Optional hex overrides layered over active Neovim colorscheme.
            -- The canvas uses the graph window's own highlight (Normal /
            -- NormalFloat / 'winhighlight', incl. transparency) unless `bg`
            -- is set here.
            -- accent = "#7aa2f7",
        },
    },
})
```

---

## LSP Integration

graph.nvim uses Neovim's built-in LSP client with whatever servers you already
run — no extra setup:

- **`:GraphCalls [depth] [direction]`** (`lsp` provider): a call graph grown
  from the function under the cursor via `callHierarchy/*`, with exact call
  sites on edge click. Servers without call hierarchy (e.g. `lua_ls`) fall
  back to `textDocument/references` (callers only, enclosing functions found
  with Treesitter). Depth and direction are also in the drawer's Source tab.
- **Symbols graph**: `lsp_symbols` takes functions/classes/methods from the
  server for open buffers (Treesitter/regex elsewhere); `lsp_refs` answers
  `calls` edge clicks with the server's references inside the caller.
- **Diagnostics**: nodes with errors/warnings get a red/yellow badge and the
  footer shows counts, updating live on `DiagnosticChanged`. Filter or color
  by them with `has:error`, `has:warning`, or `has:diagnostics` (e.g. query
  `has:error` to see only broken files). Toggle badges with the
  drawer's Display → Diagnostics (`engine.ui.show_diagnostics`) or turn off
  collection with `live.diagnostics = false`.

```lua
require("graph").setup({
    lsp = { direction = "both", depth = 2, max_nodes = 200 },
    symbols = { lsp_symbols = true, lsp_refs = true },
})
```

## Git Overlays & Diff Blast Radius

- **Live status badges**: modified, staged, untracked, and conflicted files get
  a top-left git badge and footer pill (updating on `BufWritePost` and
  `FocusGained`), styled from `GitSigns*` / `Diff*` highlight groups or
  `engine.theme.git_{modified,staged,untracked,conflict}`. Toggle badges with
  Display → Git status (`engine.ui.show_git_status`) or disable collection via
  `live.git_status = false`.
- **Git query predicates**: filter or color nodes with `has:changed` (`dirty`,
  `git`), `has:modified`, `has:staged`, `has:untracked`, or `has:conflict`
  (e.g. `has:changed OR degree:>6`).
- **`:GraphDiff [depth] [base]`** (`diff` provider): isolates changed files and
  their `depth`-hop import neighborhood (`base` optionally diffs against a git
  ref like `main` or `HEAD~1`).
- **Churn sizing**: enable `git.size_by_churn = true` (or toggle *Size by git
  churn* in the drawer's Source tab) to size project nodes by recent commit
  frequency across `git.churn_commits` commits.

## Edge Navigation

Hovering an edge highlights it, its endpoints, and shows `source → target ·
kind` in the footer. Activating it finds where the source references the
target — searched live (including unsaved buffers), in both directions for
mutual links:

- `project`: import/`require`/`use`/`#include` lines resolving to the target
- `obsidian`: `[[wikilinks]]`, embeds, markdown links, `#tag` mentions
- `symbols`: the definition (`contains`) or call sites in the caller (`calls`)
- custom providers: implement `find_references(ctx)` (see `graph.refs`), or
  get a plain-text search for the target's name

One reference jumps straight there. Several fill the quickfix list and open a
`vim.ui.select` picker; set `edge_action = { multiple = "quickfix" }` (open the
first, step with `:cnext`) or `"first"` to skip the picker.

### Impact of changes

`I` in the graph, or `:GraphImpact [file]`, answers "do my changes affect this
file, and how?" It shows the shortest chain from the nearest changed file to
the target, following imports backwards: a change affects the files that
import it. Before you pick a target, every changed file is highlighted.

```
⤳ app.rs ← lib.rs ← main.rs · 2 hops
```

Here `app.rs` changed, `lib.rs` imports it, and `main.rs` imports that. If
nothing you changed affects the target, it says so. Changed files are those
`git status` reports, plus files that differ from the base in
`:GraphDiff 1 main`. `Q` sends the chain to quickfix.

### Paths to quickfix

With a path shown (`P`), `Q` turns it into a walkable trail: one quickfix
entry per hop at the line where each node references the next (backward hops
look in the next node's file), then the target. The quickfix window opens and
the first reference is jumped to; `:cnext` steps along the chain.

```lua
path_quickfix = {
    references = "first", -- or "all": every reference per hop
    open = true, -- open the quickfix window
},
```

Hops without a reference fall back to the hop's node (its file, or its line
for symbols).

## Remembered Layouts

Graphs reopen in the shape you left them, including pinned nodes. Layouts are
saved per project and provider under `stdpath("state")`, never in your repo,
once the graph settles or when you leave it. New files appear next to their
neighbors; if less than half the graph is known, it is laid out afresh, and
`R` starts over any time.

Turn it off in the drawer (Display → Remember layout) or with:

```lua
engine = { ui = { remember_layout = false } }
```

Call graphs (`:GraphCalls`) and single-file symbol graphs are not remembered.

## Per-Project Config & Presets (`.graph.nvim.json`)

Press `S` inside the drawer (`c`) to save the active view into
`<root>/.graph.nvim.json`, or `W` to save global defaults at
`stdpath("config") .. "/graph.nvim.json"`. Named views under `presets` can be
opened directly via `:GraphPreset <name>`:

```json
{
    "provider": "symbols",
    "filters": {
        "show_orphans": false,
        "query": "-kind:test"
    },
    "groups": [
        {
            "query": "kind:struct OR kind:class",
            "color": "#7aa2f7",
            "enabled": true
        }
    ],
    "presets": {
        "focus": {
            "filters": { "local_graph": true, "local_depth": 2 }
        }
    }
}
```

Ready-to-copy templates live in [`examples/`](examples):

- [examples/project.graph.nvim.json](examples/project.graph.nvim.json) — code project config with `source`/`test`/`doc`/`config` color rules and presets
- [examples/obsidian.graph.nvim.json](examples/obsidian.graph.nvim.json) — Obsidian vault config with `moc`/`daily`/`attachment`/`unresolved` groups and presets
- [examples/symbols.graph.nvim.json](examples/symbols.graph.nvim.json) — sub-file `symbols` config (`file`/`struct`/`function`/`method`)
- [examples/graph.nvim.schema.json](examples/graph.nvim.schema.json) — JSON Schema for autocompletion and validation (`"$schema"`)
- [examples/custom_provider.lua](examples/custom_provider.lua) — complete custom `buffers` `GraphProvider` with runtime options

---

## Extending with Custom Providers

Register any data source that outputs `{ nodes = ..., edges = ... }`:

```lua
require("graph").register_provider("buffers", {
    name = "buffers",
    scan = function(ctx)
        -- Return { nodes = {...}, edges = {...}, initial_focus = "..." }
        return { nodes = {}, edges = {} }
    end,
})
```

---

## Development & Tests

```bash
# Run headless Neovim plugin tests
nvim --headless -u NONE -l tests/run.lua

# Run Rust engine tests & Clippy
cargo test --manifest-path engine/Cargo.toml --locked
cargo clippy --manifest-path engine/Cargo.toml --all-targets --locked -- -D warnings
```

### Benchmarks

Engine scalability benchmarks (`engine/benches/engine.rs`) cover physics,
layout settling, rendering, live updates, search, and filtering on synthetic
1k–50k node graphs (sparse, clustered, hub, and chain topologies). They run in
CI via the [Bench workflow](.github/workflows/bench.yml): weekly, on PRs that
touch the engine (base vs. head on the same runner, regressions over 20% flagged
as warnings), or on demand:

```bash
gh workflow run bench.yml -f filter='physics_step|render_frame' -f compare_ref=v0.2.1
```

Results appear in the run summary; raw Criterion data is uploaded as an artifact.

---

## License

[MIT](LICENSE) © 2026 firefly293
