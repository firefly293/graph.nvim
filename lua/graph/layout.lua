--- Remembers settled graph layouts per project and provider, so a graph
--- opens in the shape it was left in. Stored in Neovim's state directory.

local M = {}

local uv = vim.uv or vim.loop

--- Share of nodes that must have a saved position for a layout to be used;
--- below that, starting over gives a better result than patching.
local MIN_KNOWN = 0.5

--- Simulation temperature that lets new nodes settle in without reshaping
--- the rest of the graph.
local PATCH_TEMPERATURE = 0.3

---@class GraphLayout
---@field positions table<string, number[]> `{ x, y }` by node ID.
---@field pinned string[] IDs of pinned nodes.
---@field temperature number Simulation temperature to continue at.

--- Whether layouts are remembered for `provider` under `cfg`. Graphs of a
--- single function or file differ on every open, so they are left out.
---@param provider GraphProvider|nil
---@param cfg GraphConfig
---@return boolean
local function enabled(provider, cfg)
    local ui = cfg.engine and cfg.engine.ui or {}
    if not provider or ui.remember_layout == false then
        return false
    end
    if provider.name == "symbols" then
        return not (cfg.symbols and cfg.symbols.scope == "current_file")
    end
    return provider.name ~= "lsp"
end

--- Returns the file storing the layout of `root` as shown by `provider`.
---@param root string
---@param provider GraphProvider
---@return string
function M.path(root, provider)
    local real = uv.fs_realpath(root) or vim.fs.normalize(root)
    local key = vim.fn.sha256(real .. "\n" .. provider.name):sub(1, 24)
    return vim.fn.stdpath("state") .. "/graph.nvim/layouts/" .. key .. ".json"
end

--- Loads the layout saved for `root` and `provider`, if any.
---@param root string|nil
---@param provider GraphProvider|nil
---@param cfg GraphConfig
---@return GraphLayout|nil
function M.load(root, provider, cfg)
    if not root or not provider or not enabled(provider, cfg) then
        return nil
    end
    local fd = io.open(M.path(root, provider), "rb")
    if not fd then
        return nil
    end
    local raw = fd:read("*a")
    fd:close()
    local ok, data = pcall(vim.json.decode, raw)
    if
        not ok
        or type(data) ~= "table"
        or type(data.positions) ~= "table"
        or type(data.pinned) ~= "table"
        or type(data.temperature) ~= "number"
    then
        return nil
    end
    return data
end

--- Saves the `layout` event `ev` for `root` and `provider`, but only when it
--- describes exactly the nodes of `graph`: right after switching providers,
--- the engine may still report the previous graph.
---@param root string|nil
---@param provider GraphProvider|nil
---@param cfg GraphConfig
---@param graph table|nil
---@param ev table
---@return boolean saved
function M.save(root, provider, cfg, graph, ev)
    if
        not root
        or not provider
        or not graph
        or type(ev.positions) ~= "table"
        or not enabled(provider, cfg)
    then
        return false
    end
    local expected = {}
    for _, node in ipairs(graph.nodes) do
        expected[node.id] = true
    end
    for id in pairs(ev.positions) do
        if not expected[id] then
            return false
        end
        expected[id] = nil
    end
    if next(expected) ~= nil then
        return false
    end

    local path = M.path(root, provider)
    vim.fn.mkdir(vim.fn.fnamemodify(path, ":h"), "p")
    -- Written aside first, so a crash never leaves half a layout.
    local tmp = path .. "." .. uv.os_getpid() .. ".tmp"
    local fd = io.open(tmp, "wb")
    if not fd then
        return false
    end
    fd:write(vim.json.encode({
        root = root,
        provider = provider.name,
        positions = ev.positions,
        pinned = ev.pinned,
        temperature = ev.temperature,
    }))
    fd:close()
    return uv.fs_rename(tmp, path) ~= nil
end

--- Returns copies of `nodes` placed as in `layout`, plus the simulation
--- temperature to continue at. Returns `nodes` unchanged and no temperature
--- when there is no layout or it knows too few of them.
---@param nodes table[]
---@param layout GraphLayout|nil
---@return table[] nodes
---@return number|nil temperature
function M.apply(nodes, layout)
    if not layout or #nodes == 0 then
        return nodes, nil
    end
    local pinned = {}
    for _, id in ipairs(layout.pinned) do
        pinned[id] = true
    end
    local out, known = {}, 0
    for i, node in ipairs(nodes) do
        local pos = layout.positions[node.id]
        local x, y
        if type(pos) == "table" then
            x, y = pos[1], pos[2]
        end
        if type(x) == "number" and type(y) == "number" then
            known = known + 1
            out[i] = vim.tbl_extend("keep", node, {
                x = x,
                y = y,
                pinned = pinned[node.id],
            })
        else
            out[i] = node
        end
    end
    if known < MIN_KNOWN * #nodes then
        return nodes, nil
    end
    local temperature = layout.temperature
    if known < #nodes then
        temperature = math.max(temperature, PATCH_TEMPERATURE)
    end
    return out, temperature
end

return M
