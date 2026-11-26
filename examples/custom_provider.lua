--- Example custom GraphProvider graphing open Neovim buffers grouped by
--- parent directory, with a runtime drawer toggle and custom focus action.
---
--- Usage in your Neovim config:
---   require("graph").register_provider(
---       "buffers",
---       dofile("examples/custom_provider.lua")
---   )

local M = {
    name = "buffers",
}

--- Optional drawer option shown under the Provider tab (`c` -> `5`).
---@param cfg table
---@return table[]
function M.get_options(cfg)
    local opts = (cfg and cfg.buffers) or {}
    local listed_only = true
    if opts.listed_only ~= nil then
        listed_only = opts.listed_only == true
    end
    return {
        {
            key = "listed_only",
            label = "Listed buffers only",
            type = "bool",
            value = listed_only,
        },
    }
end

--- Builds `GraphInput` from currently open Neovim buffers.
---@param ctx { active_path?: string, config?: table }
---@return table
function M.scan(ctx)
    ctx = ctx or {}
    local opts = (ctx.config and ctx.config.buffers) or {}
    local listed_only = opts.listed_only ~= false

    local nodes = {}
    local edges = {}
    local dirs = {}
    local focus_id = nil

    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
        local valid = vim.api.nvim_buf_is_loaded(buf)
            and (not listed_only or vim.bo[buf].buflisted)
        local path = valid and vim.api.nvim_buf_get_name(buf) or ""
        if path ~= "" and vim.bo[buf].buftype == "" then
            local id = "buf:" .. tostring(buf)
            local dir = vim.fn.fnamemodify(path, ":h:t")
            local active = (path == ctx.active_path)
            if active then
                focus_id = id
            end

            table.insert(nodes, {
                id = id,
                label = vim.fn.fnamemodify(path, ":t"),
                subtitle = vim.fn.fnamemodify(path, ":~:."),
                group = dir ~= "" and dir or "root",
                kind = "buffer",
                active = active,
                tags = { vim.bo[buf].filetype },
                metadata = { path = path, bufnr = buf },
            })

            if dir ~= "" then
                local dir_id = "dir:" .. dir
                if not dirs[dir_id] then
                    dirs[dir_id] = true
                    table.insert(nodes, {
                        id = dir_id,
                        label = dir .. "/",
                        subtitle = "directory",
                        group = "dir",
                        kind = "directory",
                        metadata = { node_kind = "directory" },
                    })
                end
                table.insert(edges, {
                    source = dir_id,
                    target = id,
                    kind = "contains",
                    directed = true,
                })
            end
        end
    end

    return {
        nodes = nodes,
        edges = edges,
        initial_focus = focus_id,
    }
end

return M
