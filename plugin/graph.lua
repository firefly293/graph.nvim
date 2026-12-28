--- Neovim user command registration for graph.nvim.

if vim.g.loaded_graph_nvim then
    return
end
vim.g.loaded_graph_nvim = 1

--- Completes registered graph provider names for user commands.
---@param lead string
---@return string[]
local function complete_providers(lead)
    local names = require("graph.providers").list()
    return vim.tbl_filter(function(name)
        return name:sub(1, #lead) == lead
    end, names)
end

--- Completes named presets defined in project/global configs.
---@param lead string
---@return string[]
local function complete_presets(lead)
    local root = require("graph.providers.project").find_root()
    local names = require("graph.project_config").list_presets(root)
    return vim.tbl_filter(function(name)
        return name:sub(1, #lead) == lead
    end, names)
end

vim.api.nvim_create_user_command("Graph", function(opts)
    local provider = opts.args ~= "" and opts.args or nil
    require("graph").open({ provider = provider })
end, {
    nargs = "?",
    complete = complete_providers,
    desc = "Open interactive project graph",
})

vim.api.nvim_create_user_command("GraphToggle", function(opts)
    local provider = opts.args ~= "" and opts.args or nil
    require("graph").toggle({ provider = provider })
end, {
    nargs = "?",
    complete = complete_providers,
    desc = "Toggle interactive project graph",
})

vim.api.nvim_create_user_command("GraphSidebar", function(opts)
    local provider = opts.args ~= "" and opts.args or nil
    require("graph").sidebar({ provider = provider })
end, {
    nargs = "?",
    complete = complete_providers,
    desc = "Open live-updating graph sidebar",
})

vim.api.nvim_create_user_command("GraphCalls", function(opts)
    local depth = tonumber(opts.fargs[1])
    local direction = opts.fargs[2]
    require("graph").calls({ depth = depth, direction = direction })
end, {
    nargs = "*",
    complete = function(_, line)
        local n = #vim.split(line, "%s+", { trimempty = true })
        if n <= 1 or (n == 2 and not line:match("%s$")) then
            return { "1", "2", "3", "4" }
        end
        return { "both", "incoming", "outgoing" }
    end,
    desc = "Graph LSP call hierarchy from the symbol under the cursor",
})

vim.api.nvim_create_user_command("GraphDiff", function(opts)
    local a1, a2 = opts.fargs[1], opts.fargs[2]
    local depth, base
    if a1 then
        if tonumber(a1) then
            depth = tonumber(a1)
            base = a2
        else
            base = a1
            depth = tonumber(a2)
        end
    end
    require("graph").diff({ depth = depth, base = base })
end, {
    nargs = "*",
    complete = function(_, line)
        local n = #vim.split(line, "%s+", { trimempty = true })
        if n <= 1 or (n == 2 and not line:match("%s$")) then
            return { "0", "1", "2", "3", "4" }
        end
        return { "HEAD", "HEAD~1", "main", "master" }
    end,
    desc = "Graph git-changed files and their N-hop import blast radius",
})

vim.api.nvim_create_user_command("GraphRefresh", function()
    require("graph").refresh()
end, {
    desc = "Rescan workspace and refresh active graph",
})

vim.api.nvim_create_user_command("GraphDemo", function()
    require("graph").demo()
end, {
    desc = "Open built-in multi-cluster demo graph",
})

vim.api.nvim_create_user_command("GraphInstall", function()
    require("graph.install").install()
end, {
    desc = "Download graph-engine, or compile it if there is no download",
})

vim.api.nvim_create_user_command("GraphBuild", function()
    require("graph").build()
end, {
    desc = "Build graph-engine Rust binary",
})

-- Session restore recreates the graph terminal as a bare `graph-engine`
-- process (Neovim keeps only the executable in `term://` names). Swap it for
-- a real live session in the same split.
vim.api.nvim_create_autocmd("SessionLoadPost", {
    group = vim.api.nvim_create_augroup("GraphNvimSessionRestore", {}),
    callback = function()
        vim.schedule(function()
            require("graph.session").restore_orphans()
        end)
    end,
    desc = "Restore graph.nvim sidebars recreated by session restore",
})

-- Lazy-loaded after a session was already restored: fix up any orphans now.
vim.schedule(function()
    require("graph.session").restore_orphans()
end)

vim.api.nvim_create_user_command("GraphPath", function(opts)
    local args = opts.fargs
    if #args == 0 then
        require("graph").path(nil)
    elseif #args == 1 then
        require("graph").path(args[1])
    else
        require("graph").path(args[2], { from = args[1] })
    end
end, {
    nargs = "*",
    complete = "file",
    desc = "Show the graph path from the current file (or [from]) to {to}",
})

vim.api.nvim_create_user_command("GraphImpact", function(opts)
    require("graph").impact(opts.fargs[1])
end, {
    nargs = "?",
    complete = "file",
    desc = "Show how changed files reach {file} (default: the current file)",
})

vim.api.nvim_create_user_command("GraphPreset", function(opts)
    require("graph").preset(opts.args)
end, {
    nargs = 1,
    complete = complete_presets,
    desc = "Open graph using a named preset from .graph.nvim.json",
})
