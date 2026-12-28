# Working on graph.nvim

A Neovim plugin (Lua, `lua/graph/`) that runs a terminal graph viewer (Rust,
`engine/`). The plugin scans the project and starts the engine in a terminal
buffer; from then on they exchange JSON lines through files.

## Crossing the engine/plugin boundary

Many changes touch both sides, and no tool follows the link between them.
Match them up by message name:

| Direction | Rust (`engine/src/data.rs`) | Lua |
| --- | --- | --- |
| plugin → engine | `EngineCommand` | `M.send({ cmd = "..." })` |
| engine → plugin | `EngineEvent` | `handle_engine_event` in `session.lua` |

Names are snake_case in JSON: `EngineEvent::PathAction` is `"path_action"`.
Document messages in `docs/protocol.md`.

## Finding code

With [codegraph](https://github.com/colbymchenry/codegraph) installed, run
`codegraph init --local-only` once.

- Start with `codegraph_explore` (MCP) or `codegraph explore`: it returns the
  source, callers, and covering tests in one call.
- Run `codegraph impact <symbol>` before changing something widely used.
- Run `codegraph sync` if results look out of date.

Its blind spots:

- The engine/plugin boundary above. `impact` on a Rust function that emits an
  event does not list the Lua code receiving it.
- `codegraph affected` misses Rust tests, which live inside the source files.
  Run the whole suite instead; it takes seconds.
- Config keys, messages, and docs. Use text search.

## Checks

CI runs all of these. Rust tests run on Linux, macOS, and Windows; Lua tests on
Linux and macOS, with Neovim 0.10 and stable.

```sh
cargo fmt --manifest-path engine/Cargo.toml -- --check
cargo clippy --manifest-path engine/Cargo.toml --all-targets --locked -- -D warnings
cargo test --manifest-path engine/Cargo.toml --locked
cargo build --release --manifest-path engine/Cargo.toml --locked
nvim --headless -u NONE -l tests/run.lua
```

- The Lua tests use the release binary, so build it first.
- `.rs` and `.lua` files: at most 80 columns, no tabs.
- Only format Lua files you create with stylua; many existing ones differ, and
  reformatting them buries the real change.

## Things that have gone wrong before

- **Hostile projects:** `.graph.nvim.json` and file names come from whatever
  repository was cloned. They must never decide what is executed, become a
  command-line option, or reach `vim.fn.expand`, a shell, or a `vim.cmd`
  string (names may contain line breaks). Run git through `git.argv`, and
  check `paths.is_inside` before writing into a project: it may hold links.
- **Symlinked paths:** on macOS `/var` is `/private/var`, so compare real
  paths (`fs_realpath`) when matching buffers, roots, or git output.
- **Installing:** `build.lua` downloads the engine of the version in
  `engine/Cargo.toml`, or compiles it if `engine/src` differs from that tag.
  Release asset names must match `install.lua`.
- **Neovim 0.10:** use the wrappers in `window.start_terminal` and `lsp.lua`
  rather than newer APIs directly.
- **Random layouts:** Rust tests that depend on positions must set them.
- **Drawer rows:** the Display tab's row numbers, row count, and drawing order
  are separate lists that must agree.

## Adding a setting

Update the default (`UiConfig` in `data.rs`, or `lua/graph/config.lua`), the
drawer if it is worth toggling there, `docs/protocol.md` for engine settings,
`examples/graph.nvim.schema.json`, and `README.md` or `doc/graph.txt`.

## Performance

Benchmarks run in CI only (`Bench`, `Bench Lua`, `Profile` workflows), where
base and head are measured on the same machine. Compare within a run, never
between runs. Rendering changes must keep the output identical unless the look
is meant to change; `fast_raster_matches_canvas_path` checks this.

## Commits and releases

Use conventional commits (`feat:`, `fix:`, `perf:`, `ci:`, `docs:`, ...).
Releases are made by the `Release` workflow, which bumps the version itself:
don't edit it by hand.
