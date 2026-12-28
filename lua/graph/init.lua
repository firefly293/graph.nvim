--- Public Lua API for graph.nvim.

local binary = require("graph.binary")
local config = require("graph.config")
local providers = require("graph.providers")
local session = require("graph.session")

local M = {}

--- Configures graph.nvim with user options.
---@param opts? table
---@return GraphConfig
function M.setup(opts)
    return config.setup(opts)
end

--- Opens the graph viewer using the configured or overridden options.
---@param opts? table
---@return GraphSession|nil
function M.open(opts)
    return session.start(opts)
end

--- Toggles the graph viewer open or closed.
---@param opts? table
function M.toggle(opts)
    if session.is_open() then
        session.stop()
    else
        session.start(opts)
    end
end

--- Closes any active graph viewer session.
function M.close()
    session.stop()
end

--- Opens a persistent, live-updating vertical split graph sidebar.
---@param opts? table
---@return GraphSession|nil
function M.sidebar(opts)
    local merged = vim.tbl_deep_extend("force", {
        mode = "vsplit",
        keep_open = true,
    }, opts or {})
    return session.start(merged)
end

--- Opens an LSP call-hierarchy graph rooted at the symbol under the cursor.
---@param opts? table `depth`, `direction`, plus any `open()` options.
---@return GraphSession|nil
function M.calls(opts)
    opts = opts or {}
    if not require("graph.providers.lsp").strategy(0) then
        vim.notify(
            "graph.nvim: :GraphCalls needs a language server with call "
                .. "hierarchy or references attached to this buffer",
            vim.log.levels.WARN
        )
        return nil
    end
    local lsp_cfg = {
        depth = opts.depth,
        direction = opts.direction,
    }
    local merged = vim.tbl_deep_extend("force", {
        provider = "lsp",
        config = { lsp = lsp_cfg },
    }, opts)
    merged.depth, merged.direction = nil, nil
    return session.start(merged)
end

--- Opens the git diff blast-radius graph around changed files.
---@param opts? table `depth` (0..6), `base` (git ref), plus `open()` options.
---@return GraphSession|nil
function M.diff(opts)
    opts = opts or {}
    local git_cfg = {
        diff_depth = opts.depth,
        base = opts.base,
    }
    local merged = vim.tbl_deep_extend("force", {
        provider = "diff",
        config = { git = git_cfg },
    }, opts)
    merged.depth, merged.base = nil, nil
    return session.start(merged)
end

--- Opens the built-in multi-cluster demo graph in a floating window.
---@param opts? table
---@return GraphSession|nil
function M.demo(opts)
    local merged = vim.tbl_deep_extend("force", {
        demo = true,
        mode = "float",
    }, opts or {})
    return session.start(merged)
end

--- Forces an immediate live project re-scan on the active session.
---@return boolean
function M.refresh()
    return session.refresh()
end

--- Sends a raw `EngineCommand` table to the active live session.
---@param cmd_tbl table
---@return boolean
function M.send(cmd_tbl)
    return session.send(cmd_tbl)
end

--- Shows the shortest path to `to` (a file path or node ID) in the open
--- graph, from `opts.from` or the current buffer; `nil` clears it.
---@param to string|nil
---@param opts? GraphShowPathOpts
---@return boolean
function M.path(to, opts)
    return session.show_path(to, opts)
end

--- Shows how the nearest git-changed file reaches `to` (a file path or node
--- ID, default the current file), opening a graph sidebar if none is open.
---@param to? string
---@param opts? { fit?: boolean }
---@return boolean
function M.impact(to, opts)
    return session.show_impact(to, opts)
end

--- Opens the graph using a named preset from `.graph.nvim.json`.
---@param name string
---@param opts? table
---@return GraphSession|nil
function M.preset(name, opts)
    local merged = vim.tbl_deep_extend("force", {
        preset = name,
    }, opts or {})
    return session.start(merged)
end

--- Builds `graph-engine` in release mode via Cargo.
---@param opts? table
function M.build(opts)
    binary.build(opts)
end

--- Registers a custom graph provider (e.g. Obsidian vault or LSP call graph).
---@param name string
---@param provider GraphProvider
function M.register_provider(name, provider)
    providers.register(name, provider)
end

return M
