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

vim.api.nvim_create_user_command("GraphBuild", function()
    require("graph").build()
end, {
    desc = "Build graph-engine Rust binary",
})
