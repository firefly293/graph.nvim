# `graph.nvim`

An interactive, force-directed terminal graph viewer for Neovim inspired by
Obsidian's graph view — powered by a standalone Rust physics and Braille canvas
engine ([`graph-engine`](engine/Cargo.toml)) and wrapped in an extensible Lua
plugin.

## Features

- **Force-directed Braille canvas:** Smooth physics simulation (repulsion,
  weighted springs, gravity, annealing) rendered at 60 FPS using Unicode Braille
  sub-cell dots.
- **Interactive mouse & keyboard controls:** Drag nodes to reheat local layout,
  pan/zoom centered on your cursor, hover to highlight neighbors, fuzzy search
  with `/`, pin nodes with `p` or right-click, and open files in place, splits,
  or tabs.
- **Live updates without restarting:** In persistent split/sidebar mode
  (`:GraphSidebar`), switching buffers (`BufEnter`), saving files
  (`BufWritePost`), and changing colorschemes (`ColorScheme`) smoothly update
  active focus, node/edge topology, and theme colors in place.
- **Multi-language code scanner:** Extracts links across Rust, Lua, JS/TS,
  Python, C/C++, Markdown, and Go while respecting `.gitignore`.
- **Extensible provider architecture:** Register custom providers (Obsidian
  vaults, buffer graphs, LSP call graphs) via `require("graph").register_provider`.
- **Externally configurable:** Every color, blend factor, physics constant,
  camera setting, and UI chrome option can be overridden in `setup()`.

---

## Installation (`lazy.nvim`)

Requires **Neovim >= 0.10** and **Rust/Cargo** to build `graph-engine`:

```lua
{
    "your-username/graph.nvim",
    build = "cargo build --release --manifest-path engine/Cargo.toml",
    cmd = {
        "Graph",
        "GraphToggle",
        "GraphSidebar",
        "GraphRefresh",
        "GraphDemo",
        "GraphBuild",
    },
    opts = {},
}
```

You can also build or rebuild the Rust binary anytime from inside Neovim with
`:GraphBuild`, and check setup diagnostics with `:checkhealth graph`.

---

## Commands

| Command | Description |
| --- | --- |
| `:Graph [provider]` | Open the graph in a floating modal (closes when opening a file). |
| `:GraphSidebar [provider]` | Open a persistent, live-updating vertical split sidebar. |
| `:GraphToggle [provider]` | Toggle the graph window open or closed. |
| `:GraphRefresh` | Re-scan the workspace and update the active live graph. |
| `:GraphDemo` | Launch the built-in multi-cluster demo graph (4 components + orphans). |
| `:GraphBuild` | Build `graph-engine` in release mode via Cargo. |

---

## Controls

### Mouse

| Input | Action |
| --- | --- |
| Left click (no drag) | Open clicked node |
| Left drag (on node) | Move node and reheat local layout |
| Left drag (on background) | Pan viewport |
| Right click (on node) | Pin / unpin node |
| Scroll wheel | Zoom anchored at cursor |

### Keyboard

| Key | Action |
| --- | --- |
| `h j k l` / Arrows | Pan viewport |
| `+` / `=` / `-` | Zoom in / out |
| `f` / `0` | Fit graph to viewport |
| `Tab` / `Shift-Tab` | Cycle focus by degree (or search matches) |
| `Enter` / `v` / `s` / `t` | Open / vsplit / split / tab |
| `/` | Fuzzy search (`Enter` open, `Esc` cancel) |
| `p` | Pin / unpin focused node |
| `L` | Cycle label mode (`auto` -> `all` -> `focus`) |
| `g` | Toggle background dot grid |
| `r` / `R` | Reheat physics / re-scatter unpinned nodes |
| `?` | Toggle help overlay |
| `q` / `Esc` | Clear search, close help, or quit |

---

## Configuration

All options have defaults and can be partially overridden in `setup(opts)`. See
[docs/protocol.md](docs/protocol.md) for the complete list of `engine` fields.

```lua
require("graph").setup({
    provider = "project",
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
        },
    },
    live = {
        enabled = true,
        follow_buffer = true,
        center_on_buf_enter = false,
        rescan_on_save = true,
        debounce_ms = 250,
        sync_colorscheme = true,
    },
    engine = {
        physics = {
            link_length = 9.0,
            repulsion = 120.0,
        },
        ui = {
            node_style = "solid", -- "solid" | "ring"
            label_position = "below", -- "below" | "right"
            show_grid = true,
        },
        theme = {
            -- Optional hex overrides layered over active Neovim colorscheme
            -- accent = "#7aa2f7",
        },
    },
})
```

---

## Extending with Custom Providers

Register any data source that outputs `{ nodes = ..., edges = ... }`:

```lua
require("graph").register_provider("obsidian", {
    name = "obsidian",
    detect = function(root)
        return vim.fn.isdirectory(root .. "/.obsidian") == 1
    end,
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
cargo test --manifest-path engine/Cargo.toml
cargo clippy --manifest-path engine/Cargo.toml --all-targets -- -D warnings
```
