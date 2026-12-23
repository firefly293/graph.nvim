--- Configuration schema, defaults, and merging helpers for graph.nvim.

local M = {}

---@class GraphFloatConfig
---@field width number Fractional (<1) or column width of the float window.
---@field height number Fractional (<1) or row height of the float window.
---@field border string|table Window border ("none" avoids double border).

---@class GraphSplitConfig
---@field width? number Fractional (<1) or column width for vertical splits.
---@field height? number Fractional (<1) or row height for horizontal splits.
---@field side string Placement side ("left"|"right" or "top"|"bottom").
---@field show_border? boolean Engine frame border in this layout (overrides
---`engine.ui.show_border`; default `false` so splits sit flush).

---@class GraphWindowConfig
---@field mode string Default window mode ("float"|"vsplit"|"split"|"tab").
---@field enable_mouse_hover boolean Enable mousemoveevent in graph window.
---@field float GraphFloatConfig Floating window options.
---@field vsplit GraphSplitConfig Vertical split options.
---@field split GraphSplitConfig Horizontal split options.

---@class GraphLiveConfig
---@field enabled boolean Enable live --commands channel when persistent.
---@field follow_buffer boolean Send set_active on BufEnter inside root.
---@field center_on_buf_enter boolean Pan camera when following buffer focus.
---@field rescan_on_save boolean Re-scan project on save when persistent.
---@field debounce_ms integer Debounce delay for BufWritePost rescans.
---@field sync_colorscheme boolean Extract colors from active colorscheme.
---@field async_scan boolean Run workspace scans asynchronously off-thread.
---@field incremental_updates boolean Emit node/edge diffs on live rescans.
---@field diagnostics boolean Send diagnostic counts for node badges.
---@field git_status boolean Send git working-tree status for node badges.

---@class GraphGitConfig
---@field diff_depth integer Hops around changed files in `:GraphDiff` (0..6).
---@field base? string Optional git ref to diff against in `:GraphDiff`.
---@field size_by_churn boolean Scale node size by recent git commit churn.
---@field churn_commits integer Number of recent commits inspected for churn.

---@class GraphProjectConfig
---@field max_files integer Maximum files included in a project scan.
---@field max_read_bytes integer Bytes read per file when extracting links.
---@field use_git boolean Prefer git ls-files when inside a git repo.
---@field ignore_dirs string[] Directory names skipped during fallback scan.
---@field extensions string[] File extensions included in the code graph.

---@class GraphEdgeActionConfig
---@field multiple string With several references: "picker" (also fills
---quickfix), "quickfix" (fill quickfix, open first), or "first".

---@class GraphPathQuickfixConfig
---@field references string References per hop: "first" or "all".
---@field open boolean Open the quickfix window after filling it.

---@class GraphConfig
---@field binary_path? string Explicit path to the graph-engine executable.
---@field provider string Default provider name, or `"auto"` to auto-detect.
---@field window GraphWindowConfig Window layout configuration.
---@field live GraphLiveConfig Live update and colorscheme sync behavior.
---@field git GraphGitConfig Git diff blast-radius and churn sizing options.
---@field project GraphProjectConfig Built-in code project scanner options.
---@field edge_action GraphEdgeActionConfig Edge click navigation behavior.
---@field path_quickfix GraphPathQuickfixConfig `Q` path-to-quickfix behavior.
---@field lsp table Call-hierarchy graph (`:GraphCalls`) settings.
---@field engine table Pass-through config merged for graph-engine --config.

---@type GraphConfig
M.defaults = {
    binary_path = nil,
    provider = "auto",
    window = {
        mode = "float",
        enable_mouse_hover = true,
        float = {
            width = 0.85,
            height = 0.85,
            border = "none",
        },
        vsplit = {
            width = 0.38,
            side = "right",
            show_border = false,
        },
        split = {
            height = 0.40,
            side = "bottom",
            show_border = false,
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
        diff_depth = 1,
        base = nil,
        size_by_churn = false,
        churn_commits = 200,
    },
    edge_action = {
        multiple = "picker",
    },
    path_quickfix = {
        references = "first", -- "first" | "all"
        open = true,
    },
    lsp = {
        direction = "both", -- "both" | "incoming" | "outgoing"
        depth = 2,
        max_nodes = 200,
        timeout_ms = 4000,
    },
    project = {
        max_files = 1000,
        max_read_bytes = 65536,
        use_git = true,
        ignore_dirs = {
            ".git",
            "node_modules",
            "target",
            "dist",
            "build",
            ".venv",
            "__pycache__",
            ".next",
        },
        extensions = {
            "rs",
            "lua",
            "py",
            "js",
            "jsx",
            "ts",
            "tsx",
            "mjs",
            "cjs",
            "go",
            "c",
            "h",
            "cpp",
            "hpp",
            "cc",
            "java",
            "kt",
            "kts",
            "zig",
            "ex",
            "exs",
            "cs",
            "rb",
            "md",
            "toml",
            "json",
        },
    },
    obsidian = {
        include_attachments = true,
        include_tags = true,
        include_unresolved = true,
        import_obsidian_config = true,
    },
    symbols = {
        scope = "workspace",
        max_files = 120,
        lsp_symbols = true, -- language-server symbols for open buffers
        lsp_refs = true, -- language-server call sites on edge click
    },
    engine = {
        physics = {},
        camera = {},
        ui = {},
        theme = {},
        filters = {},
        groups = {},
    },
}

---@type GraphConfig|nil
local current = nil

--- Configures graph.nvim by deep-merging `opts` over `M.defaults`.
---@param opts? table User configuration overrides.
---@return GraphConfig
function M.setup(opts)
    local base = vim.deepcopy(M.defaults)
    if opts ~= nil then
        current = vim.tbl_deep_extend("force", base, opts)
    else
        current = base
    end
    return current
end

--- Returns the active plugin configuration, initializing defaults if needed.
---@return GraphConfig
function M.get()
    if current == nil then
        return M.setup(nil)
    end
    return current
end

--- Returns a fresh merged copy of the active config and `overrides` without
--- mutating stored state.
---@param overrides? table Temporary per-call overrides.
---@return GraphConfig
function M.merge(overrides)
    local base = vim.deepcopy(M.get())
    if overrides ~= nil then
        return vim.tbl_deep_extend("force", base, overrides)
    end
    return base
end

return M
