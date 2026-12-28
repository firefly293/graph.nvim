# graph.nvim

[![CI](https://github.com/firefly293/graph.nvim/actions/workflows/ci.yml/badge.svg)](https://github.com/firefly293/graph.nvim/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/firefly293/graph.nvim)](https://github.com/firefly293/graph.nvim/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

See your project as a live, draggable graph, right inside Neovim. Like
Obsidian's graph view, but for code and notes, and in the terminal.

![A graph of this repository settling into shape beside the code. Hovering a file highlights its connections, dragging pulls the graph around, and clicking opens the file.](assets/hero.gif)

- **Explore:** hover to see what a file is connected to, drag things around,
  search with `/`, and click to open.
- **Ask questions:** [what do my changes affect?](#what-do-my-changes-affect)
  How are these two files connected? Who calls this function?
- **Stays current:** updates as you save, follows the file you're editing, and
  shows git status and diagnostics.
- **Works with what you have:** a dozen languages, Obsidian vaults, Treesitter
  symbols, LSP call graphs, or [your own data](#your-own-data).
- **Fast:** physics and drawing run in a separate Rust program, so your editor
  stays responsive. It handles graphs of tens of thousands of nodes and uses
  almost no CPU when nothing is moving.

## Install

Needs Neovim 0.10+ and a terminal with true color. With
[lazy.nvim](https://github.com/folke/lazy.nvim):

```lua
{
    "firefly293/graph.nvim",
    version = "*",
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
        "GraphInstall",
        "GraphBuild",
    },
    keys = {
        { "<leader>Gg", "<cmd>Graph<cr>", desc = "Graph" },
        { "<leader>Gs", "<cmd>GraphSidebar<cr>", desc = "Graph sidebar" },
        { "<leader>Gi", "<cmd>GraphImpact<cr>", desc = "Impact of changes" },
    },
    opts = {},
}
```

lazy.nvim also downloads the viewer (about 1 MB) that matches the plugin, and
checks it against the release's published checksum. With other plugin managers,
run `:GraphInstall` after installing or updating.

Then run `:Graph` in a project, or `:GraphDemo` to just play with one.
`:checkhealth graph` helps if something is off, and `:help graph` has the full
manual.

<details>
<summary>Compiling it yourself, and other systems</summary>

To compile the viewer instead of downloading it, install
[Rust](https://rustup.rs) and add this to the plugin spec:

```lua
build = "cargo build --release --manifest-path engine/Cargo.toml",
```

With Rust installed, this also happens by itself where there is no download for
your system, or when you follow `main` and its viewer has changed since the
last release. Downloads exist for Linux and macOS (x86-64 and ARM) and Windows
(x86-64). The plugin itself is tested on Linux and macOS.

To use a viewer from somewhere else, set `binary_path`.

</details>

## Commands

| Command | What it does |
| --- | --- |
| `:Graph [source]` | Open the graph in a floating window |
| `:GraphSidebar [source]` | Keep it open beside your code |
| `:GraphToggle [source]` | Open or close it |
| `:GraphImpact [file]` | How your uncommitted changes reach a file |
| `:GraphDiff [hops] [base]` | Only changed files and what's near them, e.g. `:GraphDiff 1 main` |
| `:GraphPath [from] {to}` | Shortest connection between two files in the open graph |
| `:GraphCalls [depth] [direction]` | Callers and callees of the function under the cursor |
| `:GraphPreset {name}` | Open a [saved view](#save-a-view) |
| `:GraphRefresh`, `:GraphDemo` | Rescan, show a demo |
| `:GraphInstall`, `:GraphBuild` | Download the viewer, or compile it |

## Controls

| Mouse | |
| --- | --- |
| Hover | Highlight connections |
| Click a file or link | Open it, or jump to the import, link, or call behind it |
| Drag | Move a node, or pan the background |
| Right click | Pin a node in place |
| Scroll | Zoom |

| Key | | Key | |
| --- | --- | --- | --- |
| `/` | Search | `P` | Path from here to what you hover |
| `Tab` | Next node | `I` | Impact of your changes |
| `Enter` `v` `s` `t` | Open here, vsplit, split, tab | `Q` | Send the path to quickfix |
| `h` `j` `k` `l` | Pan | `p` | Pin |
| `+` `-` `f` | Zoom in, out, fit | `L` `g` | Labels, background grid |
| `c` | Settings | `r` `R` | Loosen up, start layout over |
| `?` | Help | `q` | Close |

## What do my changes affect?

`:GraphImpact` shows how the nearest file you've changed reaches the one you're
looking at. Hover others to check them too.

![An impact path highlighted in the graph, from layout.lua through session.lua to graph.lua.](assets/impact.png)

Here `layout.lua` has changes, `session.lua` uses it, and `graph.lua` uses
that. If nothing you changed is imported along the way, it says so. Press `Q`
to walk through the chain in the quickfix list, one entry per link.

For a whole branch, `:GraphDiff 1 main` shows every file that differs from
`main` plus its neighbors, and `I` works there too.

It follows imports only, so it can't see effects through configuration or at
runtime.

## Settings and filters

Press `c` in the graph to filter, color, and tune it live.

![The settings drawer beside the graph, completing a filter as it is typed.](assets/drawer.png)

Filters complete as you type and work the same everywhere, including color
rules:

| Filter | Shows |
| --- | --- |
| `path:src/ -kind:test` | Files under `src/` that aren't tests |
| `has:changed`, `has:error` | Files with git changes or LSP errors |
| `degree:>8` | Hubs with more than 8 connections |
| `in:0` | Files nothing imports |
| `component:>1` | Everything outside the main cluster |
| `tag:work OR tag:urgent` | Notes with either tag |
| `/_spec\.ts$/` | Anything matching a regular expression |

All of them: `:help graph-config`.

### Save a view

`S` in the settings saves them for the project in `.graph.nvim.json`, and `W`
for every project. Add named views under `presets` and open them with
`:GraphPreset`:

```json
{
    "filters": { "query": "-kind:test" },
    "groups": [{ "query": "path:api/", "color": "#89b4fa", "enabled": true }],
    "presets": {
        "hubs": { "filters": { "query": "degree:>8" } }
    }
}
```

There are ready-made ones for
[code](examples/project.graph.nvim.json),
[Obsidian](examples/obsidian.graph.nvim.json), and
[symbols](examples/symbols.graph.nvim.json), plus a
[JSON schema](examples/graph.nvim.schema.json) for completion.

A graph also reopens in the shape you left it, pins included. That's stored
with Neovim's state, not in your project.

## What it can graph

Neovim picks between `project` and `obsidian` by itself. For another one, name
it (`:Graph symbols`) or switch in the settings.

| Source | Shows |
| --- | --- |
| `project` | Imports between files: Rust, Lua, JavaScript/TypeScript, Python, Go, C/C++, Java, Kotlin, C#, Ruby, Elixir, Zig, and Markdown links |
| `obsidian` | Notes, links, tags, and attachments. Uses the vault's own graph settings, and clicking an unwritten note creates it |
| `symbols` | Functions, classes, and types inside files, and calls between them |
| `diff` | Changed files and their neighbors (`:GraphDiff`) |
| `lsp` | Calls around one function, from your language server (`:GraphCalls`) |

### Your own data

A source is a function that returns nodes and links:

```lua
require("graph").register_provider("team", {
    name = "team",
    scan = function()
        return {
            nodes = { { id = "ana" }, { id = "ben" }, { id = "cam" } },
            edges = {
                { source = "ana", target = "ben" },
                { source = "ben", target = "cam" },
            },
        }
    end,
})
-- :Graph team
```

See the [full example](examples/custom_provider.lua) and
[every field](docs/protocol.md).

## Configuration

Everything has a default. These are the ones people change most:

```lua
require("graph").setup({
    window = {
        mode = "float", -- "float", "vsplit", "split", or "tab"
        vsplit = { width = 0.38, side = "right" },
    },
    git = {
        size_by_churn = false, -- bigger nodes for files that change often
    },
    project = {
        max_files = 1000, -- raise this for big repositories
    },
    symbols = {
        scope = "workspace", -- or "current_file"
    },
    engine = {
        filters = { show_orphans = true, query = "" },
        groups = {
            -- { query = "path:tests/", color = "#a6e3a1", enabled = true },
        },
        physics = { link_length = 9.0, repulsion = 120.0 },
        ui = {
            node_style = "disc", -- "disc", "solid", or "ring"
            show_arrows = false, -- which way imports point
            edge_flow = "off", -- animate links: "off", "focus", or "all"
            remember_layout = true,
        },
        theme = {}, -- colors follow your colorscheme; override any here
    },
})
```

The rest is in `:help graph-config`, and `docs/protocol.md` lists
[every `engine` option](docs/protocol.md).

## Development

```sh
cargo build --release --manifest-path engine/Cargo.toml
cargo test --manifest-path engine/Cargo.toml
nvim --headless -u NONE -l tests/run.lua
```

[AGENTS.md](AGENTS.md) explains how the pieces fit together, for people as much
as for coding agents. The images above are recorded from a real session with
[`record_demo.py`](.github/scripts/record_demo.py).

Bug reports and pull requests are welcome. For a bug, please include the output
of `:checkhealth graph`. Report security problems privately, as described in
[SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE)
