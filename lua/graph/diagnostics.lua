--- Maps Neovim diagnostics onto graph nodes for the engine's error/warning
--- badges. File nodes count every diagnostic in their file; symbol nodes
--- (with `metadata.line` and `metadata.end_line`) count only their range.

local M = {}

local uv = vim.uv or vim.loop
local ERROR = vim.diagnostic.severity.ERROR
local WARN = vim.diagnostic.severity.WARN

--- Groups current error/warning diagnostics by file path. Each buffer is
--- keyed by its normalized name and, when different, its real path, so node
--- paths match even through symlinks.
---@return table<string, vim.Diagnostic[]>
local function by_path()
    local out = {}
    local all = vim.diagnostic.get(nil, { severity = { min = WARN } })
    for _, d in ipairs(all) do
        if vim.api.nvim_buf_is_valid(d.bufnr) then
            local name = vim.api.nvim_buf_get_name(d.bufnr)
            if name ~= "" then
                local norm = vim.fs.normalize(name)
                local real = uv.fs_realpath(name)
                local keys = { norm }
                if real and real ~= norm then
                    table.insert(keys, real)
                end
                for _, key in ipairs(keys) do
                    out[key] = out[key] or {}
                    table.insert(out[key], d)
                end
            end
        end
    end
    return out
end

--- Computes `{ [node_id] = { errors, warnings } }` for `graph`, listing only
--- nodes that have diagnostics.
---@param graph { nodes: table[] }|nil
---@return table<string, { errors: integer, warnings: integer }>
function M.counts(graph)
    local counts = {}
    if not graph or type(graph.nodes) ~= "table" then
        return counts
    end
    local diags = by_path()
    if next(diags) == nil then
        return counts
    end
    -- Resolve symlinked directories (e.g. macOS /var -> /private/var) once
    -- per directory rather than once per node.
    local real_dirs = {}
    local function lookup(path)
        local norm = vim.fs.normalize(path)
        if diags[norm] then
            return diags[norm]
        end
        local dir, base = norm:match("^(.*)/([^/]+)$")
        if not dir then
            return nil
        end
        if real_dirs[dir] == nil then
            real_dirs[dir] = uv.fs_realpath(dir) or false
        end
        return real_dirs[dir] and diags[real_dirs[dir] .. "/" .. base]
    end
    for _, node in ipairs(graph.nodes) do
        local meta = type(node.metadata) == "table" and node.metadata or {}
        local list = type(meta.path) == "string" and lookup(meta.path)
        if list then
            local first, last = meta.line, meta.end_line
            local ranged = type(first) == "number" and type(last) == "number"
            local errors, warnings = 0, 0
            for _, d in ipairs(list) do
                local lnum = d.lnum + 1
                if not ranged or (lnum >= first and lnum <= last) then
                    if d.severity == ERROR then
                        errors = errors + 1
                    else
                        warnings = warnings + 1
                    end
                end
            end
            if errors + warnings > 0 then
                counts[node.id] = { errors = errors, warnings = warnings }
            end
        end
    end
    return counts
end

return M
